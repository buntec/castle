//! The index is *derived* data: `castle reindex` rebuilds it from the store's blobs
//! and log at any time. Change the schema freely.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::extract::{self, Analysis, Media};

/// Bump on any schema change. An index with a different version is emptied on
/// open and must be repopulated with `castle reindex`.
const SCHEMA_VERSION: i64 = 5;

const SCHEMA: &str = r#"
-- One row per stored content.
CREATE TABLE IF NOT EXISTS blobs (
    id          INTEGER PRIMARY KEY,   -- stable key for text_fts rows
    hash        TEXT NOT NULL UNIQUE,  -- BLAKE3, hex
    size        INTEGER NOT NULL,
    mime        TEXT,
    kind        TEXT NOT NULL,         -- image | video | audio | document | text | archive | other
    first_seen  INTEGER NOT NULL       -- unix seconds of the first ingest
);
CREATE INDEX IF NOT EXISTS blobs_kind ON blobs(kind);

-- Where content was ingested from. History: the same path can appear with
-- different content, and the source may no longer exist.
CREATE TABLE IF NOT EXISTS provenance (
    device       TEXT NOT NULL,
    path         TEXT NOT NULL,
    hash         TEXT NOT NULL,
    size         INTEGER NOT NULL,
    mtime        INTEGER,              -- unix seconds, of the source file
    ingested_at  INTEGER NOT NULL,
    PRIMARY KEY (device, path, hash)
);
CREATE INDEX IF NOT EXISTS provenance_hash ON provenance(hash);

-- Deliberately deleted content; not ingested again unless allowed.
CREATE TABLE IF NOT EXISTS removed (
    hash        TEXT PRIMARY KEY,
    removed_at  INTEGER NOT NULL
);

-- Capture metadata for photos (videos: TODO via ffprobe).
CREATE TABLE IF NOT EXISTS media (
    hash          TEXT PRIMARY KEY,
    taken_at      TEXT,                -- ISO-8601, local time, offset appended if known
    taken_source  TEXT,                -- 'exif' | 'filename'
    lat           REAL,
    lon           REAL,
    make          TEXT,
    model         TEXT
);
CREATE INDEX IF NOT EXISTS media_taken ON media(taken_at);
CREATE INDEX IF NOT EXISTS media_geo   ON media(lat, lon);

-- rowid = blobs.id. Always address rows by rowid: filtering an FTS5 table on any
-- other column is a full scan.
CREATE VIRTUAL TABLE IF NOT EXISTS text_fts USING fts5(body);
"#;

const TABLES: [&str; 5] = ["provenance", "removed", "media", "text_fts", "blobs"];

/// Open (or create) the index. The flag is true when an outdated index was
/// emptied and needs `castle reindex`.
pub fn open(path: &Path) -> Result<(Connection, bool)> {
    let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    conn.execute_batch("PRAGMA journal_mode = WAL;")?;

    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let has_tables: bool = conn.query_row(
        "SELECT count(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'blobs'",
        [],
        |r| r.get(0),
    )?;
    let outdated = has_tables && version != SCHEMA_VERSION;
    if outdated {
        drop_all(&conn)?;
    }
    conn.execute_batch(SCHEMA)?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok((conn, outdated))
}

pub fn drop_all(conn: &Connection) -> Result<()> {
    for t in TABLES {
        conn.execute_batch(&format!("DROP TABLE IF EXISTS {t};"))?;
    }
    conn.execute_batch(SCHEMA)?;
    Ok(())
}

pub fn has_blob(conn: &Connection, hash: &str) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM blobs WHERE hash = ?1")?
        .exists([hash])?)
}

/// Insert or replace the analysis of a stored blob.
pub fn put_blob(conn: &Connection, hash: &str, size: u64, a: &Analysis, at: i64) -> Result<()> {
    let id: i64 = conn
        .prepare_cached(
            "INSERT INTO blobs (hash, size, mime, kind, first_seen) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (hash) DO UPDATE SET mime = excluded.mime, kind = excluded.kind
             RETURNING id",
        )?
        .query_row(params![hash, size as i64, a.mime, a.kind, at], |r| r.get(0))?;

    conn.prepare_cached("DELETE FROM media WHERE hash = ?1")?
        .execute([hash])?;
    if let Some(m) = &a.media {
        write_media(conn, hash, m)?;
    }

    conn.prepare_cached("DELETE FROM text_fts WHERE rowid = ?1")?
        .execute([id])?;
    if let Some(body) = &a.text {
        conn.prepare_cached("INSERT INTO text_fts (rowid, body) VALUES (?1, ?2)")?
            .execute(params![id, body])?;
    }
    Ok(())
}

