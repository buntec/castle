//! OCR on demand: `castle ocr` and the OCR jobs of `castle serve`.
//!
//! Only files never OCRed (no kept text in `ocr/`) are OCRed: scanned PDFs,
//! and photos of documents when asked for one by one. Re-OCR is refused:
//! `replicate` copies kept text only to stores that have none, so replicas
//! would keep the old text.
//!
//! OCR runs without the store lock: blobs never change, and OCR writes no
//! files. Only keeping the result takes the exclusive lock, briefly: the
//! text goes into `ocr/` (written to `tmp/`, synced, renamed, as
//! `Store::write_ocr` does), then into the index, which ends up as `reindex`
//! would build it. A file removed or OCRed by someone else meanwhile is
//! left alone, and the result discarded. A crash between the two writes
//! leaves the text kept but not searchable until `castle reindex`.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

use crate::ocr::{self, Source};
use crate::progress::Progress;
use crate::store::{Busy, Store, StoreLock};
use crate::{db, export, extract, source_path};

/// A file that may be OCRed.
#[derive(Clone, Debug)]
pub struct Target {
    pub hash: String,
    pub mime: String,
    pub source: Source,
    /// The name `castle export` would give it.
    pub name: String,
}

/// Why a photo among many is not OCRed.
pub const PHOTO_NOT_ASKED: &str = "a photo: photos are OCRed only when asked for";

/// Whether the file `prefix` names may be OCRed: a PDF without a text layer,
/// or with `images` a photo of a type OCR reads, never OCRed before. Else
/// why not, in words for the user.
pub fn check(
    store: &Store,
    conn: &Connection,
    prefix: &str,
    images: bool,
) -> Result<Target, String> {
    let hash = db::resolve(conn, prefix).map_err(|e| format!("{e:#}"))?;
    let mime: Option<String> = conn
        .query_row("SELECT mime FROM blobs WHERE hash = ?1", [&hash], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|e| e.to_string())?
        .flatten();
    let mime = mime.unwrap_or_default();
    let Some(source) = ocr::source_of(&mime) else {
        return Err(format!(
            "OCR reads only PDFs and photos (JPEG, PNG, TIFF, WebP, BMP, HEIC), not {}",
            if mime.is_empty() { "this file" } else { &mime }
        ));
    };
    if store.ocr_path(&hash).exists() {
        return Err("already OCRed; castle does not OCR a file again \
                    (replicas would keep the text they have)"
            .into());
    }
    match source {
        Source::Pdf if db::has_text(conn, &hash).map_err(|e| e.to_string())? => {
            return Err("has a text layer: nothing to OCR".into());
        }
        Source::Image if !images => return Err(PHOTO_NOT_ASKED.into()),
        _ => {}
    }
    let name = export::export_name(store, conn, &hash)
        .map(|(n, _)| source_path::text(&source_path::raw(std::path::Path::new(&n))))
        .unwrap_or_else(|_| hash.clone());
    Ok(Target {
        hash,
        mime,
        source,
        name,
    })
}

/// What became of a file OCRed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kept {
    /// Text found, kept and indexed.
    Text,
    /// OCR found no text; that is kept too, so it does not run again.
    NoText,
    /// Removed from the store meanwhile: the result was discarded.
    Removed,
    /// OCRed by someone else meanwhile: this result was discarded.
    AlreadyOcred,
}

impl Kept {
    pub fn describe(self) -> &'static str {
        match self {
            Kept::Text => "text found",
            Kept::NoText => "no text found",
            Kept::Removed => "removed from the store meanwhile; the result was discarded",
            Kept::AlreadyOcred => "OCRed by another command meanwhile; this result was discarded",
        }
    }
}

/// Keep `text`, the complete OCR result of `hash`, under the exclusive lock
/// that `lock` takes: in `ocr/`, then in the index.
pub fn keep(
    store: &Store,
    hash: &str,
    text: &str,
    lock: impl FnOnce() -> Result<StoreLock>,
) -> Result<Kept> {
    // What the index gets, worked out before the lock: it runs pdftotext.
    let indexed = match extract::text_with_kept(store, hash, text) {
        Ok(t) => t,
        Err(_) if !store.has(hash) => return Ok(Kept::Removed),
        Err(e) => return Err(e).with_context(|| format!("analysing blob {}", &hash[..12])),
    };
    let _lock = lock()?;
    crate::rebuild_if_needed(store)?;
    let mut conn = db::open(&store.index_path())?;
    if !store.has(hash) || !db::has_blob(&conn, hash)? {
        return Ok(Kept::Removed);
    }
    if store.ocr_path(hash).exists() {
        return Ok(Kept::AlreadyOcred);
    }
    store.write_ocr(hash, text)?;
    (|| -> Result<()> {
        let tx = conn.transaction()?;
        db::set_text(&tx, hash, indexed.as_deref())?;
        tx.commit()?;
        Ok(())
    })()
    .with_context(|| {
        format!(
            "the OCR text of {} is kept, but not indexed; run `castle reindex`",
            &hash[..12]
        )
    })?;
    Ok(if text.trim().is_empty() {
        Kept::NoText
    } else {
        Kept::Text
    })
}

