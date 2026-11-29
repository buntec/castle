//! `castle replicate`: copy to a second store the log records and blobs it
//! lacks, so that it holds everything this one does (a backup drive, another
//! machine's store). Replicating both ways merges two stores.
//!
//! - A record is missing if the destination has no record with the same
//!   content (`Record::identity`; sequence numbers differ between stores).
//!   Copies keep their log file name (the device) and are numbered after the
//!   destination's own records, in the source's replay order.
//! - Removals win: records of content the destination removed are not copied,
//!   unless the source has that removal too and they come after it (content
//!   ingested again with `--allow-removed`). So replicating never brings back
//!   removed content, and a removal copied over deletes the blob there and
//!   makes its log forget the content's history, as `remove` does.
//! - Blobs are copied (and hashed again) before the records that name them,
//!   kept OCR text with them; the index is updated last, as for `ingest`.

use std::collections::{HashMap, HashSet};
use std::fs;

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use rusqlite::Connection;

use crate::db;
use crate::extract::{self, Analysis};
use crate::log::{self, Record};
use crate::maintenance;
use crate::progress::Progress;
use crate::query::human_bytes;
use crate::store::Store;
use crate::tools;

/// What replicating would copy.
#[derive(Debug, Default)]
pub struct Plan {
    /// Records to append, with the name of their log file.
    pub records: Vec<(String, Record)>,
    /// Records of content the destination removed, left out.
    pub skipped: usize,
    /// Blobs to copy, and their total size.
    pub blobs: Vec<String>,
    pub bytes: u64,
    /// Blobs whose kept OCR text to copy.
    pub ocr: Vec<String>,
    /// Content live after replicating, with the time of its first ingest
    /// since its last removal (`first_seen` in the index, as `reindex` sets it).
    live: HashMap<String, i64>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub records: usize,
    pub skipped: usize,
    pub blobs: usize,
    pub bytes: u64,
    pub ocr: usize,
    /// Blobs deleted from the destination because the source removed them.
    pub deleted: usize,
}

/// Work out what `dest` lacks of `source`. `None` stands for a destination
/// that does not exist yet. Reads both logs; writes nothing.
pub fn plan(source: &Store, dest: Option<&Store>) -> Result<Plan> {
    let ours = match dest {
        Some(d) => log::read_all(d)?,
        None => Vec::new(),
    };
    let mut have: HashMap<String, usize> = HashMap::new();
    // The destination's last removal of each content it removed.
    let mut last_remove: HashMap<String, String> = HashMap::new();
    for r in &ours {
        let id = r.identity();
        if let Record::Remove { hash, .. } = r {
            last_remove.insert(hash.clone(), id.clone());
        }
        *have.entry(id).or_default() += 1;
    }

    let mut plan = Plan::default();
    // Removed content whose last removal the source has: what follows it in
    // the source came after it, so it is copied.
    let mut after_removal: HashSet<String> = HashSet::new();
    for (file, r) in log::read_all_with_files(source)? {
        let id = r.identity();
        if let Some(n) = have.get_mut(&id).filter(|n| **n > 0) {
            *n -= 1;
            if last_remove.get(r.hash()) == Some(&id) {
                after_removal.insert(r.hash().to_string());
            }
            continue;
        }
        if last_remove.contains_key(r.hash()) && !after_removal.contains(r.hash()) {
            plan.skipped += 1;
            continue;
        }
        plan.records.push((file, r));
    }

    // Replay both, the copies last, as the destination will.
    let step = |live: &mut HashMap<String, i64>, r: &Record| match r {
        Record::Ingest { hash, at, .. } => {
            let first = live.entry(hash.clone()).or_insert(*at);
            *first = (*first).min(*at);
        }
        Record::Remove { hash, .. } => {
            live.remove(hash);
        }
        _ => {}
    };
    for r in &ours {
        step(&mut plan.live, r);
    }
    let was_live: HashSet<String> = plan.live.keys().cloned().collect();
    for (_, r) in &plan.records {
        step(&mut plan.live, r);
    }

    let copied: HashSet<&str> = plan
        .records
        .iter()
        .filter(|(_, r)| matches!(r, Record::Ingest { .. }))
        .map(|(_, r)| r.hash())
        .collect();
    let mut live: Vec<&String> = plan.live.keys().collect();
    live.sort();
    for h in live {
        let there = dest.is_some_and(|d| d.has(h));
        if !there {
            // Content the destination's own log names but its disk lacks
            // is its own problem (`castle verify` there), not copied here.
            if was_live.contains(h) || !copied.contains(h.as_str()) {
                continue;
            }
            if !source.has(h) {
                bail!(
                    "blob {} is in the log of {} but missing from it; run `castle verify` there",
                    &h[..12],
                    source.root().display()
                );
            }
            plan.bytes += fs::metadata(source.blob_path(h))?.len();
            plan.blobs.push(h.clone());
        }
        let has_ocr = dest.is_some_and(|d| d.ocr_path(h).is_file());
        if (there || plan.blobs.last() == Some(h)) && !has_ocr && source.ocr_path(h).is_file() {
            plan.ocr.push(h.clone());
        }
    }
    Ok(plan)
}

