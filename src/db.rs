//! The index is *derived* data: `castle reindex` rebuilds it from the store's blobs
//! and log at any time. Change the schema freely.
//!
//! Opening an index never changes its contents: `state` says whether it is
//! current, and rebuilding (`maintenance::reindex`) writes a complete new index
//! next to the old one and swaps it in only when done.
//!
//! The index uses SQLite's rollback journal, not WAL: the store lock already
//! keeps writers apart from readers, and a single self-contained file can be
//! opened read-only and swapped atomically.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::extract::{self, Analysis, Media};
use crate::store;

/// Bump on any change to the tables; an index with another version cannot be
/// read and is rebuilt.
const SCHEMA_VERSION: i64 = 7;

/// Bump when analysis finds more in the same tables (say, a new kind of
/// metadata). An index with another version is still readable, just missing
/// that: commands that can write to the store rebuild it, and a read-only
/// copy is read as it is. Kept in `meta`; indexes without it count as 0.
///
/// 1: video metadata (ffprobe), 3GP recognised as video.
pub const ANALYSIS_VERSION: i64 = 1;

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
    device    TEXT NOT NULL,
    path      TEXT NOT NULL,
    hash      TEXT NOT NULL,
    size      INTEGER NOT NULL,
    mtime     INTEGER,                 -- unix seconds, of the source file
    mtime_ns  INTEGER,                 -- nanoseconds, where known
    first_at  INTEGER NOT NULL,        -- first and latest ingest of this (path, content)
    last_at   INTEGER NOT NULL,
    last_seq  INTEGER NOT NULL,        -- log sequence number of the latest ingest
    PRIMARY KEY (device, path, hash)
);
CREATE INDEX IF NOT EXISTS provenance_hash ON provenance(hash);

-- Deliberately deleted content; not ingested again unless allowed.
CREATE TABLE IF NOT EXISTS removed (
    hash        TEXT PRIMARY KEY,
    removed_at  INTEGER NOT NULL
);

-- Capture metadata of photos (EXIF) and videos (container tags, via ffprobe).
CREATE TABLE IF NOT EXISTS media (
    hash          TEXT PRIMARY KEY,
    taken_at      TEXT,                -- ISO-8601, local time, offset appended if known (Z: UTC)
    taken_source  TEXT,                -- 'exif' | 'metadata' (videos) | 'filename'
    lat           REAL,
    lon           REAL,
    make          TEXT,
    model         TEXT
);
CREATE INDEX IF NOT EXISTS media_taken ON media(taken_at);
CREATE INDEX IF NOT EXISTS media_geo   ON media(lat, lon);

-- About the index itself: `analysis` = ANALYSIS_VERSION.
CREATE TABLE IF NOT EXISTS meta (
    key    TEXT PRIMARY KEY,
    value  INTEGER NOT NULL
);

-- rowid = blobs.id. Always address rows by rowid: filtering an FTS5 table on any
-- other column is a full scan.
CREATE VIRTUAL TABLE IF NOT EXISTS text_fts USING fts5(body);
"#;

#[derive(Debug, PartialEq)]
pub enum State {
    /// Up to date.
    Current,
    /// No index file or no tables yet.
    Missing,
    /// Written by another version of castle, with other tables.
    Outdated,
    /// Readable, but analysed by another version of castle: lacks (or has
    /// more of) what `ANALYSIS_VERSION` covers.
    Stale,
    /// A write was interrupted (a crash during a transaction): its rollback
    /// journal is still there, and a read-only connection cannot roll it back.
    /// `recover` does, under the exclusive lock.
    Interrupted,
}

/// The rollback journal SQLite keeps next to `path` during a write.
fn journal_path(path: &Path) -> std::path::PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push("-journal");
    s.into()
}