/// OCR `target` (no lock needed) and keep a complete result. Err if OCR
/// failed, entirely or in part, or was cancelled; nothing is kept then.
pub fn run_one(
    store: &Store,
    target: &Target,
    options: &ocr::Options,
    cancel: ocr::Cancel,
    lock: impl FnOnce() -> Result<StoreLock>,
) -> Result<Kept> {
    if !store.has(&target.hash) {
        return Ok(Kept::Removed);
    }
    let r = options.file_text(
        &store.blob_path(&target.hash),
        &target.mime,
        extract::MAX_TEXT,
        cancel,
    );
    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        anyhow::bail!("cancelled");
    }
    if !r.complete {
        if !store.has(&target.hash) {
            return Ok(Kept::Removed);
        }
        match r.problem {
            Some(why) => anyhow::bail!("{why}; nothing was kept"),
            None => anyhow::bail!("OCR failed, entirely or on some page; nothing was kept"),
        }
    }
    keep(store, &target.hash, &r.text, lock)
}

// ---------------------------------------------------------------------------
// castle ocr
// ---------------------------------------------------------------------------

/// `castle ocr`: OCR the files `named` on the command line (photos too) and
/// those `piped` in (photos only with `images`). Fails if any was not OCRed.
pub fn command(
    root: &std::path::Path,
    named: &[String],
    piped: &[String],
    images: bool,
    options: &ocr::Options,
) -> Result<()> {
    let store = Store::open_writable(root)?;
    let mut targets = Vec::new();
    let mut refused = 0;
    {
        let mut lock = store.lock_shared()?;
        if crate::maintenance::rebuild_before_reading(&store)? {
            drop(lock);
            crate::rebuild_for_reading(root, true)?;
            lock = store.lock_shared()?;
        }
        let conn = crate::read_index(&store)?;
        let mut seen = std::collections::HashSet::new();
        // Photos are always checked as asked for, then refused if piped
        // without --images, unless also named.
        let given = named
            .iter()
            .map(|p| (p, true))
            .chain(piped.iter().map(|p| (p, images)));
        for (prefix, asked) in given {
            let checked = check(&store, &conn, prefix, true).and_then(|t| {
                if t.source == Source::Image && !asked && !seen.contains(&t.hash) {
                    Err(PHOTO_NOT_ASKED.to_string())
                } else {
                    Ok(t)
                }
            });
            match checked {
                Ok(t) => {
                    if seen.insert(t.hash.clone()) {
                        targets.push(t);
                    }
                }
                Err(why) => {
                    refused += 1;
                    let hint = if why == PHOTO_NOT_ASKED {
                        " (name it on the command line, or pass --images)"
                    } else {
                        ""
                    };
                    say!("ocr: {prefix}: not OCRed: {why}{hint}");
                }
            }
        }
        drop(conn);
        drop(lock);
    }
    if targets.is_empty() {
        anyhow::bail!("nothing to OCR ({refused} files could not be)");
    }

    say!(
        "OCR of {} files, languages {}",
        targets.len(),
        options.langs
    );
    let bar = Progress::bar(targets.len() as u64, "OCR");
    let results: Vec<Result<Kept>> = targets
        .par_iter()
        .map(|t| {
            let r = run_one(&store, t, options, None, || lock_among_workers(&store));
            match &r {
                Ok(k) => say!("ocr: {} ({}): {}", &t.hash[..12], t.name, k.describe()),
                Err(e) => say!("ocr: {} ({}): failed: {e:#}", &t.hash[..12], t.name),
            }
            bar.inc(1);
            r
        })
        .collect();
    drop(bar);

    let count = |k: Kept| {
        results
            .iter()
            .filter(|r| matches!(r, Ok(x) if *x == k))
            .count()
    };
    let failed = results.iter().filter(|r| r.is_err()).count();
    let discarded = count(Kept::Removed) + count(Kept::AlreadyOcred);
    say!(
        "OCRed {} files: {} with text, {} without{}{}",
        count(Kept::Text) + count(Kept::NoText),
        count(Kept::Text),
        count(Kept::NoText),
        if discarded > 0 {
            format!("; {discarded} discarded (removed or OCRed meanwhile)")
        } else {
            String::new()
        },
        if failed > 0 {
            format!("; {failed} failed")
        } else {
            String::new()
        },
    );
    if failed + refused + discarded > 0 {
        anyhow::bail!(
            "{} of the files given were not OCRed (see above)",
            failed + refused + discarded
        );
    }
    Ok(())
}

