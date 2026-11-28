//! `castle export` and `castle open`: get stored files out under a readable name.
//!
//! Blobs are named by hash and have no extension, so apps cannot open them
//! directly. Exporting copies a blob (a copy-on-write clone where supported)
//! under the name it was last ingested with and restores that source's
//! modification time. A file is first staged in the destination directory and
//! then published under its final name with a hard link, which fails instead of
//! replacing an existing file, so a competing writer is never overwritten and a
//! failed copy never leaves a partial file under the final name.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension};

use crate::db;
use crate::store::{self, Store};

/// Export blobs (hash prefixes) into `dir` and print the exported paths.
pub fn export(store: &Store, conn: &Connection, prefixes: &[String], dir: &Path) -> Result<()> {
    let hashes = prefixes
        .iter()
        .map(|p| db::resolve(conn, p))
        .collect::<Result<Vec<_>>>()?;
    for path in export_hashes(store, conn, &hashes, dir)? {
        println!("{}", path.display());
    }
    Ok(())
}

pub fn export_hashes(
    store: &Store,
    conn: &Connection,
    hashes: &[String],
    dir: &Path,
) -> Result<Vec<PathBuf>> {
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    hashes
        .iter()
        .map(|h| export_one(store, conn, h, dir))
        .collect()
}

/// Export each blob into a new private temporary folder and open it with the
/// default application (`open` on macOS, `xdg-open` elsewhere, or `opener`).
/// Waits for the opener command to exit and fails if it reports an error;
/// `open` and `xdg-open` exit as soon as they have handed the file to an app.
pub fn open(
    store: &Store,
    conn: &Connection,
    prefixes: &[String],
    opener: &str,
) -> Result<Vec<PathBuf>> {
    let mut opened = Vec::new();
    for p in prefixes {
        let hash = db::resolve(conn, p)?;
        let dir = private_temp_dir()?;
        let path = export_one(store, conn, &hash, &dir)?;
        let out = Command::new(opener)
            .arg(&path)
            .output()
            .with_context(|| format!("running {opener}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            bail!(
                "{opener} could not open {} ({}){}{}",
                path.display(),
                out.status,
                if stderr.trim().is_empty() { "" } else { ": " },
                stderr.trim()
            );
        }
        println!("{}", path.display());
        opened.push(path);
    }
    Ok(opened)
}

pub fn default_opener() -> String {
    std::env::var("CASTLE_OPENER").unwrap_or_else(|_| {
        if cfg!(target_os = "macos") {
            "open".into()
        } else {
            "xdg-open".into()
        }
    })
}

/// A fresh directory under the system temp dir, created atomically with mode
/// 0700 so no other user can read or replace what is exported into it.
fn private_temp_dir() -> Result<PathBuf> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let base = std::env::temp_dir();
    loop {
        let nanos = crate::ingest::unix_nanos(std::time::SystemTime::now()).unwrap_or(0);
        let dir = base.join(format!(
            "castle-open-{}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("creating {}", dir.display())),
        }
    }
}

fn export_one(store: &Store, conn: &Connection, hash: &str, dir: &Path) -> Result<PathBuf> {
    let blob = store.blob_path(hash);
    if !blob.is_file() {
        bail!(
            "blob {} is missing from the store (run `castle verify`)",
            &hash[..12]
        );
    }
    let (name, mtime_ns) = export_name(store, conn, hash)?;
    let staged = stage(&blob, dir, mtime_ns)?;
    let result = publish(&staged, dir, &name, hash);
    let _ = fs::remove_file(&staged);
    result
}