/// Print what a plan would do (for a dry run).
pub fn report(plan: &Plan, dest: &Store) {
    if plan.records.is_empty() && plan.blobs.is_empty() && plan.ocr.is_empty() {
        say!("{} is up to date", dest.root().display());
    } else {
        say!(
            "dry run: would copy {} log records, {} blobs ({}) and {} OCR texts to {}",
            plan.records.len(),
            plan.blobs.len(),
            human_bytes(plan.bytes as i64),
            plan.ocr.len(),
            dest.root().display()
        );
    }
    report_skipped(plan.skipped);
}

fn report_skipped(n: usize) {
    if n > 0 {
        say!("left out {n} log records of content the destination removed");
    }
}

/// Copy what `dest` lacks of `source` into it. Call with `dest` under the
/// exclusive lock, `source` under at least the shared one, and `conn` the
/// destination's current index.
pub fn run(source: &Store, dest: &Store, conn: &mut Connection) -> Result<Summary> {
    let plan = plan(source, Some(dest))?;
    let mut summary = Summary {
        records: plan.records.len(),
        skipped: plan.skipped,
        blobs: plan.blobs.len(),
        bytes: plan.bytes,
        ocr: plan.ocr.len(),
        deleted: 0,
    };

    // Blobs first, then their OCR text: a record never names a blob the
    // destination lacks.
    dest.clean_tmp()?;
    let bar = Progress::bar(plan.blobs.len() as u64, "copying");
    for h in &plan.blobs {
        dest.put(&source.blob_path(h), h)
            .with_context(|| format!("copying blob {}", &h[..12]))?;
        bar.inc(1);
    }
    drop(bar);
    for h in &plan.ocr {
        if let Some(text) = source.read_ocr(h) {
            dest.write_ocr(h, &text)?;
        }
    }

    let removes: Vec<String> = plan
        .records
        .iter()
        .filter(|(_, r)| matches!(r, Record::Remove { .. }))
        .map(|(_, r)| r.hash().to_string())
        .collect();
    let records = log::append_copied(dest, plan.records)?;
    apply(dest, conn, &records, &plan.live, &plan.ocr)?;

    // As `remove` does: the log forgets, then the files go.
    if !removes.is_empty() {
        let forgotten = log::forget_removed(dest, &HashSet::new());
        maintenance::discard_abandoned_rebuild(dest)?;
        for h in &removes {
            if !plan.live.contains_key(h) && dest.delete(h)? {
                summary.deleted += 1;
            }
        }
        if let Err(e) = forgotten {
            say!(
                "warn: the log of {} still has the history of removed content \
                 (source paths, tags): {e:#}. `castle reindex` there tries again",
                dest.root().display()
            );
        }
    }
    tools::report_skipped("run `castle reindex` on the destination");

    if summary.records + summary.blobs + summary.ocr == 0 {
        say!("{} is up to date", dest.root().display());
    } else {
        say!(
            "copied {} log records, {} blobs ({}) and {} OCR texts to {}",
            summary.records,
            summary.blobs,
            human_bytes(summary.bytes as i64),
            summary.ocr,
            dest.root().display()
        );
    }
    report_skipped(summary.skipped);
    if summary.deleted > 0 {
        say!(
            "deleted {} blobs there that the source removed",
            summary.deleted
        );
    }
    Ok(summary)
}

/// Blobs analysed at a time, in parallel, before their records are applied.
const CHUNK: usize = 256;

