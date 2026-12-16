//! `castle remove`, `castle reindex` and `castle verify`, and log replay.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension};

use crate::annotate::{self, Annotations};
use crate::db;
use crate::extract;
use crate::ingest::unix_secs;
use crate::log::{self, LogWriter, Record};
use crate::progress::Progress;
use crate::query::human_bytes;
use crate::store::{self, INDEX_REBUILDING as REBUILDING, Store};
use crate::{ocr, tools};

/// A rebuilt index before it is swapped in.
const NEW_INDEX: &str = "index.sqlite.new";

pub struct LoggedSource {
    pub device: String,
    /// As text, see `source_path::text`.
    pub path: String,
    /// Exactly.
    pub raw: Vec<u8>,
    pub size: u64,
    pub mtime: Option<i64>,
    pub mtime_ns: Option<i64>,
    pub at: i64,
    pub seq: u64,
}

/// What the log says the store should contain.
#[derive(Default)]
pub struct Replayed {
    /// Live content and every ingest of it, in log order.
    pub sources: HashMap<String, Vec<LoggedSource>>,
    /// Removed content and when.
    pub removed: HashMap<String, i64>,
    /// Tags and corrections of live content that has any.
    pub annotations: HashMap<String, Annotations>,
    /// Content with records from before its last removal: history that
    /// `log::forget_removed` drops.
    pub history: HashSet<String>,
    /// The highest sequence number in the log.
    pub max_seq: u64,
}

pub fn replay(store: &Store) -> Result<Replayed> {
    let mut r = Replayed::default();
    for record in log::read_all(store)? {
        r.max_seq = r.max_seq.max(record.seq());
        match record {
            Record::Ingest {
                seq,
                hash,
                size,
                device,
                path,
                path_hex,
                mtime,
                mtime_ns,
                at,
            } => {
                r.removed.remove(&hash);
                r.sources.entry(hash).or_default().push(LoggedSource {
                    device,
                    raw: crate::source_path::logged(&path, path_hex.as_deref()),
                    path,
                    size,
                    mtime,
                    mtime_ns,
                    at,
                    seq,
                });
            }
            Record::Remove { hash, at, .. } => {
                // Ingested or removed before: tags and corrections only count
                // for live content, which has an ingest.
                if r.sources.contains_key(&hash) || r.removed.contains_key(&hash) {
                    r.history.insert(hash.clone());
                }
                r.sources.remove(&hash);
                r.annotations.remove(&hash);
                r.removed.insert(hash, at);
            }
            // Only live content has tags and corrections: a removal takes
            // them away, and a record about content not in the store (which
            // castle does not write) is ignored.
            Record::Tag { .. } | Record::Untag { .. } | Record::Correct { .. } => {
                if r.sources.contains_key(record.hash()) {
                    let a = r.annotations.entry(record.hash().to_string()).or_default();
                    a.apply(&record);
                    if a.is_empty() {
                        r.annotations.remove(record.hash());
                    }
                }
            }
        }
    }
    Ok(r)
}

fn add_sources(conn: &Connection, hash: &str, sources: &[LoggedSource]) -> Result<()> {
    for s in sources {
        db::add_provenance(
            conn,
            &db::Source {
                device: &s.device,
                path: &s.path,
                raw: &s.raw,
                hash,
                size: s.size,
                mtime: s.mtime,
                mtime_ns: s.mtime_ns,
                at: s.at,
                seq: s.seq,
            },
        )?;
    }
    Ok(())
}

/// True if the index should be rebuilt before use: it is outdated, stale or
/// behind the log, an earlier rebuild was interrupted, or it is missing
/// although the store has history.
pub fn needs_rebuild(store: &Store) -> Result<bool> {
    if store.root().join(REBUILDING).exists() {
        return Ok(true);
    }
    Ok(match db::state(&store.index_path())? {
        db::State::Current => is_behind(store)?,
        // Usually just a rollback: `rebuild_if_needed` tries `db::recover` first.
        db::State::Outdated | db::State::Stale | db::State::Interrupted => true,
        db::State::Missing => log::has_records(store)?,
    })
}

/// True if a current index lacks log records: a write was logged, but its
/// index update failed or was interrupted.
fn is_behind(store: &Store) -> Result<bool> {
    let conn = db::open_read_only(&store.index_path())?;
    Ok(db::applied_seq(&conn)? < log::max_seq(store)?)
}

/// True if the index is readable as it is, but was analysed by another
/// version of castle (`db::State::Stale`) or lacks the latest log records,
/// and no rebuild was interrupted.
pub fn is_stale(store: &Store) -> Result<bool> {
    if store.root().join(REBUILDING).exists() {
        return Ok(false);
    }
    Ok(match db::state(&store.index_path())? {
        db::State::Stale => true,
        db::State::Current => is_behind(store)?,
        _ => false,
    })
}

/// For a command that only reads: whether to rebuild the index first, under
/// the exclusive lock. A stale index in a store this process cannot write to
/// (a read-only copy or mount) is read as it is.
pub fn rebuild_before_reading(store: &Store) -> Result<bool> {
    if !needs_rebuild(store)? {
        return Ok(false);
    }
    Ok(!(is_stale(store)? && !store.can_write()))
}

/// The note for a stale index that is read as it is because the store cannot
/// be written to (`rebuild_before_reading` said no).
pub fn note_stale(store: &Store) -> Result<()> {
    if is_stale(store)? {
        say!(
            "note: the index lacks newer metadata (it was built by an older castle) \
             or the latest changes in the log; the store is read-only, so it is used \
             as it is. Run `castle reindex` where the store can be written to update it"
        );
    }
    Ok(())
}

/// Replay provenance, annotations and tombstones in memory for `ingest --dry-run`
/// without analysing blobs or changing the index on disk.
pub fn replay_minimal(store: &Store) -> Result<Connection> {
    let conn = db::memory()?;
    if !store.exists() {
        return Ok(conn);
    }
    let replayed = replay(store)?;
    for (hash, sources) in &replayed.sources {
        // A real reindex omits missing blobs along with their sources and tags.
        if !store.has(hash) {
            continue;
        }
        add_sources(&conn, hash, sources)?;
        if let Some(annotations) = replayed.annotations.get(hash) {
            db::put_annotations(&conn, hash, annotations)?;
        }
    }
    for (hash, at) in &replayed.removed {
        db::mark_removed(&conn, hash, *at)?;
    }
    Ok(conn)
}

#[derive(Debug, Default, PartialEq)]
pub struct ReindexSummary {
    pub blobs: u64,
    pub sources: u64,
    pub missing: u64,
    pub errors: u64,
    /// The new index was discarded because blobs could not be read, and the
    /// previous (current) index was kept.
    pub kept_old: bool,
}

impl ReindexSummary {
    pub fn complete(&self) -> bool {
        self.missing == 0 && self.errors == 0
    }
}

fn report_forgotten(f: &log::Forgotten) {
    if f.records + f.torn > 0 {
        say!(
            "forgot {} log record(s) of removed content",
            f.records + f.torn
        );
    }
}

