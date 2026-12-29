//! `castle ingest`: copy files into the store, record them in the log, index them.
//! Runs under the store's exclusive lock.
//!
//! Order of writes per file, so that a crash never loses data and never leaves a
//! log record without its blob: blob (copied, synced, verified, renamed, with
//! every new directory entry synced) → log record (synced) → index. A crash can
//! at worst leave a blob without a log record, which `castle verify` reports.
//! Tags (`--tag`) are log records too, written after the blob's ingest record,
//! in the same log sync and index transaction.

use std::collections::HashSet;
use std::fs;
use std::io::{self, IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use rusqlite::Connection;
use walkdir::{DirEntry, WalkDir};

use crate::extract::{self, Analysis};
use crate::log::{LogWriter, Record};
use crate::progress::Progress;
use crate::store::{self, Put, Store};
use crate::{annotate, dataless, db, ocr, source_path, tools};

/// Skipped by default: Syncthing internals and OS litter.
const DEFAULT_EXCLUDES: &[&str] = &[".stfolder", ".stversions", ".stignore", ".DS_Store"];
/// Index transaction size; the log is synced before each commit.
const BATCH: u64 = 5000;
/// Piped or redirected, a count is printed every this many files.
const COUNT_EVERY: u64 = 500;
/// Results the workers may hold for the writer. Small in tests, so the channel
/// fills up quickly.
const QUEUE: usize = if cfg!(test) { 2 } else { 256 };

pub struct Options {
    pub device: String,
    pub root_path: Option<PathBuf>,
    pub rehash: bool,
    pub skip_dups: bool,
    pub tag_dups: bool,
    pub exclude: Vec<String>,
    pub dry_run: bool,
    pub allow_removed: bool,
    /// OCR new PDFs that have no text layer.
    pub ocr: Option<ocr::Options>,
    /// Tags for new content and, when enabled, existing content.
    pub tags: Vec<String>,
}

impl Options {
    fn tag_existing(&self) -> bool {
        !self.skip_dups || self.tag_dups
    }

    /// For known content, keep refreshing an existing source's size and mtime.
    /// Only a new source would add a copy to `castle dups`.
    fn skip_duplicate(&self, conn: &Connection, raw: &[u8], hash: &str) -> Result<bool> {
        Ok(self.skip_dups && !db::has_source(conn, &self.device, raw, hash)?)
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    /// Files hashed in this run.
    pub processed: u64,
    /// Files skipped: the same path was ingested before with this size and mtime,
    /// and its content is still in the store.
    pub unchanged: u64,
    /// Content copied into the store (or that would be, in a dry run).
    pub new_blobs: u64,
    pub new_bytes: u64,
    /// Files whose content the store already had.
    pub known: u64,
    /// Of `known`, duplicate files whose paths were left out.
    pub skipped_dups: u64,
    /// Files skipped because their content was removed from the store before.
    pub removed: u64,
    /// Files or directories that could not be read or stored.
    pub errors: u64,
    /// Of `errors`, files stored only in iCloud that could not be downloaded.
    pub not_downloaded: u64,
    /// New PDFs indexed without text (see `extract::is_pdf_without_text`).
    pub pdfs_without_text: usize,
    /// Blobs that gained at least one tag of `Options::tags` (or would, in a
    /// dry run).
    pub tagged: u64,
    /// Blobs handled that had all of them already.
    pub already_tagged: u64,
    /// The tags of `Options::tags` as they are written: in the store's
    /// spelling if it had the tag (`Family` for `--tag FAMILY`).
    pub tags: Vec<String>,
}

/// What a worker reports for one source: the outcome, the size and mtime that
/// belong to the stored bytes, and whether the source changed meanwhile.
type Processed = (Outcome, Stat, bool);

struct Candidate {
    /// The real file to stat, hash and copy.
    path: PathBuf,
    /// Only allocated with `--root-path`.
    rewritten: Option<PathBuf>,
}

impl Candidate {
    fn new(path: PathBuf, root_path: Option<&Path>) -> Result<Self> {
        let rewritten = match root_path {
            Some(dir) => Some(Path::new("/").join(below_root(&path, dir)?)),
            None => None,
        };
        Ok(Self { path, rewritten })
    }

    fn recorded(&self) -> &Path {
        self.rewritten.as_deref().unwrap_or(&self.path)
    }
}

fn below_root<'a>(path: &'a Path, dir: &Path) -> Result<&'a Path> {
    path.strip_prefix(dir).ok().with_context(|| {
        format!(
            "{} is outside --root-path {}",
            path.display(),
            dir.display()
        )
    })
}

/// What `walk` found: files to hash, and the content of those skipped as
/// unchanged (one hash per file), if collected: only tags need it.
struct Walked {
    candidates: Vec<Candidate>,
    unchanged: Option<Vec<String>>,
}

/// The running tally shown next to the progress bar.
fn progress_message(s: &Summary, dry_run: bool) -> String {
    let verb = if dry_run { "new" } else { "stored" };
    let mut msg = format!(
        " · {verb} {} ({})",
        s.new_blobs,
        crate::query::human_bytes(s.new_bytes as i64)
    );
    if s.skipped_dups > 0 {
        msg.push_str(&format!(", duplicates skipped: {}", s.skipped_dups));
    }
    if s.errors > 0 {
        msg.push_str(&format!(", {} errors", s.errors));
    }
    msg
}

/// Size and mtime of a source, as observed while ingesting it.
#[derive(Clone, Copy, PartialEq)]
struct Stat {
    size: u64,
    mtime_ns: Option<i64>,
}

impl Stat {
    fn of(path: &Path) -> Result<Stat> {
        let md = fs::metadata(path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Stat {
            size: md.len(),
            mtime_ns: md.modified().ok().and_then(unix_nanos),
        })
    }
}

enum Outcome {
    /// Copied into the store and analysed.
    Stored(String, Box<Analysis>),
    /// The store already had it.
    Known(String),
    /// Hashed without writing. The writer decides whether to record a path.
    DryRun { hash: String, on_disk: bool },
    /// Content was removed before; skipped.
    Removed(String),
}

/// Append the NUL-separated paths to the command-line arguments, byte for byte.
pub fn read_paths(file: &Path, paths: &mut Vec<PathBuf>) -> Result<()> {
    let bytes = if file.as_os_str() == "-" {
        if io::stdin().is_terminal() {
            bail!("pipe NUL-separated paths to standard input for --paths-from -");
        }
        let mut bytes = Vec::new();
        io::stdin()
            .lock()
            .read_to_end(&mut bytes)
            .context("reading --paths-from stdin")?;
        bytes
    } else {
        fs::read(file).with_context(|| format!("reading --paths-from {}", file.display()))?
    };
    for entry in bytes.split(|&b| b == 0).filter(|entry| !entry.is_empty()) {
        paths.push(PathBuf::from(source_path::os_string(entry)));
    }
    Ok(())
}

pub fn report_counts(s: &Summary, dry_run: bool) {
    let verb = if dry_run { "would store" } else { "stored" };
    let paths = match s.skipped_dups {
        0 => String::new(),
        1 => " (1 path not recorded)".into(),
        n => format!(" ({n} paths not recorded)"),
    };
    say!(
        "{}: {} files processed: {verb} {} new ({}), {} already in store{paths}; \
         {} unchanged since last ingest; {} previously removed; {} errors",
        if dry_run { "dry run" } else { "done" },
        s.processed,
        s.new_blobs,
        crate::query::human_bytes(s.new_bytes as i64),
        s.known,
        s.unchanged,
        s.removed,
        s.errors
    );
}

/// Ingest and print a summary. Fails if any file could not be ingested; files
/// that were stored stay stored.
pub fn run(store: &Store, conn: &mut Connection, roots: &[PathBuf], opts: &Options) -> Result<()> {
    let s = ingest(store, conn, roots, opts)?;
    report_counts(&s, opts.dry_run);
    if !s.tags.is_empty() {
        let tags: Vec<String> = s.tags.iter().map(|t| format!("{t:?}")).collect();
        let mut msg = format!(
            "{} {} blob(s) {}",
            if opts.dry_run { "would tag" } else { "tagged" },
            s.tagged,
            tags.join(", ")
        );
        if s.already_tagged > 0 {
            let them = if tags.len() == 1 { "it" } else { "them" };
            msg.push_str(&format!("; {} already had {them}", s.already_tagged));
        }
        say!("{msg}");
    }
    if s.removed > 0 && !opts.allow_removed {
        say!("note: pass --allow-removed to ingest previously removed content again");
    }
    tools::report_skipped("run `castle reindex`");
    extract::report_without_text(s.pdfs_without_text, opts.ocr.is_some());
    ocr::report_incomplete("run `castle reindex --ocr`");
    if s.not_downloaded > 0 {
        let files = match s.not_downloaded {
            1 => "1 file is".to_string(),
            n => format!("{n} files are"),
        };
        say!(
            "note: {files} stored only in iCloud and could not be downloaded; {}",
            dataless::HINT
        );
    }
    if s.errors > 0 {
        bail!(
            "{} files or directories could not be ingested (see errors above); \
             do not delete originals that were not ingested",
            s.errors
        );
    }
    Ok(())
}