fn write_media(conn: &Connection, hash: &str, m: &Media) -> Result<()> {
    conn.prepare_cached(
        "INSERT OR REPLACE INTO media (hash, taken_at, taken_source, lat, lon, make, model)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?
    .execute(params![
        hash,
        m.taken_at,
        m.taken_source,
        m.lat,
        m.lon,
        m.make,
        m.model
    ])?;
    Ok(())
}

pub fn add_provenance(
    conn: &Connection,
    device: &str,
    path: &str,
    hash: &str,
    size: u64,
    mtime: Option<i64>,
    at: i64,
) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO provenance (device, path, hash, size, mtime, ingested_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (device, path, hash) DO UPDATE SET size = excluded.size, mtime = excluded.mtime",
    )?
    .execute(params![device, path, hash, size as i64, mtime, at])?;
    fill_date_from_name(conn, hash, path)?;
    Ok(())
}

/// Give an image without a capture time the date found in a source filename.
pub fn fill_date_from_name(conn: &Connection, hash: &str, path: &str) -> Result<()> {
    let kind: Option<String> = conn
        .prepare_cached("SELECT kind FROM blobs WHERE hash = ?1")?
        .query_row([hash], |r| r.get(0))
        .optional()?;
    if kind.as_deref() != Some("image") {
        return Ok(());
    }
    let mut media: Media = conn
        .prepare_cached("SELECT taken_at, lat, lon, make, model FROM media WHERE hash = ?1")?
        .query_row([hash], |r| {
            Ok(Media {
                taken_at: r.get(0)?,
                lat: r.get(1)?,
                lon: r.get(2)?,
                make: r.get(3)?,
                model: r.get(4)?,
                taken_source: None,
            })
        })
        .optional()?
        .unwrap_or_default();
    if media.taken_at.is_some() {
        return Ok(());
    }
    let name = Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(date) = extract::date_from_filename(&name) {
        media.taken_at = Some(date);
        media.taken_source = Some("filename");
        write_media(conn, hash, &media)?;
    }
    Ok(())
}

/// The most recent ingest of a source path: (size, mtime).
pub fn last_ingest(
    conn: &Connection,
    device: &str,
    path: &str,
) -> Result<Option<(i64, Option<i64>)>> {
    Ok(conn
        .prepare_cached(
            "SELECT size, mtime FROM provenance WHERE device = ?1 AND path = ?2
             ORDER BY ingested_at DESC LIMIT 1",
        )?
        .query_row([device, path], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?)
}

pub fn removed_set(conn: &Connection) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT hash FROM removed")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn mark_removed(conn: &Connection, hash: &str, at: i64) -> Result<()> {
    conn.prepare_cached("INSERT OR REPLACE INTO removed (hash, removed_at) VALUES (?1, ?2)")?
        .execute(params![hash, at])?;
    Ok(())
}

pub fn unmark_removed(conn: &Connection, hash: &str) -> Result<()> {
    conn.prepare_cached("DELETE FROM removed WHERE hash = ?1")?
        .execute([hash])?;
    Ok(())
}

/// Delete everything the index knows about a blob and mark it removed.
pub fn remove_blob(conn: &Connection, hash: &str, at: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM text_fts WHERE rowid = (SELECT id FROM blobs WHERE hash = ?1)",
        [hash],
    )?;
    for table in ["media", "provenance", "blobs"] {
        conn.execute(&format!("DELETE FROM {table} WHERE hash = ?1"), [hash])?;
    }
    mark_removed(conn, hash, at)
}