/// SQLite's rule for a journal that must be rolled back (no writer is active
/// under the store lock): it exists and its first byte is not zero. A journal
/// cut short before its first sync starts with a zeroed header and is ignored.
fn has_hot_journal(path: &Path) -> bool {
    use std::io::Read;
    let mut first = [0u8; 1];
    std::fs::File::open(journal_path(path))
        .and_then(|mut f| f.read_exact(&mut first))
        .is_ok_and(|()| first[0] != 0)
}

/// Inspect the index without changing it.
pub fn state(path: &Path) -> Result<State> {
    if !path.exists() {
        return Ok(State::Missing);
    }
    if has_hot_journal(path) {
        return Ok(State::Interrupted);
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let has_tables: bool = conn.query_row(
        "SELECT count(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'blobs'",
        [],
        |r| r.get(0),
    )?;
    if !has_tables {
        return Ok(State::Missing);
    }
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version != SCHEMA_VERSION {
        return Ok(State::Outdated);
    }
    Ok(if analysis_version(&conn)? == ANALYSIS_VERSION {
        State::Current
    } else {
        State::Stale
    })
}

/// The analysis version an index was built with; 0 before it was recorded.
fn analysis_version(conn: &Connection) -> Result<i64> {
    let has_meta: bool = conn.query_row(
        "SELECT count(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'meta'",
        [],
        |r| r.get(0),
    )?;
    if !has_meta {
        return Ok(0);
    }
    Ok(conn
        .query_row("SELECT value FROM meta WHERE key = 'analysis'", [], |r| {
            r.get(0)
        })
        .optional()?
        .unwrap_or(0))
}

/// Open a current index for changes, or create one for a store without
/// history. Call only under the store's exclusive lock.
pub fn open(path: &Path) -> Result<Connection> {
    match state(path)? {
        State::Current => {}
        State::Missing => {
            // A file without tables holds nothing (say, a crash while it was
            // being created); `create` refuses to reuse an existing file.
            if path.exists() {
                std::fs::remove_file(path)
                    .with_context(|| format!("removing empty {}", path.display()))?;
                let _ = std::fs::remove_file(journal_path(path));
            }
            return create(path);
        }
        State::Outdated | State::Stale | State::Interrupted => {
            bail!("{} needs `castle reindex`", path.display())
        }
    }
    let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    conn.execute_batch("PRAGMA journal_mode = DELETE;")?;
    prepare(&conn)?;
    Ok(conn)
}

/// Roll back a write that was interrupted, if any, by opening the index for
/// writing once. Call only under the store's exclusive lock.
pub fn recover(path: &Path) -> Result<()> {
    if state(path)? == State::Interrupted {
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i64>(0)
        })
        .with_context(|| format!("rolling back an interrupted write to {}", path.display()))?;
    }
    Ok(())
}

/// Open a current or stale index read-only: writes nothing, not even journal
/// files.
pub fn open_read_only(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("opening {}", path.display()))?;
    prepare(&conn)?;
    Ok(conn)
}

/// A new, empty index at `path`, private to its owner. Fails if `path` exists:
/// an existing index is never truncated.
pub fn create(path: &Path) -> Result<Connection> {
    if path != Path::new(":memory:") {
        store::private_options()
            .write(true)
            .create_new(true)
            .open(path)
            .with_context(|| format!("creating {}", path.display()))?;
    }
    let conn = Connection::open(path).with_context(|| format!("creating {}", path.display()))?;
    conn.execute_batch("PRAGMA journal_mode = DELETE;")?;
    conn.execute_batch(SCHEMA)?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    conn.execute(
        "INSERT INTO meta (key, value) VALUES ('analysis', ?1)",
        [ANALYSIS_VERSION],
    )?;
    prepare(&conn)?;
    Ok(conn)
}

pub fn memory() -> Result<Connection> {
    create(Path::new(":memory:"))
}