pub fn ingest(
    store: &Store,
    conn: &mut Connection,
    roots: &[PathBuf],
    opts: &Options,
) -> Result<Summary> {
    // Bad tags fail the run before it touches anything.
    let tags = annotate::normalize_tags(&opts.tags)?;
    let now = unix_secs(SystemTime::now()).unwrap_or(0);
    let mut summary = Summary::default();
    if !opts.dry_run {
        store.clean_tmp()?;
    }
    let collect_unchanged = opts.tag_existing() && !tags.is_empty();
    let Walked {
        candidates,
        unchanged,
    } = walk(store, conn, roots, opts, collect_unchanged, &mut summary)?;
    let total = candidates.len();
    say!("{total} files to process, {} unchanged", summary.unchanged);

    let removed = if opts.allow_removed {
        HashSet::new()
    } else {
        db::removed_set(conn)?
    };
    let mut log = if opts.dry_run {
        None
    } else {
        Some(LogWriter::open(store, &opts.device)?)
    };

    // Workers: hash, copy, analyse. Writer (this thread): log, then index. If
    // the writer fails (say, the disk is full), workers stop picking up files.
    let (sender, receiver) = mpsc::sync_channel(QUEUE);
    let dry_run = opts.dry_run;
    let cancelled = AtomicBool::new(false);
    // Outlives the workers, which may `say!` something.
    let bar = Progress::bar(total as u64, if dry_run { "checking" } else { "ingesting" });
    // The workers get a pool of their own. The writer sometimes analyses a
    // blob itself, and decoding a JPEG runs on rayon's global pool: were the
    // workers there, all blocked sending to the writer while the channel is
    // full, the decode would never run and the ingest would hang.
    let workers = rayon::ThreadPoolBuilder::new()
        .thread_name(|i| format!("ingest-{i}"))
        .build()
        .context("starting worker threads")?;
    std::thread::scope(|scope| -> Result<()> {
        let removed = &removed;
        let cancelled = &cancelled;
        scope.spawn(move || {
            workers.install(|| {
                candidates.into_par_iter().for_each_with(sender, |s, c| {
                    if cancelled.load(Ordering::Relaxed) {
                        return;
                    }
                    let r = process(store, &c.path, removed, dry_run, opts.ocr.as_ref());
                    let _ = s.send((c, r));
                });
            });
        });
        let result = write_results(
            store,
            conn,
            receiver,
            Tagging {
                tags: &tags,
                unchanged: unchanged.as_deref().unwrap_or_default(),
                removed,
            },
            opts,
            now,
            total,
            &bar,
            &mut summary,
            &mut log,
        );
        if result.is_err() {
            cancelled.store(true, Ordering::Relaxed);
        }
        result
    })?;
    drop(bar);

    Ok(summary)
}

/// Inputs for tagging in `write_results`.
struct Tagging<'a> {
    /// Normalized, each once.
    tags: &'a [String],
    unchanged: &'a [String],
    removed: &'a HashSet<String>,
}

/// Gives blobs the tags of `--tag` (and of the web UI's *Add files*), each
/// blob once per run. Each tag's spelling is looked up once (under the
/// store's lock, which keeps it), so a large batch costs one index lookup per
/// blob and tag.
pub struct Tagger {
    /// Each tag's key and how it is written: as the store already writes
    /// it, else as given (as `annotate::tag_records` does).
    tags: Vec<(String, String)>,
    at: i64,
    /// Blobs handled in this run.
    done: HashSet<String>,
}

/// What `Tagger::tag` did to a blob.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Tagged {
    /// It gained at least one tag (or would, in a dry run).
    Gained,
    /// It had them all.
    Already,
    /// Nothing: there are no tags, or it was handled before in this run.
    Skipped,
}

impl Tagged {
    fn count(self, summary: &mut Summary) {
        match self {
            Tagged::Gained => summary.tagged += 1,
            Tagged::Already => summary.already_tagged += 1,
            Tagged::Skipped => {}
        }
    }
}

