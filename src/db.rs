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

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rusqlite::functions::FunctionFlags;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use serde::Serialize;

use crate::annotate::{self, Annotations};
use crate::audio::AudioMeta;
use crate::books::DocMeta;
use crate::extract::{self, Analysis, Media};
use crate::log::{Correction, Location, Record};
use crate::store;

/// Bump on any change to the index: its tables, or what analysis puts in
/// them. An index with another version is rebuilt (by any castle, older ones
/// included, so none of them adds to an index it did not build).
///
/// 11: written with `secure_delete`. An older index may keep deleted rows of
/// removed content in its free space, so it is rebuilt into a fresh file
/// (and the rebuild has the log forget removed content's history).
/// 12: CR3, RAF, ORF and RW2 files are typed as photos.
/// 13: NEF, ARW, DNG, PEF and SRW typed as RAW, and EXIF read from RAW files.
/// 14: `provenance.raw`, the exact bytes of source paths that are not UTF-8.
/// 15: `phash`, perceptual hashes of photos.
/// 16: dates of documents, from PDF metadata and filenames.
/// 17: `docmeta` (EPUB metadata), EPUB text, `text_fts.title` and `.author`.
/// 18: MOBI, AZW and AZW3 typed as documents, with text and `docmeta`.
/// 19: FictionBook (FB2, `.fb2.zip`) typed as documents, with text and
/// metadata.
/// 20: comics (CBZ, CBR) typed as such, with their ComicInfo.xml metadata.
/// 21: Office documents' text and metadata (`docmeta.created`, `.modified`),
///     and their types told from their entries (templates, macro-enabled).
/// 22: audio tags, duration and dates. Bump for lofty upgrades that
/// change extraction results.
/// 23: audio titles, artists and albums in `text_fts`.
const SCHEMA_VERSION: i64 = 23;

/// Older versions with the same tables, or a subset of them, which this castle
/// can still read: a read-only copy of the store is used as it is
/// (`State::Stale`), with empty stand-ins for the tables it lacks.
///
/// 7: before video metadata (ffprobe) and 3GP.
/// 8: before tags and corrections (and before `log_state`, which only a
///    current index is checked against).
/// 10: the same tables, written without `secure_delete`.
/// 11: the same tables, before CR3, RAF, ORF and RW2 were typed as photos.
/// 12: the same tables, before NEF, ARW, DNG, PEF and SRW were typed as RAW
///     and EXIF was read from RAW files.
/// 13: the same tables, before `provenance.raw` (all of these lack it; a
///     view stands in).
/// 14: the same tables, before `phash` (all of these lack it; an empty one
///     stands in).
/// 15: the same tables, before documents had dates.
/// 16: the same tables, before `docmeta` and the title and author of
///     `text_fts` (an empty `docmeta` stands in; a search for words in a
///     title or author finds none).
/// 17: the same tables, before MOBI, AZW and AZW3 were typed as documents.
/// 18: the same tables, before FictionBooks were typed as documents.
/// 19: the same tables, before comics were told from other archives.
/// 20: the same tables, before `docmeta.created` and `.modified` (a view
///     stands in; 17 to 19 lack them too).
/// 21: before audio metadata (an empty table stands in).
/// 22: audio metadata, before audio full-text search and `text_fts.album`.
const READABLE_OLDER: &[i64] = &[7, 8, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22];

/// Tables added since the oldest readable version (both in version 9), which
/// a stale index without them gets as empty temporary tables (`open_read_only`).
const ADDED_TABLES: &str = r#"
CREATE TEMP TABLE IF NOT EXISTS tags (hash TEXT, tag TEXT, tag_key TEXT);
CREATE TEMP TABLE IF NOT EXISTS corrections (hash TEXT, taken_at TEXT, lat REAL, lon REAL);
"#;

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
    path      TEXT NOT NULL,           -- as text: invalid UTF-8 bytes as \xNN
    raw       BLOB NOT NULL,           -- the path's exact bytes
    hash      TEXT NOT NULL,
    size      INTEGER NOT NULL,
    mtime     INTEGER,                 -- unix seconds, of the source file
    mtime_ns  INTEGER,                 -- nanoseconds, where known
    first_at  INTEGER NOT NULL,        -- first and latest ingest of this (path, content)
    last_at   INTEGER NOT NULL,
    last_seq  INTEGER NOT NULL,        -- log sequence number of the latest ingest
    PRIMARY KEY (device, raw, hash)
);
CREATE INDEX IF NOT EXISTS provenance_hash ON provenance(hash);

-- Deliberately deleted content; not ingested again unless allowed.
CREATE TABLE IF NOT EXISTS removed (
    hash        TEXT PRIMARY KEY,
    removed_at  INTEGER NOT NULL
);

