//! The index is *derived* data: it can always be deleted and rebuilt from the
//! files (and, later, from the blob store + claims log). Change the schema freely.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::extract::{Extracted, Media};

/// Bump on any schema change. An index with a different version is dropped and
/// rebuilt on open, which is safe because the index is derived.
const SCHEMA_VERSION: i64 = 4;

const SCHEMA: &str = r#"

-- One row per unique content.
CREATE TABLE IF NOT EXISTS blobs (
    id          INTEGER PRIMARY KEY,   -- stable key for text_fts rows
    hash        TEXT NOT NULL UNIQUE,  -- BLAKE3, hex
    size        INTEGER NOT NULL,
    mime        TEXT,
    kind        TEXT NOT NULL,         -- image | video | audio | document | text | archive | other
    first_seen  INTEGER NOT NULL       -- unix seconds
);

-- Where content was seen. Same blob in two folders = two rows.
CREATE TABLE IF NOT EXISTS provenance (
    device   TEXT NOT NULL,
    path     TEXT NOT NULL,
    hash     TEXT NOT NULL REFERENCES blobs(hash),
    size     INTEGER NOT NULL,
    mtime    INTEGER,                  -- unix seconds, from the filesystem
    seen_at  INTEGER NOT NULL,         -- last time `castle index` saw it
    PRIMARY KEY (device, path)
);
CREATE INDEX IF NOT EXISTS provenance_hash ON provenance(hash);
CREATE INDEX IF NOT EXISTS blobs_kind ON blobs(kind);

-- Capture metadata for photos (videos: TODO via ffprobe).
CREATE TABLE IF NOT EXISTS media (
    hash      TEXT PRIMARY KEY REFERENCES blobs(hash),
    taken_at  TEXT,                    -- ISO-8601, local time, offset appended if known
    taken_source TEXT,                 -- 'exif' | 'filename'
    lat       REAL,
    lon       REAL,
    make      TEXT,
    model     TEXT
);
CREATE INDEX IF NOT EXISTS media_taken ON media(taken_at);
CREATE INDEX IF NOT EXISTS media_geo   ON media(lat, lon);

-- rowid = blobs.id. Always address rows by rowid: filtering an FTS5 table on any
-- other column is a full scan.
CREATE VIRTUAL TABLE IF NOT EXISTS text_fts USING fts5(body);
"#;

pub fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("castle/index.sqlite")
}

pub fn open(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    conn.execute_batch("PRAGMA journal_mode = WAL;")?;

    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let has_tables: bool = conn.query_row(
        "SELECT count(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'blobs'",
        [],
        |r| r.get(0),
    )?;
    if has_tables && version != SCHEMA_VERSION {
        eprintln!(
            "index schema changed (v{version} -> v{SCHEMA_VERSION}): rebuilding {}; \
             re-run `castle index` to repopulate it",
            path.display()
        );
        conn.execute_batch(
            "DROP TABLE IF EXISTS provenance; DROP TABLE IF EXISTS media;
             DROP TABLE IF EXISTS text_fts; DROP TABLE IF EXISTS blobs;",
        )?;
    }
    conn.execute_batch(SCHEMA)?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(conn)
}