/// How long a `castle ocr` thread quietly waits for the others to keep
/// their results before waiting as for another castle process (with a
/// message saying so).
const SIBLING_PATIENCE: Duration = Duration::from_secs(5);

/// The exclusive lock, for a thread of `castle ocr`: its siblings take it
/// too, briefly, and `lock_exclusive` would say another castle process
/// holds it.
fn lock_among_workers(store: &Store) -> Result<StoreLock> {
    let start = Instant::now();
    loop {
        match store.try_lock_exclusive() {
            Err(e) if e.is::<Busy>() && start.elapsed() < SIBLING_PATIENCE => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) if e.is::<Busy>() => return store.lock_exclusive(),
            r => return r,
        }
    }
}

// ---------------------------------------------------------------------------
// Jobs, for castle serve
// ---------------------------------------------------------------------------

/// Jobs waiting at most: more are refused until some have run.
pub const MAX_QUEUED: usize = 500;
/// Finished jobs remembered for the UI, beyond those waiting or running.
const KEEP_FINISHED: usize = 500;
/// How long a finished OCR waits for the store, while another castle
/// command (an ingest) holds it, before giving up.
const LOCK_PATIENCE: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Queued,
    Running,
    /// Text found, kept and searchable.
    Done,
    /// OCR found no text (kept, so it does not run again).
    NoText,
    Failed,
    Cancelled,
}

impl Status {
    fn finished(self) -> bool {
        !matches!(self, Status::Queued | Status::Running)
    }
}

/// A job as the UI sees it.
#[derive(Clone, Debug, Serialize)]
pub struct JobInfo {
    pub id: u64,
    pub hash: String,
    pub name: String,
    /// `pdf` or `image`.
    pub source: &'static str,
    pub lang: String,
    pub status: Status,
    pub error: Option<String>,
}

struct Job {
    info: JobInfo,
    target: Target,
    options: Arc<ocr::Options>,
    cancel: Arc<AtomicBool>,
    /// Its file was removed from the store: not listed, and dropped once
    /// it has stopped running, so the file's name is not kept.
    forgotten: bool,
}

/// Runs a job: what became of it, and why if it failed.
pub type Runner =
    dyn Fn(&Target, &ocr::Options, &AtomicBool) -> (Status, Option<String>) + Send + Sync;

/// OCR jobs: queued, run `workers` at a time in threads of their own,
/// cancellable. In memory only: they end with `serve`.
pub struct Queue {
    state: Mutex<State>,
    wake: Condvar,
    workers: usize,
    runner: Arc<Runner>,
}

#[derive(Default)]
struct State {
    next_id: u64,
    /// In the order submitted: waiting, running and finished.
    jobs: VecDeque<Job>,
    started: bool,
    /// Jobs being run by a worker now.
    running: usize,
    /// `shutdown` was called: workers end, nothing more is queued.
    stopped: bool,
}

impl Queue {
    /// Jobs that OCR files of the store at `root` and keep the results.
    pub fn new(root: PathBuf, workers: usize) -> Arc<Queue> {
        let runner =
            move |t: &Target, o: &ocr::Options, cancel: &AtomicBool| run_job(&root, t, o, cancel);
        Queue::with_runner(workers, Arc::new(runner))
    }

    pub fn with_runner(workers: usize, runner: Arc<Runner>) -> Arc<Queue> {
        Arc::new(Queue {
            state: Mutex::new(State {
                next_id: 1,
                ..State::default()
            }),
            wake: Condvar::new(),
            workers: workers.max(1),
            runner,
        })
    }

