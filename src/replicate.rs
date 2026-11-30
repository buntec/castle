//! `castle replicate`: copy to a second store the log records and blobs it
//! lacks, so that it holds everything this one does (a backup drive, another
//! machine's store). Replicating both ways merges two stores.
//!
//! - A record is missing if the destination has no record with the same
//!   content (`Record::identity`; sequence numbers differ between stores).
//!   Copies keep their log file name (the device) and are numbered after the
//!   destination's own records, in the source's replay order.
//! - History the source has not forgotten yet (records of content from before
//!   its last removal, kept by an older castle) is never copied.
//! - Removals win: records of content the destination removed are not copied,
//!   unless they come after a removal of it that the destination will have:
//!   its own last one, if the source has that too, or one copied now. So
//!   replicating never brings back removed content, only content ingested
//!   again with `--allow-removed` after a removal. Removals themselves are
//!   always copied, so two stores that removed the same content converge.
//! - A removal copied over deletes the blob there and makes its log forget the
//!   content's history, as `remove` does.
//! - Blobs are copied (and hashed again) before the records that name them,
//!   with their kept OCR text; the index is updated last, as for `ingest`.
//!   OCR text for blobs the destination already has goes into the index
//!   first, then into `ocr/`, so an interrupted run copies it again.
//! - The source is a [`Source`]: a store on this machine, or one on another
//!   machine that `castle` there serves over SSH (`remote`). The destination
//!   is always on this machine, so everything written follows the same steps.

use std::collections::{HashMap, HashSet};
use std::fs;

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension};

use crate::db;
use crate::extract::{self, Analysis};
use crate::log::{self, Record};
use crate::maintenance;
use crate::ocr;
use crate::progress::Progress;
use crate::query::human_bytes;
use crate::store::Store;
use crate::tools;

/// The store replicated from: everything `plan` and `run` read of it. Calls
/// take many hashes at once, so that a store at the other end of an SSH
/// connection is asked once, not once per blob.
pub trait Source {
    /// For messages.
    fn name(&self) -> String;
    /// All records with the name of their log file, in replay order.
    fn records(&self) -> Result<Vec<(String, Record)>>;
    /// The blobs it has kept OCR text for.
    fn ocr_hashes(&self) -> Result<HashSet<String>>;
    /// The size of each blob, None if it lacks it.
    fn sizes(&self, hashes: &[String]) -> Result<Vec<Option<u64>>>;
    /// Kept OCR text of each blob, None if there is none.
    fn ocr_texts(&self, hashes: &[String]) -> Result<Vec<Option<String>>>;
    /// Copy blobs into `dest` with `Store::put` (or `put_from`), telling
    /// `done` how many bytes are copied as it goes. Call under `dest`'s exclusive lock.
    fn copy_blobs(&self, hashes: &[String], dest: &Store, done: &mut dyn FnMut(u64)) -> Result<()>;
}

impl Source for Store {
    fn name(&self) -> String {
        self.root().display().to_string()
    }

    fn records(&self) -> Result<Vec<(String, Record)>> {
        log::read_all_with_files(self)
    }

    fn ocr_hashes(&self) -> Result<HashSet<String>> {
        let dir = self.root().join("ocr");
        let mut found = HashSet::new();
        if !dir.is_dir() {
            return Ok(found);
        }
        for entry in walkdir::WalkDir::new(&dir) {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy();
            if entry.file_type().is_file()
                && crate::store::is_hash(&name)
                && entry.path() == self.ocr_path(&name)
            {
                found.insert(name.into_owned());
            }
        }
        Ok(found)
    }

