//! `castle export` and `castle open`: get stored files out under a readable name.
//!
//! Blobs are named by hash and have no extension, so apps cannot open them
//! directly. Exporting copies a blob (a copy-on-write clone where supported)
//! under the name it was last ingested with, restores that source's
//! modification time and never overwrites an existing file.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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

/// Export each blob into a temporary folder of its own and open it with the
/// default application (`open` on macOS, `xdg-open` elsewhere, or `opener`).
pub fn open(store: &Store, conn: &Connection, prefixes: &[String], opener: &str) -> Result<()> {
    let base = std::env::temp_dir().join("castle-open");
    for p in prefixes {
        let hash = db::resolve(conn, p)?;
        let path = export_one(store, conn, &hash, &base.join(&hash[..16]))?;
        launch(opener, &path)?;
        println!("{}", path.display());
    }
    Ok(())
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

fn launch(opener: &str, path: &Path) -> Result<()> {
    Command::new(opener)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("running {opener}"))?;
    Ok(())
}

fn export_one(store: &Store, conn: &Connection, hash: &str, dir: &Path) -> Result<PathBuf> {
    let blob = store.blob_path(hash);
    if !blob.is_file() {
        bail!(
            "blob {} is missing from the store (run `castle verify`)",
            &hash[..12]
        );
    }
    fs::create_dir_all(dir)?;
    let (name, mtime) = export_name(store, conn, hash)?;

    let (stem, ext) = split_name(&name);
    for n in 0.. {
        let candidate = dir.join(match n {
            0 => name.clone(),
            n => format!("{stem} ({n}){ext}"),
        });
        if candidate.exists() {
            // Exported before: reuse it rather than piling up copies.
            if store::hash_file(&candidate).ok().as_deref() == Some(hash) {
                return Ok(candidate);
            }
            continue;
        }
        fs::copy(&blob, &candidate)
            .with_context(|| format!("copying to {}", candidate.display()))?;
        make_ordinary(&candidate, mtime)?;
        return Ok(candidate);
    }
    unreachable!()
}

/// The file name the blob was most recently ingested with, with an extension
/// added from the detected type if it has none, and that source's mtime.
fn export_name(store: &Store, conn: &Connection, hash: &str) -> Result<(String, Option<i64>)> {
    let latest: Option<(String, Option<i64>)> = conn
        .query_row(
            "SELECT path, mtime FROM provenance WHERE hash = ?1
             ORDER BY ingested_at DESC, path LIMIT 1",
            [hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (path, mtime) = latest.unwrap_or_default();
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
    Ok((name, mtime))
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

/// An exported file is the user's own copy: writable, with the source's mtime.
fn make_ordinary(path: &Path, mtime: Option<i64>) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o644))?;
    }
    if let Some(secs) = mtime.and_then(|s| u64::try_from(s).ok()) {
        let t = UNIX_EPOCH + Duration::from_secs(secs);
        File::options().write(true).open(path)?.set_modified(t)?;
    }
    Ok(())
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

    #[test]
    fn exports_under_original_name_without_overwriting() {
        let (dir, store, mut conn) = setup("export");
        let src = dir.join("src/a/note.txt");
        let mtime = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        File::options()
            .write(true)
            .open(&src)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let out = dir.join("out");

        // note.txt and copy.txt have the same content; the latest name wins,
        // ties broken by path: src/a/note.txt < src/b/copy.txt.
        let first = export_hashes(&store, &conn, std::slice::from_ref(&fox), &out).unwrap();
        assert_eq!(first, vec![out.join("note.txt")]);
        assert_eq!(
            fs::read_to_string(&first[0]).unwrap(),
            "the quick brown fox"
        );
        let md = fs::metadata(&first[0]).unwrap();
        assert!(!md.permissions().readonly());
        assert_eq!(md.modified().unwrap(), mtime);

        // Exporting again reuses the identical file.
        let again = export_hashes(&store, &conn, std::slice::from_ref(&fox), &out).unwrap();
        assert_eq!(again, first);

        // A different file with the same name is never overwritten.
        fs::write(out.join("note.txt"), "mine").unwrap();
        let third = export_hashes(&store, &conn, std::slice::from_ref(&fox), &out).unwrap();
        assert_eq!(third, vec![out.join("note (1).txt")]);
        assert_eq!(fs::read_to_string(out.join("note.txt")).unwrap(), "mine");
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
    fn latest_ingest_name_wins() {
        let (dir, store, mut conn) = setup("export-latest");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        // Same content ingested later under a new name.
        fs::create_dir_all(dir.join("later")).unwrap();
        fs::write(dir.join("later/fox.md"), "the quick brown fox").unwrap();
        conn.execute("UPDATE provenance SET ingested_at = ingested_at - 10", [])
            .unwrap();
        ingest(&store, &mut conn, &[dir.join("later")], &opts()).unwrap();
        let out = export_hashes(&store, &conn, &[fox], &dir.join("out")).unwrap();
        assert_eq!(out, vec![dir.join("out/fox.md")]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn open_exports_then_launches() {
        let (dir, store, mut conn) = setup("open");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        // `true` stands in for the desktop opener.
        open(&store, &conn, &[fox[..8].to_string()], "true").unwrap();
        let opened = std::env::temp_dir()
            .join("castle-open")
            .join(&fox[..16])
            .join("note.txt");
        assert!(opened.is_file());
        assert!(
            open(
                &store,
                &conn,
                &[fox[..8].to_string()],
                "castle-no-such-opener"
            )
            .is_err()
        );
        fs::remove_dir_all(opened.parent().unwrap()).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn name_splitting() {
        assert_eq!(split_name("photo.tar.gz"), ("photo.tar", ".gz"));
        assert_eq!(split_name("notes"), ("notes", ""));
        assert_eq!(split_name(".bashrc"), (".bashrc", ""));
    }
}