-- Capture metadata of photos (EXIF), videos (container tags, via ffprobe) and
-- documents (PDF CreationDate via pdfinfo, a book's (EPUB, FB2) publication date,
-- an Office document's creation date, or filename dates): what the files say.
-- Corrections, where there are any, take precedence.
CREATE TABLE IF NOT EXISTS media (
    hash          TEXT PRIMARY KEY,
    taken_at      TEXT,                -- ISO-8601, local time, offset appended if known (Z: UTC)
    taken_source  TEXT,                -- 'exif' | 'metadata' (videos, PDFs, books, Office) | 'filename'
    lat           REAL,
    lon           REAL,
    make          TEXT,
    model         TEXT
);
CREATE INDEX IF NOT EXISTS media_taken ON media(taken_at);
CREATE INDEX IF NOT EXISTS media_geo   ON media(lat, lon);

-- Perceptual hashes of photos (`phash`), for finding similar ones.
CREATE TABLE IF NOT EXISTS phash (
    hash   TEXT PRIMARY KEY,
    phash  INTEGER NOT NULL            -- 64 bits, as a signed integer
);

-- What documents and books say about themselves (EPUB, FB2 and Office
-- metadata, a comic's ComicInfo.xml), for any format that has some. Lists are
-- JSON arrays of strings.
CREATE TABLE IF NOT EXISTS docmeta (
    hash         TEXT PRIMARY KEY,
    title        TEXT,
    authors      TEXT NOT NULL,        -- JSON array
    language     TEXT,
    publisher    TEXT,
    published    TEXT,                 -- 2019, 2019-06 or 2019-06-14: as precise as it says
    isbn         TEXT,                 -- digits (and X), check digit verified
    identifier   TEXT,                 -- its own identifier, when not an ISBN
    subjects     TEXT NOT NULL,        -- JSON array
    description  TEXT,
    created      TEXT,                 -- same form as media.taken_at
    modified     TEXT                  -- same form as media.taken_at
);

-- Embedded audio metadata. Lists are JSON arrays of strings.
CREATE TABLE IF NOT EXISTS audiometa (
    hash TEXT PRIMARY KEY,
    title TEXT,
    artists TEXT NOT NULL,
    album TEXT,
    album_artist TEXT,
    track INTEGER,
    track_total INTEGER,
    disc INTEGER,
    disc_total INTEGER,
    released TEXT,
    genres TEXT NOT NULL,
    composers TEXT NOT NULL,
    comment TEXT,
    duration_ms INTEGER
);

-- Tags, from the log. One row per blob and tag key (the tag in lowercase).
CREATE TABLE IF NOT EXISTS tags (
    hash     TEXT NOT NULL,
    tag      TEXT NOT NULL,            -- as written
    tag_key  TEXT NOT NULL,            -- annotate::tag_key
    PRIMARY KEY (hash, tag_key)
);
CREATE INDEX IF NOT EXISTS tags_key ON tags(tag_key);

-- Capture time and location set by hand, from the log. NULL: not corrected.
CREATE TABLE IF NOT EXISTS corrections (
    hash      TEXT PRIMARY KEY,
    taken_at  TEXT,                    -- same form as media.taken_at
    lat       REAL,                    -- lat and lon: both or neither
    lon       REAL
);
CREATE INDEX IF NOT EXISTS corrections_taken ON corrections(taken_at);
CREATE INDEX IF NOT EXISTS corrections_geo   ON corrections(lat, lon);

-- The highest log sequence number this index has applied, written in the
-- same transaction as the changes, after the log records are synced. A log
-- that goes further (a write whose index update failed or was interrupted)
-- means the index is behind and is rebuilt before use.
CREATE TABLE IF NOT EXISTS log_state (
    id           INTEGER PRIMARY KEY CHECK (id = 1),
    applied_seq  INTEGER NOT NULL
);
INSERT OR IGNORE INTO log_state (id, applied_seq) VALUES (1, 0);

-- rowid = blobs.id. Always address rows by rowid: filtering an FTS5 table on any
-- other column is a full scan. `body` is the extracted text (NULL: none);
-- titles and authors include audio titles and artists. Only audio has albums.
CREATE VIRTUAL TABLE IF NOT EXISTS text_fts USING fts5(body, title, author, album);
-- Deleting a row removes its words from the full-text index at once, rather
-- than marking them deleted until segments are merged.
INSERT INTO text_fts (text_fts, rank) VALUES ('secure-delete', 1);
"#;

#[derive(Debug, PartialEq)]
pub enum State {
    /// Up to date.
    Current,
    /// No index file or no tables yet.
    Missing,
    /// Written by another version of castle, with other tables.
    Outdated,
    /// Written by an older castle with the same tables: readable, but
    /// lacking what newer analysis finds.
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
    Ok(if version == SCHEMA_VERSION {
        State::Current
    } else if READABLE_OLDER.contains(&version) {
        State::Stale
    } else {
        State::Outdated
    })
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
    writable(&conn)?;
    prepare(&conn)?;
    Ok(conn)
}

/// Settings of a connection that changes the index.
fn writable(conn: &Connection) -> Result<()> {
    // Deleted rows are overwritten, not left in free pages: `remove` must not
    // leave the paths or text of removed content in the index file.
    conn.execute_batch("PRAGMA journal_mode = DELETE; PRAGMA secure_delete = ON;")?;
    // Large transactions (an ingest's) touch pages all over the index: keep
    // them in memory rather than spilling them mid-transaction (64 MiB).
    conn.pragma_update(None, "cache_size", -65536)?;
    Ok(())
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
    // A stale index may lack newer tables; empty ones in memory stand in.
    // Only where missing: a temporary table hides a real one of its name.
    let has_tags: bool = conn.query_row(
        "SELECT count(*) > 0 FROM main.sqlite_master WHERE type = 'table' AND name = 'tags'",
        [],
        |r| r.get(0),
    )?;
    if !has_tags {
        conn.execute_batch(ADDED_TABLES)?;
    }
    // Before version 15, there were no perceptual hashes.
    let has_phash: bool = conn.query_row(
        "SELECT count(*) > 0 FROM main.sqlite_master WHERE type = 'table' AND name = 'phash'",
        [],
        |r| r.get(0),
    )?;
    if !has_phash {
        conn.execute_batch("CREATE TEMP TABLE IF NOT EXISTS phash (hash TEXT, phash INTEGER);")?;
    }
    if !conn.table_exists(Some("main"), "audiometa")? {
        conn.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS audiometa (hash, title, artists,
            album, album_artist, track, track_total, disc, disc_total, released, genres,
            composers, comment, duration_ms);",
        )?;
    }
    // Before version 17, there was no document metadata.
    let has_docmeta: bool = conn.query_row(
        "SELECT count(*) > 0 FROM main.sqlite_master WHERE type = 'table' AND name = 'docmeta'",
        [],
        |r| r.get(0),
    )?;
    if !has_docmeta {
        conn.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS docmeta (hash TEXT, title TEXT, authors TEXT,
             language TEXT, publisher TEXT, published TEXT, isbn TEXT, identifier TEXT,
             subjects TEXT, description TEXT, created TEXT, modified TEXT);",
        )?;
    } else {
        // Before version 21, it had no creation and modification dates.
        let has_created: bool = conn.query_row(
            "SELECT count(*) > 0 FROM pragma_table_info('docmeta', 'main') WHERE name = 'created'",
            [],
            |r| r.get(0),
        )?;
        if !has_created {
            conn.execute_batch(
                "CREATE TEMP VIEW docmeta AS
                 SELECT *, NULL AS created, NULL AS modified FROM main.docmeta;",
            )?;
        }
    }
    // Before version 14, paths were stored lossily as text, so their bytes are
    // the text's. A temporary view hides the table of its name.
    let has_raw: bool = conn.query_row(
        "SELECT count(*) > 0 FROM pragma_table_info('provenance', 'main') WHERE name = 'raw'",
        [],
        |r| r.get(0),
    )?;
    if !has_raw {
        conn.execute_batch(
            "CREATE TEMP VIEW provenance AS
             SELECT device, path, CAST(path AS BLOB) AS raw, hash, size, mtime, mtime_ns,
                    first_at, last_at, last_seq
             FROM main.provenance;",
        )?;
    }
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
    writable(&conn)?;
    conn.execute_batch(SCHEMA)?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    prepare(&conn)?;
    Ok(conn)
}

pub fn memory() -> Result<Connection> {
    create(Path::new(":memory:"))
}