/// Rebuild the index from the store: first drop the history of removed
/// content from the log (`log::forget_removed`; an older castle kept it), then
/// replay the log, analyse every blob again
/// (with `ocr`, OCRing PDFs that have neither a text layer nor kept OCR text),
/// then swap the new index in. Call with the exclusive lock held and no open
/// connection to the index. If the log cannot be replayed, the old index stays.
pub fn reindex(store: &Store, ocr: Option<&ocr::Options>) -> Result<ReindexSummary> {
    report_forgotten(&log::forget_removed(store, &HashSet::new())?);
    let replayed = replay(store)?;
    let root = store.root();
    // Restored from a backup, the store may lack tmp/, which keeping OCR
    // text needs. What is in it stays: a rebuild runs on its own when the
    // index is behind, also in `castle serve`, whose uploads are in tmp/.
    store.ensure_tmp()?;
    let new_path = root.join(NEW_INDEX);
    for f in with_companions(&new_path) {
        let _ = fs::remove_file(f);
    }

    let mut summary = ReindexSummary::default();
    let mut conn = db::create(&new_path)?;
    let hashes: Vec<String> = replayed.sources.keys().cloned().collect();
    let total = hashes.len() as u64;
    say!("reindexing {total} blobs");

    let tx = conn.transaction()?;
    db::set_applied(&tx, replayed.max_seq)?;
    for (h, at) in &replayed.removed {
        db::mark_removed(&tx, h, *at)?;
    }
    let mut without_text = 0;
    let (sender, receiver) = mpsc::sync_channel(256);
    // Outlives the workers, which may `say!` something (OCR does).
    let bar = Progress::bar(total, "reindexing");
    std::thread::scope(|scope| -> Result<()> {
        scope.spawn(move || {
            hashes.into_par_iter().for_each_with(sender, |s, h| {
                let path = store.blob_path(&h);
                let r = if path.is_file() {
                    // The stored file's own size, not what a source reported.
                    fs::metadata(&path)
                        .map_err(anyhow::Error::from)
                        .and_then(|md| Ok(Some((extract::analyze(store, &h, ocr)?, md.len()))))
                } else {
                    Ok(None)
                };
                let _ = s.send((h, r));
            });
        });
        for (hash, result) in receiver {
            let srcs = &replayed.sources[&hash];
            match result {
                Ok(Some((a, size))) => {
                    let first = srcs.iter().map(|s| s.at).min().unwrap_or(0);
                    db::put_blob(&tx, &hash, size, &a, first)?;
                    without_text += usize::from(extract::is_pdf_without_text(&a));
                    add_sources(&tx, &hash, srcs)?;
                    if let Some(a) = replayed.annotations.get(&hash) {
                        db::put_annotations(&tx, &hash, a)?;
                    }
                    summary.blobs += 1;
                    summary.sources += srcs.len() as u64;
                }
                Ok(None) => {
                    say!(
                        "error: blob {} is in the log but missing from the store",
                        &hash[..12]
                    );
                    summary.missing += 1;
                }
                Err(e) => {
                    say!("error: blob {}: {e:#}", &hash[..12]);
                    summary.errors += 1;
                }
            }
            bar.inc(1);
        }
        Ok(())
    })?;
    drop(bar);
    tx.commit()?;
    drop(conn);
    tools::report_skipped("run `castle reindex` again");
    extract::report_without_text(without_text, ocr.is_some());
    ocr::report_incomplete("run `castle reindex --ocr` again");

    let index = store.index_path();
    // Read errors may be transient: keep a current index rather than replace
    // it with one that lacks those blobs. (Missing blobs are permanent, and an
    // outdated, stale or missing index is no better: kept, it would be rebuilt
    // again by every command, and could not be written to. So the new one is
    // swapped in, and a later `castle reindex` adds those blobs.)
    if summary.errors > 0
        && db::state(&index)? == db::State::Current
        && !root.join(REBUILDING).exists()
    {
        for f in with_companions(&new_path) {
            let _ = fs::remove_file(f);
        }
        summary.kept_old = true;
        say!(
            "{} blobs could not be read; kept the previous index (run `castle verify --full`)",
            summary.errors
        );
        return Ok(summary);
    }

    // The marker must be durable before the old index's companions go, so a
    // crash in between is recognised as an interrupted rebuild.
    let marker = root.join(REBUILDING);
    store::write_private(&marker, b"")?;
    store::sync_dir(root)?;
    for f in with_companions(&index).into_iter().skip(1) {
        let _ = fs::remove_file(f);
    }
    fs::rename(&new_path, &index)?;
    store::sync_dir(root)?;
    fs::remove_file(&marker)?;
    store::sync_dir(root)?;

    say!(
        "reindexed {} blobs from {} sources; {} missing, {} errors",
        summary.blobs,
        summary.sources,
        summary.missing,
        summary.errors
    );
    Ok(summary)
}

/// Delete blobs from the store for good. Each removal is logged first, so a
/// rebuild or another replica does not bring the content back. Also accepts
/// blobs that are only on disk, to clean up after interrupted operations: a
/// removed blob still on disk is just deleted, and a blob that was never logged
/// (an interrupted ingest) is deleted without a tombstone, since it was never
/// part of the archive; ingesting its original later works as usual. Whether a
/// blob was logged is decided by the log, not the index, which can lag behind
/// it after a crash.
///
/// The log then forgets the history of all removed content (source paths,
/// tags, corrections), keeping only tombstones, and a rebuild abandoned
/// before its swap is discarded, so no copy of the index keeps it. Files are
/// deleted only after log and index say so, so an interruption leaves at
/// worst a removed blob on disk, which this cleans up. Call with the
/// exclusive lock held.
pub fn remove(
    store: &Store,
    conn: &mut Connection,
    prefixes: &[String],
    device: &str,
    yes: bool,
) -> Result<()> {
    let removed = db::removed_set(conn)?;
    let logged: HashSet<String> = replay(store)?.sources.into_keys().collect();
    let mut hashes = Vec::new();
    for p in prefixes {
        let mut found = db::matching(conn, p)?;
        found.extend(store.blobs_with_prefix(p)?);
        let h = db::one_match(p, found)?;
        if !hashes.contains(&h) {
            hashes.push(h);
        }
    }

    let mut total = 0;
    {
        let mut size_stmt = conn.prepare("SELECT size FROM blobs WHERE hash = ?1")?;
        let mut paths =
            conn.prepare("SELECT path FROM provenance WHERE hash = ?1 ORDER BY path")?;
        for h in &hashes {
            let indexed: Option<i64> = size_stmt.query_row([h], |r| r.get(0)).optional()?;
            let size = match indexed {
                Some(s) => s,
                None => fs::metadata(store.blob_path(h)).map_or(0, |m| m.len() as i64),
            };
            total += size;
            say!("{}  {}", &h[..12], human_bytes(size));
            if indexed.is_none() {
                let why = if removed.contains(h) {
                    "removed before, but still on disk"
                } else if logged.contains(h) {
                    "in the log, but not in the index"
                } else {
                    "on disk, but never logged"
                };
                say!("    ({why})");
            }
            for p in paths.query_map([h], |r| r.get::<_, String>(0))? {
                say!("    ingested from {}", p?);
            }
        }
    }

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
            say!("nothing removed");
            return Ok(());
        }
    }

    let forgotten = remove_resolved(store, conn, &hashes, &logged, device)?;
    say!("removed {} blob(s), {}", hashes.len(), human_bytes(total));
    match forgotten {
        Ok(f) => report_forgotten(&f),
        Err(e) => say!(
            "warn: the log still has the history of removed content \
             (source paths, tags): {e:#}. `castle reindex` tries again"
        ),
    }
    Ok(())
}

/// Remove `hashes` (whole hashes, each once) without asking: log a tombstone
/// for each one in the index or in the log (`logged`: those the log has
/// sources of; only consulted for hashes not in the index), update the index,
/// make the log forget their history, then delete the blobs and their OCR
/// text. Call with the exclusive lock held.
///
/// Fails only before the tombstones are logged (nothing removed) or while
/// deleting files (removed, but a blob left on disk: running `castle remove`
/// again finishes). Failing to forget the history is not an error but the
/// inner result, since the removal stands and `reindex` tries again.
pub fn remove_resolved(
    store: &Store,
    conn: &mut Connection,
    hashes: &[String],
    logged: &HashSet<String>,
    device: &str,
) -> Result<Result<log::Forgotten>> {
    let now = unix_secs(SystemTime::now()).unwrap_or(0);
    let indexed = db::indexed_set(conn)?;
    let mut log = LogWriter::open(store, device)?;
    for h in hashes
        .iter()
        .filter(|h| indexed.contains(*h) || logged.contains(*h))
    {
        log.append(Record::Remove {
            seq: 0,
            hash: h.clone(),
            at: now,
        })?;
    }
    log.sync()?;
    let tx = conn.transaction()?;
    db::set_applied(&tx, log.last_seq())?;
    for h in hashes {
        if indexed.contains(h) {
            db::remove_blob(&tx, h, now)?;
        } else if logged.contains(h) {
            db::mark_removed(&tx, h, now)?;
        }
    }
    tx.commit()?;
    // Before the blobs go, so that an interruption leaves a removed blob on
    // disk, which `verify` reports and running this again finishes.
    drop(log);
    // Never logged, so without a tombstone, but an incomplete record of
    // its ingest may hold its source path.
    let unlogged: HashSet<String> = hashes
        .iter()
        .filter(|h| !indexed.contains(*h) && !logged.contains(*h))
        .cloned()
        .collect();
    // Failing to forget is no reason to keep the blobs: the removal is
    // logged, and `verify` lists the history that is left.
    let forgotten = log::forget_removed(store, &unlogged);
    let cleanup = || -> Result<()> {
        discard_abandoned_rebuild(store)?;
        for h in hashes {
            store.delete(h)?;
        }
        Ok(())
    };
    cleanup().context(
        "the removal is logged, but deleting its files failed; `castle verify` \
         lists what is left, and running `castle remove` with those hashes again \
         finishes it",
    )?;
    Ok(forgotten)
}

/// Delete a new index that a rebuild left behind before swapping it in (it
/// would keep removed content). Once the swap has begun (`REBUILDING`
/// exists), the next command finishes the rebuild instead.
pub fn discard_abandoned_rebuild(store: &Store) -> Result<()> {
    if store.root().join(REBUILDING).exists() {
        return Ok(());
    }
    for f in with_companions(&store.root().join(NEW_INDEX)) {
        match fs::remove_file(&f) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("deleting {}", f.display())),
        }
    }
    Ok(())
}

#[derive(Debug, Default, PartialEq)]
pub struct VerifySummary {
    pub checked: u64,
    /// Complete log lines that are not records (`log::Damaged`). With any,
    /// nothing else is checked: that needs the whole log.
    pub damaged: Vec<log::Damaged>,
    /// In the log, but not on disk.
    pub missing: Vec<String>,
    /// On disk, but neither logged nor removed.
    pub unlogged: Vec<String>,
    /// Removed in the log, but still on disk.
    pub not_removed: Vec<String>,
    /// Removed before, but the log still has its history from then (source
    /// paths, tags); it may be live again.
    pub history: Vec<String>,
    /// In the log, but not in the index (or the other way round).
    pub index_mismatch: Vec<String>,
    /// Files under blobs/ that are not at a canonical blob path.
    pub misplaced: Vec<PathBuf>,
    /// Content does not match its name.
    pub corrupt: Vec<String>,
    /// Could not be read (with the error), so neither confirmed nor corrupt.
    pub unreadable: Vec<(String, String)>,
}