    fn sizes(&self, hashes: &[String]) -> Result<Vec<Option<u64>>> {
        hashes
            .iter()
            .map(|h| match fs::metadata(self.blob_path(h)) {
                Ok(m) if m.is_file() => Ok(Some(m.len())),
                Ok(_) => Ok(None),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e).with_context(|| format!("reading blob {}", &h[..12])),
            })
            .collect()
    }

    fn ocr_texts(&self, hashes: &[String]) -> Result<Vec<Option<String>>> {
        Ok(hashes.iter().map(|h| self.read_ocr(h)).collect())
    }

    fn copy_blobs(&self, hashes: &[String], dest: &Store, done: &mut dyn FnMut(u64)) -> Result<()> {
        for h in hashes {
            let path = self.blob_path(h);
            dest.put(&path, h)
                .with_context(|| format!("copying blob {}", &h[..12]))?;
            done(fs::metadata(&path)?.len());
        }
        Ok(())
    }
}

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
    /// Blobs the destination has that a copied removal deletes.
    pub deletes: usize,
    /// Content live after replicating, with the time of its first ingest
    /// since its last removal (`first_seen` in the index, as `reindex` sets it).
    live: HashMap<String, i64>,
    /// Blobs the destination's own log names but its disk lacks, copied from
    /// the source: its own records of each since its last removal, which the
    /// index lacks (a rebuild leaves out missing blobs).
    lost: HashMap<String, Vec<Record>>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub records: usize,
    pub skipped: usize,
    pub blobs: usize,
    pub bytes: u64,
    pub ocr: usize,
    /// Removed blobs deleted from the destination.
    pub deleted: usize,
}