/// Per-connection setup: lock timeout and SQL functions used by queries.
fn prepare(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(30))?;
    conn.create_scalar_function(
        "unicode_lower",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(ctx.get::<Option<String>>(0)?.map(|s| s.to_lowercase())),
    )?;
    conn.create_scalar_function(
        "name_key",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(ctx.get::<Option<String>>(0)?.map(|s| name_key(&s))),
    )?;
    Ok(())
}

/// What a source path sorts by as a name: the part after its last `/` (as the
/// web UI names files), lowercase and without accents, so `Ärger` is with `a`.
fn name_key(path: &str) -> String {
    use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
    let name = path.rsplit('/').next().unwrap_or_default();
    name.nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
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

/// One ingest of a source path, as logged.
pub struct Source<'a> {
    pub device: &'a str,
    pub path: &'a str,
    pub hash: &'a str,
    pub size: u64,
    pub mtime: Option<i64>,
    pub mtime_ns: Option<i64>,
    pub at: i64,
    pub seq: u64,
}

pub fn add_provenance(conn: &Connection, s: &Source) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO provenance
             (device, path, hash, size, mtime, mtime_ns, first_at, last_at, last_seq)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8)
         ON CONFLICT (device, path, hash) DO UPDATE SET
             size = excluded.size, mtime = excluded.mtime, mtime_ns = excluded.mtime_ns,
             last_at = excluded.last_at, last_seq = excluded.last_seq",
    )?
    .execute(params![
        s.device,
        s.path,
        s.hash,
        s.size as i64,
        s.mtime,
        s.mtime_ns,
        s.at,
        s.seq as i64
    ])?;
    fill_date_from_name(conn, s.hash, s.path)?;
    Ok(())
}