/// Put copied `records` (numbered, in replay order) into the destination's
/// index, as a rebuild would: blobs not indexed yet are analysed, tags and
/// corrections count only for live content. Blobs that got OCR text (`ocr`)
/// are analysed again.
fn apply(
    dest: &Store,
    conn: &mut Connection,
    records: &[Record],
    live: &HashMap<String, i64>,
    ocr: &[String],
) -> Result<()> {
    let Some(last) = records.iter().map(Record::seq).max() else {
        if ocr.is_empty() {
            return Ok(());
        }
        return reanalyze(dest, conn, ocr);
    };
    let tx = conn.transaction()?;
    let bar = Progress::bar(records.len() as u64, "indexing");
    for chunk in records.chunks(CHUNK) {
        // Analysed ahead, in parallel: the content this chunk ingests that
        // the index lacks.
        let mut wanted: Vec<&str> = Vec::new();
        for r in chunk {
            if let Record::Ingest { hash, .. } = r
                && !wanted.contains(&hash.as_str())
                && !db::has_blob(&tx, hash)?
                && dest.has(hash)
            {
                wanted.push(hash);
            }
        }
        let mut analysed: HashMap<&str, Result<Analysis>> = wanted
            .into_par_iter()
            .map(|h| (h, extract::analyze(dest, h, None)))
            .collect();
        for r in chunk {
            match r {
                Record::Ingest {
                    seq,
                    hash,
                    size,
                    device,
                    path,
                    mtime,
                    mtime_ns,
                    at,
                } => {
                    db::unmark_removed(&tx, hash)?;
                    if !db::has_blob(&tx, hash)? {
                        // Like `reindex`: content missing from disk is not indexed.
                        if !dest.has(hash) {
                            continue;
                        }
                        let a = match analysed.remove(hash.as_str()) {
                            Some(a) => a,
                            None => extract::analyze(dest, hash, None),
                        }
                        .with_context(|| format!("analysing blob {}", &hash[..12]))?;
                        let stored = fs::metadata(dest.blob_path(hash))?.len();
                        db::put_blob(
                            &tx,
                            hash,
                            stored,
                            &a,
                            live.get(hash).copied().unwrap_or(*at),
                        )?;
                    }
                    db::add_provenance(
                        &tx,
                        &db::Source {
                            device,
                            path,
                            hash,
                            size: *size,
                            mtime: *mtime,
                            mtime_ns: *mtime_ns,
                            at: *at,
                            seq: *seq,
                        },
                    )?;
                }
                Record::Remove { hash, at, .. } => {
                    if db::has_blob(&tx, hash)? {
                        db::remove_blob(&tx, hash, *at)?;
                    } else {
                        db::mark_removed(&tx, hash, *at)?;
                    }
                }
                Record::Tag { hash, .. }
                | Record::Untag { hash, .. }
                | Record::Correct { hash, .. } => {
                    if db::has_blob(&tx, hash)? {
                        db::apply_annotation(&tx, r)?;
                    }
                }
            }
            bar.inc(1);
        }
    }
    drop(bar);
    // Copies may bring earlier ingests of content the index has.
    let ingested: HashSet<&str> = records
        .iter()
        .filter(|r| matches!(r, Record::Ingest { .. }))
        .map(Record::hash)
        .collect();
    for hash in ingested {
        if let Some(first) = live.get(hash) {
            db::set_first_seen(&tx, hash, *first)?;
        }
    }
    db::set_applied(&tx, last)?;
    tx.commit()?;
    reanalyze(dest, conn, ocr)
}