/// FTS5 rejects a column filter for a missing column. On older indexes,
/// exclude all available columns instead, so other terms in an OR still
/// work. Skip quoted phrases, which can contain literal colons.
fn older_fts_query(query: &str, version: i64) -> String {
    use std::sync::LazyLock;
    static FILTER: LazyLock<regex::Regex> = LazyLock::new(|| {
        // A column name, a brace-delimited list of names, or a quoted phrase.
        regex::Regex::new(
            r#"(?x)
            (-\s*)?
            ( \{(?:[a-zA-Z_\s]|"(?:""|[^"])*")+\} | "[a-zA-Z_]+" | \b[a-zA-Z_]+ )
            \s* :
            | "(?:""|[^"])*"
            "#,
        )
        .unwrap()
    });
    // FTS5 allows a quoted name next to a bare one without a space.
    // A doubled quote stays inside its name, as in a quoted phrase.
    static NAME: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#""(?:""|[^"])*"|[a-zA-Z_]+"#).unwrap());
    let columns = if version < 17 {
        "body"
    } else {
        "body title author"
    };
    FILTER
        .replace_all(query, |m: &regex::Captures| {
            let Some(names) = m.get(2) else {
                return m[0].to_owned();
            };
            let mut keep: Vec<_> = NAME.find_iter(names.as_str()).map(|n| n.as_str()).collect();
            let count = keep.len();
            keep.retain(|name| {
                let name = name
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .unwrap_or(name);
                match name.to_ascii_lowercase().as_str() {
                    "album" => false,
                    "title" | "author" => version >= 17,
                    _ => true,
                }
            });
            if keep.len() == count {
                return m[0].to_owned();
            }
            let negated = m.get(1).is_some();
            if keep.is_empty() {
                let sign = if negated { "" } else { "-" };
                format!("{sign}{{{columns}}}:")
            } else {
                let sign = if negated { "-" } else { "" };
                format!("{sign}{{{}}}:", keep.join(" "))
            }
        })
        .into_owned()
}

/// Per-connection setup: lock timeout and SQL functions used by queries.
fn prepare(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(30))?;
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    conn.create_scalar_function(
        "fts_query",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        move |ctx| {
            let q = ctx.get::<String>(0)?;
            Ok(if version < 23 {
                older_fts_query(&q, version)
            } else {
                q
            })
        },
    )?;
    conn.create_scalar_function(
        "unicode_lower",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(ctx.get::<Option<String>>(0)?.map(|s| s.to_lowercase())),
    )?;
    conn.create_scalar_function(
        "caseless_key",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            Ok(ctx
                .get::<Option<String>>(0)?
                .as_deref()
                .map(annotate::caseless_key))
        },
    )?;
    conn.create_scalar_function(
        "name_key",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(ctx.get::<Option<String>>(0)?.map(|s| name_key(&s))),
    )?;
    // path_glob(PATTERN, RAW): whether a path's bytes match a `--path-glob`
    // pattern. The pattern is compiled once per statement (auxiliary data,
    // kept while the argument is a constant or bound parameter).
    conn.create_scalar_function(
        "path_glob",
        2,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let glob = ctx.get_or_create_aux(0, |v| -> anyhow::Result<_> {
                Ok(crate::query::PathGlob::new(v.as_str()?)?)
            })?;
            Ok(match ctx.get_raw(1) {
                ValueRef::Blob(b) | ValueRef::Text(b) => glob.is_match(b),
                _ => false,
            })
        },
    )?;
    conn.create_scalar_function(
        "distance_km",
        4,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        // NULL if any coordinate is.
        |ctx| {
            let at = |i| ctx.get::<Option<f64>>(i);
            Ok(match (at(0)?, at(1)?, at(2)?, at(3)?) {
                (Some(lat1), Some(lon1), Some(lat2), Some(lon2)) => {
                    Some(crate::query::haversine_km(lat1, lon1, lat2, lon2))
                }
                _ => None,
            })
        },
    )?;
    Ok(())
}

/// What a source path sorts by as a name: the part after its last `/` (as the
/// web UI names files), lowercase and without accents, so `Ärger` is with `a`.
fn name_key(path: &str) -> String {
    sort_key(path.rsplit('/').next().unwrap_or_default())
}

/// Text as names sort: lowercase and without accents, so `Ärger` is with `a`.
pub fn sort_key(name: &str) -> String {
    use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
    // Most names: nothing to decompose (the same result, much faster).
    if name.is_ascii() {
        return name.to_ascii_lowercase();
    }
    name.nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
}

/// Record that the index has applied the log up to `seq`. Call in the
/// transaction that applies it, after the log is synced.
pub fn set_applied(conn: &Connection, seq: u64) -> Result<()> {
    conn.prepare_cached("UPDATE log_state SET applied_seq = max(applied_seq, ?1)")?
        .execute([seq as i64])?;
    Ok(())
}

/// The highest log sequence number the index has applied.
pub fn applied_seq(conn: &Connection) -> Result<u64> {
    let seq: i64 = conn.query_row("SELECT applied_seq FROM log_state", [], |r| r.get(0))?;
    Ok(seq as u64)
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

    conn.prepare_cached("DELETE FROM phash WHERE hash = ?1")?
        .execute([hash])?;
    if let Some(p) = a.phash {
        conn.prepare_cached("INSERT INTO phash (hash, phash) VALUES (?1, ?2)")?
            .execute(params![hash, p as i64])?;
    }

    conn.prepare_cached("DELETE FROM docmeta WHERE hash = ?1")?
        .execute([hash])?;
    if let Some(d) = a.doc.as_ref() {
        write_docmeta(conn, hash, d)?;
    }

    conn.prepare_cached("DELETE FROM audiometa WHERE hash = ?1")?
        .execute([hash])?;
    if let Some(audio) = &a.audio {
        write_audiometa(conn, hash, audio)?;
        let author = audio.artists_joined();
        return write_fts(
            conn,
            id,
            a.text.as_deref(),
            audio.title.as_deref(),
            author.as_deref(),
            audio.album.as_deref(),
        );
    }
    let title = a.doc.as_ref().and_then(|d| d.title.as_deref());
    let author = a.doc.as_ref().and_then(DocMeta::authors_joined);
    write_fts(conn, id, a.text.as_deref(), title, author.as_deref(), None)
}