/// Copy the blob to a hidden staging file in `dir`, with the permissions a new
/// file in `dir` gets by default (the umask applies) and the source's mtime.
fn stage(blob: &Path, dir: &Path, mtime_ns: Option<i64>) -> Result<PathBuf> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let staged = loop {
        let candidate = dir.join(format!(
            ".castle-export-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        // Creating the file reveals the default mode for new files here.
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(_) => break candidate,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("writing to {}", dir.display())),
        }
    };
    let result = (|| -> Result<()> {
        let default_perms = fs::metadata(&staged)?.permissions();
        fs::remove_file(&staged)?;
        // Copying to a path that does not exist lets the OS clone the file.
        fs::copy(blob, &staged)?;
        fs::set_permissions(&staged, default_perms)?;
        if let Some(ns) = mtime_ns.and_then(|n| u64::try_from(n).ok()) {
            let t = UNIX_EPOCH + Duration::from_nanos(ns);
            File::options().write(true).open(&staged)?.set_modified(t)?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(staged),
        Err(e) => {
            let _ = fs::remove_file(&staged);
            Err(e.context(format!("exporting to {}", dir.display())))
        }
    }
}

/// Give the staged file its final name without ever replacing a file: try
/// `name`, then `stem (1).ext`, ...; an identical existing file is reused.
fn publish(staged: &Path, dir: &Path, name: &str, hash: &str) -> Result<PathBuf> {
    let (stem, ext) = split_name(name);
    for n in 0.. {
        let candidate = dir.join(match n {
            0 => name.to_string(),
            n => format!("{stem} ({n}){ext}"),
        });
        match fs::hard_link(staged, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if candidate.is_file() && store::hash_file(&candidate).ok().as_deref() == Some(hash)
                {
                    return Ok(candidate);
                }
            }
            // No hard links here (e.g. FAT/exFAT): fall back to an exclusive create.
            Err(_) => match copy_exclusive(staged, &candidate) {
                Ok(()) => return Ok(candidate),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    if store::hash_file(&candidate).ok().as_deref() == Some(hash) {
                        return Ok(candidate);
                    }
                }
                Err(e) => {
                    return Err(e).with_context(|| format!("writing {}", candidate.display()));
                }
            },
        }
    }
    unreachable!()
}

fn copy_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    let mut out = OpenOptions::new().write(true).create_new(true).open(to)?;
    let result = io::copy(&mut File::open(from)?, &mut out).and_then(|_| out.sync_all());
    if result.is_err() {
        let _ = fs::remove_file(to);
    }
    result
}