    /// Queue OCR of each target, unless one is queued or running for it
    /// already (then that job is returned). Those beyond the cap are
    /// returned as refused, with why.
    pub fn submit(
        self: &Arc<Queue>,
        targets: Vec<Target>,
        options: Arc<ocr::Options>,
    ) -> (Vec<JobInfo>, Vec<(String, String)>) {
        let mut state = self.state.lock().unwrap();
        if !state.started {
            state.started = true;
            for _ in 0..self.workers {
                let queue = Arc::clone(self);
                std::thread::spawn(move || queue.work());
            }
        }
        let mut jobs = Vec::new();
        let mut refused = Vec::new();
        for target in targets {
            if state.stopped {
                refused.push((target.hash, "castle serve is stopping".to_string()));
                continue;
            }
            // Not one being cancelled: a new job waits for it to end.
            if let Some(j) = state.jobs.iter().find(|j| {
                j.info.hash == target.hash
                    && !j.info.status.finished()
                    && !j.cancel.load(Ordering::Relaxed)
            }) {
                jobs.push(j.info.clone());
                continue;
            }
            let queued = state
                .jobs
                .iter()
                .filter(|j| j.info.status == Status::Queued)
                .count();
            if queued >= MAX_QUEUED {
                refused.push((
                    target.hash,
                    format!("the OCR queue is full ({MAX_QUEUED} waiting); try again later"),
                ));
                continue;
            }
            let id = state.next_id;
            state.next_id += 1;
            let info = JobInfo {
                id,
                hash: target.hash.clone(),
                name: target.name.clone(),
                source: match target.source {
                    Source::Pdf => "pdf",
                    Source::Image => "image",
                },
                lang: options.langs.clone(),
                status: Status::Queued,
                error: None,
            };
            jobs.push(info.clone());
            state.jobs.push_back(Job {
                info,
                target,
                options: Arc::clone(&options),
                cancel: Arc::new(AtomicBool::new(false)),
                forgotten: false,
            });
        }
        prune(&mut state.jobs);
        drop(state);
        self.wake.notify_all();
        (jobs, refused)
    }

    /// Every job remembered, oldest first.
    pub fn list(&self) -> Vec<JobInfo> {
        let state = self.state.lock().unwrap();
        state
            .jobs
            .iter()
            .filter(|j| !j.forgotten)
            .map(|j| j.info.clone())
            .collect()
    }

    /// Cancel a job: one waiting does not run, one running stops (its tools
    /// are killed). None if there is no such job.
    pub fn cancel(&self, id: u64) -> Option<JobInfo> {
        let mut state = self.state.lock().unwrap();
        let job = state
            .jobs
            .iter_mut()
            .find(|j| j.info.id == id && !j.forgotten)?;
        match job.info.status {
            Status::Queued => job.info.status = Status::Cancelled,
            Status::Running => job.cancel.store(true, Ordering::Relaxed),
            _ => {}
        }
        let info = job.info.clone();
        prune(&mut state.jobs);
        Some(info)
    }

    /// Cancel every job waiting; returns how many.
    pub fn cancel_waiting(&self) -> usize {
        let mut state = self.state.lock().unwrap();
        let mut n = 0;
        for job in state.jobs.iter_mut() {
            if job.info.status == Status::Queued {
                job.info.status = Status::Cancelled;
                n += 1;
            }
        }
        prune(&mut state.jobs);
        n
    }

    /// Forget the jobs of these files (removed from the store), finished
    /// or not, so that nothing lists their names: one waiting is dropped,
    /// one running is cancelled (its result would be discarded anyway) and
    /// dropped when it stops. Returns how many were waiting or running.
    pub fn forget_hashes(&self, hashes: &HashSet<String>) -> usize {
        let mut state = self.state.lock().unwrap();
        let mut n = 0;
        state.jobs.retain_mut(|job| {
            if !hashes.contains(&job.info.hash) {
                return true;
            }
            match job.info.status {
                Status::Queued => n += 1,
                Status::Running => {
                    n += 1;
                    job.cancel.store(true, Ordering::Relaxed);
                    job.forgotten = true;
                    return true;
                }
                _ => {}
            }
            false
        });
        n
    }

    /// Stop: jobs waiting are cancelled, running ones too (their tools are
    /// killed), and the workers end. Waits up to `patience` for running
    /// jobs to end, so that one keeping its result finishes the write.
    pub fn shutdown(&self, patience: Duration) {
        let mut state = self.state.lock().unwrap();
        state.stopped = true;
        for job in state.jobs.iter_mut() {
            match job.info.status {
                Status::Queued => job.info.status = Status::Cancelled,
                Status::Running => job.cancel.store(true, Ordering::Relaxed),
                _ => {}
            }
        }
        self.wake.notify_all();
        let start = Instant::now();
        while state.running > 0 {
            let left = patience.saturating_sub(start.elapsed());
            if left.is_zero() {
                break;
            }
            state = self.wake.wait_timeout(state, left).unwrap().0;
        }
    }