/// Work out what `dest` lacks of `source`. `None` stands for a destination
/// that does not exist yet. Reads both logs; writes nothing. Fails if the
/// source lacks a blob that would have to be copied.
pub fn plan(source: &dyn Source, dest: Option<&Store>) -> Result<Plan> {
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

    let theirs = source.records()?;
    let mut their_last_remove: HashMap<String, usize> = HashMap::new();
    for (i, (_, r)) in theirs.iter().enumerate() {
        if let Record::Remove { hash, .. } = r {
            their_last_remove.insert(hash.clone(), i);
        }
    }

    let mut plan = Plan::default();
    // Removed content whose records from here on follow a removal the
    // destination will have.
    let mut after_removal: HashSet<String> = HashSet::new();
    let mut copied_removal: HashSet<String> = HashSet::new();
    for (i, (file, r)) in theirs.into_iter().enumerate() {
        let hash = r.hash().to_string();
        if their_last_remove.get(&hash).is_some_and(|&last| i < last) {
            continue;
        }
        let id = r.identity();
        // After a removal the destination lacks, nothing can be there yet,
        // even a record the same as one from before it.
        if let Some(n) = have
            .get_mut(&id)
            .filter(|n| **n > 0 && !copied_removal.contains(&hash))
        {
            *n -= 1;
            if last_remove.get(&hash) == Some(&id) {
                after_removal.insert(hash);
            }
            continue;
        }
        if matches!(r, Record::Remove { .. }) {
            // Copied after everything the destination has.
            after_removal.insert(hash.clone());
            copied_removal.insert(hash);
        } else if last_remove.contains_key(&hash) && !after_removal.contains(&hash) {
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

    let hashes_of = |pick: fn(&Record) -> bool| -> HashSet<String> {
        plan.records
            .iter()
            .filter(|(_, r)| pick(r))
            .map(|(_, r)| r.hash().to_string())
            .collect()
    };
    let ingested = hashes_of(|r| matches!(r, Record::Ingest { .. }));
    let removed = hashes_of(|r| matches!(r, Record::Remove { .. }));
    let mut live: Vec<&String> = plan.live.keys().collect();
    live.sort();
    let lacking: Vec<String> = live
        .iter()
        .filter(|h| !dest.is_some_and(|d| d.has(h)))
        .map(|h| h.to_string())
        .collect();
    let sizes: HashMap<&String, Option<u64>> =
        lacking.iter().zip(source.sizes(&lacking)?).collect();
    let their_ocr = source.ocr_hashes()?;
    for h in live {
        if let Some(size) = sizes.get(h) {
            // The destination's own records of it still count.
            let lost = was_live.contains(h) && !removed.contains(h);
            if let Some(size) = size {
                plan.bytes += size;
                plan.blobs.push(h.clone());
                if lost {
                    plan.lost.insert(h.clone(), Vec::new());
                }
            } else if ingested.contains(h) && !lost {
                bail!(
                    "blob {} is in the log of {} but missing from it; run `castle verify` there",
                    &h[..12],
                    source.name()
                );
            } else {
                // Missing from both: `castle verify` reports it there.
                continue;
            }
        }
        let has_ocr = dest.is_some_and(|d| d.ocr_path(h).is_file());
        if !has_ocr && their_ocr.contains(h) {
            plan.ocr.push(h.clone());
        }
    }
    for h in &removed {
        if !plan.live.contains_key(h) && dest.is_some_and(|d| d.has(h)) {
            plan.deletes += 1;
        }
    }
    for r in &ours {
        if let Some(own) = plan.lost.get_mut(r.hash()) {
            match r {
                Record::Remove { .. } => own.clear(),
                _ => own.push(r.clone()),
            }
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
    if plan.deletes > 0 {
        say!(
            "dry run: would delete {} blobs there that the source removed",
            plan.deletes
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
pub fn run(source: &dyn Source, dest: &Store, conn: &mut Connection) -> Result<Summary> {
    let plan = plan(source, Some(dest))?;
    let mut summary = Summary {
        records: plan.records.len(),
        skipped: plan.skipped,
        blobs: plan.blobs.len(),
        bytes: plan.bytes,
        ..Summary::default()
    };

    // Blobs first, with their OCR text: a record never names a blob the
    // destination lacks.
    dest.clean_tmp()?;
    let bar = Progress::bytes(plan.bytes, "copying");
    source.copy_blobs(&plan.blobs, dest, &mut |n| bar.inc(n))?;
    drop(bar);
    let copying: HashSet<&String> = plan.blobs.iter().collect();
    // OCR text of blobs the destination had: written once it is indexed.
    let mut later = Vec::new();
    for (h, text) in plan.ocr.iter().zip(source.ocr_texts(&plan.ocr)?) {
        let Some(text) = text else {
            continue;
        };
        if copying.contains(h) {
            dest.write_ocr(h, &text)?;
            summary.ocr += 1;
        } else {
            later.push((h.clone(), text));
        }
    }

    let removes = plan
        .records
        .iter()
        .any(|(_, r)| matches!(r, Record::Remove { .. }));
    let records = log::append_copied(dest, plan.records)?;
    apply(dest, conn, &records, &plan.live, &plan.lost, &later)?;
    for (h, text) in &later {
        dest.write_ocr(h, text)?;
        summary.ocr += 1;
    }

    // As `remove` does: the log forgets, then the files go. Also finishes
    // what an interrupted run left: removed blobs still on disk.
    let leftover: Vec<String> = db::removed_set(conn)?
        .into_iter()
        .filter(|h| dest.has(h))
        .collect();
    if removes || !leftover.is_empty() {
        let forgotten = log::forget_removed(dest, &HashSet::new());
        maintenance::discard_abandoned_rebuild(dest)?;
        for h in &leftover {
            if dest.delete(h)? {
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
        say!("deleted {} removed blobs there", summary.deleted);
    }
    Ok(summary)
}

/// Blobs analysed at a time, in parallel, before their records are applied.
const CHUNK: usize = 256;

/// Update the destination's index in one transaction, as a rebuild would
/// build it: blobs it `lost` and got back are indexed with its own records of
/// them, then copied `records` (numbered, in replay order) are applied, then
/// PDFs that get OCR text (`ocr`: hash and text) are analysed again.
fn apply(
    dest: &Store,
    conn: &mut Connection,
    records: &[Record],
    live: &HashMap<String, i64>,
    lost: &HashMap<String, Vec<Record>>,
    ocr: &[(String, String)],
) -> Result<()> {
    if records.is_empty() && lost.is_empty() && ocr.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction()?;
    // Kept OCR text counts only for PDFs without a text layer and photos
    // OCR reads.
    let mut pdfs = Vec::new();
    for (h, text) in ocr {
        let mime: Option<Option<String>> = tx
            .prepare_cached("SELECT mime FROM blobs WHERE hash = ?1")?
            .query_row([h], |r| r.get(0))
            .optional()?;
        if mime.flatten().as_deref().and_then(ocr::source_of).is_some() {
            pdfs.push((h, text));
        }
    }
    // Outlives the analyses below, which may `say!` something.
    let bar = Progress::bar((lost.len() + records.len() + pdfs.len()) as u64, "indexing");

    let mut lost: Vec<(&String, &Vec<Record>)> = lost.iter().collect();
    lost.sort_by_key(|(h, _)| *h);
    for (hash, own) in lost {
        if !db::has_blob(&tx, hash)? {
            let mut analysed = HashMap::new();
            for r in own {
                apply_record(&tx, dest, r, live, &mut analysed)?;
            }
        }
        bar.inc(1);
    }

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
        let mut analysed: HashMap<String, Result<Analysis>> = wanted
            .into_par_iter()
            .map(|h| (h.to_string(), extract::analyze(dest, h, None)))
            .collect();
        for r in chunk {
            apply_record(&tx, dest, r, live, &mut analysed)?;
            bar.inc(1);
        }
    }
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
    if let Some(last) = records.iter().map(Record::seq).max() {
        db::set_applied(&tx, last)?;
    }

    for chunk in pdfs.chunks(CHUNK) {
        let analysed: Vec<(&String, Result<Option<String>>)> = chunk
            .par_iter()
            .map(|(h, text)| (*h, extract::text_with_kept(dest, h, text)))
            .collect();
        for (h, text) in analysed {
            let text = text.with_context(|| format!("analysing blob {}", &h[..12]))?;
            // Only the text: nothing else depends on OCR text.
            db::set_text(&tx, h, text.as_deref())?;
            bar.inc(1);
        }
    }
    drop(bar);
    tx.commit()?;
    Ok(())
}

/// Put one record into the index, as replaying it would. `analysed` holds
/// analyses made ahead of blobs it may need.
fn apply_record(
    tx: &Connection,
    dest: &Store,
    r: &Record,
    live: &HashMap<String, i64>,
    analysed: &mut HashMap<String, Result<Analysis>>,
) -> Result<()> {
    match r {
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
            db::unmark_removed(tx, hash)?;
            if !db::has_blob(tx, hash)? {
                // Like `reindex`: content missing from disk is not indexed.
                if !dest.has(hash) {
                    return Ok(());
                }
                let a = match analysed.remove(hash) {
                    Some(a) => a,
                    None => extract::analyze(dest, hash, None),
                }
                .with_context(|| format!("analysing blob {}", &hash[..12]))?;
                let stored = fs::metadata(dest.blob_path(hash))?.len();
                let first = live.get(hash).copied().unwrap_or(*at);
                db::put_blob(tx, hash, stored, &a, first)?;
            }
            db::add_provenance(
                tx,
                &db::Source {
                    device,
                    path,
                    raw: &crate::source_path::logged(path, path_hex.as_deref()),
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
            if db::has_blob(tx, hash)? {
                db::remove_blob(tx, hash, *at)?;
            } else {
                db::mark_removed(tx, hash, *at)?;
            }
        }
        Record::Tag { hash, .. } | Record::Untag { hash, .. } | Record::Correct { hash, .. } => {
            if db::has_blob(tx, hash)? {
                db::apply_annotation(tx, r)?;
            }
        }
    }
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
        assert_eq!(b.format().unwrap(), crate::store::FORMAT);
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
        assert_eq!(plan(&a, Some(&b)).unwrap().deletes, 1);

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
    fn kept_ocr_text_is_copied_and_indexed() {
        if tools::PDFTOTEXT.path().is_none() {
            return;
        }
        let (dir, a, mut ca) = setup("replicate-ocr");
        // A PDF without a text layer, as a scan is.
        fs::write(
            dir.join("src/a/scan.pdf"),
            crate::tools::tests::minimal_pdf(""),
        )
        .unwrap();
        ingest(&a, &mut ca, &[dir.join("src")], &opts()).unwrap();
        let scan = hash_of(&ca, "scan.pdf");
        let found = |conn: &Connection| {
            count(
                conn,
                "SELECT count(*) FROM text_fts WHERE text_fts MATCH 'recognised'",
            )
        };
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        let mut cb = open(&b);
        run(&a, &b, &mut cb).unwrap();
        assert_eq!(found(&cb), 0);

        // OCR text kept after b got the blob is copied on its own...
        a.write_ocr(&scan, "recognised words").unwrap();
        drop(ca);
        reindex(&a, None).unwrap();
        assert_eq!(found(&open(&a)), 1);
        let s = run(&a, &b, &mut cb).unwrap();
        assert_eq!((s.records, s.ocr), (0, 1));
        assert_eq!(b.read_ocr(&scan).as_deref(), Some("recognised words"));
        assert_eq!(found(&cb), 1);
        rebuilt(&b, cb);

        // ...and with the blob into a new store.
        let c = Store::open_or_create(&dir.join("c")).unwrap();
        let mut cc = open(&c);
        let s = run(&a, &c, &mut cc).unwrap();
        assert_eq!((s.blobs, s.ocr), (3, 1));
        assert_eq!(found(&cc), 1);
        rebuilt(&c, cc);
    }

    #[test]
    fn ocr_text_of_photos_kept_on_demand_is_copied() {
        let (dir, a, mut ca) = setup("replicate-ocr-photo");
        // Its capture time comes from its name, which OCR must not lose.
        image::GrayImage::from_pixel(64, 48, image::Luma([250]))
            .save(dir.join("src/a/IMG_20150614_123045.png"))
            .unwrap();
        ingest(&a, &mut ca, &[dir.join("src")], &opts()).unwrap();
        let photo = hash_of(&ca, "045.png");
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        let mut cb = open(&b);
        run(&a, &b, &mut cb).unwrap();

        // OCRed on demand (`castle ocr`, the web UI) after b got the photo.
        drop(ca);
        let kept = crate::ocr_jobs::keep(&a, &photo, "Pachtvertrag Hofgut", || a.lock_exclusive());
        assert_eq!(kept.unwrap(), crate::ocr_jobs::Kept::Text);
        let found = |conn: &Connection| {
            count(
                conn,
                "SELECT count(*) FROM text_fts WHERE text_fts MATCH 'pachtvertrag'",
            )
        };
        let (ca, _) = rebuilt(&a, open(&a));
        assert_eq!(found(&ca), 1);

        let s = run(&a, &b, &mut cb).unwrap();
        assert_eq!((s.records, s.ocr), (0, 1));
        assert_eq!(b.read_ocr(&photo).as_deref(), Some("Pachtvertrag Hofgut"));
        assert_eq!(found(&cb), 1);
        let taken: String = cb
            .query_row(
                "SELECT taken_source FROM media WHERE hash = ?1",
                [&photo],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(taken, "filename");
        let (cb, _) = rebuilt(&b, cb);
        // Nothing more to copy.
        let mut cb = cb;
        assert_eq!(run(&a, &b, &mut cb).unwrap().ocr, 0);
    }

    #[test]
    fn a_corrupt_source_blob_is_not_copied() {
        let (dir, a, mut ca) = setup("replicate-corrupt");
        ingest(&a, &mut ca, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&ca, "note.txt");
        let path = a.blob_path(&fox);
        crate::store::make_private(&path, 0o600).unwrap();
        fs::write(&path, "the quick brown cat").unwrap();
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        let mut cb = open(&b);
        assert!(run(&a, &b, &mut cb).is_err());
        assert!(!b.has(&fox));
        assert!(log::read_all(&b).unwrap().is_empty());
    }

    #[test]
    fn earlier_ingests_from_elsewhere_set_first_seen() {
        let (dir, a, mut ca) = setup("replicate-first-seen");
        ingest(&a, &mut ca, &[dir.join("src/a")], &opts()).unwrap();
        let fox = hash_of(&ca, "note.txt");
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        let mut cb = open(&b);
        run(&a, &b, &mut cb).unwrap();
        // a learns of an older ingest of the same content.
        drop(ca);
        log::LogWriter::open(&a, "old")
            .unwrap()
            .append(crate::log::tests::ingest_record(
                &fox,
                "old",
                "/old/fox.txt",
                1,
            ))
            .unwrap();
        reindex(&a, None).unwrap();
        run(&a, &b, &mut cb).unwrap();
        let first = |conn: &Connection| {
            count(
                conn,
                &format!("SELECT first_seen FROM blobs WHERE hash = '{fox}'"),
            )
        };
        assert_eq!(first(&cb), 1);
        rebuilt(&b, cb);
    }

    /// A path that is not UTF-8 reaches the other store exactly.
    #[test]
    fn non_utf8_paths_are_replicated_exactly() {
        let (dir, a, mut ca) = setup("replicate-non-utf8");
        ingest(&a, &mut ca, &[dir.join("src/a")], &opts()).unwrap();
        let fox = hash_of(&ca, "note.txt");
        drop(ca);
        let raw = b"/x/caf\xe9.txt";
        let text = crate::source_path::text(raw);
        log::LogWriter::open(&a, "other")
            .unwrap()
            .append(Record::Ingest {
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
        reindex(&a, None).unwrap();
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        let mut cb = open(&b);
        run(&a, &b, &mut cb).unwrap();
        let indexed: Vec<u8> = cb
            .query_row(
                "SELECT raw FROM provenance WHERE device = 'other' AND path = ?1",
                [&text],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(indexed, raw);
        let (cb, _) = rebuilt(&b, cb);
        assert_eq!(verify(&b, &cb, false).unwrap().problems(), 0);
        let mut cb = cb;
        assert_eq!(run(&a, &b, &mut cb).unwrap(), Summary::default());
    }

    #[test]
    fn blobs_the_destination_lost_are_copied_back() {
        let (dir, a, mut ca) = setup("replicate-lost");
        ingest(&a, &mut ca, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&ca, "note.txt");
        tag(&a, &mut ca, "trip", &fox);
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        let mut cb = open(&b);
        run(&a, &b, &mut cb).unwrap();
        // b loses the file; its rebuilt index then lacks it.
        b.delete(&fox).unwrap();
        drop(cb);
        reindex(&b, None).unwrap();
        let mut cb = open(&b);
        let s = run(&a, &b, &mut cb).unwrap();
        assert_eq!((s.records, s.blobs), (0, 1));
        let (cb, _) = rebuilt(&b, cb);
        assert_eq!(verify(&b, &cb, false).unwrap().problems(), 0);
        assert_eq!(count(&cb, "SELECT count(*) FROM tags"), 1);

        // Lost again, while a removed it and ingested it again.
        b.delete(&fox).unwrap();
        remove(&a, &mut ca, &[fox[..8].to_string()], "test", true).unwrap();
        let allow = Options {
            allow_removed: true,
            rehash: true,
            ..opts()
        };
        ingest(&a, &mut ca, &[dir.join("src/a")], &allow).unwrap();
        let mut cb = cb;
        let s = run(&a, &b, &mut cb).unwrap();
        assert_eq!((s.records, s.blobs), (2, 1));
        assert!(b.has(&fox));
        let (cb, _) = rebuilt(&b, cb);
        assert_eq!(verify(&b, &cb, false).unwrap().problems(), 0);
    }

    /// Log a removal of `hash` in `store` at `at` and index it, without
    /// deleting the blob (as an interrupted removal leaves it).
    fn log_removal(store: &Store, conn: &mut Connection, hash: &str, at: i64) {
        let mut w = log::LogWriter::open(store, "elsewhere").unwrap();
        w.append(Record::Remove {
            seq: 0,
            hash: hash.into(),
            at,
        })
        .unwrap();
        w.sync().unwrap();
        db::remove_blob(conn, hash, at).unwrap();
        db::set_applied(conn, w.last_seq()).unwrap();
    }

    #[test]
    fn independent_removals_converge() {
        let (dir, a, mut ca) = setup("replicate-two-removals");
        ingest(&a, &mut ca, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&ca, "note.txt");
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        let mut cb = open(&b);
        run(&a, &b, &mut cb).unwrap();
        // Removed in both, at different times.
        remove(&a, &mut ca, &[fox[..8].to_string()], "test", true).unwrap();
        log_removal(&b, &mut cb, &fox, 7);
        let s = run(&b, &a, &mut ca).unwrap();
        assert_eq!(s.records, 1);
        let s = run(&a, &b, &mut cb).unwrap();
        assert_eq!((s.records, s.deleted), (0, 1));
        assert_eq!(run(&a, &b, &mut cb).unwrap(), Summary::default());
        assert_eq!(run(&b, &a, &mut ca).unwrap(), Summary::default());

        // Ingested again in one: it reaches the other in one run.
        let allow = Options {
            allow_removed: true,
            rehash: true,
            ..opts()
        };
        ingest(&a, &mut ca, &[dir.join("src/a")], &allow).unwrap();
        let s = run(&a, &b, &mut cb).unwrap();
        assert_eq!((s.records, s.blobs, s.skipped), (1, 1, 0));
        for (store, conn) in [(&a, ca), (&b, cb)] {
            let (conn, _) = rebuilt(store, conn);
            assert_eq!(verify(store, &conn, false).unwrap().problems(), 0);
            assert!(store.has(&fox));
        }
    }

    #[test]
    fn content_ingested_again_in_the_same_second_is_copied() {
        let (dir, a, _ca) = setup("replicate-same-second");
        let file = dir.join("src/a/note.txt");
        let fox = crate::store::hash_file(&file).unwrap();
        let ingest = crate::log::tests::ingest_record(&fox, "d", "/x/fox.txt", 5);
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        for store in [&a, &b] {
            store.put(&file, &fox).unwrap();
        }
        // Both had it; a removed it and logged the very same ingest again.
        for (store, records) in [
            (
                &a,
                vec![
                    ingest.clone(),
                    Record::Remove {
                        seq: 0,
                        hash: fox.clone(),
                        at: 5,
                    },
                    ingest.clone(),
                ],
            ),
            (&b, vec![ingest.clone()]),
        ] {
            let mut w = log::LogWriter::open(store, "d").unwrap();
            for r in records {
                w.append(r).unwrap();
            }
        }
        let p = plan(&a, Some(&b)).unwrap();
        assert_eq!(p.records.len(), 2, "{:?}", p.records);
        assert!(p.live.contains_key(&fox));
    }

    #[test]
    fn an_interrupted_removal_is_finished() {
        let (dir, a, mut ca) = setup("replicate-interrupted");
        ingest(&a, &mut ca, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&ca, "note.txt");
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        let mut cb = open(&b);
        run(&a, &b, &mut cb).unwrap();
        // As if a copied removal was logged and indexed, then interrupted.
        log_removal(&b, &mut cb, &fox, 7);
        let s = run(&a, &b, &mut cb).unwrap();
        assert_eq!((s.records, s.deleted), (0, 1));
        assert!(!b.has(&fox));
        let text = fs::read_to_string(b.log_dir().join("test.jsonl")).unwrap();
        assert!(!text.contains("note.txt"), "{text}");
        let (cb, _) = rebuilt(&b, cb);
        assert_eq!(verify(&b, &cb, false).unwrap().problems(), 0);
    }

    #[test]
    fn history_the_source_has_not_forgotten_is_not_copied() {
        let (dir, a, mut ca) = setup("replicate-history");
        ingest(&a, &mut ca, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&ca, "note.txt");
        // A removal as an older castle logged it, keeping the history.
        log_removal(&a, &mut ca, &fox, 7);
        let b = Store::open_or_create(&dir.join("b")).unwrap();
        let mut cb = open(&b);
        let s = run(&a, &b, &mut cb).unwrap();
        assert_eq!((s.records, s.blobs), (2, 1));
        for entry in fs::read_dir(b.log_dir()).unwrap() {
            let text = fs::read_to_string(entry.unwrap().path()).unwrap();
            assert!(!text.contains("note.txt"), "{text}");
        }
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
            // Checked before anything is written.
            let copy = vec![
                ("d.jsonl".to_string(), record.clone()),
                (name.to_string(), record.clone()),
            ];
            assert!(log::append_copied(&store, copy).is_err(), "{name}");
        }
        assert!(log::read_all(&store).unwrap().is_empty());

        // Names differing in case, as on a case-sensitive source: one writer
        // per file wherever they are one, so numbers rise within each file.
        let copy: Vec<(String, Record)> = (0..6)
            .map(|i| {
                let name = if i % 2 == 0 {
                    "Laptop.jsonl"
                } else {
                    "laptop.jsonl"
                };
                (name.to_string(), record.clone())
            })
            .collect();
        log::append_copied(&store, copy).unwrap();
        let seqs: Vec<u64> = log::read_all(&store)
            .unwrap()
            .iter()
            .map(Record::seq)
            .collect();
        assert_eq!(seqs, [1, 2, 3, 4, 5, 6]);
        assert_eq!(log::max_seq(&store).unwrap(), 6);
        for entry in fs::read_dir(store.log_dir()).unwrap() {
            let text = fs::read_to_string(entry.unwrap().path()).unwrap();
            let in_file: Vec<u64> = text
                .lines()
                .map(|l| serde_json::from_str::<Record>(l).unwrap().seq())
                .collect();
            assert!(in_file.is_sorted(), "{in_file:?}");
        }
    }
}