/// The full-text row of blob `id`: replaced, or deleted if it has nothing.
fn write_fts(
    conn: &Connection,
    id: i64,
    body: Option<&str>,
    title: Option<&str>,
    author: Option<&str>,
    album: Option<&str>,
) -> Result<()> {
    conn.prepare_cached("DELETE FROM text_fts WHERE rowid = ?1")?
        .execute([id])?;
    if body.is_some() || title.is_some() || author.is_some() || album.is_some() {
        conn.prepare_cached(
            "INSERT INTO text_fts (rowid, body, title, author, album) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?
        .execute(params![id, body, title, author, album])?;
    }
    Ok(())
}

fn list(s: Option<String>) -> Vec<String> {
    s.and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_audiometa(conn: &Connection, hash: &str, a: &AudioMeta) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO audiometa (hash, title, artists, album, album_artist, track, track_total,
            disc, disc_total, released, genres, composers, comment, duration_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
    )?
    .execute(params![
        hash,
        a.title,
        serde_json::to_string(&a.artists)?,
        a.album,
        a.album_artist,
        a.track,
        a.track_total,
        a.disc,
        a.disc_total,
        a.released,
        serde_json::to_string(&a.genres)?,
        serde_json::to_string(&a.composers)?,
        a.comment,
        a.duration_ms
    ])?;
    Ok(())
}

pub fn audiometa_of(conn: &Connection, hash: &str) -> Result<Option<AudioMeta>> {
    Ok(conn
        .prepare_cached(
            "SELECT title, artists, album, album_artist, track, track_total, disc, disc_total,
            released, genres, composers, comment, duration_ms FROM audiometa WHERE hash = ?1",
        )?
        .query_row([hash], |r| {
            Ok(AudioMeta {
                title: r.get(0)?,
                artists: list(r.get(1)?),
                album: r.get(2)?,
                album_artist: r.get(3)?,
                track: r.get(4)?,
                track_total: r.get(5)?,
                disc: r.get(6)?,
                disc_total: r.get(7)?,
                released: r.get(8)?,
                genres: list(r.get(9)?),
                composers: list(r.get(10)?),
                comment: r.get(11)?,
                duration_ms: r.get(12)?,
            })
        })
        .optional()?)
}

fn write_docmeta(conn: &Connection, hash: &str, d: &DocMeta) -> Result<()> {
    conn.prepare_cached(
        "INSERT OR REPLACE INTO docmeta (hash, title, authors, language, publisher,
             published, isbn, identifier, subjects, description, created, modified)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
    )?
    .execute(params![
        hash,
        d.title,
        serde_json::to_string(&d.authors)?,
        d.language,
        d.publisher,
        d.published,
        d.isbn,
        d.identifier,
        serde_json::to_string(&d.subjects)?,
        d.description,
        d.created,
        d.modified,
    ])?;
    Ok(())
}

/// What the index says a document says about itself, if anything.
pub fn docmeta_of(conn: &Connection, hash: &str) -> Result<Option<DocMeta>> {
    Ok(conn
        .prepare_cached(
            "SELECT title, authors, language, publisher, published, isbn, identifier,
                    subjects, description, created, modified
             FROM docmeta WHERE hash = ?1",
        )?
        .query_row([hash], |r| {
            Ok(DocMeta {
                title: r.get(0)?,
                authors: list(r.get(1)?),
                language: r.get(2)?,
                publisher: r.get(3)?,
                published: r.get(4)?,
                isbn: r.get(5)?,
                identifier: r.get(6)?,
                subjects: list(r.get(7)?),
                description: r.get(8)?,
                created: r.get(9)?,
                modified: r.get(10)?,
            })
        })
        .optional()?)
}

/// Replace the indexed text of a blob the index has (OCR text kept for it
/// since it was analysed); nothing else about it changes.
pub fn set_text(conn: &Connection, hash: &str, text: Option<&str>) -> Result<()> {
    let id: Option<i64> = conn
        .prepare_cached("SELECT id FROM blobs WHERE hash = ?1")?
        .query_row([hash], |r| r.get(0))
        .optional()?;
    let Some(id) = id else {
        bail!("blob {} is not in the index", &hash[..12.min(hash.len())]);
    };
    // Keep metadata when adding or clearing OCR text.
    let (title, author, album): (Option<String>, Option<String>, Option<String>) = conn
        .prepare_cached("SELECT title, author, album FROM text_fts WHERE rowid = ?1")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?
        .unwrap_or_default();
    write_fts(
        conn,
        id,
        text,
        title.as_deref(),
        author.as_deref(),
        album.as_deref(),
    )
}

/// Whether the index has text for a blob.
pub fn has_text(conn: &Connection, hash: &str) -> Result<bool> {
    Ok(conn
        .prepare_cached(
            "SELECT 1 FROM text_fts
             WHERE rowid = (SELECT id FROM blobs WHERE hash = ?1) AND body IS NOT NULL",
        )?
        .exists([hash])?)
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
    /// As text, see `source_path::text`.
    pub path: &'a str,
    /// Exactly.
    pub raw: &'a [u8],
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
             (device, path, raw, hash, size, mtime, mtime_ns, first_at, last_at, last_seq)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)
         ON CONFLICT (device, raw, hash) DO UPDATE SET
             size = excluded.size, mtime = excluded.mtime, mtime_ns = excluded.mtime_ns,
             last_at = excluded.last_at, last_seq = excluded.last_seq",
    )?
    .execute(params![
        s.device,
        s.path,
        s.raw,
        s.hash,
        s.size as i64,
        s.mtime,
        s.mtime_ns,
        s.at,
        s.seq as i64
    ])?;
    fill_date_from_name(conn, s.hash, s.raw)?;
    Ok(())
}

/// Give a photo, video or audio file without a date of its own, or a
/// document, the date found in a source filename. A filename date beats
/// a PDF's CreationDate (often when it was scanned or exported) and an
/// Office document's creation date. A book's publication day, an audio
/// release day or a photo or video's capture time takes precedence over
/// the filename. The first dated name in log order wins. Read from the
/// path's exact bytes, not its text, whose `\xNN` escapes could run into a
/// date; split on both separators, so a log from one platform gives the
/// same dates on another.
pub fn fill_date_from_name(conn: &Connection, hash: &str, raw: &[u8]) -> Result<()> {
    let kind: Option<String> = conn
        .prepare_cached("SELECT kind FROM blobs WHERE hash = ?1")?
        .query_row([hash], |r| r.get(0))
        .optional()?;
    let document = match kind.as_deref() {
        Some("image" | "video" | "audio") => false,
        Some("document") => true,
        _ => return Ok(()),
    };
    let mut media: Media = conn
        .prepare_cached(
            "SELECT taken_at, taken_source, lat, lon, make, model FROM media WHERE hash = ?1",
        )?
        .query_row([hash], |r| {
            let source: Option<String> = r.get(1)?;
            Ok(Media {
                taken_at: r.get(0)?,
                // Only whether it came from a name matters here.
                taken_source: (source.as_deref() == Some("filename")).then_some("filename"),
                lat: r.get(2)?,
                lon: r.get(3)?,
                make: r.get(4)?,
                model: r.get(5)?,
            })
        })
        .optional()?
        .unwrap_or_default();
    let keep = match media.taken_source {
        Some("filename") => true,
        _ => media.taken_at.is_some() && (!document || published_on_a_day(conn, hash)?),
    };
    if keep {
        return Ok(());
    }
    let name = raw
        .rsplit(|&b| b == b'/' || b == b'\\')
        .next()
        .unwrap_or_default();
    if let Some(date) = extract::date_from_filename(&String::from_utf8_lossy(name)) {
        media.taken_at = Some(date);
        media.taken_source = Some("filename");
        write_media(conn, hash, &media)?;
    }
    Ok(())
}