    /// A worker: runs waiting jobs, one at a time, until `shutdown`.
    fn work(&self) {
        loop {
            let (id, target, options, cancel) = {
                let mut state = self.state.lock().unwrap();
                let job = loop {
                    if state.stopped {
                        return;
                    }
                    if let Some(j) = state
                        .jobs
                        .iter_mut()
                        .find(|j| j.info.status == Status::Queued)
                    {
                        break j;
                    }
                    state = self.wake.wait(state).unwrap();
                };
                job.info.status = Status::Running;
                let job = (
                    job.info.id,
                    job.target.clone(),
                    Arc::clone(&job.options),
                    Arc::clone(&job.cancel),
                );
                state.running += 1;
                job
            };
            // A panic (a decoder's, say) must not end the worker with its
            // job left running: the queue would stall for good.
            let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (self.runner)(&target, &options, &cancel)
            }));
            let (status, error) = ran.unwrap_or_else(|_| {
                (
                    Status::Failed,
                    Some("OCR failed unexpectedly (a bug in castle)".to_string()),
                )
            });
            let status = if cancel.load(Ordering::Relaxed) && status == Status::Failed {
                Status::Cancelled
            } else {
                status
            };
            let mut state = self.state.lock().unwrap();
            if let Some(job) = state.jobs.iter_mut().find(|j| j.info.id == id) {
                job.info.status = status;
                job.info.error = error.filter(|_| status != Status::Cancelled);
            }
            state.jobs.retain(|j| !(j.forgotten && j.info.id == id));
            state.running -= 1;
            prune(&mut state.jobs);
            drop(state);
            // `shutdown` may be waiting for this.
            self.wake.notify_all();
        }
    }
}

/// Forget the oldest finished jobs beyond `KEEP_FINISHED`.
fn prune(jobs: &mut VecDeque<Job>) {
    let mut finished = jobs.iter().filter(|j| j.info.status.finished()).count();
    jobs.retain(|j| {
        if finished > KEEP_FINISHED && j.info.status.finished() {
            finished -= 1;
            false
        } else {
            true
        }
    });
}