/// Give a photo or video without a capture time the date found in a source
/// filename.
pub fn fill_date_from_name(conn: &Connection, hash: &str, path: &str) -> Result<()> {
    let kind: Option<String> = conn
        .prepare_cached("SELECT kind FROM blobs WHERE hash = ?1")?
        .query_row([hash], |r| r.get(0))
        .optional()?;
    if !matches!(kind.as_deref(), Some("image" | "video")) {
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

/// The most recent ingest of a source path: (size, mtime in ns, hash).
pub fn last_ingest(
    conn: &Connection,
    device: &str,
    path: &str,
) -> Result<Option<(i64, Option<i64>, String)>> {
    Ok(conn
        .prepare_cached(
            "SELECT size, mtime_ns, hash FROM provenance WHERE device = ?1 AND path = ?2
             ORDER BY last_seq DESC, last_at DESC LIMIT 1",
        )?
        .query_row([device, path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?)
}

pub fn removed_set(conn: &Connection) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT hash FROM removed")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Every (device, path, hash) source in the index.
pub fn source_set(conn: &Connection) -> Result<HashSet<(String, String, String)>> {
    let mut stmt = conn.prepare("SELECT device, path, hash FROM provenance")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn indexed_set(conn: &Connection) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT hash FROM blobs")?;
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
    let found = matching(conn, prefix)?;
    one_match(prefix, found)
}

/// Up to two indexed hashes starting with `prefix`. A range on the hash column,
/// so the unique index answers it: hashes are hex, and `g` sorts after every
/// hex digit.
pub fn matching(conn: &Connection, prefix: &str) -> Result<Vec<String>> {
    check_prefix(prefix)?;
    let lo = prefix.to_ascii_lowercase();
    let hi = format!("{lo}g");
    let mut stmt =
        conn.prepare_cached("SELECT hash FROM blobs WHERE hash >= ?1 AND hash < ?2 LIMIT 2")?;
    let found = stmt
        .query_map(params![lo, hi], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(found)
}

pub fn check_prefix(prefix: &str) -> Result<()> {
    if prefix.len() < 4 || prefix.len() > 64 || !prefix.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("{prefix}: give at least 4 hex characters of a hash");
    }
    Ok(())
}

pub fn one_match(prefix: &str, mut found: Vec<String>) -> Result<String> {
    found.sort();
    found.dedup();
    match found.len() {
        0 => bail!("no blob matches {prefix}"),
        1 => Ok(found.remove(0)),
        _ => bail!("{prefix} is ambiguous; give more characters"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "abababababababababababababababababababababababababababababababab";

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

    fn src<'a>(path: &'a str, hash: &'a str, size: u64, at: i64, seq: u64) -> Source<'a> {
        Source {
            device: "d",
            path,
            hash,
            size,
            mtime: None,
            mtime_ns: Some(at * 1_000_000_000),
            at,
            seq,
        }
    }

    #[test]
    fn put_blob_replaces_analysis() {
        let conn = memory().unwrap();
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
        let conn = memory().unwrap();
        put_blob(&conn, H, 3, &analysis("image/jpeg", None), 1).unwrap();
        add_provenance(&conn, &src("/a/copy.jpg", H, 3, 1, 1)).unwrap();
        assert_eq!(count(&conn, "SELECT count(*) FROM media"), 0);
        add_provenance(&conn, &src("/b/2005-06-14 12.30.45.jpg", H, 3, 2, 2)).unwrap();
        add_provenance(&conn, &src("/c/IMG_20990101_000000.jpg", H, 3, 3, 3)).unwrap();
        let taken: String = conn
            .query_row("SELECT taken_at FROM media", [], |r| r.get(0))
            .unwrap();
        assert_eq!(taken, "2005-06-14T12:30:45", "first date wins");
        assert_eq!(count(&conn, "SELECT count(*) FROM provenance"), 3);

        // Same path, new content: both are history; the latest ingest wins.
        let other = "cd".repeat(32);
        add_provenance(&conn, &src("/a/copy.jpg", &other, 4, 5, 4)).unwrap();
        assert_eq!(
            last_ingest(&conn, "d", "/a/copy.jpg").unwrap(),
            Some((4, Some(5_000_000_000), other.clone()))
        );
        // The path returns to its earlier content: that is the latest again.
        add_provenance(&conn, &src("/a/copy.jpg", H, 3, 6, 5)).unwrap();
        assert_eq!(
            last_ingest(&conn, "d", "/a/copy.jpg").unwrap().unwrap().2,
            H
        );
        assert_eq!(
            count(
                &conn,
                "SELECT first_at FROM provenance WHERE path = '/a/copy.jpg' AND hash = 'abababababababababababababababababababababababababababababababab'"
            ),
            1
        );
    }

    #[test]
    fn remove_blob_deletes_everything_and_tombstones() {
        let conn = memory().unwrap();
        put_blob(&conn, H, 3, &analysis("text/plain", Some("secret")), 1).unwrap();
        add_provenance(&conn, &src("/a.txt", H, 3, 1, 1)).unwrap();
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
        let conn = memory().unwrap();
        put_blob(&conn, H, 3, &analysis("text/plain", None), 1).unwrap();
        let similar = format!("abab{}", "0".repeat(60));
        put_blob(&conn, &similar, 3, &analysis("text/plain", None), 1).unwrap();
        assert_eq!(resolve(&conn, "ababab").unwrap(), H);
        assert!(resolve(&conn, "abab").is_err(), "ambiguous");
        assert!(resolve(&conn, "ffff").is_err(), "no match");
        assert!(resolve(&conn, "ab").is_err(), "too short");
        assert!(resolve(&conn, "ab%_").is_err(), "not hex");
    }

    #[test]
    fn opening_never_empties_an_index() {
        let dir = crate::store::tests::temp_dir("db-state");
        let path = dir.join("index.sqlite");
        assert_eq!(state(&path).unwrap(), State::Missing);
        {
            let old = Connection::open(&path).unwrap();
            old.execute_batch(
                "CREATE TABLE blobs (hash TEXT PRIMARY KEY); INSERT INTO blobs VALUES ('x');
                 PRAGMA user_version = 5;",
            )
            .unwrap();
        }
        assert_eq!(state(&path).unwrap(), State::Outdated);
        assert!(open(&path).is_err());
        // Still the old contents: nothing was dropped.
        let old = Connection::open(&path).unwrap();
        assert_eq!(count(&old, "SELECT count(*) FROM blobs"), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn prefix_lookup_uses_the_index() {
        let conn = memory().unwrap();
        let plan: String = conn
            .query_row(
                "EXPLAIN QUERY PLAN SELECT hash FROM blobs WHERE hash >= 'abcd' AND hash < 'abcdg'",
                [],
                |r| r.get(3),
            )
            .unwrap();
        assert!(plan.contains("USING COVERING INDEX"), "{plan}");
    }

    #[test]
    fn create_never_truncates() {
        let dir = crate::store::tests::temp_dir("db-create");
        let path = dir.join("index.sqlite");
        let conn = create(&path).unwrap();
        put_blob(&conn, H, 3, &analysis("text/plain", None), 1).unwrap();
        drop(conn);
        assert!(create(&path).is_err());
        assert_eq!(
            count(
                &open_read_only(&path).unwrap(),
                "SELECT count(*) FROM blobs"
            ),
            1
        );
    }

    #[test]
    fn interrupted_writes_are_detected_and_rolled_back() {
        let dir = crate::store::tests::temp_dir("db-hot-journal");
        let path = dir.join("index.sqlite");
        let conn = create(&path).unwrap();
        put_blob(&conn, H, 3, &analysis("text/plain", None), 1).unwrap();
        // Snapshot the files mid-transaction, after the cache spilled (which
        // syncs the journal and makes it hot): a crash leaves exactly this.
        conn.execute_batch("PRAGMA cache_size = 1; BEGIN; DELETE FROM blobs;")
            .unwrap();
        for i in 0..2000 {
            conn.execute(
                "INSERT INTO text_fts (rowid, body) VALUES (?1, ?2)",
                params![i + 100, "filler ".repeat(50)],
            )
            .unwrap();
        }
        let crashed = dir.join("crashed.sqlite");
        std::fs::copy(&path, &crashed).unwrap();
        std::fs::copy(journal_path(&path), journal_path(&crashed)).unwrap();
        drop(conn);

        assert_eq!(state(&crashed).unwrap(), State::Interrupted);
        assert!(open(&crashed).is_err());
        recover(&crashed).unwrap();
        assert_eq!(state(&crashed).unwrap(), State::Current);
        assert_eq!(
            count(
                &open_read_only(&crashed).unwrap(),
                "SELECT count(*) FROM blobs"
            ),
            1,
            "the interrupted delete was rolled back"
        );
    }

    #[test]
    fn an_index_file_without_tables_is_replaced() {
        let dir = crate::store::tests::temp_dir("db-empty-file");
        let path = dir.join("index.sqlite");
        std::fs::write(&path, b"").unwrap();
        assert_eq!(state(&path).unwrap(), State::Missing);
        let conn = open(&path).unwrap();
        put_blob(&conn, H, 3, &analysis("text/plain", None), 1).unwrap();
        assert_eq!(state(&path).unwrap(), State::Current);
    }

    #[test]
    fn unicode_lower_is_available() {
        let conn = memory().unwrap();
        let s: String = conn
            .query_row("SELECT unicode_lower('Ümlaut ÅSA')", [], |r| r.get(0))
            .unwrap();
        assert_eq!(s, "ümlaut åsa");
    }

    #[test]
    fn name_key_is_the_folded_file_name() {
        let conn = memory().unwrap();
        let name = |p: &str| -> String {
            conn.query_row("SELECT name_key(?1)", [p], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(name("/a/b/C.jpg"), "c.jpg");
        assert_eq!(name("c.jpg"), "c.jpg");
        assert_eq!(name("/a/"), "");
        assert_eq!(name("/x/Ärger Café.JPG"), "arger cafe.jpg");
    }
}