impl Tagger {
    /// `tags` normalized, each once (`annotate::normalize_tags`).
    pub fn new(conn: &Connection, tags: &[String], at: i64) -> Result<Tagger> {
        let mut keyed = Vec::with_capacity(tags.len());
        for tag in tags {
            let key = annotate::tag_key(tag);
            let spelling = db::tag_spelling(conn, &key)?.unwrap_or_else(|| tag.clone());
            keyed.push((key, spelling));
        }
        Ok(Tagger {
            tags: keyed,
            at,
            done: HashSet::new(),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
    }

    /// Whether `tag` would log anything for `hash`: it was not handled in
    /// this run and lacks one of the tags.
    pub fn would_log(&self, tx: &Connection, hash: &str) -> Result<bool> {
        if self.done.contains(hash) {
            return Ok(false);
        }
        for (key, _) in &self.tags {
            if !db::has_tag(tx, hash, key)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The tags as they are written.
    pub fn spellings(&self) -> Vec<String> {
        self.tags.iter().map(|(_, t)| t.clone()).collect()
    }

    /// Give `hash` (an indexed blob, maybe only in `tx` so far, or a new one
    /// in a dry run) the tags it lacks: log each record (synced before `tx`
    /// is committed), then index it. Without a log (a dry run) only count.
    pub fn tag(
        &mut self,
        tx: &Connection,
        mut log: Option<&mut LogWriter>,
        hash: &str,
    ) -> Result<Tagged> {
        if self.tags.is_empty() || !self.done.insert(hash.to_string()) {
            return Ok(Tagged::Skipped);
        }
        let mut gained = false;
        for (key, spelling) in &self.tags {
            // Reads the index through `tx`: it sees what this run indexed.
            if db::has_tag(tx, hash, key)? {
                continue;
            }
            gained = true;
            if let Some(log) = log.as_mut() {
                let r = Record::Tag {
                    seq: 0,
                    hash: hash.to_string(),
                    tag: spelling.clone(),
                    at: self.at,
                };
                log.append(r.clone())?;
                db::apply_annotation(tx, &r)?;
            }
        }
        Ok(if gained {
            Tagged::Gained
        } else {
            Tagged::Already
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn write_results(
    store: &Store,
    conn: &mut Connection,
    receiver: mpsc::Receiver<(Candidate, Result<Processed>)>,
    tagging: Tagging,
    opts: &Options,
    now: i64,
    total: usize,
    bar: &Progress,
    summary: &mut Summary,
    log: &mut Option<LogWriter>,
) -> Result<()> {
    let dry_run = opts.dry_run;
    {
        let mut seen_this_run = HashSet::new();
        let mut without_text = HashSet::new();
        let mut tx = conn.transaction()?;
        let mut tagger = Tagger::new(&tx, tagging.tags, now)?;
        summary.tags = tagger.spellings();
        if !tagger.is_empty() {
            for hash in tagging.unchanged {
                // Skipped as unchanged, but removed meanwhile: as when hashed.
                if !tagging.removed.contains(hash) {
                    tagger.tag(&tx, log.as_mut(), hash)?.count(summary);
                }
            }
        }
        for (c, result) in receiver {
            summary.processed += 1;
            let (result, stat, changed) = match result {
                Ok((outcome, stat, changed)) => (Ok(outcome), stat, changed),
                Err(e) => (
                    Err(e),
                    Stat {
                        size: 0,
                        mtime_ns: None,
                    },
                    false,
                ),
            };
            match result {
                Err(e) => {
                    match dataless::message(&e, &c.path) {
                        Some(m) => {
                            say!("error: {}: {m}", c.path.display());
                            summary.not_downloaded += 1;
                        }
                        None => say!("error: {}: {e:#}", c.path.display()),
                    }
                    summary.errors += 1;
                }
                Ok(Outcome::Removed(hash)) => {
                    say!(
                        "skip: {} (content {} was removed from the store)",
                        c.path.display(),
                        &hash[..12]
                    );
                    summary.removed += 1;
                }
                Ok(Outcome::DryRun { hash, on_disk }) => {
                    // For --skip-dups predict the writer's decision even if a
                    // crash left a blob unlogged or a logged blob went missing.
                    let known = if opts.skip_dups {
                        db::has_provenance(&tx, &hash)?
                    } else {
                        on_disk
                    };
                    if !known || opts.tag_existing() {
                        tagger.tag(&tx, None, &hash)?.count(summary);
                    }
                    let skip = if known {
                        summary.known += 1;
                        opts.skip_duplicate(&tx, &source_path::raw(c.recorded()), &hash)?
                    } else if seen_this_run.insert(hash) {
                        summary.new_blobs += 1;
                        summary.new_bytes += stat.size;
                        false
                    } else {
                        summary.known += 1;
                        opts.skip_dups
                    };
                    if skip {
                        summary.skipped_dups += 1;
                    } else if let Some(path) = &c.rewritten {
                        let text = source_path::text(&source_path::raw(path));
                        // A filename can contain line breaks or terminal controls.
                        if text.chars().any(char::is_control) {
                            say!("would record {text:?}");
                        } else {
                            say!("would record {text}");
                        }
                    }
                }
                Ok(outcome @ (Outcome::Stored(..) | Outcome::Known(_))) => 'file: {
                    let (hash, analysis) = match outcome {
                        Outcome::Stored(h, a) => (h, Some(*a)),
                        Outcome::Known(h) => (h, None),
                        _ => unreachable!(),
                    };
                    // "New" means new to the index. Workers race: one can find the
                    // blob already on disk (Known) before the worker that stored it
                    // reports back, so decide here, in arrival order. Analyse
                    // before logging: a blob that cannot be read is this file's
                    // error, not the run's, and must not leave a log record the
                    // index lacks. Only the worker that stored a blob OCRs it,
                    // never this thread, which would stall every worker meanwhile:
                    // if a racing Known worker already indexed the blob, update
                    // only its text so we do not wipe a filename date set by that
                    // earlier source.
                    let indexed = db::has_blob(&tx, &hash)?;
                    let (new, ocr_update) = match (indexed, analysis) {
                        (false, Some(a)) => (Some(a), None),
                        (true, Some(a)) => (None, Some(a)),
                        (true, None) => (None, None),
                        (false, None) => match extract::analyze(store, &hash, None) {
                            Ok(a) => (Some(a), None),
                            Err(e) => {
                                say!(
                                    "error: {}: reading stored blob {}: {e:#}",
                                    c.path.display(),
                                    &hash[..12]
                                );
                                summary.errors += 1;
                                break 'file;
                            }
                        },
                    };
                    let log = log.as_mut().expect("log is open unless dry run");
                    let raw = source_path::raw(c.recorded());
                    if indexed && opts.skip_duplicate(&tx, &raw, &hash)? {
                        summary.skipped_dups += 1;
                    } else {
                        log_and_index(
                            &tx,
                            log,
                            &Ingested {
                                device: &opts.device,
                                raw: &raw,
                                hash: &hash,
                                size: stat.size,
                                mtime_ns: stat.mtime_ns,
                                analysis: new.as_ref(),
                                allow_removed: opts.allow_removed,
                                at: now,
                            },
                        )?;
                    }
                    if !indexed || opts.tag_existing() {
                        tagger.tag(&tx, Some(&mut *log), &hash)?.count(summary);
                    }
                    if let Some(text) = ocr_update.as_ref().and_then(|a| a.text.as_deref()) {
                        db::set_text(&tx, &hash, Some(text))?;
                    }
                    if let Some(a) = new.as_ref().or(ocr_update.as_ref()) {
                        if extract::is_pdf_without_text(a) {
                            without_text.insert(hash.clone());
                        } else {
                            without_text.remove(&hash);
                        }
                    }
                    if indexed {
                        summary.known += 1;
                    } else {
                        summary.new_blobs += 1;
                        summary.new_bytes += stat.size;
                    }
                    if changed {
                        say!(
                            "error: {} changed while being ingested; the version read \
                             was stored, ingest it again to store the current one",
                            c.path.display()
                        );
                        summary.errors += 1;
                    }
                }
            }
            if summary.processed.is_multiple_of(BATCH) {
                if let Some(log) = log.as_mut() {
                    log.sync()?;
                    db::set_applied(&tx, log.last_seq())?;
                }
                tx.commit()?;
                tx = conn.transaction()?;
            }
            if bar.is_hidden() && summary.processed.is_multiple_of(COUNT_EVERY) {
                say!("  {}/{total}", summary.processed);
            }
            bar.inc(1);
            bar.set_message(|| progress_message(summary, dry_run));
        }
        if let Some(log) = log.as_mut() {
            log.sync()?;
            db::set_applied(&tx, log.last_seq())?;
        }
        tx.commit()?;
        summary.pdfs_without_text = without_text.len();
    }
    Ok(())
}

/// One source whose content is in the store, to log and index.
pub struct Ingested<'a> {
    pub device: &'a str,
    /// The source path's exact bytes.
    pub raw: &'a [u8],
    pub hash: &'a str,
    pub size: u64,
    pub mtime_ns: Option<i64>,
    /// The content's analysis, if it is new to the index.
    pub analysis: Option<&'a Analysis>,
    /// The content may have been removed before (`--allow-removed`).
    pub allow_removed: bool,
    pub at: i64,
}

/// Log the ingest of a source (the log is synced later, before the index
/// transaction `tx` is committed) and index it, as replaying the record
/// would: `castle ingest` and the web UI's uploads write the same.
pub fn log_and_index(tx: &Connection, log: &mut LogWriter, i: &Ingested) -> Result<()> {
    let path = source_path::text(i.raw);
    let mtime = i.mtime_ns.map(|ns| ns.div_euclid(1_000_000_000));
    let seq = log.append(Record::Ingest {
        seq: 0,
        hash: i.hash.to_string(),
        size: i.size,
        device: i.device.to_string(),
        path_hex: source_path::hex_if_needed(&path, i.raw),
        path: path.clone(),
        mtime,
        mtime_ns: i.mtime_ns,
        at: i.at,
    })?;
    if i.allow_removed {
        db::unmark_removed(tx, i.hash)?;
    }
    if let Some(a) = i.analysis {
        db::put_blob(tx, i.hash, i.size, a, i.at)?;
    }
    db::add_provenance(
        tx,
        &db::Source {
            device: i.device,
            path: &path,
            raw: i.raw,
            hash: i.hash,
            size: i.size,
            mtime,
            mtime_ns: i.mtime_ns,
            at: i.at,
            seq,
        },
    )
}

/// Whether a file or folder of this name is skipped by default: Syncthing
/// internals and OS litter. `castle ingest --exclude` adds names.
pub fn excluded_by_default(name: &str) -> bool {
    DEFAULT_EXCLUDES.contains(&name)
        || name.starts_with(".syncthing.")
        || name.starts_with("~syncthing~")
}

/// Hash and (unless a dry run) store one source. Its size and mtime are taken
/// before hashing and checked again afterwards, so the recorded values belong
/// to the bytes that were hashed and stored. If the file changed meanwhile, the
/// flag is set: the stored version is still logged (with no mtime), and the
/// file counts as an error, to be ingested again once it is stable.
fn process(
    store: &Store,
    src: &Path,
    removed: &HashSet<String>,
    dry_run: bool,
    ocr: Option<&ocr::Options>,
) -> Result<Processed> {
    let before = Stat::of(src)?;
    let hash = store::hash_file(src)?;
    let outcome = if removed.contains(&hash) {
        Outcome::Removed(hash)
    } else if dry_run {
        Outcome::DryRun {
            on_disk: store.has(&hash),
            hash,
        }
    } else if store.has(&hash) {
        Outcome::Known(hash)
    } else {
        match store.put(src, &hash)? {
            // Analyse the stored copy: it is what the index describes from now on.
            Put::New => {
                let analysis = extract::analyze(store, &hash, ocr)?;
                Outcome::Stored(hash, Box::new(analysis))
            }
            // Another worker stored the same content a moment ago.
            Put::Existing => Outcome::Known(hash),
        }
    };
    if Stat::of(src)? == before {
        return Ok((outcome, before, false));
    }
    changed_meanwhile(store, src, outcome)
}

/// The source changed while it was ingested. What is in the store is a version
/// that really existed, so it is logged rather than left as an unlogged blob:
/// with the stored file's size and no mtime, so the next ingest hashes the
/// source again and picks up the new version. Without a stored version (dry
/// run, removed content) it is simply an error.
fn changed_meanwhile(store: &Store, src: &Path, outcome: Outcome) -> Result<Processed> {
    let hash = match &outcome {
        Outcome::Stored(h, _) | Outcome::Known(h) => h,
        Outcome::DryRun { .. } | Outcome::Removed(_) => bail!(
            "{} changed while being ingested; ingest it again",
            src.display()
        ),
    };
    let size = fs::metadata(store.blob_path(hash))?.len();
    Ok((
        outcome,
        Stat {
            size,
            mtime_ns: None,
        },
        true,
    ))
}

/// Collect source files, skipping excluded names, the store itself, and paths
/// ingested before with the same size and mtime whose content is still stored
/// (whose hashes it collects if `keep_unchanged`).
fn walk(
    store: &Store,
    conn: &Connection,
    roots: &[PathBuf],
    opts: &Options,
    keep_unchanged: bool,
    summary: &mut Summary,
) -> Result<Walked> {
    // Resolve and check every argument before scanning, even excluded roots.
    let root_path = opts
        .root_path
        .as_deref()
        .map(|dir| {
            dir.canonicalize()
                .with_context(|| format!("resolving --root-path {}", dir.display()))
        })
        .transpose()?;
    let roots = roots
        .iter()
        .map(|root| {
            let root = root
                .canonicalize()
                .with_context(|| format!("resolving {}", root.display()))?;
            if let Some(dir) = &root_path {
                below_root(&root, dir)?;
            }
            Ok(root)
        })
        .collect::<Result<Vec<_>>>()?;

    let store_root = store.root().to_path_buf();
    let excluded = |e: &DirEntry| {
        let name = e.file_name().to_string_lossy();
        excluded_by_default(&name)
            || opts.exclude.iter().any(|x| *x == name)
            || e.path().starts_with(&store_root)
    };

    let mut walked = Walked {
        candidates: Vec::new(),
        unchanged: keep_unchanged.then(Vec::new),
    };
    // Overlapping roots (`~/Photos ~/Photos/2020`) reach the same files twice.
    let mut seen = HashSet::new();
    let scan = Progress::spinner("scanning");
    // Files are checked in chunks, their metadata and blobs in parallel: in a
    // large tree and store, each `stat` can wait for the disk.
    let mut chunk = Vec::new();
    for root in roots {
        if root.starts_with(&store_root) {
            say!("note: skipping {}: it is inside the store", root.display());
            continue;
        }
        if store_root.starts_with(&root) {
            say!(
                "note: skipping the store itself ({}) inside {}",
                store_root.display(),
                root.display()
            );
        }
        for entry in WalkDir::new(&root)
            .max_open(MAX_OPEN_DIRS)
            .into_iter()
            .filter_entry(|e| !excluded(e))
        {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    let path = e.path().map(Path::to_path_buf);
                    let e = anyhow::Error::from(e);
                    match path.and_then(|p| dataless::message(&e, &p).map(|m| (p, m))) {
                        Some((p, m)) => {
                            say!("error: {}: {m}", p.display());
                            summary.not_downloaded += 1;
                        }
                        // walkdir's own message leaves out the cause.
                        None => say!("error: {e:#}"),
                    }
                    summary.errors += 1;
                    continue;
                }
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.into_path();
            if !seen.insert(path.clone()) {
                continue;
            }
            scan.inc(1);
            chunk.push(Candidate::new(path, root_path.as_deref())?);
            if chunk.len() == SCAN_CHUNK {
                check(store, conn, opts, &mut chunk, &mut walked, summary)?;
                scan.set_message(|| format!(" ({} to process)", walked.candidates.len()));
            }
        }
    }
    check(store, conn, opts, &mut chunk, &mut walked, summary)?;
    Ok(walked)
}

/// Folders `walk` keeps open at once, one per level. Without a limit a very
/// deep tree runs out of file descriptors (macOS allows 256 by default). Up to
/// this depth, folders replaced during the walk cannot redirect it.
const MAX_OPEN_DIRS: usize = 64;

/// Files whose metadata and blobs `walk` checks at once.
const SCAN_CHUNK: usize = 4096;

/// Move the files of `chunk` that need hashing to `walked.candidates`, in
/// order: all of them with `--rehash`, else those not unchanged, whose hashes
/// go to `walked.unchanged` if it collects them.
fn check(
    store: &Store,
    conn: &Connection,
    opts: &Options,
    chunk: &mut Vec<Candidate>,
    walked: &mut Walked,
    summary: &mut Summary,
) -> Result<()> {
    // As walkdir reads it: not following a symbolic link.
    let stats: Vec<std::io::Result<Stat>> = chunk
        .par_iter()
        .map(|c| {
            fs::symlink_metadata(&c.path).map(|md| Stat {
                size: md.len(),
                mtime_ns: md.modified().ok().and_then(unix_nanos),
            })
        })
        .collect();
    // The hash each file had when last ingested, if it has the same size and
    // mtime now; whether that content is still stored is checked below.
    let mut known = Vec::with_capacity(chunk.len());
    for (c, stat) in chunk.iter().zip(stats) {
        let stat = match stat {
            Ok(s) => s,
            Err(e) => {
                say!("error: {}: {e}", c.path.display());
                summary.errors += 1;
                known.push(Err(()));
                continue;
            }
        };
        known.push(Ok(if opts.rehash {
            None
        } else {
            last_same(conn, &opts.device, c.recorded(), stat)?
        }));
    }
    let stored: Vec<bool> = known
        .par_iter()
        .map(|k| matches!(k, Ok(Some(hash)) if store.has(hash)))
        .collect();
    for ((c, k), stored) in chunk.drain(..).zip(known).zip(stored) {
        match k {
            Err(()) => {}
            Ok(Some(hash)) if stored => {
                summary.unchanged += 1;
                if let Some(unchanged) = walked.unchanged.as_mut() {
                    unchanged.push(hash);
                }
            }
            Ok(_) => walked.candidates.push(c),
        }
    }
    Ok(())
}

/// A source can be skipped without hashing only if its last ingest recorded the
/// same size and the same nanosecond mtime, and that content is still stored.
/// Ingests without a nanosecond mtime (older castle versions, or filesystems
/// without timestamps) are never trusted. This is the hash of that content,
/// if the rest holds.
fn last_same(conn: &Connection, device: &str, path: &Path, stat: Stat) -> Result<Option<String>> {
    let Some(mtime_ns) = stat.mtime_ns else {
        return Ok(None);
    };
    Ok(
        match db::last_ingest(conn, device, &source_path::raw(path))? {
            Some((s, Some(m), hash)) if s == stat.size as i64 && m == mtime_ns => Some(hash),
            _ => None,
        },
    )
}

pub fn unix_secs(t: SystemTime) -> Option<i64> {
    t.duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs() as i64)
}

/// Nanoseconds since the epoch; negative before 1970.
pub fn unix_nanos(t: SystemTime) -> Option<i64> {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_nanos()).ok(),
        Err(e) => i64::try_from(e.duration().as_nanos()).ok().map(|n| -n),
    }
}

/// The inverse of `unix_nanos`.
pub fn from_unix_nanos(ns: i64) -> SystemTime {
    let d = std::time::Duration::from_nanos(ns.unsigned_abs());
    if ns >= 0 {
        UNIX_EPOCH + d
    } else {
        UNIX_EPOCH - d
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::store::tests::{TestDir, temp_dir};
    use std::fs::{self, File};
    use std::time::Duration;

    pub fn opts() -> Options {
        Options {
            device: "test".into(),
            root_path: None,
            rehash: false,
            skip_dups: false,
            tag_dups: false,
            exclude: vec![],
            dry_run: false,
            allow_removed: false,
            ocr: None,
            tags: vec![],
        }
    }

    pub fn setup(name: &str) -> (TestDir, Store, Connection) {
        let dir = temp_dir(name);
        fs::create_dir_all(dir.join("src/a")).unwrap();
        fs::create_dir_all(dir.join("src/b")).unwrap();
        fs::create_dir_all(dir.join("src/.stversions")).unwrap();
        fs::write(dir.join("src/a/note.txt"), "the quick brown fox").unwrap();
        fs::write(dir.join("src/b/copy.txt"), "the quick brown fox").unwrap();
        fs::write(dir.join("src/b/other.txt"), "something else").unwrap();
        fs::write(dir.join("src/.stversions/old.txt"), "ignored").unwrap();
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let conn = db::open(&store.index_path()).unwrap();
        (dir, store, conn)
    }

    pub fn count(conn: &Connection, sql: &str) -> i64 {
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    fn set_mtime(path: &Path, t: SystemTime) {
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(t)
            .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn paths_from_keeps_distinct_non_utf8_names() {
        // Exercise the reader even on filesystems that reject these names.
        let dir = temp_dir("paths-from-bytes");
        let list = dir.join("list");
        fs::write(&list, b"src/\xfe.txt\0src/\xff.txt").unwrap();
        let mut paths = Vec::new();
        read_paths(&list, &mut paths).unwrap();
        assert_eq!(paths.len(), 2);
        assert_eq!(source_path::raw(&paths[0]), b"src/\xfe.txt");
        assert_eq!(source_path::raw(&paths[1]), b"src/\xff.txt");
    }

    #[test]
    fn writer_decoding_photos_does_not_hang() {
        // Blobs in the store but not in the index: the writer analyses each
        // one itself, decoding the photo on rayon's global pool, while the
        // workers keep the channel full. On the global pool too, the workers
        // would leave no thread for the decode, and the ingest would hang.
        let dir = temp_dir("ingest-busy-writer");
        fs::create_dir_all(dir.join("src")).unwrap();
        for i in 0..300u32 {
            let img = image::RgbImage::from_fn(64, 48, |x, y| {
                image::Rgb([(x * 4 + i) as u8, (y * 5 + i * 7) as u8, (i * 13) as u8])
            });
            let mut jpeg = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90)
                .encode_image(&img)
                .unwrap();
            fs::write(dir.join(format!("src/{i}.jpg")), jpeg).unwrap();
        }
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let src = [dir.join("src")];
        let fresh = dir.join("fresh.sqlite");
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || {
            let mut conn = db::open(&store.index_path()).unwrap();
            ingest(&store, &mut conn, &src, &opts()).unwrap();
            let mut conn = db::open(&fresh).unwrap();
            let _ = done
                .send(ingest(&store, &mut conn, &src, &opts()).map(|s| (s.processed, s.errors)));
        });
        let counts = match finished.recv_timeout(Duration::from_secs(120)) {
            Ok(r) => r.unwrap(),
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("ingest hung"),
            // The thread panicked before sending: its message is above.
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("ingest failed"),
        };
        assert_eq!(counts, (300, 0));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn root_path_can_be_the_file_itself() {
        let (dir, store, mut conn) = setup("ingest-root-file");
        let file = dir.join("src/a/note.txt");
        let o = Options {
            root_path: Some(file.clone()),
            ..opts()
        };
        ingest(&store, &mut conn, &[file], &o).unwrap();
        assert!(matches!(
            crate::log::read_all(&store).unwrap().as_slice(),
            [Record::Ingest { path, path_hex: None, .. }] if path == "/"
        ));
        assert_eq!(
            count(&conn, "SELECT count(*) FROM provenance WHERE path = '/'"),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn root_path_preserves_non_utf8_components() {
        // Also runs on filesystems that cannot create these names.
        let path = PathBuf::from(source_path::os_string(b"/disk-\xff/a/\xfe.txt"));
        let dir = PathBuf::from(source_path::os_string(b"/disk-\xff"));
        let other = PathBuf::from(source_path::os_string(b"/disk-\xfe"));
        assert!(below_root(&path, &other).is_err());
        let c = Candidate::new(path, Some(&dir)).unwrap();
        assert_eq!(source_path::raw(c.recorded()), b"/a/\xfe.txt");
        assert_eq!(
            source_path::text_and_hex(c.recorded()),
            (r"/a/\xFE.txt".into(), Some("2f612ffe2e747874".into()))
        );
    }

    #[cfg(unix)]
    #[test]
    fn root_path_logs_indexes_and_skips_non_utf8_files() {
        let (dir, store, mut conn) = setup("ingest-root-non-utf8");
        let disk = dir.join("src").join(source_path::os_string(b"disk-\xff"));
        // APFS rejects these names. Always exercise the full test on Linux.
        match fs::create_dir(&disk) {
            Ok(()) => {}
            Err(e) if cfg!(target_os = "linux") => panic!("creating {}: {e}", disk.display()),
            Err(_) => return,
        }
        fs::write(disk.join(source_path::os_string(b"\xfe.txt")), "note").unwrap();
        let o = Options {
            root_path: Some(disk.clone()),
            ..opts()
        };
        let roots = [disk];
        ingest(&store, &mut conn, &roots, &o).unwrap();
        let expected = b"/\xfe.txt";
        assert!(matches!(
            crate::log::read_all(&store).unwrap().as_slice(),
            [Record::Ingest { path, path_hex: Some(hex), .. }]
                if path == r"/\xFE.txt" && hex == &source_path::to_hex(expected)
        ));
        let raw: Vec<u8> = conn
            .query_row("SELECT raw FROM provenance", [], |r| r.get(0))
            .unwrap();
        assert_eq!(raw, expected);

        let again = ingest(&store, &mut conn, &roots, &o).unwrap();
        assert_eq!((again.unchanged, again.processed), (1, 0));
    }

    #[test]
    fn root_path_rejects_sibling_before_ingesting_any_files() {
        let (dir, store, mut conn) = setup("ingest-root-outside");
        let foo = dir.join("foo");
        let foobar = dir.join("foobar");
        fs::create_dir(&foo).unwrap();
        fs::write(foo.join("inside"), "inside").unwrap();
        fs::write(&foobar, "outside").unwrap();
        let o = Options {
            root_path: Some(foo.clone()),
            ..opts()
        };
        let err = ingest(&store, &mut conn, &[foo, foobar], &o).unwrap_err();
        assert!(err.to_string().contains("outside --root-path"), "{err}");
        assert_eq!(err.chain().count(), 1);
        assert!(store.list_blobs().unwrap().blobs.is_empty());
        assert!(crate::log::read_all(&store).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn root_path_resolves_symlinks_on_both_sides() {
        use std::os::unix::fs::symlink;

        let (dir, store, mut conn) = setup("ingest-root-symlink");
        let alias = dir.join("alias");
        symlink(dir.join("src/a"), &alias).unwrap();
        let o = Options {
            root_path: Some(alias.clone()),
            ..opts()
        };
        let outside = alias.join("outside");
        symlink(dir.join("src/b"), &outside).unwrap();
        assert!(ingest(&store, &mut conn, &[outside], &o).is_err());
        ingest(&store, &mut conn, &[dir.join("src/a")], &o).unwrap();
        assert_eq!(
            count(
                &conn,
                "SELECT count(*) FROM provenance WHERE path = '/note.txt'"
            ),
            1
        );
    }

    #[test]
    fn ingests_dedups_and_skips_unchanged() {
        let (dir, store, mut conn) = setup("ingest");
        let src = [dir.join("src")];

        let s = ingest(&store, &mut conn, &src, &opts()).unwrap();
        assert_eq!((s.processed, s.new_blobs, s.known, s.errors), (3, 2, 1, 0));
        assert_eq!(store.list_blobs().unwrap().blobs.len(), 2);
        assert_eq!(
            count(
                &conn,
                "SELECT count(*) FROM text_fts WHERE text_fts MATCH 'fox'"
            ),
            1
        );
        assert_eq!(count(&conn, "SELECT count(*) FROM provenance"), 3);
        assert_eq!(crate::log::read_all(&store).unwrap().len(), 3);

        let s = ingest(&store, &mut conn, &src, &opts()).unwrap();
        assert_eq!((s.processed, s.unchanged), (0, 3));
        assert_eq!(
            crate::log::read_all(&store).unwrap().len(),
            3,
            "nothing new logged"
        );

        // Originals can go away; the store keeps the content.
        fs::remove_dir_all(dir.join("src")).unwrap();
        assert_eq!(store.list_blobs().unwrap().blobs.len(), 2);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn resized_and_reencoded_photos_are_similar() {
        use crate::phash::tests::scene;
        use image::ImageFormat;
        let (dir, store, mut conn) = setup("ingest-similar");
        let photos = dir.join("photos");
        fs::create_dir_all(&photos).unwrap();
        let original = scene(800, 600, 1);
        original.save(photos.join("beach.png")).unwrap();
        image::imageops::resize(&original, 400, 300, image::imageops::FilterType::Triangle)
            .save_with_format(photos.join("beach-small.jpg"), ImageFormat::Jpeg)
            .unwrap();
        original
            .save_with_format(photos.join("beach.webp"), ImageFormat::WebP)
            .unwrap();
        scene(800, 600, 4).save(photos.join("forest.png")).unwrap();
        ingest(&store, &mut conn, &[photos], &opts()).unwrap();
        assert_eq!(count(&conn, "SELECT count(*) FROM phash"), 4);

        let names = |groups: Vec<Vec<crate::query::SimilarPhoto>>| -> Vec<Vec<String>> {
            groups
                .iter()
                .map(|g| {
                    let mut n: Vec<String> = g
                        .iter()
                        .map(|p| p.sources[0].path.rsplit('/').next().unwrap().to_string())
                        .collect();
                    n.sort();
                    n
                })
                .collect()
        };
        let groups = names(crate::query::similar_of(&conn, 8, 20).unwrap());
        assert_eq!(groups, [["beach-small.jpg", "beach.png", "beach.webp"]]);

        // Reindexing reproduces the hashes exactly.
        let before: Vec<(String, i64)> = conn
            .prepare("SELECT hash, phash FROM phash ORDER BY hash")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        drop(conn);
        crate::maintenance::reindex(&store, None).unwrap();
        let conn = db::open(&store.index_path()).unwrap();
        let after: Vec<(String, i64)> = conn
            .prepare("SELECT hash, phash FROM phash ORDER BY hash")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(before, after);

        let forest = conn
            .query_row(
                "SELECT hash FROM provenance WHERE path LIKE '%forest.png'",
                [],
                |r| r.get::<_, String>(0),
            )
            .unwrap();
        assert!(
            crate::query::similar_to(&conn, &forest, 8, 12)
                .unwrap()
                .is_empty()
        );
        let beach = conn
            .query_row(
                "SELECT hash FROM provenance WHERE path LIKE '%beach.png'",
                [],
                |r| r.get::<_, String>(0),
            )
            .unwrap();
        assert_eq!(
            crate::query::similar_to(&conn, &beach, 8, 12)
                .unwrap()
                .len(),
            2
        );
        drop(conn);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn same_size_and_second_but_new_content_is_not_skipped() {
        let (dir, store, mut conn) = setup("ingest-subsecond");
        let note = dir.join("src/a/note.txt");
        let t = UNIX_EPOCH + Duration::new(1_700_000_000, 100);
        set_mtime(&note, t);
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();

        // Same length, same whole second, different bytes.
        fs::write(&note, "THE QUICK BROWN FOX").unwrap();
        set_mtime(&note, t + Duration::from_nanos(500));
        let s = ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        assert_eq!((s.processed, s.new_blobs), (1, 1));
        let new = store::hash_file(&note).unwrap();
        assert!(store.has(&new), "the new version is stored");
        assert_eq!(count(&conn, "SELECT count(*) FROM blobs"), 3);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn lost_blob_is_stored_again_instead_of_skipped() {
        let (dir, store, mut conn) = setup("ingest-lost");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let other = store::hash_file(&dir.join("src/b/other.txt")).unwrap();
        fs::remove_file(store.blob_path(&other)).unwrap();
        let s = ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        assert_eq!((s.unchanged, s.processed), (2, 1));
        assert!(store.has(&other));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn skip_dups_refreshes_the_mtime_of_an_existing_source() {
        let (dir, store, mut conn) = setup("ingest-skip-dups-mtime");
        let paths = [dir.join("src/a/note.txt")];
        ingest(&store, &mut conn, &paths, &opts()).unwrap();
        let touched = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        set_mtime(&paths[0], touched);
        let o = Options {
            skip_dups: true,
            ..opts()
        };
        let s = ingest(&store, &mut conn, &paths, &o).unwrap();
        assert_eq!((s.known, s.skipped_dups), (1, 0));
        assert_eq!(count(&conn, "SELECT count(*) FROM provenance"), 1);
        let records = crate::log::read_all(&store).unwrap();
        assert!(matches!(
            records.as_slice(),
            [Record::Ingest { path: first, .. }, Record::Ingest { path, mtime_ns, .. }]
                if first == path && *mtime_ns == unix_nanos(touched)
        ));

        let s = ingest(&store, &mut conn, &paths, &o).unwrap();
        assert_eq!((s.processed, s.unchanged), (0, 1));
    }

    #[test]
    fn skip_dups_leaves_new_paths_unrecorded_and_tags_only_on_request() {
        let (dir, store, mut conn) = setup("ingest-skip-dups");
        let original = dir.join("src/a/note.txt");
        let hash = store::hash_file(&original).unwrap();
        ingest(&store, &mut conn, &[original], &opts()).unwrap();
        let copy = [dir.join("src/b/copy.txt")];
        let mut o = Options {
            skip_dups: true,
            ..opts()
        };
        let s = ingest(&store, &mut conn, &copy, &o).unwrap();
        assert_eq!((s.new_blobs, s.known, s.errors), (0, 1, 0));
        assert_eq!(s.skipped_dups, 1);
        assert_eq!(crate::log::read_all(&store).unwrap().len(), 1);
        assert_eq!(count(&conn, "SELECT count(*) FROM provenance"), 1);

        // No path record, so this copy is hashed again.
        o.tags.push("family".into());
        let s = ingest(&store, &mut conn, &copy, &o).unwrap();
        assert_eq!(
            (s.known, s.skipped_dups, s.tagged, s.already_tagged),
            (1, 1, 0, 0)
        );
        assert!(logged_tags(&store).is_empty());
        assert!(indexed_tags(&conn).is_empty());

        o.tag_dups = true;
        let s = ingest(&store, &mut conn, &copy, &o).unwrap();
        assert_eq!((s.unchanged, s.known, s.tagged), (0, 1, 1));
        assert_eq!(crate::log::read_all(&store).unwrap().len(), 2);
        let want = pairs(&[&hash], &["family"]);
        assert_eq!(logged_tags(&store), want);
        assert_eq!(indexed_tags(&conn), want);
        assert_eq!(count(&conn, "SELECT count(*) FROM provenance"), 1);
    }

    #[test]
    fn skip_dups_tags_new_content_once_and_previews_existing_content() {
        let (dir, store, mut conn) = setup("ingest-skip-dups-tags");
        let src = [dir.join("src")];
        let existing = dir.join("src/b/other.txt");
        let old = store::hash_file(&existing).unwrap();
        let new = store::hash_file(&dir.join("src/a/note.txt")).unwrap();
        ingest(&store, &mut conn, &[existing], &tagged(&["family"])).unwrap();

        let tags = ["family", "trip"];
        let mut o = Options {
            skip_dups: true,
            ..tagged(&tags)
        };
        for (rehash, tag_dups, gained, already) in [
            (false, false, 1, 0), // Two new copies and one unchanged file.
            (true, false, 0, 0),  // All known, including the unrecorded copy.
            (false, true, 1, 1),  // The unchanged old blob gains trip.
            (true, true, 0, 2),
        ] {
            o.rehash = rehash;
            o.tag_dups = tag_dups;
            o.dry_run = true;
            let before = logged_tags(&store);
            let preview = ingest(&store, &mut conn, &src, &o).unwrap();
            assert_eq!(logged_tags(&store), before);
            assert_eq!((preview.tagged, preview.already_tagged), (gained, already));
            assert_eq!(preview.skipped_dups, 1);
            o.dry_run = false;
            assert_eq!(ingest(&store, &mut conn, &src, &o).unwrap(), preview);
            let mut want = pairs(&[&new], &tags);
            want.extend(pairs(&[&old], if tag_dups { &tags } else { &tags[..1] }));
            want.sort();
            assert_eq!(sorted(logged_tags(&store)), want);
            assert_eq!(indexed_tags(&conn), want);
        }
    }

    #[test]
    fn skip_dups_preview_follows_logged_sources_when_blobs_and_log_differ() {
        let (dir, store, mut conn) = setup("ingest-skip-dups-recovery");
        let paths = [dir.join("src/a/note.txt"), dir.join("src/b/copy.txt")];
        let hash = store::hash_file(&paths[0]).unwrap();
        let mut o = Options {
            skip_dups: true,
            ..tagged(&["trip"])
        };

        // Interrupted before logging: one copy still needs a source record.
        store.put(&paths[0], &hash).unwrap();
        o.dry_run = true;
        let preview = ingest(&store, &mut conn, &paths, &o).unwrap();
        assert_eq!(
            (preview.new_blobs, preview.known, preview.skipped_dups),
            (1, 1, 1)
        );
        assert_eq!((preview.tagged, preview.already_tagged), (1, 0));
        o.dry_run = false;
        assert_eq!(ingest(&store, &mut conn, &paths, &o).unwrap(), preview);

        // The blob needs restoring, but neither path is new to this content.
        ingest(&store, &mut conn, &paths, &opts()).unwrap();
        fs::remove_file(store.blob_path(&hash)).unwrap();
        o.dry_run = true;
        let preview = ingest(&store, &mut conn, &paths, &o).unwrap();
        assert_eq!(
            (preview.new_blobs, preview.known, preview.skipped_dups),
            (0, 2, 0)
        );
        assert_eq!((preview.tagged, preview.already_tagged), (0, 0));
        o.dry_run = false;
        assert_eq!(ingest(&store, &mut conn, &paths, &o).unwrap(), preview);
        assert!(store.has(&hash));

        // With no index either, rebuilding omits the missing blob and its tags.
        drop(conn);
        fs::remove_file(store.blob_path(&hash)).unwrap();
        fs::remove_file(store.index_path()).unwrap();
        o.dry_run = true;
        let mut replay = crate::read_index_or_replay(&store, true).unwrap();
        let preview = ingest(&store, &mut replay, &paths, &o).unwrap();
        assert_eq!(
            (preview.new_blobs, preview.tagged, preview.already_tagged),
            (1, 1, 0)
        );
        assert!(!store.index_path().exists());
        crate::rebuild_if_needed(&store).unwrap();
        let mut conn = db::open(&store.index_path()).unwrap();
        o.dry_run = false;
        assert_eq!(ingest(&store, &mut conn, &paths, &o).unwrap(), preview);
    }

    #[test]
    fn dry_run_writes_nothing() {
        let (dir, store, mut conn) = setup("ingest-dry");
        let o = Options {
            dry_run: true,
            ..opts()
        };
        let s = ingest(&store, &mut conn, &[dir.join("src")], &o).unwrap();
        assert_eq!((s.processed, s.new_blobs, s.known), (3, 2, 1));
        assert_eq!(s.new_bytes, 19 + 14);
        assert!(store.list_blobs().unwrap().blobs.is_empty());
        assert!(crate::log::read_all(&store).unwrap().is_empty());
        assert_eq!(count(&conn, "SELECT count(*) FROM provenance"), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn never_ingests_the_store_into_itself() {
        let (dir, _, _) = setup("ingest-self");
        // A store inside the folder being ingested.
        let store = Store::open_or_create(&dir.join("src/castle")).unwrap();
        let mut conn = db::open(&store.index_path()).unwrap();
        let s = ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        assert_eq!((s.processed, s.new_blobs), (3, 2));
        let s = ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        assert_eq!(
            (s.processed, s.unchanged),
            (0, 3),
            "blobs and index are not picked up"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_source_that_changed_meanwhile_is_logged_without_mtime() {
        let (dir, store, _conn) = setup("ingest-changed");
        let src = dir.join("src/a/note.txt");
        let hash = store::hash_file(&src).unwrap();
        store.put(&src, &hash).unwrap();
        let (_, stat, changed) =
            changed_meanwhile(&store, &src, Outcome::Known(hash.clone())).unwrap();
        assert!(changed);
        assert_eq!((stat.size, stat.mtime_ns), (19, None));
        // Nothing stored to log: an error.
        let dry = Outcome::DryRun {
            hash: hash.clone(),
            on_disk: false,
        };
        assert!(changed_meanwhile(&store, &src, dry).is_err());
        assert!(changed_meanwhile(&store, &src, Outcome::Removed(hash)).is_err());
    }

    #[test]
    fn overlapping_roots_and_the_store_itself_are_handled() {
        let (dir, store, mut conn) = setup("ingest-overlap");
        let roots = [
            dir.join("src"),
            dir.join("src/b"),
            store.root().to_path_buf(),
        ];
        let s = ingest(&store, &mut conn, &roots, &opts()).unwrap();
        assert_eq!((s.processed, s.new_blobs, s.errors), (3, 2, 0));
        assert_eq!(
            crate::log::read_all(&store).unwrap().len(),
            3,
            "one record per file"
        );
    }

    #[test]
    fn pre_1970_mtimes_are_kept_and_skip_works() {
        let (dir, store, mut conn) = setup("ingest-1960");
        let note = dir.join("src/a/note.txt");
        let t = UNIX_EPOCH - Duration::new(300_000_000, 250);
        set_mtime(&note, t);
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let ns: i64 = conn
            .query_row(
                "SELECT mtime_ns FROM provenance WHERE path LIKE '%note.txt'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(from_unix_nanos(ns), t);
        let s = ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        assert_eq!(s.unchanged, 3);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_files_make_the_run_fail_but_keep_the_rest() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, store, mut conn) = setup("ingest-errors");
        let locked = dir.join("src/b/other.txt");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&locked).is_ok() {
            return; // running as root: permissions are not enforced
        }
        let err = run(&store, &mut conn, &[dir.join("src")], &opts()).unwrap_err();
        assert!(err.to_string().contains("could not be ingested"), "{err}");
        assert_eq!(
            store.list_blobs().unwrap().blobs.len(),
            1,
            "readable files were stored"
        );
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o644)).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_stored_blob_fails_only_its_file() {
        let (dir, store, mut conn) = setup("ingest-unreadable-blob");
        // Left on disk, unindexed and unlogged, by an interrupted ingest.
        let other = dir.join("src/b/other.txt");
        let hash = store::hash_file(&other).unwrap();
        store.put(&other, &hash).unwrap();
        store::make_private(&store.blob_path(&hash), 0o000).unwrap();
        if fs::read(store.blob_path(&hash)).is_ok() {
            return; // running as root
        }
        let s = ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        assert_eq!((s.processed, s.new_blobs, s.errors), (3, 1, 1));
        let logged = crate::log::read_all(&store).unwrap();
        assert_eq!(logged.len(), 2, "no log record without an index entry");
        assert!(logged.iter().all(|r| r.hash() != hash));
        store::make_private(&store.blob_path(&hash), 0o400).unwrap();
    }

    /// A racing `Known` worker can index a blob before the `Stored` worker
    /// reports back (e.g. while the `Stored` worker is OCRing a PDF). The
    /// `Stored` result must add its OCR text without wiping the filename date
    /// the earlier source already gave the blob.
    #[test]
    fn stored_arriving_after_known_keeps_earlier_filename_date() {
        check_stored_after_known(false);
        check_stored_after_known(true);
    }

    fn check_stored_after_known(skip_dups: bool) {
        let (dir, store, mut conn) = setup("ingest-race-date");
        let pdf = dir.join("src/2018-03-01 lease.pdf");
        let bytes = crate::tools::tests::dated_pdf("", "D:20190614123045+02'00'");
        fs::write(&pdf, &bytes).unwrap();
        let hash = store::hash_file(&pdf).unwrap();
        store.put(&pdf, &hash).unwrap();

        let stat = Stat {
            size: bytes.len() as u64,
            mtime_ns: None,
        };
        let mut stored_analysis = extract::analyze(&store, &hash, None).unwrap();
        stored_analysis.text = Some("recognised ocr text".into());

        let (tx, rx) = mpsc::sync_channel(4);
        tx.send((
            Candidate::new(pdf, None).unwrap(),
            Ok((Outcome::Known(hash.clone()), stat, false)),
        ))
        .unwrap();
        tx.send((
            Candidate::new(dir.join("src/scan.pdf"), None).unwrap(),
            Ok((
                Outcome::Stored(hash.clone(), Box::new(stored_analysis)),
                stat,
                false,
            )),
        ))
        .unwrap();
        drop(tx);

        let o = Options {
            skip_dups,
            ..opts()
        };
        let bar = Progress::bar(2, "ingesting");
        let mut summary = Summary::default();
        let mut log = Some(LogWriter::open(&store, &o.device).unwrap());
        write_results(
            &store,
            &mut conn,
            rx,
            Tagging {
                tags: &[],
                unchanged: &[],
                removed: &HashSet::new(),
            },
            &o,
            1,
            2,
            &bar,
            &mut summary,
            &mut log,
        )
        .unwrap();
        drop(bar);

        let records = crate::log::read_all(&store).unwrap();
        assert_eq!(records.len(), if skip_dups { 1 } else { 2 });
        assert!(matches!(
            &records[0],
            Record::Ingest { path, .. } if path.ends_with("2018-03-01 lease.pdf")
        ));
        let (taken_at, taken_source): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT taken_at, taken_source FROM media WHERE hash = ?1",
                [&hash],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(taken_at.as_deref(), Some("2018-03-01"));
        assert_eq!(taken_source.as_deref(), Some("filename"));
        assert!(db::has_text(&conn, &hash).unwrap());
        assert_eq!(summary.pdfs_without_text, 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A file macOS could not download from iCloud is an error like any
    /// other, counted apart so the summary can say how to download it.
    #[cfg(unix)]
    #[test]
    fn not_downloaded_files_are_counted() {
        let (dir, store, mut conn) = setup("ingest-not-downloaded");
        let failed = |errno: i32| {
            Err(
                anyhow::Error::from(std::io::Error::from_raw_os_error(errno))
                    .context("reading the file"),
            )
        };
        let (tx, rx) = mpsc::sync_channel(4);
        for (name, errno) in [("a.jpg", libc::EDEADLK), ("b.jpg", libc::EIO)] {
            let path = dir.join("src").join(name);
            tx.send((Candidate::new(path, None).unwrap(), failed(errno)))
                .unwrap();
        }
        drop(tx);

        let o = opts();
        let bar = Progress::bar(2, "ingesting");
        let mut summary = Summary::default();
        let mut log = Some(LogWriter::open(&store, &o.device).unwrap());
        write_results(
            &store,
            &mut conn,
            rx,
            Tagging {
                tags: &[],
                unchanged: &[],
                removed: &HashSet::new(),
            },
            &o,
            1,
            2,
            &bar,
            &mut summary,
            &mut log,
        )
        .unwrap();
        drop(bar);

        assert_eq!(summary.processed, 2);
        assert_eq!(summary.errors, 2);
        // `EDEADLK` means a refused download only on macOS.
        assert_eq!(summary.not_downloaded, cfg!(target_os = "macos") as u64);
        fs::remove_dir_all(&dir).unwrap();
    }

    fn tagged(tags: &[&str]) -> Options {
        Options {
            tags: tags.iter().map(|t| t.to_string()).collect(),
            ..opts()
        }
    }

    /// The tag records in the log, as (hash, tag), in order.
    pub fn logged_tags(store: &Store) -> Vec<(String, String)> {
        crate::log::read_all(store)
            .unwrap()
            .into_iter()
            .filter_map(|r| match r {
                Record::Tag { hash, tag, .. } => Some((hash, tag)),
                _ => None,
            })
            .collect()
    }

    /// Every (hash, tag) in the index, sorted.
    pub fn indexed_tags(conn: &Connection) -> Vec<(String, String)> {
        conn.prepare("SELECT hash, tag FROM tags ORDER BY hash, tag")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    pub fn sorted(mut v: Vec<(String, String)>) -> Vec<(String, String)> {
        v.sort();
        v
    }

    pub fn pairs(hashes: &[&String], tags: &[&str]) -> Vec<(String, String)> {
        let mut v = Vec::new();
        for h in hashes {
            for t in tags {
                v.push((h.to_string(), t.to_string()));
            }
        }
        sorted(v)
    }

    #[test]
    fn tags_new_and_duplicate_files_once_per_blob() {
        let (dir, store, mut conn) = setup("ingest-tag");
        let fox = store::hash_file(&dir.join("src/a/note.txt")).unwrap();
        let other = store::hash_file(&dir.join("src/b/other.txt")).unwrap();
        // `family` and `FAMILY` are one tag.
        let o = tagged(&["  Lisbon   trip ", "family", "FAMILY"]);
        let s = ingest(&store, &mut conn, &[dir.join("src")], &o).unwrap();
        assert_eq!((s.processed, s.new_blobs, s.known), (3, 2, 1));
        assert_eq!((s.tagged, s.already_tagged), (2, 0));
        // Two files have the fox's content: its blob is tagged once.
        let want = pairs(&[&fox, &other], &["Lisbon trip", "family"]);
        assert_eq!(sorted(logged_tags(&store)), want);
        assert_eq!(indexed_tags(&conn), want);
        // The tags follow their blob's ingest record in the log.
        let log = crate::log::read_all(&store).unwrap();
        for (i, r) in log.iter().enumerate() {
            if let Record::Tag { hash, .. } = r {
                assert!(
                    log[..i]
                        .iter()
                        .any(|e| matches!(e, Record::Ingest { hash: h, .. } if h == hash))
                );
            }
        }

        // Content already in the store, from another path: its blob gets the
        // new tag, the tag it has is not given again.
        let more = dir.join("more");
        fs::create_dir_all(&more).unwrap();
        fs::write(more.join("fox.txt"), "the quick brown fox").unwrap();
        let s = ingest(&store, &mut conn, &[more], &tagged(&["family", "beach"])).unwrap();
        assert_eq!((s.processed, s.known), (1, 1));
        assert_eq!((s.tagged, s.already_tagged), (1, 0), "it gains beach");
        let mut want = want;
        want.push((fox.clone(), "beach".into()));
        let want = sorted(want);
        assert_eq!(sorted(logged_tags(&store)), want);
        assert_eq!(indexed_tags(&conn), want);

        drop(conn);
        crate::maintenance::reindex(&store, None).unwrap();
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(indexed_tags(&conn), want, "reindex reproduces the tags");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unchanged_files_are_tagged_too() {
        let (dir, store, mut conn) = setup("ingest-tag-unchanged");
        let fox = store::hash_file(&dir.join("src/a/note.txt")).unwrap();
        let other = store::hash_file(&dir.join("src/b/other.txt")).unwrap();
        let src = [dir.join("src")];
        ingest(&store, &mut conn, &src, &opts()).unwrap();
        let s = ingest(&store, &mut conn, &src, &tagged(&["Lisbon trip"])).unwrap();
        assert_eq!((s.processed, s.unchanged), (0, 3));
        assert_eq!((s.tagged, s.already_tagged), (2, 0));
        let want = pairs(&[&fox, &other], &["Lisbon trip"]);
        assert_eq!(sorted(logged_tags(&store)), want);
        assert_eq!(indexed_tags(&conn), want);
        // Again: nothing new to log.
        let s = ingest(&store, &mut conn, &src, &tagged(&["lisbon TRIP"])).unwrap();
        assert_eq!(s.unchanged, 3);
        assert_eq!((s.tagged, s.already_tagged), (0, 2));
        assert_eq!(sorted(logged_tags(&store)), want);

        drop(conn);
        crate::maintenance::reindex(&store, None).unwrap();
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(indexed_tags(&conn), want);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_tag_already_given_keeps_its_spelling_and_is_not_logged_again() {
        let (dir, store, mut conn) = setup("ingest-tag-present");
        let fox = store::hash_file(&dir.join("src/a/note.txt")).unwrap();
        let other = store::hash_file(&dir.join("src/b/other.txt")).unwrap();
        ingest(&store, &mut conn, &[dir.join("src/a")], &opts()).unwrap();
        let records =
            annotate::tag_records(&conn, "Family", std::slice::from_ref(&fox), true).unwrap();
        annotate::record(&store, &mut conn, "test", &records).unwrap();

        let s = ingest(&store, &mut conn, &[dir.join("src")], &tagged(&["family"])).unwrap();
        assert_eq!((s.unchanged, s.known, s.new_blobs), (1, 1, 1));
        assert_eq!((s.tagged, s.already_tagged), (1, 1));
        assert_eq!(s.tags, ["Family"], "reported as the store writes it");
        let want = pairs(&[&fox, &other], &["Family"]);
        assert_eq!(sorted(logged_tags(&store)), want, "one record per blob");
        assert_eq!(indexed_tags(&conn), want);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn removed_content_is_not_tagged() {
        let (dir, store, mut conn) = setup("ingest-tag-removed");
        let fox = store::hash_file(&dir.join("src/a/note.txt")).unwrap();
        let other = store::hash_file(&dir.join("src/b/other.txt")).unwrap();
        let src = [dir.join("src")];
        ingest(&store, &mut conn, &src, &opts()).unwrap();
        crate::maintenance::remove(&store, &mut conn, &[other[..12].to_string()], "test", true)
            .unwrap();

        let s = ingest(&store, &mut conn, &src, &tagged(&["family"])).unwrap();
        assert_eq!((s.unchanged, s.removed), (2, 1));
        assert_eq!((s.tagged, s.already_tagged), (1, 0));
        let want = pairs(&[&fox], &["family"]);
        assert_eq!(sorted(logged_tags(&store)), want);
        assert_eq!(indexed_tags(&conn), want);

        // Allowed back in, it is tagged.
        let o = Options {
            allow_removed: true,
            ..tagged(&["family"])
        };
        let s = ingest(&store, &mut conn, &src, &o).unwrap();
        assert_eq!(s.new_blobs, 1);
        assert_eq!((s.tagged, s.already_tagged), (1, 1));
        let want = pairs(&[&fox, &other], &["family"]);
        assert_eq!(sorted(logged_tags(&store)), want);
        assert_eq!(indexed_tags(&conn), want);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_bad_tag_fails_before_anything_is_written() {
        let (dir, store, mut conn) = setup("ingest-tag-bad");
        let long = "x".repeat(101);
        for bad in ["a,b", "   ", long.as_str()] {
            let o = tagged(&["fine", bad]);
            assert!(ingest(&store, &mut conn, &[dir.join("src")], &o).is_err());
            assert!(store.list_blobs().unwrap().blobs.is_empty());
            assert!(crate::log::read_all(&store).unwrap().is_empty());
            assert_eq!(count(&conn, "SELECT count(*) FROM blobs"), 0);
            assert_eq!(count(&conn, "SELECT count(*) FROM tags"), 0);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dry_run_writes_no_tags() {
        let (dir, store, mut conn) = setup("ingest-tag-dry");
        let src = [dir.join("src")];
        let dry = Options {
            dry_run: true,
            ..tagged(&["family"])
        };
        let s = ingest(&store, &mut conn, &src, &dry).unwrap();
        assert_eq!(s.processed, 3);
        assert_eq!((s.tagged, s.already_tagged), (2, 0));
        assert!(crate::log::read_all(&store).unwrap().is_empty());

        // Stored and unchanged files would be tagged; nothing is written.
        ingest(&store, &mut conn, &[dir.join("src/a")], &opts()).unwrap();
        let s = ingest(&store, &mut conn, &src, &dry).unwrap();
        assert_eq!((s.unchanged, s.known, s.new_blobs), (1, 1, 1));
        assert_eq!((s.tagged, s.already_tagged), (2, 0));
        assert!(logged_tags(&store).is_empty());
        assert_eq!(count(&conn, "SELECT count(*) FROM tags"), 0);

        // Content that has the tag would not gain it.
        ingest(&store, &mut conn, &src, &tagged(&["Family"])).unwrap();
        let before = crate::log::read_all(&store).unwrap().len();
        let s = ingest(&store, &mut conn, &src, &dry).unwrap();
        assert_eq!((s.tagged, s.already_tagged), (0, 2));
        assert_eq!(crate::log::read_all(&store).unwrap().len(), before);
        fs::remove_dir_all(&dir).unwrap();
    }
}