/// Record one file. Returns true if its content was new to the index.
///
/// Extracted data (type, media, text) is replaced even for known content, so
/// `castle index --rehash` picks up improvements to the extractors.
pub fn insert(
    conn: &Connection,
    device: &str,
    path: &str,
    size: u64,
    mtime: Option<i64>,
    x: &Extracted,
    now: i64,
) -> Result<bool> {
    let new = !conn
        .prepare_cached("SELECT 1 FROM blobs WHERE hash = ?1")?
        .exists([&x.hash])?;

    let id: i64 = conn
        .prepare_cached(
            "INSERT INTO blobs (hash, size, mime, kind, first_seen) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (hash) DO UPDATE SET mime = excluded.mime, kind = excluded.kind
             RETURNING id",
        )?
        .query_row(params![x.hash, size as i64, x.mime, x.kind, now], |r| {
            r.get(0)
        })?;

    // Media is per blob, but a filename date comes from one particular path.
    // Keep a date found via another path when this one has none.
    let mut media = x.media.clone().unwrap_or_default();
    if media.taken_at.is_none() {
        media.taken_at = conn
            .prepare_cached(
                "SELECT taken_at FROM media WHERE hash = ?1 AND taken_source = 'filename'",
            )?
            .query_row([&x.hash], |r| r.get(0))
            .optional()?
            .flatten();
        media.taken_source = media.taken_at.is_some().then_some("filename");
    }
    conn.prepare_cached("DELETE FROM media WHERE hash = ?1")?
        .execute([&x.hash])?;
    if media != Media::default() {
        let m = &media;
        conn.prepare_cached(
            "INSERT INTO media (hash, taken_at, taken_source, lat, lon, make, model)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(params![
            x.hash,
            m.taken_at,
            m.taken_source,
            m.lat,
            m.lon,
            m.make,
            m.model
        ])?;
    }

    conn.prepare_cached("DELETE FROM text_fts WHERE rowid = ?1")?
        .execute([id])?;
    if let Some(body) = &x.text {
        conn.prepare_cached("INSERT INTO text_fts (rowid, body) VALUES (?1, ?2)")?
            .execute(params![id, body])?;
    }

    conn.prepare_cached(
        "INSERT INTO provenance (device, path, hash, size, mtime, seen_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (device, path) DO UPDATE SET
            hash = excluded.hash, size = excluded.size,
            mtime = excluded.mtime, seen_at = excluded.seen_at",
    )?
    .execute(params![device, path, x.hash, size as i64, mtime, now])?;

    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extracted(mime: &str, taken_at: Option<&str>, text: Option<&str>) -> Extracted {
        Extracted {
            hash: "ab".repeat(32),
            mime: Some(mime.into()),
            kind: crate::extract::kind_of(Some(mime)),
            media: taken_at.map(|t| Media {
                taken_at: Some(t.into()),
                taken_source: Some("filename"),
                ..Media::default()
            }),
            text: text.map(Into::into),
        }
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn reinsert_replaces_extracted_data() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();

        let first = extracted("application/octet-stream", None, None);
        assert!(insert(&conn, "d", "/a", 3, None, &first, 1).unwrap());

        let better = extracted("text/plain", Some("2005-06-14"), Some("grüße"));
        assert!(!insert(&conn, "d", "/a", 3, None, &better, 2).unwrap());
        assert!(!insert(&conn, "d", "/b", 3, None, &better, 2).unwrap());

        assert_eq!(
            count(
                &conn,
                "SELECT count(*) FROM blobs WHERE mime = 'text/plain'"
            ),
            1
        );
        assert_eq!(
            count(
                &conn,
                "SELECT count(*) FROM media WHERE taken_source = 'filename'"
            ),
            1
        );
        assert_eq!(count(&conn, "SELECT count(*) FROM text_fts"), 1);
        assert_eq!(count(&conn, "SELECT count(*) FROM provenance"), 2);
        assert_eq!(count(&conn, "SELECT min(first_seen) FROM blobs"), 1);
    }

    #[test]
    fn filename_date_survives_a_path_without_one() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        let dated = extracted("image/jpeg", Some("2005-06-14T12:30:45"), None);
        let undated = extracted("image/jpeg", None, None);
        insert(&conn, "d", "/2005-06-14 12.30.45.jpg", 3, None, &dated, 1).unwrap();
        insert(&conn, "d", "/copy.jpg", 3, None, &undated, 1).unwrap();
        let taken: String = conn
            .query_row("SELECT taken_at FROM media", [], |r| r.get(0))
            .unwrap();
        assert_eq!(taken, "2005-06-14T12:30:45");
    }

    #[test]
    fn outdated_schema_is_rebuilt() {
        let dir = std::env::temp_dir().join(format!("castle-db-test-{}", std::process::id()));
        let path = dir.join("index.sqlite");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        {
            let old = Connection::open(&path).unwrap();
            old.execute_batch(
                "CREATE TABLE blobs (hash TEXT PRIMARY KEY);
                 CREATE TABLE media (hash TEXT PRIMARY KEY, taken_at TEXT);
                 INSERT INTO blobs VALUES ('x');",
            )
            .unwrap();
        }
        let conn = open(&path).unwrap();
        assert_eq!(count(&conn, "SELECT count(*) FROM blobs"), 0);
        assert_eq!(count(&conn, "PRAGMA user_version"), SCHEMA_VERSION);
        assert!(conn.prepare("SELECT taken_source FROM media").is_ok());
        drop(conn);
        // Reopening a current index keeps its data.
        let conn = open(&path).unwrap();
        conn.execute(
            "INSERT INTO blobs (hash, size, kind, first_seen) VALUES ('y', 1, 'other', 1)",
            [],
        )
        .unwrap();
        drop(conn);
        assert_eq!(
            count(&open(&path).unwrap(), "SELECT count(*) FROM blobs"),
            1
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