/// The file name the blob was most recently ingested with, with an extension
/// added from the detected type if it has none, and that source's mtime (ns).
fn export_name(store: &Store, conn: &Connection, hash: &str) -> Result<(String, Option<i64>)> {
    let latest: Option<(String, Option<i64>, Option<i64>)> = conn
        .query_row(
            "SELECT path, mtime_ns, mtime FROM provenance WHERE hash = ?1
             ORDER BY last_seq DESC, last_at DESC, path LIMIT 1",
            [hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let (path, mtime_ns) = match latest {
        Some((p, ns, secs)) => (p, ns.or(secs.map(|s| s * 1_000_000_000))),
        None => (String::new(), None),
    };
    let mut name = Path::new(&path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty() && n != "." && n != "..")
        .unwrap_or_else(|| hash[..12].to_string());
    if Path::new(&name).extension().is_none()
        && let Some(ext) = sniff_extension(&store.blob_path(hash))
    {
        name = format!("{name}.{ext}");
    }
    Ok((name, mtime_ns))
}

fn sniff_extension(path: &Path) -> Option<&'static str> {
    let mut head = Vec::new();
    File::open(path)
        .ok()?
        .take(8192)
        .read_to_end(&mut head)
        .ok()?;
    infer::get(&head).map(|t| t.extension())
}

/// `photo.tar.gz` → ("photo.tar", ".gz"); `notes` → ("notes", "").
fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::ingest;
    use crate::ingest::tests::{opts, setup};

    fn hash_of(conn: &Connection, suffix: &str) -> String {
        conn.query_row(
            "SELECT hash FROM provenance WHERE path LIKE '%' || ?1",
            [suffix],
            |r| r.get(0),
        )
        .unwrap()
    }

    fn leftovers(dir: &Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".castle-export-")
            })
            .count()
    }

    #[test]
    fn exports_under_original_name_without_overwriting() {
        let (dir, store, mut conn) = setup("export");
        let src = dir.join("src/a/note.txt");
        let mtime = UNIX_EPOCH + Duration::new(1_000_000_000, 123_456_789);
        File::options()
            .write(true)
            .open(&src)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let out = dir.join("out");

        let first = export_hashes(&store, &conn, std::slice::from_ref(&fox), &out).unwrap();
        let name = first[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(name == "note.txt" || name == "copy.txt", "{name}");
        assert_eq!(
            fs::read_to_string(&first[0]).unwrap(),
            "the quick brown fox"
        );
        let md = fs::metadata(&first[0]).unwrap();
        assert!(!md.permissions().readonly());

        // Exporting again reuses the identical file.
        let again = export_hashes(&store, &conn, std::slice::from_ref(&fox), &out).unwrap();
        assert_eq!(again, first);

        // A different file with the same name is never overwritten.
        fs::write(&first[0], "mine").unwrap();
        let third = export_hashes(&store, &conn, std::slice::from_ref(&fox), &out).unwrap();
        let (stem, ext) = split_name(&name);
        assert_eq!(third, vec![out.join(format!("{stem} (1){ext}"))]);
        assert_eq!(fs::read_to_string(&first[0]).unwrap(), "mine");
        assert_eq!(leftovers(&out), 0, "no staging files left behind");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn restores_the_mtime_with_subsecond_precision() {
        let (dir, store, mut conn) = setup("export-mtime");
        fs::remove_file(dir.join("src/b/copy.txt")).unwrap();
        let src = dir.join("src/a/note.txt");
        let mtime = UNIX_EPOCH + Duration::new(1_000_000_000, 123_456_000);
        File::options()
            .write(true)
            .open(&src)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let out = export_hashes(&store, &conn, &[fox], &dir.join("out")).unwrap();
        assert_eq!(out, vec![dir.join("out/note.txt")]);
        assert_eq!(fs::metadata(&out[0]).unwrap().modified().unwrap(), mtime);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn adds_an_extension_from_the_content() {
        let (dir, store, mut conn) = setup("export-ext");
        fs::write(dir.join("src/scan"), b"%PDF-1.4\n%%EOF\n").unwrap();
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let pdf = hash_of(&conn, "/scan");
        let out = export_hashes(&store, &conn, &[pdf], &dir.join("out")).unwrap();
        assert_eq!(out, vec![dir.join("out/scan.pdf")]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn latest_ingest_name_wins_even_for_a_path_seen_before() {
        let (dir, store, mut conn) = setup("export-latest");
        fs::remove_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("src")).unwrap();
        let (a, z) = (dir.join("src/a.txt"), dir.join("src/z.txt"));
        fs::write(&a, "same").unwrap();
        ingest(&store, &mut conn, std::slice::from_ref(&a), &opts()).unwrap();
        fs::write(&z, "same").unwrap();
        ingest(&store, &mut conn, std::slice::from_ref(&z), &opts()).unwrap();
        let h = hash_of(&conn, "a.txt");
        let name = |conn: &Connection| {
            let out = export_hashes(
                &store,
                conn,
                std::slice::from_ref(&h),
                &dir.join(format!("out-{}", rand_suffix())),
            )
            .unwrap();
            out[0].file_name().unwrap().to_string_lossy().into_owned()
        };
        assert_eq!(name(&conn), "z.txt");
        // a.txt is ingested again, within the same second: it is the latest now.
        let again = crate::ingest::Options {
            rehash: true,
            ..opts()
        };
        ingest(&store, &mut conn, &[a], &again).unwrap();
        assert_eq!(name(&conn), "a.txt");
        fs::remove_dir_all(&dir).unwrap();
    }

    fn rand_suffix() -> u64 {
        static N: AtomicU64 = AtomicU64::new(0);
        N.fetch_add(1, Ordering::Relaxed)
    }

    #[test]
    fn open_uses_a_private_folder_and_reports_opener_failures() {
        let (dir, store, mut conn) = setup("open");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        // `true` stands in for the desktop opener.
        let opened = open(&store, &conn, &[fox[..8].to_string()], "true").unwrap();
        assert!(opened[0].is_file());
        let folder = opened[0].parent().unwrap().to_path_buf();
        #[cfg(unix)]
        assert_eq!(crate::store::tests::mode(&folder), 0o700);
        // Each open gets its own folder.
        let second = open(&store, &conn, &[fox[..8].to_string()], "true").unwrap();
        assert_ne!(second[0].parent().unwrap(), folder);

        let err = open(&store, &conn, &[fox[..8].to_string()], "false").unwrap_err();
        assert!(err.to_string().contains("could not open"), "{err}");
        assert!(
            open(
                &store,
                &conn,
                &[fox[..8].to_string()],
                "castle-no-such-opener"
            )
            .is_err()
        );
        for p in [&opened[0], &second[0]] {
            fs::remove_dir_all(p.parent().unwrap()).unwrap();
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn explicit_exports_follow_the_default_permissions() {
        let (dir, store, mut conn) = setup("export-perms");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        let probe = out.join("probe");
        File::create(&probe).unwrap();
        let expected = crate::store::tests::mode(&probe);
        fs::remove_file(&probe).unwrap();
        let exported = export_hashes(&store, &conn, &[fox], &out).unwrap();
        assert_eq!(crate::store::tests::mode(&exported[0]), expected);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn name_splitting() {
        assert_eq!(split_name("photo.tar.gz"), ("photo.tar", ".gz"));
        assert_eq!(split_name("notes"), ("notes", ""));
        assert_eq!(split_name(".bashrc"), (".bashrc", ""));
    }
}
