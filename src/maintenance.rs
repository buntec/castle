//! `castle remove`, `castle reindex` and `castle verify`.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, IsTerminal, Write};
use std::sync::mpsc;
use std::time::SystemTime;

use anyhow::{Result, bail};
use rayon::prelude::*;
use rusqlite::Connection;

use crate::db;
use crate::extract;
use crate::ingest::unix_secs;
use crate::log::{self, LogWriter, Record};
use crate::query::human_bytes;
use crate::store::{self, Store};

/// Delete blobs from the store for good. Each removal is logged first, so a
/// rebuild or another replica does not bring the content back.
pub fn remove(
    store: &Store,
    conn: &mut Connection,
    prefixes: &[String],
    device: &str,
    yes: bool,
) -> Result<()> {
    let mut hashes = Vec::new();
    for p in prefixes {
        let h = db::resolve(conn, p)?;
        if !hashes.contains(&h) {
            hashes.push(h);
        }
    }

    let mut stmt = conn.prepare("SELECT size FROM blobs WHERE hash = ?1")?;
    let mut paths = conn.prepare("SELECT path FROM provenance WHERE hash = ?1 ORDER BY path")?;
    let mut total = 0;
    for h in &hashes {
        let size: i64 = stmt.query_row([h], |r| r.get(0))?;
        total += size;
        eprintln!("{}  {}", &h[..12], human_bytes(size));
        for p in paths.query_map([h], |r| r.get::<_, String>(0))? {
            eprintln!("    ingested from {}", p?);
        }
    }
    drop((stmt, paths));

    if !yes {
        if !std::io::stdin().is_terminal() {
            bail!("refusing to remove without confirmation; pass --yes");
        }
        eprint!(
            "Permanently delete {} blob(s), {}, from the store? [y/N] ",
            hashes.len(),
            human_bytes(total)
        );
        std::io::stderr().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            eprintln!("nothing removed");
            return Ok(());
        }
    }

    let now = unix_secs(SystemTime::now()).unwrap_or(0);
    let mut log = LogWriter::open(store, device)?;
    for h in &hashes {
        log.append(&Record::Remove {
            hash: h.clone(),
            at: now,
        })?;
    }
    log.sync()?;
    let tx = conn.transaction()?;
    for h in &hashes {
        store.delete(h)?;
        db::remove_blob(&tx, h, now)?;
    }
    tx.commit()?;
    eprintln!("removed {} blob(s), {}", hashes.len(), human_bytes(total));
    Ok(())
}

struct Source {
    device: String,
    path: String,
    size: u64,
    mtime: Option<i64>,
    at: i64,
}

#[derive(Debug, Default, PartialEq)]
pub struct ReindexSummary {
    pub blobs: u64,
    pub sources: u64,
    pub missing: u64,
    pub errors: u64,
}

/// Rebuild the index from the store: replay the log, analyse every blob again.
pub fn reindex(store: &Store, conn: &mut Connection) -> Result<ReindexSummary> {
    let mut sources: HashMap<String, Vec<Source>> = HashMap::new();
    let mut removed: HashMap<String, i64> = HashMap::new();
    for record in log::read_all(store)? {
        match record {
            Record::Ingest {
                hash,
                size,
                device,
                path,
                mtime,
                at,
            } => {
                removed.remove(&hash);
                sources.entry(hash).or_default().push(Source {
                    device,
                    path,
                    size,
                    mtime,
                    at,
                });
            }
            Record::Remove { hash, at } => {
                sources.remove(&hash);
                removed.insert(hash, at);
            }
        }
    }

    let mut summary = ReindexSummary::default();
    let hashes: Vec<String> = sources.keys().cloned().collect();
    eprintln!("reindexing {} blobs", hashes.len());

    let tx = conn.transaction()?;
    db::drop_all(&tx)?;
    for (h, at) in &removed {
        db::mark_removed(&tx, h, *at)?;
    }
    let (sender, receiver) = mpsc::sync_channel(256);
    std::thread::scope(|scope| -> Result<()> {
        scope.spawn(move || {
            hashes.into_par_iter().for_each_with(sender, |s, h| {
                let path = store.blob_path(&h);
                let r = if path.is_file() {
                    extract::analyze(&path).map(Some)
                } else {
                    Ok(None)
                };
                let _ = s.send((h, r));
            });
        });
        for (hash, result) in receiver {
            let srcs = &sources[&hash];
            match result {
                Ok(Some(a)) => {
                    let first = srcs.iter().map(|s| s.at).min().unwrap_or(0);
                    db::put_blob(&tx, &hash, srcs[0].size, &a, first)?;
                    for s in srcs {
                        db::add_provenance(&tx, &s.device, &s.path, &hash, s.size, s.mtime, s.at)?;
                    }
                    summary.blobs += 1;
                    summary.sources += srcs.len() as u64;
                }
                Ok(None) => {
                    eprintln!(
                        "error: blob {} is in the log but missing from the store",
                        &hash[..12]
                    );
                    summary.missing += 1;
                }
                Err(e) => {
                    eprintln!("error: blob {}: {e:#}", &hash[..12]);
                    summary.errors += 1;
                }
            }
        }
        Ok(())
    })?;
    tx.commit()?;
    eprintln!(
        "reindexed {} blobs from {} sources; {} missing, {} errors",
        summary.blobs, summary.sources, summary.missing, summary.errors
    );
    Ok(summary)
}