impl VerifySummary {
    pub fn problems(&self) -> usize {
        self.damaged.len()
            + self.missing.len()
            + self.unlogged.len()
            + self.not_removed.len()
            + self.history.len()
            + self.index_mismatch.len()
            + self.misplaced.len()
            + self.corrupt.len()
            + self.unreadable.len()
    }
}

/// The first part of `verify`, which needs neither index nor replay: report
/// every damaged log line, the same way commands that stop on one do.
pub fn check_log(store: &Store) -> Result<Vec<log::Damaged>> {
    let damaged = log::damaged_lines(store)?;
    for d in &damaged {
        say!(
            "damaged log record: {}:{}: {}",
            d.path.display(),
            d.line,
            d.reason
        );
    }
    if !damaged.is_empty() {
        say!("  -> {}", log::DAMAGED_FIX);
        say!(
            "{} damaged log line(s); the store, index and blobs can be checked once the log \
             is readable",
            damaged.len()
        );
    }
    Ok(damaged)
}

/// Check that log, store and index agree; with `full`, also re-hash every blob.
/// The log is the reference: what it says should exist must be on disk and in
/// the index, and nothing else may be.
pub fn verify(store: &Store, conn: &Connection, full: bool) -> Result<VerifySummary> {
    let damaged = check_log(store)?;
    if !damaged.is_empty() {
        return Ok(VerifySummary {
            damaged,
            ..VerifySummary::default()
        });
    }
    let replayed = replay(store)?;
    let listing = store.list_blobs()?;
    let on_disk: HashSet<&String> = listing.blobs.iter().collect();
    let live: HashSet<&String> = replayed.sources.keys().collect();
    let removed: HashSet<&String> = replayed.removed.keys().collect();
    let indexed = db::indexed_set(conn)?;
    let indexed: HashSet<&String> = indexed.iter().collect();

    // Beyond the blobs: the index's tombstones and sources must match the log.
    let mut index_mismatch: Vec<String> = live
        .symmetric_difference(&indexed)
        .map(|h| (*h).clone())
        .collect();
    let logged_removed: HashSet<String> = removed.iter().map(|h| (*h).clone()).collect();
    index_mismatch.extend(
        logged_removed
            .symmetric_difference(&db::removed_set(conn)?)
            .map(|h| format!("{h} (tombstone)")),
    );
    // Borrowed from the replay, and the index's streamed against them: an
    // archive's sources are too many to hold three times. Found by their
    // hash, then compared exactly.
    let seed = std::collections::hash_map::RandomState::new();
    let fingerprint = |s: &db::SourceRef| {
        use std::hash::BuildHasher;
        seed.hash_one(s)
    };
    // By fingerprint; the rare source whose fingerprint another one has
    // goes in `collided`. No allocation per source: an archive has many.
    let mut logged_sources: HashMap<u64, db::SourceRef> = HashMap::new();
    let mut collided: Vec<db::SourceRef> = Vec::new();
    for (h, srcs) in &replayed.sources {
        for s in srcs {
            let key = (
                s.device.as_str(),
                s.path.as_str(),
                s.raw.as_slice(),
                h.as_str(),
            );
            match logged_sources.entry(fingerprint(&key)) {
                Entry::Vacant(e) => {
                    e.insert(key);
                }
                Entry::Occupied(e) if *e.get() == key => {}
                Entry::Occupied(_) => {
                    if !collided.contains(&key) {
                        collided.push(key);
                    }
                }
            }
        }
    }
    db::for_each_source(conn, |s| {
        let fp = fingerprint(&s);
        let found = if logged_sources.get(&fp) == Some(&s) {
            logged_sources.remove(&fp).is_some()
        } else if let Some(i) = collided.iter().position(|x| *x == s) {
            collided.swap_remove(i);
            true
        } else {
            false
        };
        if !found {
            let (d, p, _, h) = s;
            index_mismatch.push(format!("{h} (source {d}:{p})"));
        }
    })?;
    index_mismatch.extend(
        logged_sources
            .into_values()
            .chain(collided)
            .map(|(d, p, _, h)| format!("{h} (source {d}:{p})")),
    );
    // Tags as stored, key included: search goes by the stored key.
    let logged_tags: HashSet<(String, String, String)> = replayed
        .annotations
        .iter()
        .flat_map(|(h, a)| {
            a.tags
                .iter()
                .map(|t| (h.clone(), t.clone(), annotate::tag_key(t)))
        })
        .collect();
    index_mismatch.extend(
        logged_tags
            .symmetric_difference(&db::tag_rows(conn)?)
            .map(|(h, t, _)| format!("{h} (tag {t:?})")),
    );
    let indexed_annotations = db::all_annotations(conn)?;
    let none = Annotations::default();
    let annotated: HashSet<&String> = replayed
        .annotations
        .keys()
        .chain(indexed_annotations.keys())
        .collect();
    for h in annotated {
        let logged = replayed.annotations.get(h).unwrap_or(&none);
        let index = indexed_annotations.get(h).unwrap_or(&none);
        if (&logged.taken_at, logged.location) != (&index.taken_at, index.location) {
            index_mismatch.push(format!("{h} (corrections)"));
        }
    }
    index_mismatch.sort();

    let mut history: Vec<String> = replayed.history.iter().cloned().collect();
    history.extend(log::torn_aside_mentions(store, &removed)?);
    history.sort();
    history.dedup();

    let sorted = |set: Vec<&String>| {
        let mut v: Vec<String> = set.into_iter().cloned().collect();
        v.sort();
        v
    };
    let mut s = VerifySummary {
        damaged: Vec::new(),
        checked: listing.blobs.len() as u64,
        missing: sorted(live.difference(&on_disk).copied().collect()),
        unlogged: sorted(
            on_disk
                .iter()
                .filter(|h| !live.contains(*h) && !removed.contains(*h))
                .copied()
                .collect(),
        ),
        not_removed: sorted(on_disk.intersection(&removed).copied().collect()),
        history,
        index_mismatch,
        misplaced: listing.misplaced.clone(),
        corrupt: Vec::new(),
        unreadable: Vec::new(),
    };
    if full {
        let bar = Progress::bar(listing.blobs.len() as u64, "verifying");
        let results: Vec<(String, Result<String>)> = listing
            .blobs
            .par_iter()
            .map(|h| {
                let r = store::hash_file(&store.blob_path(h));
                bar.inc(1);
                (h.clone(), r)
            })
            .collect();
        drop(bar);
        for (h, r) in results {
            match r {
                Ok(actual) if actual == h => {}
                Ok(_) => s.corrupt.push(h),
                Err(e) => s.unreadable.push((h, format!("{e:#}"))),
            }
        }
        s.corrupt.sort();
        s.unreadable.sort();
    }

    let report = |what: &str, items: Vec<String>, fix: &str| {
        for i in &items {
            say!("{what}: {i}");
        }
        if !items.is_empty() {
            say!("  -> {fix}");
        }
    };
    report(
        "missing from store",
        s.missing.clone(),
        "the log says this content exists, but its file is gone; restore it from a backup \
         or ingest the original again",
    );
    report(
        "not in the log",
        s.unlogged.clone(),
        "stored but never logged (interrupted ingest?): ingest the original again, \
         or `castle remove` it",
    );
    report(
        "removed but still on disk",
        s.not_removed.clone(),
        "interrupted removal: run `castle remove` on it again",
    );
    report(
        "removed content whose history is still in the log",
        s.history.clone(),
        "left by an older castle or an interrupted removal: run `castle reindex`, \
         which forgets it",
    );
    report(
        "index disagrees with the log",
        s.index_mismatch.clone(),
        "run `castle reindex`",
    );
    report(
        "misplaced file in blobs/",
        s.misplaced
            .iter()
            .map(|p| p.display().to_string())
            .collect(),
        "not where castle expects a blob; move it out of the store and ingest it, or delete it",
    );
    report(
        "corrupt (content does not match its hash)",
        s.corrupt.clone(),
        "restore from a backup",
    );
    report(
        "unreadable",
        s.unreadable
            .iter()
            .map(|(h, e)| format!("{h}: {e}"))
            .collect(),
        "check permissions and the disk; this is not necessarily corruption",
    );
    say!(
        "checked {} blobs{} against the log: {} problems",
        s.checked,
        if full { " (full re-hash)" } else { "" },
        s.problems()
    );
    Ok(s)
}