/// Whether a document's metadata says the day it was published, which then
/// is its date (`DocMeta::date`).
fn published_on_a_day(conn: &Connection, hash: &str) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM docmeta WHERE hash = ?1 AND length(published) = 10")?
        .exists([hash])?)
}

/// Set when a blob was first ingested (since its last removal).
pub fn set_first_seen(conn: &Connection, hash: &str, at: i64) -> Result<()> {
    conn.prepare_cached("UPDATE blobs SET first_seen = ?2 WHERE hash = ?1")?
        .execute(params![hash, at])?;
    Ok(())
}

/// Whether the log records any source for this content. Also works on the
/// in-memory index used for dry runs, which has no blob analysis.
pub fn has_provenance(conn: &Connection, hash: &str) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM provenance WHERE hash = ?1")?
        .exists([hash])?)
}

/// Whether this path on this device has ever supplied this content.
pub fn has_source(conn: &Connection, device: &str, raw: &[u8], hash: &str) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM provenance WHERE device = ?1 AND raw = ?2 AND hash = ?3")?
        .exists(params![device, raw, hash])?)
}

/// The most recent ingest of a source path (its exact bytes): (size, mtime
/// in ns, hash).
pub fn last_ingest(
    conn: &Connection,
    device: &str,
    raw: &[u8],
) -> Result<Option<(i64, Option<i64>, String)>> {
    Ok(conn
        .prepare_cached(
            "SELECT size, mtime_ns, hash FROM provenance WHERE device = ?1 AND raw = ?2
             ORDER BY last_seq DESC, last_at DESC LIMIT 1",
        )?
        .query_row(params![device, raw], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?)
}

pub fn removed_set(conn: &Connection) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT hash FROM removed")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A source, borrowed: (device, path as text, its exact bytes, hash).
pub type SourceRef<'a> = (&'a str, &'a str, &'a [u8], &'a str);

/// Call `f` with every source in the index, one at a time (an archive has
/// too many to hold twice in memory).
pub fn for_each_source(conn: &Connection, mut f: impl FnMut(SourceRef)) -> Result<()> {
    let mut stmt = conn.prepare("SELECT device, path, raw, hash FROM provenance")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        f((
            r.get_ref(0)?.as_str()?,
            r.get_ref(1)?.as_str()?,
            r.get_ref(2)?.as_bytes()?,
            r.get_ref(3)?.as_str()?,
        ));
    }
    Ok(())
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
    for table in [
        "media",
        "phash",
        "docmeta",
        "audiometa",
        "tags",
        "corrections",
        "provenance",
        "blobs",
    ] {
        conn.execute(&format!("DELETE FROM {table} WHERE hash = ?1"), [hash])?;
    }
    mark_removed(conn, hash, at)
}

/// Put a tag, untag or correct record into the index.
pub fn apply_annotation(conn: &Connection, record: &Record) -> Result<()> {
    match record {
        Record::Tag { hash, tag, .. } => {
            conn.prepare_cached(
                "INSERT OR IGNORE INTO tags (hash, tag, tag_key) VALUES (?1, ?2, ?3)",
            )?
            .execute(params![hash, tag, annotate::tag_key(tag)])?;
        }
        Record::Untag { hash, tag, .. } => {
            conn.prepare_cached("DELETE FROM tags WHERE hash = ?1 AND tag_key = ?2")?
                .execute(params![hash, annotate::tag_key(tag)])?;
        }
        Record::Correct {
            hash, correction, ..
        } => {
            conn.prepare_cached("INSERT OR IGNORE INTO corrections (hash) VALUES (?1)")?
                .execute([hash])?;
            match correction {
                Correction::TakenAt(t) => {
                    conn.prepare_cached("UPDATE corrections SET taken_at = ?2 WHERE hash = ?1")?
                        .execute(params![hash, t])?;
                }
                Correction::Location(l) => {
                    conn.prepare_cached(
                        "UPDATE corrections SET lat = ?2, lon = ?3 WHERE hash = ?1",
                    )?
                    .execute(params![
                        hash,
                        l.map(|l| l.lat),
                        l.map(|l| l.lon)
                    ])?;
                }
            }
            conn.prepare_cached(
                "DELETE FROM corrections
                 WHERE hash = ?1 AND taken_at IS NULL AND lat IS NULL AND lon IS NULL",
            )?
            .execute([hash])?;
        }
        Record::Ingest { .. } | Record::Remove { .. } => {
            bail!("not a tag or correction record")
        }
    }
    Ok(())
}

/// Put a blob's replayed tags and corrections into the index.
pub fn put_annotations(conn: &Connection, hash: &str, a: &Annotations) -> Result<()> {
    let mut insert =
        conn.prepare_cached("INSERT OR IGNORE INTO tags (hash, tag, tag_key) VALUES (?1, ?2, ?3)")?;
    for t in &a.tags {
        insert.execute(params![hash, t, annotate::tag_key(t)])?;
    }
    if a.taken_at.is_some() || a.location.is_some() {
        conn.prepare_cached(
            "INSERT OR REPLACE INTO corrections (hash, taken_at, lat, lon) VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![
            hash,
            a.taken_at,
            a.location.map(|l| l.lat),
            a.location.map(|l| l.lon)
        ])?;
    }
    Ok(())
}