/// OCR a file for `serve`, and keep the result: the store lock is waited
/// for (`LOCK_PATIENCE`), not just tried, since the result took a while.
fn run_job(
    root: &std::path::Path,
    target: &Target,
    options: &ocr::Options,
    cancel: &AtomicBool,
) -> (Status, Option<String>) {
    let result = Store::open_writable(root).and_then(|store| {
        run_one(&store, target, options, Some(cancel), || {
            let start = Instant::now();
            loop {
                match store.try_lock_exclusive() {
                    Err(e) if e.is::<Busy>() && start.elapsed() < LOCK_PATIENCE => {
                        if cancel.load(Ordering::Relaxed) {
                            anyhow::bail!("cancelled");
                        }
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    Err(e) if e.is::<Busy>() => anyhow::bail!(
                        "another castle command kept the store busy; nothing was kept, \
                         try again when it has finished"
                    ),
                    r => return r,
                }
            }
        })
    });
    match result {
        Ok(Kept::Text) => (Status::Done, None),
        Ok(Kept::NoText) => (Status::NoText, None),
        Ok(k) => (Status::Failed, Some(k.describe().to_string())),
        Err(e) => (Status::Failed, Some(format!("{e:#}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::tests::{opts, setup};
    use crate::maintenance::tests::{hash_of, snapshot};
    use crate::ocr::tests::real;
    use crate::tools::tests::{scanned_pdf, scanned_png};

    /// A store with a scan, a photo of a document (named after the time it
    /// was taken), a PDF with a text layer and the setup's text files. None
    /// where the OCR tools are missing.
    fn store_with_documents(name: &str) -> Option<(crate::store::tests::TestDir, Store)> {
        real()?;
        let (dir, store, mut conn) = setup(name);
        let work = dir.join("work");
        std::fs::write(
            dir.join("src/scan.pdf"),
            scanned_pdf(&work, "Hofgut").unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.join("src/IMG_20150614_123045.png"),
            scanned_png(&work, "Pachtvertrag").unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.join("src/typed.pdf"),
            crate::tools::tests::minimal_pdf("Mietvertrag"),
        )
        .unwrap();
        crate::ingest::ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        Some((dir, store))
    }

    fn conn(store: &Store) -> Connection {
        db::open(&store.index_path()).unwrap()
    }

    fn found(conn: &Connection, word: &str) -> i64 {
        conn.query_row(
            "SELECT count(*) FROM text_fts WHERE text_fts MATCH ?1",
            [word],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// The index equals what `reindex` builds.
    fn as_rebuilt(store: &Store) {
        let before = snapshot(&conn(store));
        crate::maintenance::reindex(store, None).unwrap();
        assert_eq!(
            before,
            snapshot(&conn(store)),
            "the index differs from a rebuild"
        );
    }

    #[test]
    fn only_files_never_ocred_and_photos_only_when_asked_for() {
        let Some((_dir, store)) = store_with_documents("ocr-cmd") else {
            return;
        };
        let c = conn(&store);
        let (scan, photo) = (hash_of(&c, "scan.pdf"), hash_of(&c, "045.png"));
        let (typed, note) = (hash_of(&c, "typed.pdf"), hash_of(&c, "note.txt"));
        let refusal = |h: &str, images| check(&store, &c, h, images).unwrap_err();
        assert!(refusal(&typed, true).contains("text layer"));
        assert!(refusal(&note, true).contains("not text/plain"));
        assert_eq!(refusal(&photo, false), PHOTO_NOT_ASKED);
        assert!(refusal("ffff", true).contains("no blob matches"));
        assert_eq!(
            check(&store, &c, &scan[..8], false).unwrap().source,
            Source::Pdf
        );
        drop(c);

        // A bulk rebuild with OCR reads the scan, never the photo.
        crate::maintenance::reindex(&store, Some(&real().unwrap())).unwrap();
        assert!(store.read_ocr(&scan).is_some());
        assert!(
            store.read_ocr(&photo).is_none(),
            "photos only when asked for"
        );
        let o = real().unwrap();

        // Piped in without --images: not OCRed, and the command fails.
        let piped = [photo.clone()];
        assert!(command(store.root(), &[], &piped, false, &o).is_err());
        assert!(store.read_ocr(&photo).is_none());
        // Named: OCRed, kept, searchable, and the index as a rebuild has it
        // (the date from its name stays).
        command(store.root(), &[photo[..10].to_string()], &[], false, &o).unwrap();
        assert!(store.read_ocr(&photo).unwrap().contains("Pachtvertrag"));
        assert_eq!(found(&conn(&store), "Pachtvertrag"), 1);
        assert_eq!(
            crate::store::tests::mode(&store.ocr_path(&photo)),
            0o600,
            "kept privately"
        );
        as_rebuilt(&store);

        // Never again: re-OCR is refused, and the text stays.
        store.write_ocr(&scan, "").unwrap();
        let err = command(store.root(), &[photo.clone(), scan.clone()], &[], true, &o);
        assert!(err.is_err());
        assert_eq!(store.read_ocr(&scan).as_deref(), Some(""));
    }

    #[test]
    fn results_for_files_removed_or_ocred_meanwhile_are_discarded() {
        let Some((_dir, store)) = store_with_documents("ocr-meanwhile") else {
            return;
        };
        let mut c = conn(&store);
        let scan = check(&store, &c, &hash_of(&c, "scan.pdf"), false).unwrap();
        let photo = check(&store, &c, &hash_of(&c, "045.png"), true).unwrap();
        let o = real().unwrap();

        // OCRed by another command after the check: its text stays.
        store.write_ocr(&scan.hash, "other").unwrap();
        let kept = run_one(&store, &scan, &o, None, || store.lock_exclusive()).unwrap();
        assert_eq!(kept, Kept::AlreadyOcred);
        assert_eq!(store.read_ocr(&scan.hash).as_deref(), Some("other"));

        // Removed after the check: nothing comes back.
        crate::maintenance::remove(
            &store,
            &mut c,
            std::slice::from_ref(&photo.hash),
            "test",
            true,
        )
        .unwrap();
        drop(c);
        let kept = run_one(&store, &photo, &o, None, || store.lock_exclusive()).unwrap();
        assert_eq!(kept, Kept::Removed);
        assert!(!store.ocr_path(&photo.hash).exists());
        assert_eq!(
            keep(&store, &photo.hash, "x", || store.lock_exclusive()).unwrap(),
            Kept::Removed
        );
        assert!(!store.ocr_path(&photo.hash).exists());
    }

    #[test]
    fn why_ocr_failed_is_said() {
        let Some(o) = real() else {
            return;
        };
        let (dir, store, mut conn) = setup("ocr-why");
        // A PNG signature, then nothing a decoder can read.
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&[0; 64]);
        std::fs::write(dir.join("src/broken.png"), png).unwrap();
        crate::ingest::ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let t = check(&store, &conn, &hash_of(&conn, "broken.png"), true).unwrap();
        drop(conn);
        let err = run_one(&store, &t, &o, None, || store.lock_exclusive()).unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("could not decode the photo"), "{err}");
        assert!(store.read_ocr(&t.hash).is_none());
    }

    #[test]
    fn cancelled_ocr_keeps_nothing() {
        let Some((_dir, store)) = store_with_documents("ocr-cancel") else {
            return;
        };
        let c = conn(&store);
        let scan = check(&store, &c, &hash_of(&c, "scan.pdf"), false).unwrap();
        drop(c);
        let cancel = AtomicBool::new(true);
        let r = run_one(&store, &scan, &real().unwrap(), Some(&cancel), || {
            store.lock_exclusive()
        });
        assert!(format!("{:#}", r.unwrap_err()).contains("cancelled"));
        assert!(store.read_ocr(&scan.hash).is_none());
    }

    fn target(i: usize) -> Target {
        Target {
            hash: format!("{i:064x}"),
            mime: "application/pdf".into(),
            source: Source::Pdf,
            name: format!("{i}.pdf"),
        }
    }

    /// OCR options without tools: the runners below never use them.
    fn options() -> Arc<ocr::Options> {
        Arc::new(ocr::Options::for_tests("eng"))
    }

    fn wait_for(queue: &Queue, id: u64, status: Status) {
        let start = Instant::now();
        while queue.list().iter().find(|j| j.id == id).unwrap().status != status {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "job {id} never got {status:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn jobs_are_queued_capped_and_cancelled() {
        // Each job runs until it is cancelled, or `go` is set.
        let go = Arc::new(AtomicBool::new(false));
        let ran = Arc::new(Mutex::new(Vec::new()));
        let runner = {
            let (go, ran) = (Arc::clone(&go), Arc::clone(&ran));
            move |t: &Target, _: &ocr::Options, cancel: &AtomicBool| {
                ran.lock().unwrap().push(t.hash.clone());
                while !go.load(Ordering::Relaxed) {
                    if cancel.load(Ordering::Relaxed) {
                        return (Status::Failed, Some("cancelled".to_string()));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                (Status::Done, None)
            }
        };
        let queue = Queue::with_runner(1, Arc::new(runner));
        let (jobs, refused) = queue.submit((0..3).map(target).collect(), options());
        assert_eq!((jobs.len(), refused.len()), (3, 0));
        let [first, second, third] = [jobs[0].id, jobs[1].id, jobs[2].id];
        wait_for(&queue, first, Status::Running);
        // One worker: the others wait.
        assert_eq!(queue.list()[1].status, Status::Queued);

        // The same file again gets the job it has.
        let (again, _) = queue.submit(vec![target(1)], options());
        assert_eq!(again[0].id, second);
        assert_eq!(queue.list().len(), 3);

        // Cancelling: a waiting job never runs, a running one stops.
        queue.cancel(second).unwrap();
        assert_eq!(queue.list()[1].status, Status::Cancelled);
        queue.cancel(first).unwrap();
        wait_for(&queue, first, Status::Cancelled);
        assert_eq!(queue.list()[0].error, None);
        wait_for(&queue, third, Status::Running);
        go.store(true, Ordering::Relaxed);
        wait_for(&queue, third, Status::Done);
        assert_eq!(*ran.lock().unwrap(), [target(0).hash, target(2).hash]);
        assert!(queue.cancel(999).is_none());

        // A cancelled file can be queued again.
        let (again, _) = queue.submit(vec![target(1)], options());
        assert_ne!(again[0].id, second);
        wait_for(&queue, again[0].id, Status::Done);
        queue.shutdown(Duration::from_secs(5));
    }

    #[test]
    fn a_file_whose_job_is_being_cancelled_is_queued_anew() {
        // The job ignores cancelling until `go`: it stays running meanwhile.
        let go = Arc::new(AtomicBool::new(false));
        let runner = {
            let go = Arc::clone(&go);
            move |_: &Target, _: &ocr::Options, _: &AtomicBool| {
                while !go.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                (Status::Failed, Some("cancelled".to_string()))
            }
        };
        let queue = Queue::with_runner(1, Arc::new(runner));
        let (jobs, _) = queue.submit(vec![target(0)], options());
        wait_for(&queue, jobs[0].id, Status::Running);
        queue.cancel(jobs[0].id).unwrap();
        let (again, _) = queue.submit(vec![target(0)], options());
        assert_ne!(again[0].id, jobs[0].id);
        assert_eq!(again[0].status, Status::Queued);
        go.store(true, Ordering::Relaxed);
        wait_for(&queue, jobs[0].id, Status::Cancelled);
        queue.shutdown(Duration::from_secs(5));
    }

    #[test]
    fn waiting_jobs_are_cancelled_at_once_and_shutdown_stops_the_rest() {
        let started = Arc::new(AtomicBool::new(false));
        let runner = {
            let started = Arc::clone(&started);
            move |_: &Target, _: &ocr::Options, cancel: &AtomicBool| {
                started.store(true, Ordering::Relaxed);
                while !cancel.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                (Status::Failed, Some("cancelled".to_string()))
            }
        };
        let queue = Queue::with_runner(1, Arc::new(runner));
        let (jobs, _) = queue.submit((0..4).map(target).collect(), options());
        wait_for(&queue, jobs[0].id, Status::Running);
        assert_eq!(queue.cancel_waiting(), 3);
        assert!(
            queue.list()[1..]
                .iter()
                .all(|j| j.status == Status::Cancelled)
        );

        // Stopping cancels the running job and waits for it.
        let start = Instant::now();
        queue.shutdown(Duration::from_secs(10));
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_eq!(queue.list()[0].status, Status::Cancelled);
        let (jobs, refused) = queue.submit(vec![target(9)], options());
        assert!(jobs.is_empty());
        assert!(refused[0].1.contains("stopping"));
    }

    #[test]
    fn jobs_of_removed_files_are_forgotten() {
        // The first file's job finishes at once, the others run until cancelled.
        let runner = |t: &Target, _: &ocr::Options, cancel: &AtomicBool| {
            if t.hash == target(3).hash {
                return (Status::Done, None);
            }
            while !cancel.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            (Status::Failed, Some("cancelled".to_string()))
        };
        let queue = Queue::with_runner(1, Arc::new(runner));
        let (jobs, _) = queue.submit([3, 0, 1, 2].map(target).to_vec(), options());
        wait_for(&queue, jobs[0].id, Status::Done);
        wait_for(&queue, jobs[1].id, Status::Running);
        // A finished one, the running one and one waiting; the other waits on.
        let removed = [3, 0, 2].map(|i| target(i).hash).into_iter().collect();
        assert_eq!(queue.forget_hashes(&removed), 2);
        let ids = || queue.list().iter().map(|j| j.id).collect::<Vec<_>>();
        assert_eq!(ids(), [jobs[2].id]);
        // The running one is dropped once it has stopped, and the next runs.
        wait_for(&queue, jobs[2].id, Status::Running);
        let start = Instant::now();
        while queue.state.lock().unwrap().jobs.len() > 1 {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(ids(), [jobs[2].id]);
        queue.shutdown(Duration::from_secs(5));
    }

    #[test]
    fn the_queue_is_capped() {
        let go = Arc::new(AtomicBool::new(false));
        let runner = {
            let go = Arc::clone(&go);
            move |_: &Target, _: &ocr::Options, _: &AtomicBool| {
                while !go.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                (Status::NoText, None)
            }
        };
        let queue = Queue::with_runner(2, Arc::new(runner));
        let (jobs, _) = queue.submit(vec![target(0), target(1)], options());
        wait_for(&queue, jobs[0].id, Status::Running);
        wait_for(&queue, jobs[1].id, Status::Running);
        let more = (2..MAX_QUEUED + 7).map(target).collect();
        let (jobs, refused) = queue.submit(more, options());
        assert_eq!(jobs.len(), MAX_QUEUED);
        assert_eq!(refused.len(), 5);
        assert!(refused[0].1.contains("queue is full"), "{}", refused[0].1);
        go.store(true, Ordering::Relaxed);
        let last = jobs.last().unwrap().id;
        wait_for(&queue, last, Status::NoText);
        // Finished jobs are remembered, up to a limit, as they finish.
        let (jobs, refused) = queue.submit(
            (1000..1000 + KEEP_FINISHED).map(target).collect(),
            options(),
        );
        assert_eq!((jobs.len(), refused.len()), (KEEP_FINISHED, 0));
        let start = Instant::now();
        while queue.list().iter().any(|j| !j.status.finished()) {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(queue.list().len(), KEEP_FINISHED);
        queue.shutdown(Duration::from_secs(5));
    }
}
