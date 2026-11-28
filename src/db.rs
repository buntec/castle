//! The index is *derived* data: it can always be deleted and rebuilt from the
//! files (and, later, from the blob store + claims log). Change the schema freely.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::{Connection, params};

use crate::extract::Extracted;

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;

-- One row per unique content.
CREATE TABLE IF NOT EXISTS blobs (
    hash        TEXT PRIMARY KEY,      -- BLAKE3, hex
    size        INTEGER NOT NULL,
    mime        TEXT,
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

-- Capture metadata for photos (videos: TODO via ffprobe).
CREATE TABLE IF NOT EXISTS media (
    hash      TEXT PRIMARY KEY REFERENCES blobs(hash),
    taken_at  TEXT,                    -- ISO-8601, local time, offset appended if known
    lat       REAL,
    lon       REAL,
    make      TEXT,
    model     TEXT
);
CREATE INDEX IF NOT EXISTS media_taken ON media(taken_at);
CREATE INDEX IF NOT EXISTS media_geo   ON media(lat, lon);

CREATE VIRTUAL TABLE IF NOT EXISTS text_fts USING fts5(hash UNINDEXED, body);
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
    conn.execute_batch(SCHEMA)?;
    Ok(conn)
}

/// Record one file. Returns true if its content was new to the index.
pub fn insert(
    conn: &Connection,
    device: &str,
    path: &str,
    size: u64,
    mtime: Option<i64>,
    x: &Extracted,
    now: i64,
) -> Result<bool> {
    let new = conn
        .prepare_cached(
            "INSERT OR IGNORE INTO blobs (hash, size, mime, first_seen) VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![x.hash, size as i64, x.mime, now])?
        == 1;

    if new {
        if let Some(m) = &x.media {
            conn.prepare_cached(
                "INSERT INTO media (hash, taken_at, lat, lon, make, model)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?
            .execute(params![x.hash, m.taken_at, m.lat, m.lon, m.make, m.model])?;
        }
        if let Some(body) = &x.text {
            conn.prepare_cached("INSERT INTO text_fts (hash, body) VALUES (?1, ?2)")?
                .execute(params![x.hash, body])?;
        }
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