/// A blob's tags (sorted, ignoring case) and corrections.
pub fn annotations_of(conn: &Connection, hash: &str) -> Result<Annotations> {
    let tags = tags_of(conn, hash)?;
    let (taken_at, lat, lon): (Option<String>, Option<f64>, Option<f64>) = conn
        .prepare_cached("SELECT taken_at, lat, lon FROM corrections WHERE hash = ?1")?
        .query_row([hash], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?
        .unwrap_or_default();
    let location = match (lat, lon) {
        (Some(lat), Some(lon)) => Some(Location { lat, lon }),
        _ => None,
    };
    Ok(Annotations {
        tags,
        taken_at,
        location,
    })
}

/// The tags and corrections of every blob that has any.
pub fn all_annotations(conn: &Connection) -> Result<HashMap<String, Annotations>> {
    let mut stmt = conn.prepare("SELECT hash FROM tags UNION SELECT hash FROM corrections")?;
    let hashes: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    hashes
        .into_iter()
        .map(|h| {
            let a = annotations_of(conn, &h)?;
            Ok((h, a))
        })
        .collect()
}

/// Every (hash, tag, tag key) row of the tags table, as stored.
pub fn tag_rows(conn: &Connection) -> Result<HashSet<(String, String, String)>> {
    let mut stmt = conn.prepare("SELECT hash, tag, tag_key FROM tags")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A blob's tags, sorted ignoring case.
pub fn tags_of(conn: &Connection, hash: &str) -> Result<Vec<String>> {
    let mut stmt =
        conn.prepare_cached("SELECT tag FROM tags WHERE hash = ?1 ORDER BY tag_key, tag")?;
    let tags = stmt
        .query_map([hash], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(tags)
}

/// Whether `hash` has the tag with this key.
pub fn has_tag(conn: &Connection, hash: &str, key: &str) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM tags WHERE hash = ?1 AND tag_key = ?2")?
        .exists([hash, key])?)
}

/// How the store writes the tag with this key, if any blob has it.
pub fn tag_spelling(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .prepare_cached("SELECT min(tag) FROM tags WHERE tag_key = ?1")?
        .query_row([key], |r| r.get(0))?)
}

#[derive(Debug, PartialEq, Serialize)]
pub struct TagCount {
    pub tag: String,
    pub count: i64,
}