/// An SQLite file and its possible companions (`-journal`, `-wal`, `-shm`),
/// built on the raw OS string so that non-UTF-8 store paths stay intact.
fn with_companions(db: &Path) -> Vec<PathBuf> {
    std::iter::once(db.to_path_buf())
        .chain(["-journal", "-wal", "-shm"].iter().map(|suffix| {
            let mut s: OsString = db.as_os_str().to_os_string();
            s.push(suffix);
            PathBuf::from(s)
        }))
        .collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::ingest::tests::{count, opts, setup};
    use crate::ingest::{Options, ingest};
    use std::fs;

    pub fn snapshot(conn: &Connection) -> Vec<String> {
        let mut out = Vec::new();
        for sql in [
            "SELECT hash || ' ' || size || ' ' || coalesce(mime, '') || ' ' || kind || ' ' || first_seen FROM blobs ORDER BY hash",
            "SELECT device || ' ' || path || ' ' || hex(raw) || ' ' || hash || ' ' || size || ' ' || first_at || ' ' || last_at || ' ' || last_seq || ' ' || coalesce(mtime_ns, '') FROM provenance ORDER BY 1",
            "SELECT hash FROM removed ORDER BY hash",
            "SELECT hash || ' ' || coalesce(taken_at, '') || ' ' || coalesce(taken_source, '') FROM media ORDER BY 1",
            "SELECT hash || ' ' || phash FROM phash ORDER BY 1",
            "SELECT b.hash || ' ' || coalesce(t.body, '-') || ' ' || coalesce(t.title, '-') || ' ' || coalesce(t.author, '-') || ' ' || coalesce(t.album, '-') FROM text_fts t JOIN blobs b ON b.id = t.rowid ORDER BY 1",
            "SELECT hash || ' ' || coalesce(title, '') || ' ' || authors || ' ' || coalesce(language, '') || ' ' || coalesce(publisher, '') || ' ' || coalesce(published, '') || ' ' || coalesce(isbn, '') || ' ' || coalesce(identifier, '') || ' ' || subjects || ' ' || coalesce(description, '') || ' ' || coalesce(created, '') || ' ' || coalesce(modified, '') FROM docmeta ORDER BY 1",
            "SELECT json_array(hash, title, artists, album, album_artist, track, track_total, disc, disc_total, released, genres, composers, comment, duration_ms) FROM audiometa ORDER BY hash",
            "SELECT hash || ' ' || tag || ' ' || tag_key FROM tags ORDER BY 1",
            "SELECT hash || ' ' || coalesce(taken_at, '') || ' ' || coalesce(lat, '') || ' ' || coalesce(lon, '') FROM corrections ORDER BY 1",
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

    pub fn hash_of(conn: &Connection, path_suffix: &str) -> String {
        conn.query_row(
            "SELECT hash FROM provenance WHERE path LIKE '%' || ?1",
            [path_suffix],
            |r| r.get(0),
        )
        .unwrap()
    }

    fn rebuild(store: &Store, conn: Connection) -> (Connection, ReindexSummary) {
        drop(conn);
        let s = reindex(store, None).unwrap();
        (db::open(&store.index_path()).unwrap(), s)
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

    /// Every file in the store outside `blobs/` and `ocr/`, read whole.
    fn store_files(store: &Store) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut dirs = vec![store.root().to_path_buf()];
        while let Some(d) = dirs.pop() {
            for e in fs::read_dir(&d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    if !p.ends_with("blobs") && !p.ends_with("ocr") {
                        dirs.push(p);
                    }
                } else {
                    out.push((p.clone(), fs::read(&p).unwrap()));
                }
            }
        }
        out
    }

    fn mentions(files: &[(PathBuf, Vec<u8>)], needle: &str) -> Vec<PathBuf> {
        files
            .iter()
            .filter(|(_, b)| b.windows(needle.len()).any(|w| w == needle.as_bytes()))
            .map(|(p, _)| p.clone())
            .collect()
    }

    #[test]
    fn remove_leaves_no_paths_or_text_in_log_or_index() {
        let (dir, store, mut conn) = setup("remove-forget");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let before = store_files(&store);
        assert!(!mentions(&before, "note.txt").is_empty());
        assert!(!mentions(&before, "brown").is_empty());

        remove(&store, &mut conn, &[fox[..8].to_string()], "test", true).unwrap();
        let after = store_files(&store);
        for needle in ["note.txt", "copy.txt", "brown"] {
            assert!(
                mentions(&after, needle).is_empty(),
                "{needle}: {:?}",
                mentions(&after, needle)
            );
        }
        // The tombstone stays, other content is untouched, and the store is consistent.
        assert!(!mentions(&after, &fox).is_empty());
        assert!(!mentions(&after, "other.txt").is_empty());
        assert_eq!(verify(&store, &conn, false).unwrap().problems(), 0);
        let indexed = snapshot(&conn);
        let (conn, s) = rebuild(&store, conn);
        assert!(s.complete());
        assert_eq!(snapshot(&conn), indexed);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_older_castles_index_and_history_are_rebuilt_and_forgotten() {
        let (dir, store, mut conn) = setup("remove-legacy");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let other = hash_of(&conn, "other.txt");
        // What an older castle leaves: it removed `fox` without forgetting its
        // ingests and without `secure_delete`, and removed `other`, which was
        // then ingested again with --allow-removed.
        {
            let mut w = LogWriter::open(&store, "old").unwrap();
            for hash in [&fox, &other] {
                w.append(Record::Remove {
                    seq: 0,
                    hash: hash.clone(),
                    at: 2,
                })
                .unwrap();
            }
            w.append(crate::log::tests::ingest_record(
                &other,
                "old",
                "/y/restored.txt",
                3,
            ))
            .unwrap();
            w.sync().unwrap();
            conn.execute_batch("PRAGMA secure_delete = OFF").unwrap();
            let tx = conn.transaction().unwrap();
            db::remove_blob(&tx, &fox, 2).unwrap();
            db::set_applied(&tx, w.last_seq()).unwrap();
            tx.commit().unwrap();
            conn.pragma_update(None, "user_version", 10).unwrap();
        }
        store.delete(&fox).unwrap();
        assert!(!mentions(&store_files(&store), "brown").is_empty());

        // verify points to reindex, which keeps restored content.
        let s = verify(&store, &conn, false).unwrap();
        let mut both = vec![fox.clone(), other.clone()];
        both.sort();
        assert_eq!(s.history, both);

        // The old index is rebuilt by the next command that writes.
        assert!(needs_rebuild(&store).unwrap());
        let (conn, s) = rebuild(&store, conn);
        assert!(s.complete());
        let files = store_files(&store);
        for needle in ["note.txt", "copy.txt", "brown"] {
            assert!(
                mentions(&files, needle).is_empty(),
                "{needle}: {:?}",
                mentions(&files, needle)
            );
        }
        assert!(!mentions(&files, "restored.txt").is_empty());
        assert!(store.has(&other));
        assert_eq!(verify(&store, &conn, false).unwrap().problems(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn remove_discards_an_abandoned_rebuild() {
        let (dir, store, mut conn) = setup("remove-abandoned");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        // A rebuild interrupted after writing its new index, before the swap.
        fs::copy(store.index_path(), store.root().join(NEW_INDEX)).unwrap();
        assert!(!needs_rebuild(&store).unwrap());
        remove(&store, &mut conn, std::slice::from_ref(&fox), "test", true).unwrap();
        assert!(!store.root().join(NEW_INDEX).exists());
        assert!(mentions(&store_files(&store), "brown").is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn removal_survives_losing_the_index() {
        let (dir, store, mut conn) = setup("remove-index");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        remove(&store, &mut conn, std::slice::from_ref(&fox), "test", true).unwrap();
        drop(conn);
        fs::remove_file(store.index_path()).unwrap();

        // A store with history and no index must be rebuilt, not started afresh.
        assert!(needs_rebuild(&store).unwrap());
        let s = reindex(&store, None).unwrap();
        assert!(s.complete());
        let mut conn = db::open(&store.index_path()).unwrap();
        let again = Options {
            rehash: true,
            ..opts()
        };
        let s = ingest(&store, &mut conn, &[dir.join("src")], &again).unwrap();
        assert_eq!((s.removed, s.new_blobs), (2, 0));
        assert!(!store.has(&fox));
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
        assert_eq!(
            count(
                &conn,
                "SELECT count(*) FROM media WHERE taken_source = 'filename'"
            ),
            1
        );

        // Throw the index away entirely and rebuild it from blobs + log.
        drop(conn);
        for f in with_companions(&store.index_path()) {
            let _ = fs::remove_file(f);
        }
        let s = reindex(&store, None).unwrap();
        assert_eq!((s.blobs, s.missing, s.errors), (2, 0, 0));
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(snapshot(&conn), before);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn corrupt_audio_is_stored_and_dated_by_name() {
        let (dir, store, mut conn) = setup("damaged-audio");
        let file = dir.join("2021-03-04 recording.flac");
        fs::write(&file, b"fLaC\0\0").unwrap();
        let summary = ingest(&store, &mut conn, &[file], &opts()).unwrap();
        assert_eq!((summary.new_blobs, summary.errors), (1, 0));
        let hash = hash_of(&conn, "recording.flac");
        assert!(store.has(&hash));
        assert!(db::audiometa_of(&conn, &hash).unwrap().is_none());
        let info = crate::query::blob_info(&conn, &hash, 0).unwrap();
        assert_eq!(info.kind, "audio");
        assert_eq!(info.taken_at.as_deref(), Some("2021-03-04"));
        assert_eq!(info.taken_source.as_deref(), Some("filename"));
    }

    #[test]
    fn audio_dates_reindex_and_remove() {
        use crate::audio::tests::{flac, mp3};
        let (dir, store, mut conn) = setup("reindex-audio");
        let src = dir.join("src");
        fs::write(src.join("song.flac"), flac()).unwrap();
        for (name, date) in [
            ("2020-01-02 day.mp3", "2019-06-14"),
            ("2020-01-02 year.mp3", "2019"),
            ("month.mp3", "2019-06"),
        ] {
            fs::write(src.join(name), mp3(4, date)).unwrap();
        }
        ingest(&store, &mut conn, &[src], &opts()).unwrap();
        let day = hash_of(&conn, "day.mp3");
        let year = hash_of(&conn, "year.mp3");
        let month = hash_of(&conn, "month.mp3");
        let show = |hash: &str| {
            serde_json::to_value(crate::query::blob_info(&conn, hash, 0).unwrap()).unwrap()
        };
        let a = show(&day);
        assert_eq!(a["taken_at"], "2019-06-14");
        assert_eq!(a["taken_source"], "metadata");
        assert_eq!(a["audio"]["artists"], serde_json::json!(["Ada", "Bea"]));
        assert_eq!(a["audio"]["track_total"], 10);
        let a = show(&year);
        assert_eq!(a["audio"]["released"], "2019");
        assert_eq!(a["taken_at"], "2020-01-02");
        assert_eq!(a["taken_source"], "filename");
        let a = show(&month);
        assert_eq!(a["audio"]["released"], "2019-06");
        assert!(a["taken_at"].is_null());
        let before = snapshot(&conn);
        let (mut conn, _) = rebuild(&store, conn);
        assert_eq!(snapshot(&conn), before);
        let album = "SELECT count(*) FROM text_fts WHERE text_fts MATCH 'album:harbour'";
        assert_eq!(count(&conn, album), 1);
        let song = hash_of(&conn, "song.flac");
        remove(&store, &mut conn, &[day, song], "test", true).unwrap();
        assert_eq!(count(&conn, "SELECT count(*) FROM audiometa"), 2);
        assert_eq!(count(&conn, album), 0);
    }

    #[test]
    fn reindex_reproduces_books_with_and_without_text() {
        let (dir, store, mut conn) = setup("reindex-epub");
        fs::write(
            dir.join("src/2020-01-02 book.epub"),
            crate::epub::tests::epub3(),
        )
        .unwrap();
        fs::write(dir.join("src/locked.epub"), crate::epub::tests::epub3_drm()).unwrap();
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let book = hash_of(&conn, "book.epub");
        let locked = hash_of(&conn, "locked.epub");
        // The publication day beats the name's date.
        let taken: String = conn
            .query_row(
                "SELECT taken_at || ' ' || taken_source FROM media WHERE hash = ?1",
                [&book],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(taken, "2014-03-09 metadata");
        assert_eq!(count(&conn, "SELECT count(*) FROM docmeta"), 2);
        let body_of = |h: &str| -> Option<String> {
            conn.query_row(
                "SELECT t.body FROM text_fts t JOIN blobs b ON b.id = t.rowid WHERE b.hash = ?1",
                [h],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert!(body_of(&book).unwrap().contains("The lamp was lit"));
        assert_eq!(body_of(&locked), None);
        let before = snapshot(&conn);

        drop(conn);
        for f in with_companions(&store.index_path()) {
            let _ = fs::remove_file(f);
        }
        reindex(&store, None).unwrap();
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(snapshot(&conn), before);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reindex_reproduces_office_documents() {
        let (dir, store, mut conn) = setup("reindex-office");
        fs::write(
            dir.join("src/2020-01-02 report.docx"),
            crate::office::tests::docx(),
        )
        .unwrap();
        fs::write(
            dir.join("src/pond.odt"),
            crate::office::tests::odf("application/vnd.oasis.opendocument.text"),
        )
        .unwrap();
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let taken = |name: &str| -> String {
            conn.query_row(
                "SELECT m.taken_at || ' ' || m.taken_source || ' ' || b.kind
                 FROM media m JOIN blobs b ON b.hash = m.hash WHERE m.hash = ?1",
                [hash_of(&conn, name)],
                |r| r.get(0),
            )
            .unwrap()
        };
        // A name's date beats the creation date, as for PDFs.
        assert_eq!(taken("report.docx"), "2020-01-02 filename document");
        assert_eq!(taken("pond.odt"), "2018-07-01T20:15:30 metadata document");
        assert_eq!(count(&conn, "SELECT count(*) FROM docmeta"), 2);
        let found = |q: &str| -> i64 {
            conn.query_row(
                "SELECT count(*) FROM text_fts WHERE text_fts MATCH ?1",
                [q],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(found("footnote"), 1);
        assert_eq!(found("frogs"), 1);
        assert_eq!(found("author:quill"), 1);
        let before = snapshot(&conn);

        drop(conn);
        for f in with_companions(&store.index_path()) {
            let _ = fs::remove_file(f);
        }
        reindex(&store, None).unwrap();
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(snapshot(&conn), before);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A file named by bytes that are not UTF-8, in `dir`; `None` where the
    /// filesystem refuses such names (APFS). Linux filesystems take any
    /// bytes, so there the tests never skip.
    #[cfg(unix)]
    fn non_utf8_file(dir: &Path, name: &[u8], content: &str) -> Option<PathBuf> {
        let path = dir.join(crate::source_path::os_string(name));
        match fs::write(&path, content) {
            Ok(()) => Some(path),
            Err(e) if cfg!(target_os = "linux") => panic!("creating {}: {e}", path.display()),
            Err(_) => None,
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_are_kept_exactly() {
        let (dir, store, mut conn) = setup("non-utf8");
        let src = dir.join("src");
        // Lossily, both names would be "\u{fffd}.txt".
        let Some(ff) = non_utf8_file(&src, b"\xff.txt", "first") else {
            return;
        };
        non_utf8_file(&src, b"\xfe.txt", "second").unwrap();
        // Valid UTF-8 that reads like the text of `ff`: told apart by its bytes.
        // A backslash is no separator on Unix.
        let name = std::ffi::OsStr::new(r"\xFF.txt");
        let literal = src.join(name);
        fs::write(&literal, "literal").unwrap();
        let s = ingest(&store, &mut conn, std::slice::from_ref(&src), &opts()).unwrap();
        assert_eq!((s.processed, s.errors), (6, 0));
        assert_eq!(
            count(
                &conn,
                r"SELECT count(*) FROM provenance WHERE path LIKE '%/\xFF.txt'"
            ),
            2
        );

        let raw = crate::source_path::raw(&ff);
        let (path, hash): (String, String) = conn
            .query_row(
                "SELECT path, hash FROM provenance WHERE raw = ?1",
                [&raw],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(path.ends_with("/\\xFF.txt"), "{path}");
        assert_eq!(fs::read_to_string(store.blob_path(&hash)).unwrap(), "first");
        assert_eq!(
            count(
                &conn,
                "SELECT count(*) FROM provenance WHERE path LIKE '%.txt' AND raw != CAST(path AS BLOB)"
            ),
            2
        );
        let logged = crate::log::read_all(&store).unwrap();
        let hexes: Vec<_> = logged
            .iter()
            .filter_map(|r| match r {
                Record::Ingest { path_hex, .. } => path_hex.clone(),
                _ => None,
            })
            .collect();
        assert_eq!(hexes.len(), 2);
        assert!(hexes.contains(&crate::source_path::to_hex(&raw)));

        // Each is recognized as unchanged by its exact path.
        let s = ingest(&store, &mut conn, std::slice::from_ref(&src), &opts()).unwrap();
        assert_eq!((s.processed, s.unchanged), (0, 6));

        // Each exported under its exact name, side by side.
        let lit: String = conn
            .query_row(
                "SELECT hash FROM provenance WHERE raw = ?1",
                [crate::source_path::raw(&literal)],
                |r| r.get(0),
            )
            .unwrap();
        let out =
            crate::export::export_hashes(&store, &conn, &[hash.clone(), lit], &dir.join("out"))
                .unwrap();
        assert_eq!(
            out,
            [ff.file_name().unwrap(), literal.file_name().unwrap()]
                .map(|n| dir.join("out").join(n))
        );
        assert_eq!(fs::read_to_string(&out[0]).unwrap(), "first");
        assert_eq!(fs::read_to_string(&out[1]).unwrap(), "literal");

        let before = snapshot(&conn);
        let (mut conn, _) = rebuild(&store, conn);
        assert_eq!(snapshot(&conn), before);
        assert_eq!(verify(&store, &conn, false).unwrap().problems(), 0);

        // Removing it leaves neither its text nor its bytes in log or index.
        remove(&store, &mut conn, &[hash], "test", true).unwrap();
        let mut log = String::new();
        for e in fs::read_dir(store.log_dir()).unwrap() {
            log.push_str(&fs::read_to_string(e.unwrap().path()).unwrap());
        }
        assert!(!log.contains(&crate::source_path::to_hex(&raw)), "{log}");
        assert_eq!(
            log.matches(r"\\xFF.txt").count(),
            1,
            "only the literal name: {log}"
        );
        assert_eq!(
            count(
                &conn,
                r"SELECT count(*) FROM provenance WHERE path LIKE '%/\xFF.txt'"
            ),
            1
        );
        let left: i64 = conn
            .query_row(
                "SELECT count(*) FROM provenance WHERE raw = ?1",
                [&raw],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A path an older castle logged lossily is ingested again once, under
    /// its exact bytes, and skipped as unchanged from then on.
    #[cfg(unix)]
    #[test]
    fn lossily_logged_paths_are_logged_exactly_on_the_next_ingest() {
        let (dir, store, mut conn) = setup("non-utf8-legacy");
        let src = dir.join("src");
        let Some(file) = non_utf8_file(&src, b"caf\xe9.txt", "coffee") else {
            return;
        };
        ingest(&store, &mut conn, std::slice::from_ref(&src), &opts()).unwrap();
        // Rewrite its record as an older castle wrote it: lossy, no path_hex.
        let log = store.log_dir().join("test.jsonl");
        let lines: Vec<String> = fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|l| {
                let mut v: serde_json::Value = serde_json::from_str(l).unwrap();
                if v.as_object_mut().unwrap().remove("path_hex").is_some() {
                    v["path"] = file.to_string_lossy().into();
                }
                v.to_string() + "\n"
            })
            .collect();
        fs::write(&log, lines.concat()).unwrap();
        let (mut conn, _) = rebuild(&store, conn);
        let lossy = file.to_string_lossy().into_owned();
        let raw: Vec<u8> = conn
            .query_row(
                "SELECT raw FROM provenance WHERE path = ?1",
                [&lossy],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(raw, lossy.as_bytes());

        let s = ingest(&store, &mut conn, std::slice::from_ref(&src), &opts()).unwrap();
        assert_eq!((s.processed, s.unchanged, s.new_blobs), (1, 3, 0));
        let exact = crate::source_path::raw(&file);
        let hexes = crate::log::read_all(&store)
            .unwrap()
            .into_iter()
            .filter_map(|r| match r {
                Record::Ingest { path_hex, .. } => path_hex,
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(hexes, [crate::source_path::to_hex(&exact)]);
        let s = ingest(&store, &mut conn, std::slice::from_ref(&src), &opts()).unwrap();
        assert_eq!((s.processed, s.unchanged), (0, 4));
        assert_eq!(verify(&store, &conn, false).unwrap().problems(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Two names that are the same as text are exported side by side, where
    /// the filesystem refuses them too, never one over the other.
    #[test]
    fn names_alike_as_text_are_exported_side_by_side() {
        let (dir, store, mut conn) = setup("non-utf8-export");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let other = hash_of(&conn, "other.txt");
        {
            let mut log = crate::log::LogWriter::open(&store, "other").unwrap();
            for (hash, raw) in [(&fox, &b"/x/\xff.txt"[..]), (&other, b"/x/\xfe.txt")] {
                let text = crate::source_path::text(raw);
                log.append(Record::Ingest {
                    seq: 0,
                    hash: hash.clone(),
                    size: 1,
                    device: "other".into(),
                    path_hex: crate::source_path::hex_if_needed(&text, raw),
                    path: text,
                    mtime: None,
                    mtime_ns: None,
                    at: 2,
                })
                .unwrap();
            }
        }
        let (conn, _) = rebuild(&store, conn);
        let out_dir = dir.join("out");
        let out = crate::export::export_hashes(&store, &conn, &[fox, other], &out_dir).unwrap();
        let names: Vec<Vec<u8>> = out
            .iter()
            .map(|p| crate::source_path::raw(Path::new(p.file_name().unwrap())))
            .collect();
        let exact = [b"\xff.txt".to_vec(), b"\xfe.txt".to_vec()];
        let lossy = ["\u{fffd}.txt", "\u{fffd} (1).txt"].map(|n| n.as_bytes().to_vec());
        assert!(names == exact || names == lossy, "{names:?}");
        assert_eq!(fs::read_to_string(&out[0]).unwrap(), "the quick brown fox");
        assert_eq!(fs::read_to_string(&out[1]).unwrap(), "something else");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A non-UTF-8 path logged elsewhere (another device's log) is indexed and
    /// exported exactly, or under its text where the filesystem refuses it.
    #[test]
    fn non_utf8_paths_from_another_device() {
        let (dir, store, mut conn) = setup("non-utf8-log");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let raw = b"/elsewhere/r\xe9sum\xe9.txt";
        let text = crate::source_path::text(raw);
        assert_eq!(text, "/elsewhere/r\\xE9sum\\xE9.txt");
        {
            let mut log = crate::log::LogWriter::open(&store, "other").unwrap();
            log.append(Record::Ingest {
                seq: 0,
                hash: fox.clone(),
                size: 19,
                device: "other".into(),
                path_hex: crate::source_path::hex_if_needed(&text, raw),
                path: text.clone(),
                mtime: None,
                mtime_ns: None,
                at: 2,
            })
            .unwrap();
        }
        let (conn, s) = rebuild(&store, conn);
        assert_eq!(s.errors, 0);
        let indexed: Vec<u8> = conn
            .query_row(
                "SELECT raw FROM provenance WHERE device = 'other' AND path = ?1",
                [&text],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(indexed, raw);
        assert_eq!(verify(&store, &conn, false).unwrap().problems(), 0);

        let out = crate::export::export_hashes(&store, &conn, &[fox], &dir.join("out")).unwrap();
        let name = crate::source_path::raw(Path::new(out[0].file_name().unwrap()));
        assert!(
            name == b"r\xe9sum\xe9.txt" || name == "r\u{fffd}sum\u{fffd}.txt".as_bytes(),
            "{name:?}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn videos_get_capture_metadata_and_dates_from_names() {
        use crate::video::tests::{have_ffmpeg, video_with};
        if !have_ffmpeg() {
            return;
        }
        let (dir, store, mut conn) = setup("videos");
        let src = dir.join("src");
        let tagged = [
            ("creation_time", "2019-06-14T10:30:45Z"),
            ("location", "+38.7223-009.1393/"),
        ];
        video_with(&src, "clip.mp4", &tagged);
        // No tags (ffmpeg writes no creation_time unless asked), so the name
        // dates it.
        video_with(&src, "VID_20150614_123045.mp4", &[]);
        // 3GP, which content sniffing must recognise by its brand.
        let sydney = [
            ("creation_time", "2021-03-02T01:02:03Z"),
            ("location", "-33.8688+151.2093/"),
        ];
        video_with(&src, "phone.3gp", &sydney);
        ingest(&store, &mut conn, &[src], &opts()).unwrap();

        // Found by kind, date and position.
        let found = crate::query::search(
            &conn,
            &crate::query::FindArgs::from(crate::query::FilterArgs {
                kind: Some("video".into()),
                after: Some("2021-03".into()),
                before: Some("2021-04".into()),
                near: Some(crate::query::parse_near("-33.87,151.21").unwrap()),
                radius: 5.0,
                ..Default::default()
            }),
        )
        .unwrap()
        .0;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].mime.as_deref(), Some("video/3gpp"));
        assert!(found[0].paths[0].ends_with("phone.3gp"));

        let media = |suffix: &str| -> (Option<String>, Option<String>, Option<f64>) {
            conn.query_row(
                "SELECT taken_at, taken_source, lat FROM media WHERE hash = ?1",
                [hash_of(&conn, suffix)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
        };
        let (at, source, lat) = media("clip.mp4");
        assert_eq!(at.as_deref(), Some("2019-06-14T10:30:45Z"));
        assert_eq!(source.as_deref(), Some("metadata"));
        assert!((lat.unwrap() - 38.7223).abs() < 1e-9);
        let (at, source, _) = media("VID_20150614_123045.mp4");
        assert_eq!(at.as_deref(), Some("2015-06-14T12:30:45"));
        assert_eq!(source.as_deref(), Some("filename"));

        let s = crate::query::stats_of(&conn).unwrap();
        let v = &s.videos;
        assert_eq!(
            (v.count, v.with_time, v.time_from_name, v.with_gps),
            (3, 3, 1, 2)
        );
        assert_eq!(s.images.with_time, 0, "videos are not counted as photos");

        // A rebuild reproduces both.
        let before = snapshot(&conn);
        let (conn, _) = rebuild(&store, conn);
        assert_eq!(snapshot(&conn), before);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn documents_get_dates_from_pdf_metadata_and_names() {
        use crate::tools::tests::dated_pdf;
        let (dir, store, mut conn) = setup("document-dates");
        let src = dir.join("src/docs");
        fs::create_dir_all(&src).unwrap();
        let pdfinfo = crate::tools::PDFINFO.path().is_some();
        // A name with a date beats the PDF's own.
        fs::write(
            src.join("2018-03-01 lease.pdf"),
            dated_pdf("lease", "D:20190614123045+02'00'"),
        )
        .unwrap();
        fs::write(
            src.join("statement.pdf"),
            dated_pdf("statement", "D:20190614123045Z"),
        )
        .unwrap();
        // Not a PDF: dated by its name only.
        fs::write(src.join("notes 20170102.rtf"), "{\\rtf1 notes}").unwrap();
        ingest(&store, &mut conn, std::slice::from_ref(&src), &opts()).unwrap();

        let media = |conn: &Connection, suffix: &str| -> (Option<String>, Option<String>) {
            conn.query_row(
                "SELECT taken_at, taken_source FROM media WHERE hash = ?1",
                [hash_of(conn, suffix)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .unwrap()
            .unwrap_or_default()
        };
        let some = |at: &str, source: &str| (Some(at.to_string()), Some(source.to_string()));
        assert_eq!(media(&conn, "lease.pdf"), some("2018-03-01", "filename"));
        assert_eq!(
            media(&conn, "notes 20170102.rtf"),
            some("2017-01-02", "filename")
        );
        let statement = if pdfinfo {
            some("2019-06-14T12:30:45Z", "metadata")
        } else {
            (None, None)
        };
        assert_eq!(media(&conn, "statement.pdf"), statement);

        // Found by date, as photos are.
        let in_june_2019 = |conn: &Connection| {
            crate::query::search(
                conn,
                &crate::query::FindArgs::from(crate::query::FilterArgs {
                    kind: Some("document".into()),
                    after: Some("2019-06".into()),
                    before: Some("2019-07".into()),
                    ..Default::default()
                }),
            )
            .unwrap()
            .0
            .len()
        };
        assert_eq!(in_june_2019(&conn), usize::from(pdfinfo));
        let s = crate::query::stats_of(&conn).unwrap();
        assert_eq!(
            (
                s.documents,
                s.documents_with_date,
                s.documents_date_from_name
            ),
            (3, 2 + i64::from(pdfinfo), 2)
        );

        // A dated name ingested later still beats the PDF's date; a dated
        // name after that does not replace the first.
        let more = dir.join("src/more");
        fs::create_dir_all(&more).unwrap();
        fs::copy(
            src.join("statement.pdf"),
            more.join("2016-05-05 statement.pdf"),
        )
        .unwrap();
        ingest(&store, &mut conn, &[more], &opts()).unwrap();
        let later = dir.join("src/later");
        fs::create_dir_all(&later).unwrap();
        fs::copy(
            src.join("statement.pdf"),
            later.join("2015-01-01 statement.pdf"),
        )
        .unwrap();
        ingest(&store, &mut conn, &[later], &opts()).unwrap();
        assert_eq!(
            media(&conn, "/statement.pdf"),
            some("2016-05-05", "filename")
        );
        assert_eq!(in_june_2019(&conn), 0);

        // Timeline and `--sort taken` include documents by their dates.
        let tl = crate::query::timeline(
            &conn,
            &crate::query::FilterArgs {
                kind: Some("document".into()),
                ..Default::default()
            },
            crate::query::Unit::Year,
        )
        .unwrap();
        let periods: Vec<(&str, u64)> = tl
            .buckets
            .iter()
            .map(|b| (b.period.as_str(), b.count))
            .collect();
        assert_eq!(periods, [("2016", 1), ("2017", 1), ("2018", 1)]);
        assert_eq!(tl.undated, 0);
        let (sorted, _) = crate::query::search(
            &conn,
            &crate::query::FindArgs {
                filter: crate::query::FilterArgs {
                    kind: Some("document".into()),
                    ..Default::default()
                },
                sort: crate::query::SortKey::Taken,
                ..Default::default()
            },
        )
        .unwrap();
        let dates: Vec<Option<&str>> = sorted.iter().map(|h| h.taken_at.as_deref()).collect();
        assert_eq!(
            dates,
            [Some("2016-05-05"), Some("2017-01-02"), Some("2018-03-01")]
        );

        // `correct --taken` overrides a document's date while `show` keeps the
        // original in `found`, and resetting restores it.
        let lease_hash = hash_of(&conn, "lease.pdf");
        crate::annotate::correct_cmd(
            &store,
            &mut conn,
            "test",
            &lease_hash,
            &[crate::log::Correction::TakenAt(Some("2020-02-02".into()))],
        )
        .unwrap();
        let info = crate::query::blob_info(&conn, &lease_hash, 100).unwrap();
        assert_eq!(info.taken_at.as_deref(), Some("2020-02-02"));
        assert_eq!(info.taken_source.as_deref(), Some("corrected"));
        let found = info.found.unwrap();
        assert_eq!(found.taken_at.as_deref(), Some("2018-03-01"));
        assert_eq!(found.taken_source.as_deref(), Some("filename"));

        // A rebuild reproduces all of it, corrections included.
        let before = snapshot(&conn);
        let (mut conn, _) = rebuild(&store, conn);
        assert_eq!(snapshot(&conn), before);

        // Resetting the correction restores the filename date.
        crate::annotate::correct_cmd(
            &store,
            &mut conn,
            "test",
            &lease_hash,
            &[crate::log::Correction::TakenAt(None)],
        )
        .unwrap();
        let info = crate::query::blob_info(&conn, &lease_hash, 100).unwrap();
        assert_eq!(info.taken_at.as_deref(), Some("2018-03-01"));
        assert_eq!(info.taken_source.as_deref(), Some("filename"));
        assert!(info.found.is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// An index from before video metadata: current tables, analysis
    /// version 0. Readable as it is in a read-only store; upgraded, with the
    /// videos' metadata, where the store can be written.
    #[cfg(unix)]
    #[test]
    fn stale_index_is_read_as_is_when_read_only_and_upgraded_otherwise() {
        use crate::video::tests::{have_ffmpeg, video_with};
        use std::os::unix::fs::PermissionsExt;
        if !have_ffmpeg() {
            return;
        }
        let (dir, store, mut conn) = setup("stale-index");
        let tags = [("creation_time", "2019-06-14T10:30:45Z")];
        video_with(&dir.join("src"), "clip.mp4", &tags);
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let upgraded = snapshot(&conn);
        // What castle 7 left: version 7, no metadata for videos.
        conn.execute_batch(
            "PRAGMA user_version = 7;
             DELETE FROM media WHERE hash IN (SELECT hash FROM blobs WHERE kind = 'video');",
        )
        .unwrap();
        db::tests::drop_raw_paths(&conn);
        drop(conn);
        assert_eq!(db::state(&store.index_path()).unwrap(), db::State::Stale);
        assert!(needs_rebuild(&store).unwrap());

        // Read-only (as a copy or mount would be): read as it is.
        let root = store.root().to_path_buf();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o500)).unwrap();
        if store.can_write() {
            // Running as root: permissions do not stop writes.
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
            return fs::remove_dir_all(&dir).unwrap();
        }
        let read_only = !rebuild_before_reading(&store).unwrap();
        let conn = crate::read_index(&store);
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(read_only, "a read-only store is not rebuilt");
        let conn = conn.unwrap();
        assert_eq!(count(&conn, "SELECT count(*) FROM blobs"), 3);
        assert_eq!(count(&conn, "SELECT count(*) FROM provenance"), 4);
        drop(conn);
        assert!(!root.read_dir().unwrap().any(|e| {
            let name = e.unwrap().file_name();
            name.to_string_lossy().starts_with(".castle-write-test")
        }));

        // Writable: rebuilt, and the video gets its metadata.
        assert!(rebuild_before_reading(&store).unwrap());
        crate::rebuild_if_needed(&store).unwrap();
        assert_eq!(db::state(&store.index_path()).unwrap(), db::State::Current);
        let conn = db::open_read_only(&store.index_path()).unwrap();
        assert_eq!(snapshot(&conn), upgraded);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failed_replay_keeps_the_old_index() {
        let (dir, store, mut conn) = setup("reindex-bad-log");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let before = snapshot(&conn);
        drop(conn);
        let log = store.log_dir().join("test.jsonl");
        let mut text = fs::read_to_string(&log).unwrap();
        text.push_str("{\"op\":\"remove\",\"hash\":\"abc\",\"at\":1}\n");
        fs::write(&log, text).unwrap();

        assert!(reindex(&store, None).is_err());
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(snapshot(&conn), before);
        assert!(!store.root().join(REBUILDING).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_blobs_keep_the_previous_index() {
        let (dir, store, mut conn) = setup("reindex-unreadable");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let before = snapshot(&conn);
        let fox = hash_of(&conn, "note.txt");
        drop(conn);
        store::make_private(&store.blob_path(&fox), 0o000).unwrap();
        if fs::read(store.blob_path(&fox)).is_ok() {
            return; // running as root
        }
        let s = reindex(&store, None).unwrap();
        assert!(s.kept_old && s.errors == 1);
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(snapshot(&conn), before);
        assert!(!store.root().join("index.sqlite.new").exists());
        store::make_private(&store.blob_path(&fox), 0o400).unwrap();
    }

    /// A stale index is not kept over read errors: kept, it would be rebuilt
    /// by every command and could not be written to.
    #[cfg(unix)]
    #[test]
    fn unreadable_blobs_do_not_keep_a_stale_index() {
        let (dir, store, mut conn) = setup("reindex-unreadable-stale");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        conn.pragma_update(None, "user_version", 7).unwrap();
        db::tests::drop_raw_paths(&conn);
        let fox = hash_of(&conn, "note.txt");
        drop(conn);
        store::make_private(&store.blob_path(&fox), 0o000).unwrap();
        if fs::read(store.blob_path(&fox)).is_ok() {
            return; // running as root
        }
        crate::rebuild_if_needed(&store).unwrap();
        assert_eq!(db::state(&store.index_path()).unwrap(), db::State::Current);
        assert!(!needs_rebuild(&store).unwrap());
        // Writable again: ingest works, and a reindex brings the blob back.
        let mut conn = db::open(&store.index_path()).unwrap();
        assert_eq!(count(&conn, "SELECT count(*) FROM blobs"), 1);
        store::make_private(&store.blob_path(&fox), 0o400).unwrap();
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        drop(conn);
        assert!(reindex(&store, None).unwrap().complete());
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(count(&conn, "SELECT count(*) FROM blobs"), 2);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A reader that cannot rebuild a stale index, for any reason, reads it
    /// as it is; one that cannot rebuild an outdated index fails.
    #[test]
    fn failed_rebuild_falls_back_to_a_stale_index_only() {
        let (dir, store, mut conn) = setup("stale-rebuild-fails");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        conn.pragma_update(None, "user_version", 7).unwrap();
        db::tests::drop_raw_paths(&conn);
        drop(conn);
        // The rebuild's new index cannot be created.
        fs::create_dir(store.root().join("index.sqlite.new")).unwrap();
        assert!(
            rebuild_before_reading(&store).unwrap(),
            "the store is writable"
        );
        crate::rebuild_for_reading(store.root(), true).unwrap();
        assert_eq!(db::state(&store.index_path()).unwrap(), db::State::Stale);
        let conn = crate::read_index(&store).unwrap();
        assert_eq!(count(&conn, "SELECT count(*) FROM blobs"), 2);
        let (name, _) = crate::export::export_name(&store, &conn, &fox).unwrap();
        assert!(name == "note.txt" || name == "copy.txt", "{name:?}");
        let path: String = conn
            .query_row(
                "SELECT path FROM provenance WHERE path LIKE '%note.txt'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let last = db::last_ingest(&conn, "test", path.as_bytes()).unwrap();
        assert_eq!(last.unwrap().2, fox);
        assert!(verify(&store, &conn, false).is_ok());
        drop(conn);

        let rw = rusqlite::Connection::open(store.index_path()).unwrap();
        rw.pragma_update(None, "user_version", 1).unwrap();
        drop(rw);
        assert!(crate::rebuild_for_reading(store.root(), true).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dry_run_replay_does_not_touch_an_outdated_index() {
        let (dir, store, mut conn) = setup("dry-outdated");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        drop(conn);
        assert!(needs_rebuild(&store).unwrap());
        let mut minimal = replay_minimal(&store).unwrap();
        let dry = Options {
            dry_run: true,
            ..opts()
        };
        let s = ingest(&store, &mut minimal, &[dir.join("src")], &dry).unwrap();
        assert_eq!(s.unchanged, 3, "history comes from the log");
        assert_eq!(db::state(&store.index_path()).unwrap(), db::State::Outdated);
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
        store::make_private(&blob, 0o600).unwrap();
        fs::write(&blob, "tampered").unwrap();
        fs::remove_file(store.blob_path(&other)).unwrap();
        let stray_src = dir.join("stray.txt");
        fs::write(&stray_src, "stray").unwrap();
        let stray = store::hash_file(&stray_src).unwrap();
        store.put(&stray_src, &stray).unwrap();

        let quick = verify(&store, &conn, false).unwrap();
        assert_eq!(quick.missing, vec![other.clone()]);
        assert_eq!(quick.unlogged, vec![stray.clone()]);
        assert!(
            quick.corrupt.is_empty(),
            "quick check does not read content"
        );
        let full = verify(&store, &conn, true).unwrap();
        assert_eq!(full.corrupt, vec![fox]);

        // Reindexing cannot paper over the missing blob: it fails, and verify,
        // which checks against the log, still reports it.
        let (conn, s) = rebuild(&store, conn);
        assert_eq!(s.missing, 1);
        assert!(!s.complete());
        assert_eq!(verify(&store, &conn, false).unwrap().missing, vec![other]);

        // A blob moved out of its shard is reported, not silently ignored.
        fs::rename(
            store.blob_path(&stray),
            dir.join("store/blobs").join(&stray),
        )
        .unwrap();
        let moved = verify(&store, &conn, false).unwrap();
        assert_eq!(moved.misplaced.len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn verify_compares_tombstones_and_sources_with_the_log() {
        let (dir, store, mut conn) = setup("verify-index");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        // The same sources logged twice are still one each.
        let again = Options {
            rehash: true,
            ..opts()
        };
        ingest(&store, &mut conn, &[dir.join("src")], &again).unwrap();
        assert_eq!(verify(&store, &conn, false).unwrap().problems(), 0);
        conn.execute("DELETE FROM provenance WHERE path LIKE '%copy.txt'", [])
            .unwrap();
        conn.execute("INSERT INTO removed VALUES (?1, 1)", [&"e".repeat(64)])
            .unwrap();
        // A source only the index has.
        conn.execute(
            "INSERT INTO provenance (device, path, raw, hash, size, first_at, last_at, last_seq)
             SELECT device, '/elsewhere.txt', CAST('/elsewhere.txt' AS BLOB), hash, size,
                    first_at, last_at, last_seq
             FROM provenance LIMIT 1",
            [],
        )
        .unwrap();
        let s = verify(&store, &conn, false).unwrap();
        assert_eq!(s.index_mismatch.len(), 3, "{:?}", s.index_mismatch);
        assert!(
            s.index_mismatch
                .iter()
                .any(|m| m.ends_with(":/elsewhere.txt)")),
            "{:?}",
            s.index_mismatch
        );
    }

    #[cfg(unix)]
    #[test]
    fn verify_tells_unreadable_from_corrupt() {
        let (dir, store, mut conn) = setup("verify-unreadable");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        store::make_private(&store.blob_path(&fox), 0o000).unwrap();
        if fs::read(store.blob_path(&fox)).is_ok() {
            return; // running as root
        }
        let s = verify(&store, &conn, true).unwrap();
        assert!(s.corrupt.is_empty());
        assert_eq!(s.unreadable.len(), 1);
        store::make_private(&store.blob_path(&fox), 0o400).unwrap();
    }

    #[test]
    fn interrupted_removal_and_orphans_can_be_removed() {
        let (dir, store, mut conn) = setup("remove-recovery");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");

        // Removal logged and indexed, but the file deletion never happened.
        let saved = dir.join("saved");
        fs::copy(store.blob_path(&fox), &saved).unwrap();
        remove(&store, &mut conn, std::slice::from_ref(&fox), "test", true).unwrap();
        fs::copy(&saved, store.blob_path(&fox)).unwrap();
        assert_eq!(
            verify(&store, &conn, false).unwrap().not_removed,
            vec![fox.clone()]
        );
        remove(&store, &mut conn, &[fox[..10].to_string()], "test", true).unwrap();
        assert!(!store.has(&fox));

        // A blob stored but never logged: deleted, without a tombstone.
        let stray_src = dir.join("stray.txt");
        fs::write(&stray_src, "stray").unwrap();
        let stray = store::hash_file(&stray_src).unwrap();
        store.put(&stray_src, &stray).unwrap();
        remove(
            &store,
            &mut conn,
            std::slice::from_ref(&stray),
            "test",
            true,
        )
        .unwrap();
        assert!(!store.has(&stray));
        assert_eq!(verify(&store, &conn, true).unwrap().problems(), 0);
        let s = ingest(&store, &mut conn, &[stray_src], &opts()).unwrap();
        assert_eq!(
            (s.new_blobs, s.removed),
            (1, 0),
            "its original can be ingested"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn removing_a_logged_blob_missing_from_the_index_tombstones_it() {
        let (dir, store, mut conn) = setup("remove-lagging-index");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let other = hash_of(&conn, "other.txt");
        // A crash between syncing the log and committing the index.
        conn.execute_batch(&format!(
            "DELETE FROM text_fts WHERE rowid = (SELECT id FROM blobs WHERE hash = '{other}');
             DELETE FROM provenance WHERE hash = '{other}';
             DELETE FROM blobs WHERE hash = '{other}';"
        ))
        .unwrap();
        remove(
            &store,
            &mut conn,
            std::slice::from_ref(&other),
            "test",
            true,
        )
        .unwrap();
        assert!(!store.has(&other));
        assert_eq!(verify(&store, &conn, false).unwrap().problems(), 0);
        let (_, s) = rebuild(&store, conn);
        assert!(s.complete(), "the log no longer expects the blob");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn restore_after_remove_in_the_same_second_survives_replay() {
        let (dir, store, mut conn) = setup("restore-order");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        // Remove under one device name, restore under another whose log sorts first.
        remove(
            &store,
            &mut conn,
            std::slice::from_ref(&fox),
            "zz-host",
            true,
        )
        .unwrap();
        let restore = Options {
            device: "aa-other".into(),
            allow_removed: true,
            rehash: true,
            ..opts()
        };
        ingest(&store, &mut conn, &[dir.join("src/a")], &restore).unwrap();
        let (conn, _) = rebuild(&store, conn);
        assert!(db::has_blob(&conn, &fox).unwrap());
        assert!(db::removed_set(&conn).unwrap().is_empty());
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