#[derive(Debug, Default, PartialEq)]
pub struct VerifySummary {
    pub checked: u64,
    pub missing: Vec<String>,
    pub unindexed: Vec<String>,
    pub not_removed: Vec<String>,
    pub corrupt: Vec<String>,
}

impl VerifySummary {
    pub fn problems(&self) -> usize {
        self.missing.len() + self.unindexed.len() + self.not_removed.len() + self.corrupt.len()
    }
}

/// Check that store and index agree; with `full`, also re-hash every blob.
pub fn verify(store: &Store, conn: &Connection, full: bool) -> Result<VerifySummary> {
    let on_disk: HashSet<String> = store.list_blobs()?.into_iter().collect();
    let mut stmt = conn.prepare("SELECT hash FROM blobs")?;
    let indexed: HashSet<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let removed = db::removed_set(conn)?;

    let mut s = VerifySummary {
        checked: on_disk.len() as u64,
        missing: indexed.difference(&on_disk).cloned().collect(),
        not_removed: on_disk.intersection(&removed).cloned().collect(),
        unindexed: on_disk
            .iter()
            .filter(|h| !indexed.contains(*h) && !removed.contains(*h))
            .cloned()
            .collect(),
        corrupt: Vec::new(),
    };
    if full {
        let mut blobs: Vec<&String> = on_disk.iter().collect();
        blobs.sort();
        s.corrupt = blobs
            .par_iter()
            .filter(|h| store::hash_file(&store.blob_path(h)).ok().as_deref() != Some(h.as_str()))
            .map(|h| (*h).clone())
            .collect();
    }
    for v in [
        &mut s.missing,
        &mut s.unindexed,
        &mut s.not_removed,
        &mut s.corrupt,
    ] {
        v.sort();
    }

    let report = |what: &str, hashes: &[String], fix: &str| {
        for h in hashes {
            eprintln!("{what}: {h}");
        }
        if !hashes.is_empty() {
            eprintln!("  -> {fix}");
        }
    };
    report(
        "missing from store",
        &s.missing,
        "content is lost unless you have another copy; `castle reindex` drops it from the index",
    );
    report(
        "not in index",
        &s.unindexed,
        "stored but never logged (interrupted ingest?): ingest the original again, or `castle remove` it",
    );
    report(
        "removed but still on disk",
        &s.not_removed,
        "interrupted removal: run `castle remove` on it again",
    );
    report(
        "corrupt (content does not match its hash)",
        &s.corrupt,
        "restore from another copy",
    );
    eprintln!(
        "checked {} blobs{}: {} problems",
        s.checked,
        if full { " (full re-hash)" } else { "" },
        s.problems()
    );
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::tests::{count, opts, setup};
    use crate::ingest::{Options, ingest};
    use std::fs;

    fn snapshot(conn: &Connection) -> Vec<String> {
        let mut out = Vec::new();
        for sql in [
            "SELECT hash || ' ' || size || ' ' || coalesce(mime, '') || ' ' || kind || ' ' || first_seen FROM blobs ORDER BY hash",
            "SELECT device || ' ' || path || ' ' || hash || ' ' || size || ' ' || ingested_at FROM provenance ORDER BY 1",
            "SELECT hash FROM removed ORDER BY hash",
            "SELECT b.hash || ' ' || t.body FROM text_fts t JOIN blobs b ON b.id = t.rowid ORDER BY 1",
        ] {
            let mut stmt = conn.prepare(sql).unwrap();
            out.extend(
                stmt.query_map([], |r| r.get::<_, String>(0))
                    .unwrap()
                    .map(Result::unwrap),
            );
        }
        out
    }

    fn hash_of(conn: &Connection, path_suffix: &str) -> String {
        conn.query_row(
            "SELECT hash FROM provenance WHERE path LIKE '%' || ?1",
            [path_suffix],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn remove_deletes_logs_and_blocks_reingest() {
        let (dir, store, mut conn) = setup("remove");
        let src = [dir.join("src")];
        ingest(&store, &mut conn, &src, &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");

        remove(&store, &mut conn, &[fox[..8].to_string()], "test", true).unwrap();
        assert!(!store.has(&fox));
        assert_eq!(
            count(
                &conn,
                "SELECT count(*) FROM text_fts WHERE text_fts MATCH 'fox'"
            ),
            0
        );
        assert_eq!(count(&conn, "SELECT count(*) FROM provenance"), 1);

        // Re-ingesting the same content is refused...
        let again = Options {
            rehash: true,
            ..opts()
        };
        let s = ingest(&store, &mut conn, &src, &again).unwrap();
        assert_eq!((s.removed, s.new_blobs), (2, 0));
        assert!(!store.has(&fox));
        // ...unless allowed.
        let allow = Options {
            allow_removed: true,
            ..again
        };
        let s = ingest(&store, &mut conn, &src, &allow).unwrap();
        assert_eq!(s.new_blobs, 1);
        assert!(store.has(&fox));
        assert!(db::removed_set(&conn).unwrap().is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reindex_reproduces_the_index() {
        let (dir, store, mut conn) = setup("reindex");
        fs::write(dir.join("src/2005-06-14 12.30.45.jpg"), jpeg_without_exif()).unwrap();
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let other = hash_of(&conn, "other.txt");
        remove(&store, &mut conn, &[other], "test", true).unwrap();
        let before = snapshot(&conn);
        let taken = count(
            &conn,
            "SELECT count(*) FROM media WHERE taken_source = 'filename'",
        );
        assert_eq!(taken, 1);

        // Throw the index away entirely and rebuild it from blobs + log.
        drop(conn);
        for ext in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{ext}", store.index_path().display()));
        }
        let (mut conn, _) = db::open(&store.index_path()).unwrap();
        let s = reindex(&store, &mut conn).unwrap();
        assert_eq!((s.blobs, s.missing, s.errors), (2, 0, 0));
        assert_eq!(snapshot(&conn), before);
        assert_eq!(
            count(
                &conn,
                "SELECT count(*) FROM media WHERE taken_source = 'filename'"
            ),
            1
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn verify_finds_each_kind_of_problem() {
        let (dir, store, mut conn) = setup("verify");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        assert_eq!(verify(&store, &conn, true).unwrap().problems(), 0);

        let fox = hash_of(&conn, "note.txt");
        let other = hash_of(&conn, "other.txt");
        // Corrupt one blob, delete the other behind castle's back, add a stray one.
        let blob = store.blob_path(&fox);
        let mut perms = fs::metadata(&blob).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&blob, perms).unwrap();
        fs::write(&blob, "tampered").unwrap();
        fs::remove_file(store.blob_path(&other)).unwrap();
        let stray_src = dir.join("stray.txt");
        fs::write(&stray_src, "stray").unwrap();
        let stray = store::hash_file(&stray_src).unwrap();
        store.put(&stray_src, &stray).unwrap();

        let quick = verify(&store, &conn, false).unwrap();
        assert_eq!(
            (quick.missing.clone(), quick.unindexed.clone()),
            (vec![other.clone()], vec![stray.clone()])
        );
        assert!(
            quick.corrupt.is_empty(),
            "quick check does not read content"
        );
        let full = verify(&store, &conn, true).unwrap();
        assert_eq!(full.corrupt, vec![fox]);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Smallest JPEG `infer` recognises: SOI + APP0 marker, no EXIF.
    fn jpeg_without_exif() -> Vec<u8> {
        let mut v = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10];
        v.extend(b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        v.extend([0xff, 0xd9]);
        v
    }
}