/// Every tag and how many blobs have it, by name.
pub fn tag_counts(conn: &Connection) -> Result<Vec<TagCount>> {
    let mut stmt =
        conn.prepare("SELECT min(tag), count(*) FROM tags GROUP BY tag_key ORDER BY tag_key")?;
    let rows = stmt.query_map([], |r| {
        Ok(TagCount {
            tag: r.get(0)?,
            count: r.get(1)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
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
pub mod tests {
    use super::*;

    const H: &str = "abababababababababababababababababababababababababababababababab";

    fn analysis(mime: &str, text: Option<&str>) -> Analysis {
        Analysis {
            mime: Some(mime.into()),
            kind: extract::kind_of(Some(mime)),
            media: None,
            text: text.map(Into::into),
            phash: None,
            doc: None,
            audio: None,
        }
    }

    fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn src<'a>(path: &'a str, hash: &'a str, size: u64, at: i64, seq: u64) -> Source<'a> {
        Source {
            device: "d",
            path,
            raw: path.as_bytes(),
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
        assert!(!has_source(&conn, "d", b"/a/copy.jpg", &other).unwrap());
        add_provenance(&conn, &src("/a/copy.jpg", &other, 4, 5, 4)).unwrap();
        assert!(has_source(&conn, "d", b"/a/copy.jpg", H).unwrap());
        assert!(!has_source(&conn, "other", b"/a/copy.jpg", H).unwrap());
        assert_eq!(
            last_ingest(&conn, "d", b"/a/copy.jpg").unwrap(),
            Some((4, Some(5_000_000_000), other.clone()))
        );
        // The path returns to its earlier content: that is the latest again.
        add_provenance(&conn, &src("/a/copy.jpg", H, 3, 6, 5)).unwrap();
        assert_eq!(
            last_ingest(&conn, "d", b"/a/copy.jpg").unwrap().unwrap().2,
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
        let mut a = analysis("text/plain", Some("secret"));
        a.phash = Some(u64::MAX);
        a.doc = Some(book(Some("2001")));
        put_blob(&conn, H, 3, &a, 1).unwrap();
        add_provenance(&conn, &src("/a.txt", H, 3, 1, 1)).unwrap();
        assert_eq!(count(&conn, "SELECT count(*) FROM phash"), 1);
        assert_eq!(count(&conn, "SELECT count(*) FROM docmeta"), 1);
        remove_blob(&conn, H, 2).unwrap();
        for t in [
            "blobs",
            "provenance",
            "media",
            "phash",
            "docmeta",
            "audiometa",
            "text_fts",
        ] {
            assert_eq!(count(&conn, &format!("SELECT count(*) FROM {t}")), 0, "{t}");
        }
        assert!(removed_set(&conn).unwrap().contains(H));
        unmark_removed(&conn, H).unwrap();
        assert!(removed_set(&conn).unwrap().is_empty());
    }

    fn book(published: Option<&str>) -> DocMeta {
        DocMeta {
            title: Some("Salt Winds".into()),
            authors: vec!["Ada Quill".into(), "Tom Ink".into()],
            published: published.map(Into::into),
            subjects: vec!["Sea".into()],
            ..DocMeta::default()
        }
    }

    fn epub(published: Option<&str>, text: Option<&str>) -> Analysis {
        let doc = book(published);
        let mut a = analysis("application/epub+zip", text);
        a.media = doc.date().map(|d| Media {
            taken_at: Some(d),
            taken_source: Some("metadata"),
            ..Media::default()
        });
        a.doc = Some(doc);
        a
    }

    fn taken(conn: &Connection) -> (Option<String>, Option<String>) {
        conn.query_row("SELECT taken_at, taken_source FROM media", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()
        .unwrap()
        .unwrap_or_default()
    }

    #[test]
    fn a_book_s_publication_day_beats_a_filename_but_a_year_does_not() {
        let conn = memory().unwrap();
        put_blob(&conn, H, 3, &epub(Some("2014-03-09"), None), 1).unwrap();
        add_provenance(&conn, &src("/b/2020-01-02 book.epub", H, 3, 1, 1)).unwrap();
        assert_eq!(
            taken(&conn),
            (Some("2014-03-09".into()), Some("metadata".into()))
        );

        let conn = memory().unwrap();
        put_blob(&conn, H, 3, &epub(Some("2014"), None), 1).unwrap();
        add_provenance(&conn, &src("/b/2020-01-02 book.epub", H, 3, 1, 1)).unwrap();
        assert_eq!(
            taken(&conn),
            (Some("2020-01-02".into()), Some("filename".into()))
        );
    }

    #[test]
    fn metadata_is_kept_and_searchable_by_title_and_author() {
        let conn = memory().unwrap();
        put_blob(&conn, H, 3, &epub(Some("2014"), None), 1).unwrap();
        assert_eq!(docmeta_of(&conn, H).unwrap(), Some(book(Some("2014"))));
        // A title and author are no text.
        assert!(!has_text(&conn, H).unwrap());
        let found = |q: &str| {
            count(
                &conn,
                &format!("SELECT count(*) FROM text_fts WHERE text_fts MATCH '{q}'"),
            )
        };
        assert_eq!(found("salt"), 1);
        assert_eq!(found("author:quill"), 1);
        assert_eq!(found("title:quill"), 0);
        // OCR text or not, the title and author stay.
        set_text(&conn, H, Some("waves")).unwrap();
        assert!(has_text(&conn, H).unwrap());
        assert_eq!((found("waves"), found("title:salt")), (1, 1));
        set_text(&conn, H, None).unwrap();
        assert_eq!((found("waves"), found("ink")), (0, 1));
        // Without metadata, nothing is left of it.
        put_blob(&conn, H, 3, &analysis("application/epub+zip", None), 1).unwrap();
        assert_eq!(docmeta_of(&conn, H).unwrap(), None);
        assert_eq!(count(&conn, "SELECT count(*) FROM text_fts"), 0);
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

    /// Make a current index's `provenance` look like one from before version
    /// 14: without `raw`.
    pub fn drop_raw_paths(conn: &Connection) {
        conn.execute_batch(
            "CREATE TABLE old (
                 device TEXT NOT NULL, path TEXT NOT NULL, hash TEXT NOT NULL,
                 size INTEGER NOT NULL, mtime INTEGER, mtime_ns INTEGER,
                 first_at INTEGER NOT NULL, last_at INTEGER NOT NULL,
                 last_seq INTEGER NOT NULL, PRIMARY KEY (device, path, hash));
             INSERT INTO old SELECT device, path, hash, size, mtime, mtime_ns,
                 first_at, last_at, last_seq FROM provenance;
             DROP TABLE provenance;
             ALTER TABLE old RENAME TO provenance;
             CREATE INDEX provenance_hash ON provenance(hash);",
        )
        .unwrap();
    }

    #[test]
    fn dates_from_names_that_are_not_utf8() {
        let conn = create(Path::new(":memory:")).unwrap();
        put_blob(&conn, H, 3, &analysis("image/jpeg", None), 1).unwrap();
        // Escaped as text, the byte before the date would end in a digit.
        let raw = b"/a/caf\xe92019-06-14 12.30.45.jpg";
        let text = crate::source_path::text(raw);
        assert!(text.contains("\\xE92019"), "{text}");
        let mut s = src(&text, H, 3, 1, 1);
        s.raw = raw;
        add_provenance(&conn, &s).unwrap();
        let taken: String = conn
            .query_row("SELECT taken_at FROM media WHERE hash = ?1", [H], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(taken.starts_with("2019-06-14"), "{taken}");
    }

    #[test]
    fn an_index_from_before_raw_paths_is_read_with_a_stand_in() {
        let dir = crate::store::tests::temp_dir("db-v13");
        let path = dir.join("index.sqlite");
        let conn = create(&path).unwrap();
        put_blob(&conn, H, 3, &analysis("text/plain", Some("fox")), 1).unwrap();
        add_provenance(&conn, &src("/a/x.txt", H, 3, 1, 1)).unwrap();
        drop_raw_paths(&conn);
        conn.pragma_update(None, "user_version", 13).unwrap();
        drop(conn);
        assert_eq!(state(&path).unwrap(), State::Stale);
        let conn = open_read_only(&path).unwrap();
        assert_eq!(last_ingest(&conn, "d", b"/a/x.txt").unwrap().unwrap().2, H);
        let mut sources = Vec::new();
        for_each_source(&conn, |(d, p, raw, h)| {
            sources.push((d.to_string(), p.to_string(), raw.to_vec(), h.to_string()))
        })
        .unwrap();
        assert_eq!(
            sources,
            [(
                "d".to_string(),
                "/a/x.txt".to_string(),
                b"/a/x.txt".to_vec(),
                H.to_string()
            )]
        );
        let info = crate::query::blob_info(&conn, H, 10).unwrap();
        assert_eq!(info.sources.len(), 1);
        drop(conn);
        assert_eq!(state(&path).unwrap(), State::Stale, "nothing was written");
    }

    #[test]
    fn an_index_from_before_docmeta_is_read_with_a_stand_in() {
        let dir = crate::store::tests::temp_dir("db-v16");
        let path = dir.join("index.sqlite");
        let conn = create(&path).unwrap();
        put_blob(&conn, H, 3, &analysis("text/plain", Some("fox")), 1).unwrap();
        // Version 16's full-text table had only `body`.
        conn.execute_batch(
            "DROP TABLE docmeta; DROP TABLE text_fts;
             CREATE VIRTUAL TABLE text_fts USING fts5(body);
             INSERT INTO text_fts (rowid, body) SELECT id, 'fox' FROM blobs;
             PRAGMA user_version = 16;",
        )
        .unwrap();
        drop(conn);
        assert_eq!(state(&path).unwrap(), State::Stale);
        let conn = open_read_only(&path).unwrap();
        let info = crate::query::blob_info(&conn, H, 100).unwrap();
        assert_eq!((info.doc, info.text.as_deref()), (None, Some("fox")));
        let filter = crate::query::FilterArgs {
            text: Some("album:fox OR title:fox OR body:fox".into()),
            ..Default::default()
        };
        assert!(
            crate::query::matching_hashes(&conn, &filter)
                .unwrap()
                .contains(H)
        );
        let a = crate::query::FindArgs {
            filter: crate::query::FilterArgs {
                no_text: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(crate::query::search(&conn, &a).unwrap().0.is_empty());
        drop(conn);
        assert_eq!(state(&path).unwrap(), State::Stale, "nothing was written");
    }

    #[test]
    fn version_22_searches_existing_text_and_audio_tags_read_only() {
        use crate::query::{FilterArgs, matching_hashes};
        let dir = crate::store::tests::temp_dir("db-v22");
        let path = dir.join("index.sqlite");
        let conn = create(&path).unwrap();
        let mut a = analysis("audio/mpeg", None);
        a.audio = Some(AudioMeta {
            artists: vec!["Ada".into()],
            album: Some("Harbour".into()),
            ..Default::default()
        });
        put_blob(&conn, H, 3, &a, 1).unwrap();
        let book = "b".repeat(64);
        put_blob(&conn, &book, 3, &epub(None, Some("fox album:harbour")), 1).unwrap();
        conn.execute_batch(
            "ALTER TABLE text_fts RENAME TO newer;
             CREATE VIRTUAL TABLE text_fts USING fts5(body, title, author);
             INSERT INTO text_fts(rowid, body, title, author)
             SELECT rowid, body, title, author FROM newer WHERE body IS NOT NULL;
             DROP TABLE newer;
             PRAGMA user_version = 22;",
        )
        .unwrap();
        drop(conn);
        assert_eq!(state(&path).unwrap(), State::Stale);
        let conn = open_read_only(&path).unwrap();
        let text = |q: &str| {
            matching_hashes(
                &conn,
                &FilterArgs {
                    text: Some(q.into()),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        for q in [
            "fox",
            "author:quill",
            "album:fox OR author:quill",
            "{album body}:fox",
            r#"{"ALBUM" "body"}:fox"#,
            r#"{body"album"}:fox"#,
            r#"{"album"body}:fox"#,
            r#""album:harbour""#,
            "-album:fox",
        ] {
            assert_eq!(text(q), HashSet::from([book.clone()]), "{q}");
        }
        assert!(text("album:harbour").is_empty());
        assert!(text(r#"-{body"album"}:fox"#).is_empty());
        // A literal quote inside an unknown column name must still be an error.
        let bad = FilterArgs {
            text: Some(r#"{"body""album"}:fox"#.into()),
            ..Default::default()
        };
        assert!(matching_hashes(&conn, &bad).is_err());
        let filter = FilterArgs {
            artist: Some("ada".into()),
            album: Some("HARBOUR".into()),
            no_text: true,
            ..Default::default()
        };
        assert_eq!(
            matching_hashes(&conn, &filter).unwrap(),
            HashSet::from([H.to_owned()])
        );
        assert_eq!(state(&path).unwrap(), State::Stale);
    }

    #[test]
    fn an_index_from_before_audio_opens_read_only() {
        let dir = crate::store::tests::temp_dir("db-v21");
        let path = dir.join("index.sqlite");
        let conn = create(&path).unwrap();
        put_blob(&conn, H, 3, &analysis("audio/mpeg", None), 1).unwrap();
        conn.execute_batch("DROP TABLE audiometa; PRAGMA user_version = 21;")
            .unwrap();
        drop(conn);
        let conn = open_read_only(&path).unwrap();
        assert!(
            crate::query::blob_info(&conn, H, 0)
                .unwrap()
                .audio
                .is_none()
        );
        assert!(!conn.table_exists(Some("main"), "audiometa").unwrap());
        let filter = crate::query::FilterArgs {
            artist: Some("Ada".into()),
            album: Some("Harbour".into()),
            ..Default::default()
        };
        assert!(
            crate::query::matching_hashes(&conn, &filter)
                .unwrap()
                .is_empty()
        );
        assert_eq!(state(&path).unwrap(), State::Stale);
    }

    #[test]
    fn an_index_from_before_docmeta_dates_is_read_with_a_stand_in() {
        let dir = crate::store::tests::temp_dir("db-v20");
        let path = dir.join("index.sqlite");
        let conn = create(&path).unwrap();
        put_blob(&conn, H, 3, &epub(Some("2014"), Some("fox")), 1).unwrap();
        conn.execute_batch(
            "ALTER TABLE docmeta DROP COLUMN created; ALTER TABLE docmeta DROP COLUMN modified;
             PRAGMA user_version = 20;",
        )
        .unwrap();
        drop(conn);
        assert_eq!(state(&path).unwrap(), State::Stale);
        let conn = open_read_only(&path).unwrap();
        assert_eq!(docmeta_of(&conn, H).unwrap(), Some(book(Some("2014"))));
        drop(conn);
        assert_eq!(state(&path).unwrap(), State::Stale, "nothing was written");
    }

    #[test]
    fn an_index_from_before_phash_is_read_with_a_stand_in() {
        let dir = crate::store::tests::temp_dir("db-v14");
        let path = dir.join("index.sqlite");
        let conn = create(&path).unwrap();
        put_blob(&conn, H, 3, &analysis("image/png", None), 1).unwrap();
        conn.execute_batch("DROP TABLE phash; PRAGMA user_version = 14;")
            .unwrap();
        drop(conn);
        assert_eq!(state(&path).unwrap(), State::Stale);
        let conn = open_read_only(&path).unwrap();
        assert!(crate::query::similar_of(&conn, 8, 10).unwrap().is_empty());
        assert!(
            crate::query::similar_to(&conn, H, 8, 12)
                .unwrap()
                .is_empty()
        );
        drop(conn);
        assert_eq!(state(&path).unwrap(), State::Stale, "nothing was written");
    }

    #[test]
    fn an_index_from_before_tags_is_read_with_stand_ins() {
        let dir = crate::store::tests::temp_dir("db-before-tags");
        let path = dir.join("index.sqlite");
        let conn = create(&path).unwrap();
        put_blob(&conn, H, 3, &analysis("text/plain", Some("fox")), 1).unwrap();
        conn.execute_batch("DROP TABLE tags; DROP TABLE corrections; PRAGMA user_version = 8;")
            .unwrap();
        drop_raw_paths(&conn);
        drop(conn);
        assert_eq!(state(&path).unwrap(), State::Stale);
        let conn = open_read_only(&path).unwrap();
        let args = crate::query::FindArgs::from(crate::query::FilterArgs {
            tags: vec!["x".into()],
            ..Default::default()
        });
        assert!(crate::query::search(&conn, &args).unwrap().0.is_empty());
        let all = crate::query::search(&conn, &Default::default()).unwrap().0;
        assert_eq!(all.len(), 1);
        let info = crate::query::blob_info(&conn, H, 10).unwrap();
        assert!(info.tags.is_empty() && info.found.is_none());
        assert!(tag_counts(&conn).unwrap().is_empty());
        crate::query::stats_of(&conn).unwrap();
        // Nothing was written to the file.
        drop(conn);
        assert_eq!(state(&path).unwrap(), State::Stale);
    }

    #[test]
    fn an_older_index_with_tags_is_read_with_its_tags() {
        for version in [10, 11] {
            let dir = crate::store::tests::temp_dir(&format!("db-v{version}"));
            let path = dir.join("index.sqlite");
            let conn = create(&path).unwrap();
            put_blob(&conn, H, 3, &analysis("text/plain", Some("fox")), 1).unwrap();
            conn.execute(
                "INSERT INTO tags (hash, tag, tag_key) VALUES (?1, 'Trip', 'trip')",
                [H],
            )
            .unwrap();
            conn.pragma_update(None, "user_version", version).unwrap();
            drop_raw_paths(&conn);
            drop(conn);
            assert_eq!(state(&path).unwrap(), State::Stale, "{version}");
            let conn = open_read_only(&path).unwrap();
            assert_eq!(tags_of(&conn, H).unwrap(), ["Trip"]);
        }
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
    fn distance_km_is_null_without_a_coordinate() {
        let conn = memory().unwrap();
        let km: Option<f64> = conn
            .query_row("SELECT distance_km(0, 0, 0, 1)", [], |r| r.get(0))
            .unwrap();
        assert!((km.unwrap() - 111.19).abs() < 0.01, "{km:?}");
        let km: Option<f64> = conn
            .query_row("SELECT distance_km(0, 0, NULL, 1)", [], |r| r.get(0))
            .unwrap();
        assert_eq!(km, None);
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