/// Resolve a hash prefix (at least 4 hex characters) to one indexed blob.
pub fn resolve(conn: &Connection, prefix: &str) -> Result<String> {
    if prefix.len() < 4 || !prefix.chars().all(|c| c.is_ascii_hexdigit()) {
        anyhow::bail!("{prefix}: give at least 4 hex characters of a hash");
    }
    let mut stmt = conn.prepare("SELECT hash FROM blobs WHERE hash LIKE ?1 || '%' LIMIT 2")?;
    let found: Vec<String> = stmt
        .query_map([prefix.to_lowercase()], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    match found.len() {
        0 => anyhow::bail!("no blob matches {prefix}"),
        1 => Ok(found.into_iter().next().unwrap()),
        _ => anyhow::bail!("{prefix} is ambiguous; give more characters"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "abababababababababababababababababababababababababababababababab";

    fn memory() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn
    }

    fn analysis(mime: &str, text: Option<&str>) -> Analysis {
        Analysis {
            mime: Some(mime.into()),
            kind: extract::kind_of(Some(mime)),
            media: None,
            text: text.map(Into::into),
        }
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn put_blob_replaces_analysis() {
        let conn = memory();
        put_blob(&conn, H, 3, &analysis("application/octet-stream", None), 1).unwrap();
        put_blob(&conn, H, 3, &analysis("text/plain", Some("grüße")), 2).unwrap();
        put_blob(&conn, H, 3, &analysis("text/plain", Some("grüße")), 3).unwrap();
        assert_eq!(
            count(&conn, "SELECT count(*) FROM blobs WHERE kind = 'text'"),
            1
        );
        assert_eq!(count(&conn, "SELECT count(*) FROM text_fts"), 1);
        assert_eq!(count(&conn, "SELECT first_seen FROM blobs"), 1);
    }

    #[test]
    fn provenance_keeps_history_and_dates_from_any_name() {
        let conn = memory();
        put_blob(&conn, H, 3, &analysis("image/jpeg", None), 1).unwrap();
        add_provenance(&conn, "d", "/a/copy.jpg", H, 3, None, 1).unwrap();
        assert_eq!(count(&conn, "SELECT count(*) FROM media"), 0);
        add_provenance(&conn, "d", "/b/2005-06-14 12.30.45.jpg", H, 3, None, 2).unwrap();
        add_provenance(&conn, "d", "/c/IMG_20990101_000000.jpg", H, 3, None, 3).unwrap();
        let taken: String = conn
            .query_row("SELECT taken_at FROM media", [], |r| r.get(0))
            .unwrap();
        assert_eq!(taken, "2005-06-14T12:30:45", "first date wins");
        assert_eq!(count(&conn, "SELECT count(*) FROM provenance"), 3);

        // Same path, new content: both are history.
        let other = "cd".repeat(32);
        add_provenance(&conn, "d", "/a/copy.jpg", &other, 4, Some(9), 5).unwrap();
        assert_eq!(
            last_ingest(&conn, "d", "/a/copy.jpg").unwrap(),
            Some((4, Some(9)))
        );
        assert_eq!(
            count(
                &conn,
                "SELECT count(*) FROM provenance WHERE path = '/a/copy.jpg'"
            ),
            2
        );
    }

    #[test]
    fn remove_blob_deletes_everything_and_tombstones() {
        let conn = memory();
        put_blob(&conn, H, 3, &analysis("text/plain", Some("secret")), 1).unwrap();
        add_provenance(&conn, "d", "/a.txt", H, 3, None, 1).unwrap();
        remove_blob(&conn, H, 2).unwrap();
        for t in ["blobs", "provenance", "media", "text_fts"] {
            assert_eq!(count(&conn, &format!("SELECT count(*) FROM {t}")), 0, "{t}");
        }
        assert!(removed_set(&conn).unwrap().contains(H));
        unmark_removed(&conn, H).unwrap();
        assert!(removed_set(&conn).unwrap().is_empty());
    }

    #[test]
    fn resolve_prefixes() {
        let conn = memory();
        put_blob(&conn, H, 3, &analysis("text/plain", None), 1).unwrap();
        put_blob(
            &conn,
            &format!("abab{}", "0".repeat(60)),
            3,
            &analysis("text/plain", None),
            1,
        )
        .unwrap();
        assert_eq!(resolve(&conn, "ababab").unwrap(), H);
        assert!(resolve(&conn, "abab").is_err(), "ambiguous");
        assert!(resolve(&conn, "ffff").is_err(), "no match");
        assert!(resolve(&conn, "ab").is_err(), "too short");
    }

    #[test]
    fn outdated_schema_is_emptied() {
        let dir = crate::store::tests::temp_dir("db-schema");
        let path = dir.join("index.sqlite");
        {
            let old = Connection::open(&path).unwrap();
            old.execute_batch(
                "CREATE TABLE blobs (hash TEXT PRIMARY KEY); INSERT INTO blobs VALUES ('x');",
            )
            .unwrap();
        }
        let (conn, outdated) = open(&path).unwrap();
        assert!(outdated);
        assert_eq!(count(&conn, "SELECT count(*) FROM blobs"), 0);
        drop(conn);
        let (_, outdated) = open(&path).unwrap();
        assert!(!outdated);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
