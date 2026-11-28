use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, params};
use walkdir::{DirEntry, WalkDir};

use crate::{db, extract, tools};

/// Skipped by default: Syncthing internals and OS litter.
const DEFAULT_EXCLUDES: &[&str] = &[".stfolder", ".stversions", ".stignore", ".DS_Store"];

pub struct Options {
    pub device: String,
    pub rehash: bool,
    pub exclude: Vec<String>,
    pub db_path: PathBuf,
}

struct Candidate {
    path: PathBuf,
    size: u64,
    mtime: Option<i64>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub processed: u64,
    pub unchanged: u64,
    pub new_blobs: u64,
    pub errors: u64,
}

pub fn run(conn: &mut Connection, roots: &[PathBuf], opts: &Options) -> Result<()> {
    let s = index(conn, roots, opts)?;
    eprintln!(
        "done: {} processed ({} new content, {} already known), {} unchanged, {} errors",
        s.processed,
        s.new_blobs,
        s.processed - s.new_blobs - s.errors,
        s.unchanged,
        s.errors
    );
    for tool in tools::ALL {
        let n = tool.skipped.load(std::sync::atomic::Ordering::Relaxed);
        if n > 0 {
            eprintln!(
                "note: {n} files indexed without text: `{}` not found (install {}), \
                 then re-run with --rehash",
                tool.name, tool.package
            );
        }
    }
    Ok(())
}

pub fn index(conn: &mut Connection, roots: &[PathBuf], opts: &Options) -> Result<Summary> {
    let now = unix_secs(SystemTime::now()).unwrap_or(0);
    let mut summary = Summary::default();
    let db_prefix = opts
        .db_path
        .canonicalize()
        .unwrap_or_else(|_| opts.db_path.clone())
        .to_string_lossy()
        .into_owned();
    let excluded = |e: &DirEntry| {
        let name = e.file_name().to_string_lossy();
        DEFAULT_EXCLUDES.contains(&name.as_ref())
            || opts.exclude.iter().any(|x| *x == name)
            || name.starts_with(".syncthing.")
            || name.starts_with("~syncthing~")
            // the index itself, plus its -wal/-shm files
            || e.path().to_string_lossy().starts_with(&db_prefix)
    };

    // Phase 1: walk, and skip files whose (size, mtime) match the last run.
    let mut candidates = Vec::new();
    {
        let tx = conn.transaction()?;
        {
            let mut lookup =
                tx.prepare("SELECT size, mtime FROM provenance WHERE device = ?1 AND path = ?2")?;
            let mut touch =
                tx.prepare("UPDATE provenance SET seen_at = ?3 WHERE device = ?1 AND path = ?2")?;

            for root in roots {
                let root = root
                    .canonicalize()
                    .with_context(|| format!("resolving {}", root.display()))?;
                for entry in WalkDir::new(&root)
                    .into_iter()
                    .filter_entry(|e| !excluded(e))
                {
                    let entry = match entry {
                        Ok(e) => e,
                        Err(e) => {
                            eprintln!("warn: {e}");
                            summary.errors += 1;
                            continue;
                        }
                    };
                    if !entry.file_type().is_file() {
                        continue;
                    }
                    let md = match entry.metadata() {
                        Ok(m) => m,
                        Err(e) => {
                            eprintln!("warn: {}: {e}", entry.path().display());
                            summary.errors += 1;
                            continue;
                        }
                    };
                    let size = md.len();
                    let mtime = md.modified().ok().and_then(unix_secs);
                    let path = entry.into_path();
                    let key = path.to_string_lossy();

                    if !opts.rehash {
                        let prev: Option<(i64, Option<i64>)> = lookup
                            .query_row(params![opts.device, key], |r| Ok((r.get(0)?, r.get(1)?)))
                            .optional()?;
                        if prev == Some((size as i64, mtime)) {
                            touch.execute(params![opts.device, key, now])?;
                            summary.unchanged += 1;
                            continue;
                        }
                    }
                    candidates.push(Candidate { path, size, mtime });
                }
            }
        }
        tx.commit()?;
    }

    let total = candidates.len();
    eprintln!("{total} files to process, {} unchanged", summary.unchanged);

    // Phase 2: hash + extract in parallel, write sequentially in batches.
    let (sender, receiver) = mpsc::sync_channel(256);
    std::thread::scope(|scope| -> Result<()> {
        scope.spawn(move || {
            candidates.into_par_iter().for_each_with(sender, |s, c| {
                let r = extract::extract(&c.path, c.size);
                let _ = s.send((c, r));
            });
        });

        let mut tx = conn.transaction()?;
        for (c, result) in receiver {
            summary.processed += 1;
            match result {
                Ok(x) => {
                    let path = c.path.to_string_lossy();
                    if db::insert(&tx, &opts.device, &path, c.size, c.mtime, &x, now)? {
                        summary.new_blobs += 1;
                    }
                }
                Err(e) => {
                    eprintln!("error: {}: {e:#}", c.path.display());
                    summary.errors += 1;
                }
            }
            if summary.processed % 500 == 0 {
                tx.commit()?;
                tx = conn.transaction()?;
                eprintln!("  {}/{total}", summary.processed);
            }
        }
        tx.commit()?;
        Ok(())
    })?;

    Ok(summary)
}

fn unix_secs(t: SystemTime) -> Option<i64> {
    t.duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn indexes_dedups_and_skips_unchanged() {
        let dir = std::env::temp_dir().join(format!("castle-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("a")).unwrap();
        fs::create_dir_all(dir.join("b")).unwrap();
        fs::create_dir_all(dir.join(".stversions")).unwrap();
        fs::write(dir.join("a/note.txt"), "the quick brown fox").unwrap();
        fs::write(dir.join("b/copy.txt"), "the quick brown fox").unwrap();
        fs::write(dir.join("b/other.txt"), "something else").unwrap();
        fs::write(dir.join(".stversions/old.txt"), "ignored").unwrap();

        let db_path = dir.join("index.sqlite");
        let mut conn = db::open(&db_path).unwrap();
        let opts = Options {
            device: "test".into(),
            rehash: false,
            exclude: vec![],
            db_path,
        };

        let s = index(&mut conn, std::slice::from_ref(&dir), &opts).unwrap();
        assert_eq!((s.processed, s.new_blobs, s.errors), (3, 2, 0));

        let hits: i64 = conn
            .query_row(
                "SELECT count(*) FROM text_fts WHERE text_fts MATCH 'fox'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hits, 1, "duplicate content is indexed once");

        let s = index(&mut conn, std::slice::from_ref(&dir), &opts).unwrap();
        assert_eq!((s.processed, s.unchanged), (0, 3));

        fs::remove_dir_all(&dir).unwrap();
    }
}