/// Analyse blobs again (they got OCR text) and update the index.
fn reanalyze(dest: &Store, conn: &mut Connection, hashes: &[String]) -> Result<()> {
    let tx = conn.transaction()?;
    for h in hashes {
        if !db::has_blob(&tx, h)? {
            continue;
        }
        let a = extract::analyze(dest, h, None)
            .with_context(|| format!("analysing blob {}", &h[..12]))?;
        let stored = fs::metadata(dest.blob_path(h))?.len();
        db::put_blob(&tx, h, stored, &a, 0)?;
        db::refill_dates_from_names(&tx, h)?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotate;
    use crate::ingest::tests::{count, opts, setup};
    use crate::ingest::{Options, ingest};
    use crate::log::Correction;
    use crate::maintenance::tests::{hash_of, snapshot};
    use crate::maintenance::{reindex, remove, verify};

    fn open(store: &Store) -> Connection {
        db::open(&store.index_path()).unwrap()
    }

    /// The index `reindex` builds from the store's blobs and log.
    fn rebuilt(store: &Store, conn: Connection) -> (Connection, Vec<String>) {
        let before = snapshot(&conn);
        drop(conn);
        reindex(store, None).unwrap();
        let conn = open(store);
        assert_eq!(before, snapshot(&conn), "the index differs from a rebuild");
        (conn, before)
    }

    fn tag(store: &Store, conn: &mut Connection, t: &str, hash: &str) {
        let records = annotate::tag_records(conn, t, &[hash.to_string()], true).unwrap();
        annotate::record(store, conn, "test", &records).unwrap();
    }

    /// Everything but sequence numbers, which are each store's own.
    fn without_seqs(conn: &Connection) -> Vec<String> {
        let mut rows: Vec<String> = snapshot(conn)
            .into_iter()
            .filter(|r| !r.contains('/'))
            .collect();
        let mut stmt = conn
            .prepare("SELECT device || ' ' || path || ' ' || hash FROM provenance ORDER BY 1")
            .unwrap();
        rows.extend(
            stmt.query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .map(Result::unwrap),
        );
        rows
    }

    #[test]
    fn copies_everything_into_a_new_store_once() {
        let (dir, a, mut ca) = setup("replicate-new");
        ingest(&a, &mut ca, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&ca, "note.txt");
        tag(&a, &mut ca, "Lisbon 2019", &fox);
        let records = annotate::correct_records(
            &ca,
            &fox,
            &[Correction::TakenAt(Some("2019-06-14T12:30:00".into()))],
        )
        .unwrap();
        annotate::record(&a, &mut ca, "test", &records).unwrap();

        let dry = plan(&a, None).unwrap();
        assert_eq!((dry.records.len(), dry.blobs.len(), dry.bytes), (5, 2, 33));
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        let mut cb = open(&b);
        let s = run(&a, &b, &mut cb).unwrap();
        assert_eq!((s.records, s.blobs, s.bytes, s.skipped), (5, 2, 33, 0));
        assert_eq!(b.list_blobs().unwrap().blobs, a.list_blobs().unwrap().blobs);
        assert_eq!(fs::read(b.blob_path(&fox)).unwrap(), b"the quick brown fox");
        assert_eq!(b.format().unwrap(), crate::store::FORMAT_ANNOTATIONS);
        // Records keep their log file.
        assert!(b.log_dir().join("test.jsonl").is_file());
        assert_eq!(without_seqs(&cb), without_seqs(&ca));
        let (cb, _) = rebuilt(&b, cb);
        assert_eq!(verify(&b, &cb, true).unwrap().problems(), 0);

        // Nothing is missing either way now.
        let mut cb = cb;
        assert_eq!(run(&a, &b, &mut cb).unwrap(), Summary::default());
        assert_eq!(run(&b, &a, &mut ca).unwrap(), Summary::default());
        assert_eq!(count(&cb, "SELECT count(*) FROM tags"), 1);
    }

    #[test]
    fn two_stores_merge_both_ways() {
        let (dir, a, mut ca) = setup("replicate-merge");
        ingest(&a, &mut ca, &[dir.join("src/a")], &opts()).unwrap();
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        let mut cb = open(&b);
        let other = Options {
            device: "other".into(),
            ..opts()
        };
        // The same content from another path, and content only b has.
        ingest(&b, &mut cb, &[dir.join("src/b")], &other).unwrap();
        let fox = hash_of(&ca, "note.txt");
        let else_ = hash_of(&cb, "other.txt");
        tag(&a, &mut ca, "trip", &fox);
        tag(&b, &mut cb, "Trip", &fox);
        tag(&b, &mut cb, "misc", &else_);

        let s = run(&a, &b, &mut cb).unwrap();
        assert_eq!((s.records, s.blobs), (2, 0));
        let s = run(&b, &a, &mut ca).unwrap();
        assert_eq!((s.records, s.blobs), (4, 1));
        assert_eq!(without_seqs(&ca).len(), without_seqs(&cb).len());
        assert_eq!(a.list_blobs().unwrap().blobs, b.list_blobs().unwrap().blobs);
        for (store, conn) in [(&a, ca), (&b, cb)] {
            let (conn, _) = rebuilt(store, conn);
            assert_eq!(verify(store, &conn, false).unwrap().problems(), 0);
            assert_eq!(count(&conn, "SELECT count(*) FROM provenance"), 3);
            assert_eq!(count(&conn, "SELECT count(*) FROM tags"), 2);
        }
    }

    #[test]
    fn removals_win_and_are_carried_over() {
        let (dir, a, mut ca) = setup("replicate-remove");
        ingest(&a, &mut ca, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&ca, "note.txt");
        tag(&a, &mut ca, "trip", &fox);
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        let mut cb = open(&b);
        run(&a, &b, &mut cb).unwrap();
        // b tags it meanwhile, unaware of the removal.
        tag(&b, &mut cb, "later", &fox);
        remove(&a, &mut ca, &[fox[..8].to_string()], "test", true).unwrap();

        // b still has the history a forgot: it does not bring it back.
        let s = run(&b, &a, &mut ca).unwrap();
        assert_eq!((s.records, s.blobs, s.skipped), (0, 0, 4));
        assert!(!a.has(&fox));
        assert!(db::removed_set(&ca).unwrap().contains(&fox));
        let (ca, _) = rebuilt(&a, ca);

        // The removal goes to b, which deletes the blob and forgets its history.
        let s = run(&a, &b, &mut cb).unwrap();
        assert_eq!((s.records, s.deleted), (1, 1));
        assert!(!b.has(&fox));
        assert!(!b.ocr_path(&fox).exists());
        for entry in fs::read_dir(b.log_dir()).unwrap() {
            let text = fs::read_to_string(entry.unwrap().path()).unwrap();
            assert!(
                !text.contains("note.txt") && !text.contains("trip"),
                "{text}"
            );
        }
        let (cb, _) = rebuilt(&b, cb);
        assert_eq!(verify(&b, &cb, false).unwrap().problems(), 0);
        assert_eq!(
            count(
                &cb,
                "SELECT count(*) FROM text_fts WHERE text_fts MATCH 'fox'"
            ),
            0
        );
        assert_eq!(without_seqs(&ca), without_seqs(&cb));

        // Ingested again where it was removed: that copy is replicated.
        let mut ca = ca;
        let allow = Options {
            allow_removed: true,
            rehash: true,
            ..opts()
        };
        ingest(&a, &mut ca, &[dir.join("src/a")], &allow).unwrap();
        let mut cb = cb;
        let s = run(&a, &b, &mut cb).unwrap();
        assert_eq!((s.records, s.blobs), (1, 1));
        assert!(b.has(&fox));
        let (cb, _) = rebuilt(&b, cb);
        assert_eq!(verify(&b, &cb, false).unwrap().problems(), 0);
        assert!(db::removed_set(&cb).unwrap().is_empty());
    }

    #[test]
    fn kept_ocr_text_is_copied() {
        let (dir, a, mut ca) = setup("replicate-ocr");
        ingest(&a, &mut ca, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&ca, "note.txt");
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        let mut cb = open(&b);
        run(&a, &b, &mut cb).unwrap();
        // OCR text kept after b got the blob is copied on its own.
        a.write_ocr(&fox, "recognised words").unwrap();
        let s = run(&a, &b, &mut cb).unwrap();
        assert_eq!((s.records, s.ocr), (0, 1));
        assert_eq!(b.read_ocr(&fox).as_deref(), Some("recognised words"));
        rebuilt(&b, cb);
    }

    #[test]
    fn a_source_missing_a_logged_blob_copies_nothing() {
        let (dir, a, mut ca) = setup("replicate-missing");
        ingest(&a, &mut ca, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&ca, "note.txt");
        a.delete(&fox).unwrap();
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        let mut cb = open(&b);
        let err = run(&a, &b, &mut cb).unwrap_err().to_string();
        assert!(err.contains("missing"), "{err}");
        assert!(b.list_blobs().unwrap().blobs.is_empty());
        assert!(log::read_all(&b).unwrap().is_empty());
    }

    #[test]
    fn copies_go_to_plain_log_names_only() {
        let dir = crate::store::tests::temp_dir("replicate-names");
        let store = Store::open_or_create(&dir.join("s")).unwrap();
        let record = crate::log::tests::ingest_record(&"a".repeat(64), "d", "/x", 1);
        for name in ["../escape.jsonl", "d.txt", "a/b.jsonl"] {
            let copy = vec![(name.to_string(), record.clone())];
            assert!(log::append_copied(&store, copy).is_err(), "{name}");
        }
        assert!(log::read_all(&store).unwrap().is_empty());
    }
}
