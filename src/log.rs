//! The record of what happened to a store, one JSON object per line, one file
//! per device (`log/<device>.jsonl`). Together with the blobs it is the
//! source of truth: the index is rebuilt from it by replaying all records.
//!
//! Every record carries `seq`, a sequence number assigned under the store's
//! exclusive lock and increasing across all log files of the store. Replay
//! follows `seq`. Records written before sequence numbers existed have none
//! (read as 0) and are replayed first, ordered by their `at` timestamp.
//!
//! Besides ingests and removals, the log holds what people say about content:
//! tags (`tag`, `untag`) and corrections of its capture time or location
//! (`correct`).
//!
//! The records are part of store format 1, specified in
//! `docs/store-format.md`; `testdata/store-v1` is a store of it that the tests
//! read. Reading is strict: a record with a field, value or form the format
//! does not have is an error, never ignored, so that nothing is misread or
//! lost when a record is copied. Changing what castle writes means a new
//! store format.
//!
//! The one exception to appending: `remove` drops everything the log says about
//! removed content before its removal (see `forget_removed`), so the tombstone
//! is all that is left of it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::store::{self, Store};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Record {
    /// `path` on `device` (size, mtime as found there) was ingested as `hash`.
    Ingest {
        #[serde(default)]
        seq: u64,
        hash: String,
        size: u64,
        device: String,
        /// As text, see `source_path::text`.
        path: String,
        /// The path's exact bytes in hex, if `path` does not say them exactly
        /// (it is not valid UTF-8).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path_hex: Option<String>,
        /// Whole seconds, `mtime_ns` rounded down; null if unknown, never left out.
        mtime: Option<i64>,
        /// Nanoseconds since the epoch, where the filesystem provides them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mtime_ns: Option<i64>,
        at: i64,
    },
    /// The blob was deliberately deleted. Later ingests of the same content are
    /// refused unless explicitly allowed, which then appends a new `Ingest`.
    /// Its tags and corrections go with it.
    Remove {
        #[serde(default)]
        seq: u64,
        hash: String,
        at: i64,
    },
    /// The blob was given a tag (normalized, see `annotate::normalize_tag`).
    /// Tags are compared ignoring case.
    Tag {
        #[serde(default)]
        seq: u64,
        hash: String,
        tag: String,
        at: i64,
    },
    /// The blob's tag was taken away.
    Untag {
        #[serde(default)]
        seq: u64,
        hash: String,
        tag: String,
        at: i64,
    },
    /// A field of the blob's metadata was set by hand, or (`value: null`) given
    /// back to what the file itself says.
    Correct {
        #[serde(default)]
        seq: u64,
        hash: String,
        #[serde(flatten)]
        correction: Correction,
        at: i64,
    },
}

/// A correction: `{"field": "taken_at", "value": "2019-06-14T12:30:45"}` or
/// `{"field": "location", "value": {"lat": 38.72, "lon": -9.14}}`. A null value
/// undoes the correction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "snake_case")]
pub enum Correction {
    /// In the form `annotate::parse_taken` produces.
    TakenAt(Option<String>),
    Location(Option<Location>),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Location {
    pub lat: f64,
    pub lon: f64,
}

impl Location {
    pub fn is_valid(&self) -> bool {
        (-90.0..=90.0).contains(&self.lat) && (-180.0..=180.0).contains(&self.lon)
    }
}

impl Record {
    pub fn at(&self) -> i64 {
        match self {
            Record::Ingest { at, .. }
            | Record::Remove { at, .. }
            | Record::Tag { at, .. }
            | Record::Untag { at, .. }
            | Record::Correct { at, .. } => *at,
        }
    }

    pub fn seq(&self) -> u64 {
        match self {
            Record::Ingest { seq, .. }
            | Record::Remove { seq, .. }
            | Record::Tag { seq, .. }
            | Record::Untag { seq, .. }
            | Record::Correct { seq, .. } => *seq,
        }
    }

    /// The record without its sequence number, as JSON: what it says,
    /// whichever store it is in. Copies of a record in two stores (see
    /// `replicate`) have the same identity but their own sequence numbers.
    pub fn identity(&self) -> String {
        let mut r = self.clone();
        r.set_seq(0);
        serde_json::to_string(&r).expect("records serialize")
    }

    fn set_seq(&mut self, n: u64) {
        match self {
            Record::Ingest { seq, .. }
            | Record::Remove { seq, .. }
            | Record::Tag { seq, .. }
            | Record::Untag { seq, .. }
            | Record::Correct { seq, .. } => *seq = n,
        }
    }

    pub fn hash(&self) -> &str {
        match self {
            Record::Ingest { hash, .. }
            | Record::Remove { hash, .. }
            | Record::Tag { hash, .. }
            | Record::Untag { hash, .. }
            | Record::Correct { hash, .. } => hash,
        }
    }

    /// The fields a record of this kind may have, `op` included, and those
    /// it must have beyond what deserializing already requires.
    fn keys(&self) -> (&'static [&'static str], &'static [&'static str]) {
        match self {
            Record::Ingest { .. } => (
                &[
                    "op", "seq", "hash", "size", "device", "path", "path_hex", "mtime", "mtime_ns",
                    "at",
                ],
                &[],
            ),
            Record::Remove { .. } => (&["op", "seq", "hash", "at"], &[]),
            Record::Tag { .. } | Record::Untag { .. } => (&["op", "seq", "hash", "tag", "at"], &[]),
            Record::Correct { .. } => (&["op", "seq", "hash", "field", "value", "at"], &["value"]),
        }
    }

    /// Whether the record's own values are well-formed: they were checked
    /// before it was written, so anything else is damage. Only invariants
    /// that cannot drift: re-normalizing a tag with a later castle (or newer
    /// Unicode tables) need not give the same string, and a record that was
    /// valid when written must stay readable.
    pub(crate) fn check(&self) -> Result<()> {
        if !store::is_hash(self.hash()) {
            bail!("invalid blob hash {:?}", self.hash());
        }
        match self {
            Record::Tag { tag, .. } | Record::Untag { tag, .. } => {
                if !crate::annotate::is_plausible_tag(tag) {
                    bail!("invalid tag {tag:?}");
                }
            }
            Record::Correct { correction, .. } => match correction {
                // In the one form castle writes, so that equal times are
                // equal strings, or one castles before format 1 wrote.
                Correction::TakenAt(Some(t)) => {
                    if crate::annotate::parse_taken(t).ok().as_deref() != Some(t.as_str())
                        && !is_prototype_taken(t)
                    {
                        bail!("invalid capture time {t:?}");
                    }
                }
                Correction::Location(Some(l)) if !l.is_valid() => {
                    bail!("invalid location {},{}", l.lat, l.lon);
                }
                _ => {}
            },
            // The text must be what the exact bytes give, so the two never
            // disagree about which path it was.
            Record::Ingest {
                path,
                path_hex: Some(hex),
                ..
            } => match crate::source_path::from_hex(hex) {
                Some(raw) if raw == path.as_bytes() => {
                    bail!("path_hex {hex:?} where path {path:?} says the bytes already")
                }
                Some(raw) if !raw.is_empty() && crate::source_path::text(&raw) == *path => {}
                Some(raw) if !raw.is_empty() => {
                    bail!("path {path:?} does not match its path_hex {hex:?}")
                }
                _ => bail!("invalid path_hex {hex:?}"),
            },
            Record::Ingest { .. } | Record::Remove { .. } => {}
        }
        Ok(())
    }
}

/// A capture time as castles before format 1 wrote it for an input like
/// `2019-06-14 12:30Z01:00`: `Z` followed by an offset without a sign
/// (`2019-06-14T12:30:00Z01:00`). Read so that such a store stays readable;
/// never written.
fn is_prototype_taken(t: &str) -> bool {
    t.split_once('Z').is_some_and(|(time, offset)| {
        !offset.is_empty() && {
            let signed = format!("{time}+{offset}");
            crate::annotate::parse_taken(&signed).ok() == Some(signed)
        }
    })
}

/// Appends records to this device's log. Open only under the exclusive lock.
pub struct LogWriter {
    out: BufWriter<File>,
    path: PathBuf,
    next_seq: u64,
    store_root: PathBuf,
    /// The store's format; a store from before format 1 gets a format 1
    /// marker before the first record is appended.
    format: u64,
}

impl LogWriter {
    pub fn open(store: &Store, device: &str) -> Result<LogWriter> {
        LogWriter::open_file(store, &format!("{}.jsonl", file_name_for(device)?))
    }

    /// Open the log file `name` (in `log/`) for appending.
    fn open_file(store: &Store, name: &str) -> Result<LogWriter> {
        if !is_log_name(name) {
            bail!("{name:?} is not the name of a log file");
        }
        let dir = store.log_dir();
        store::create_dirs_synced(&dir)?;
        let path = dir.join(name);
        let created = !path.exists();
        let file = store::private_options()
            .create(true)
            .read(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        store::make_private(&path, 0o600)?;
        if created {
            crate::fsync::sync(&file)?;
            store::sync_dir(&dir)?;
        } else {
            repair_tail(&path)?;
        }
        let next_seq = max_seq(store)? + 1;
        Ok(LogWriter {
            out: BufWriter::new(file),
            path,
            next_seq,
            store_root: store.root().to_path_buf(),
            format: store.format()?,
        })
    }

    /// Append a record, assigning it the next sequence number, which is returned.
    /// The first record in a store from before format 1 upgrades it.
    pub fn append(&mut self, mut record: Record) -> Result<u64> {
        if self.format < store::FORMAT {
            store::upgrade_format(&self.store_root)?;
            self.format = store::FORMAT;
        }
        let seq = self.next_seq;
        record.set_seq(seq);
        // One write per record, newline included.
        let mut line = serde_json::to_vec(&record)?;
        line.push(b'\n');
        self.out.write_all(&line)?;
        self.next_seq += 1;
        Ok(seq)
    }

    /// The sequence number of the last record appended (or, if none was, the
    /// highest in the store when this writer was opened).
    pub fn last_seq(&self) -> u64 {
        self.next_seq - 1
    }

    /// Flush and fsync everything appended so far.
    pub fn sync(&mut self) -> Result<()> {
        self.out
            .flush()
            .with_context(|| format!("writing {}", self.path.display()))?;
        crate::fsync::sync(self.out.get_ref())?;
        Ok(())
    }
}

impl Drop for LogWriter {
    fn drop(&mut self) {
        let _ = self.sync();
    }
}

/// Append records copied from another store, each to the log file of the
/// name it had there, numbered in the order given after every record already
/// in this store, and sync them. Returns the records with their new numbers.
/// Call under the exclusive lock.
pub fn append_copied(store: &Store, records: Vec<(String, Record)>) -> Result<Vec<Record>> {
    if let Some((name, _)) = records.iter().find(|(name, _)| !is_log_name(name)) {
        bail!("{name:?} is not the name of a log file");
    }
    // Copies from another machine have not been read from a log here.
    for (_, r) in &records {
        r.check().context("refusing to copy a damaged log record")?;
    }
    // One writer per file, also where names differing only in case are one
    // file (the macOS default): log names are ASCII. On other filesystems
    // such records share the file whose name came first, which is harmless
    // (see `file_name_for`).
    let mut writers: HashMap<String, LogWriter> = HashMap::new();
    let mut next = max_seq(store)? + 1;
    let mut out = Vec::with_capacity(records.len());
    for (name, mut record) in records {
        let writer = match writers.entry(name.to_ascii_lowercase()) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(LogWriter::open_file(store, &name)?)
            }
        };
        writer.next_seq = next;
        let seq = writer.append(record.clone())?;
        record.set_seq(seq);
        next = seq + 1;
        out.push(record);
    }
    for w in writers.values_mut() {
        w.sync()?;
    }
    Ok(out)
}

/// Whether `name` can be a log file's name: a plain file name ending in
/// `.jsonl`.
pub(crate) fn is_log_name(name: &str) -> bool {
    name.ends_with(".jsonl")
        && !name.contains(['/', '\\'])
        && Path::new(name).file_name() == Some(std::ffi::OsStr::new(name))
}

/// An interrupted write can leave the last line without its newline. Appending
/// after it would merge the next record into the broken line, so first: keep a
/// complete record by adding the newline; move anything else aside.
fn repair_tail(path: &Path) -> Result<()> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok(());
    }
    let mut last = [0u8; 1];
    file.seek(SeekFrom::Start(len - 1))?;
    file.read_exact(&mut last)?;
    if last[0] == b'\n' {
        return Ok(());
    }
    // Find the start of the last line, reading backwards in growing chunks.
    let mut window = 4096u64;
    let (start, tail) = loop {
        let from = len.saturating_sub(window);
        file.seek(SeekFrom::Start(from))?;
        let mut buf = vec![0; (len - from) as usize];
        file.read_exact(&mut buf)?;
        if let Some(i) = buf.iter().rposition(|&b| b == b'\n') {
            break (from + i as u64 + 1, buf.split_off(i + 1));
        }
        if from == 0 {
            break (0, buf);
        }
        window *= 4;
    };
    if parse_line(&tail).is_ok() {
        file.seek(SeekFrom::End(0))?;
        file.write_all(b"\n")?;
        say!(
            "note: {}: completed a record missing its newline",
            path.display()
        );
    } else {
        let aside = path.with_extension(format!(
            "jsonl.torn-{}-{}",
            std::process::id(),
            crate::ingest::unix_secs(std::time::SystemTime::now()).unwrap_or(0)
        ));
        store::write_private(&aside, &tail)?;
        file.set_len(start)?;
        say!(
            "warn: {}: moved an incomplete last record (interrupted write) to {}",
            path.display(),
            aside.display()
        );
    }
    crate::fsync::sync(&file)?;
    Ok(())
}

/// The highest sequence number in any log file, read from each file's tail.
/// A complete line there that is not a record is an error, as in replay:
/// numbering past it could reuse its number.
pub fn max_seq(store: &Store) -> Result<u64> {
    let mut max = 0;
    for path in log_files(store)? {
        let mut file = File::open(&path)?;
        let len = file.metadata()?.len();
        let mut window = 4096u64;
        loop {
            let from = len.saturating_sub(window);
            file.seek(SeekFrom::Start(from))?;
            let mut buf = Vec::new();
            Read::by_ref(&mut file).take(window).read_to_end(&mut buf)?;
            // Skip a partial first line unless we read from 0. The last piece
            // has no newline: a record, or an interrupted write, which is
            // skipped as replay skips it.
            let lines: Vec<&[u8]> = buf.split(|&b| b == b'\n').collect();
            let whole = if from == 0 { &lines[..] } else { &lines[1..] };
            let mut found = None;
            if let Some((tail, terminated)) = whole.split_last() {
                found = parse_line(tail).ok();
                if found.is_none() {
                    for line in terminated.iter().rev() {
                        if line.iter().all(u8::is_ascii_whitespace) {
                            continue;
                        }
                        match parse_line(line) {
                            Ok(r) => {
                                found = Some(r);
                                break;
                            }
                            Err(e) => {
                                // Reading the whole file names the line, as replay does.
                                read_placed(std::slice::from_ref(&path), false)?;
                                bail!(
                                    "{}: damaged log record near its end: {e:#}. {DAMAGED_FIX}.",
                                    path.display()
                                )
                            }
                        }
                    }
                }
            }
            match found {
                Some(r) => {
                    max = max.max(r.seq());
                    break;
                }
                None if from == 0 => break,
                None => window *= 4,
            }
        }
    }
    Ok(max)
}

pub(crate) fn log_files(store: &Store) -> Result<Vec<PathBuf>> {
    let dir = store.log_dir();
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        // By name, not `extension()`: a log named just `.jsonl` (an empty device
        // name in older versions) has no extension in Rust's terms.
        if path.is_file()
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(".jsonl"))
        {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// True if the store has any log records, i.e. an index can be rebuilt from it.
pub fn has_records(store: &Store) -> Result<bool> {
    for path in log_files(store)? {
        if fs::metadata(&path)?.len() > 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Read one record (a line without its newline), strictly: see the module
/// documentation.
pub fn parse_line(line: &[u8]) -> Result<Record> {
    let record: Record = serde_json::from_slice(line)?;
    // Serde ignores unknown fields (and `deny_unknown_fields` does not work
    // with the flattened correction), so the keys are checked on their own.
    let object: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(line)?;
    let (allowed, required) = record.keys();
    if let Some(key) = object.keys().find(|k| !allowed.contains(&k.as_str())) {
        bail!("unknown field {key:?}");
    }
    if let Some(key) = required.iter().find(|k| !object.contains_key(**k)) {
        bail!("missing field {key:?}");
    }
    // Castle leaves these out when it has none; null is not one of their values.
    if let Some(key) = ["path_hex", "mtime_ns"]
        .iter()
        .find(|k| object.get(**k).is_some_and(serde_json::Value::is_null))
    {
        bail!("{key:?} must not be null");
    }
    record.check()?;
    Ok(record)
}

/// A record and where it is: (seq, at, file, line), the replay order.
type Placed = (u64, i64, usize, usize, Record);

/// An incomplete last line: (file, line, bytes).
type Torn = (usize, usize, Vec<u8>);

/// A complete log line that is not a record: damage (or a record of a format
/// this castle does not know), not an interrupted write. Every command stops
/// with this error, rather than build a wrong index or number past it.
#[derive(Debug, Clone, PartialEq)]
pub struct Damaged {
    pub path: PathBuf,
    /// From 1, blank lines included.
    pub line: usize,
    /// Why it is not a record.
    pub reason: String,
}

/// What to do about a damaged line; `castle verify` says it too.
pub const DAMAGED_FIX: &str = "a complete line that is not a record is damage, not an \
     interrupted write. Keep a copy of the log file, then restore it from a backup, or \
     delete the line and replicate from a replica into this store (see \
     docs/backups.md#a-damaged-log)";

impl std::fmt::Display for Damaged {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "{}:{}: damaged log record: {}. The log is the source of truth, so castle \
             stops here: {DAMAGED_FIX}. `castle verify` lists every damaged line.",
            self.path.display(),
            self.line,
            self.reason
        )
    }
}

impl std::error::Error for Damaged {}

/// Every damaged line in the store's logs (see `Damaged`).
pub fn damaged_lines(store: &Store) -> Result<Vec<Damaged>> {
    let mut damaged = Vec::new();
    scan(&log_files(store)?, false, &mut damaged)?;
    Ok(damaged)
}

/// Every record of every log file, in replay order, and the incomplete last
/// lines (traces of interrupted writes), which are skipped (with a warning,
/// if `warn`). Any other unreadable line is an error (`Damaged`, the first
/// of them), so that a damaged log never produces a silently incomplete
/// index. Lines are numbered from 1, blank ones included.
fn read_placed(files: &[PathBuf], warn: bool) -> Result<(Vec<Placed>, Vec<Torn>)> {
    let mut damaged = Vec::new();
    let found = scan(files, warn, &mut damaged)?;
    match damaged.into_iter().next() {
        Some(d) => Err(d.into()),
        None => Ok(found),
    }
}

/// `read_placed`, collecting damaged lines in `damaged` instead of failing.
fn scan(
    files: &[PathBuf],
    warn: bool,
    damaged: &mut Vec<Damaged>,
) -> Result<(Vec<Placed>, Vec<Torn>)> {
    let mut records = Vec::new();
    let mut torn = Vec::new();
    for (file_no, path) in files.iter().enumerate() {
        let mut reader = BufReader::new(File::open(path)?);
        let mut line = Vec::new();
        let mut n = 0;
        loop {
            line.clear();
            if reader.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            n += 1;
            let terminated = line.ends_with(b"\n");
            let content = line.strip_suffix(b"\n").unwrap_or(&line);
            if content.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            match parse_line(content) {
                Ok(r) => records.push((r.seq(), r.at(), file_no, n, r)),
                Err(e) if !terminated => {
                    if warn {
                        say!(
                            "warn: {}:{n}: skipping incomplete last record (interrupted write): {e}",
                            path.display()
                        );
                    }
                    torn.push((file_no, n, content.to_vec()));
                }
                Err(e) => damaged.push(Damaged {
                    path: path.clone(),
                    line: n,
                    // serde counts lines within the record, which is one.
                    reason: format!("{e:#}").replace(" at line 1 column ", " at column "),
                }),
            }
        }
    }
    records.sort_by_key(|r| (r.0, r.1, r.2, r.3));
    Ok((records, torn))
}

/// All records from all devices, in replay order (see `read_placed` for
/// unreadable lines).
pub fn read_all(store: &Store) -> Result<Vec<Record>> {
    let (records, _) = read_placed(&log_files(store)?, true)?;
    Ok(records.into_iter().map(|r| r.4).collect())
}

/// Like `read_all`, with the name of the log file each record is in.
pub fn read_all_with_files(store: &Store) -> Result<Vec<(String, Record)>> {
    let files = log_files(store)?;
    let (records, _) = read_placed(&files, true)?;
    Ok(records
        .into_iter()
        .map(|r| {
            let name = files[r.2].file_name().unwrap_or_default();
            (name.to_string_lossy().into_owned(), r.4)
        })
        .collect())
}

/// What `forget_removed` dropped.
#[derive(Debug, Default, PartialEq)]
pub struct Forgotten {
    /// Content the log had history of from before its removal.
    pub hashes: BTreeSet<String>,
    /// Records dropped from the logs.
    pub records: usize,
    /// Log files rewritten.
    pub files: usize,
    /// Incomplete records (torn last lines, or files they were moved aside
    /// to by `repair_tail`) dropped because they mention removed content.
    pub torn: usize,
}

/// The file a log is rewritten to before it replaces the log: short, so it
/// fits wherever a log's own (possibly long) name does, and not `*.jsonl`, so
/// a leftover one is never read as a log. Deleted when found.
const REWRITING: &str = "rewriting.tmp";

/// Whether `name` is what `repair_tail` moves an incomplete record aside to:
/// `<log>.jsonl.torn-<pid>-<secs>`. Never a log itself, whatever the device
/// is called: logs end in `.jsonl`.
fn is_torn_aside(name: &str) -> bool {
    let Some((_, tail)) = name.rsplit_once(".jsonl.torn-") else {
        return false;
    };
    let mut parts = tail.split('-');
    let number =
        |p: Option<&str>| p.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    number(parts.next()) && number(parts.next()) && parts.next().is_none()
}

/// Forget the history of removed content: every record of a hash that
/// replays before that hash's last `remove` (its ingests with their source
/// paths, tags, corrections, earlier removals) is dropped, so only the
/// tombstone remains. Replay gives the same result without them: a removal
/// discards everything before it. Records after it (content ingested again
/// with `--allow-removed`) stay.
///
/// Incomplete records that mention removed content, or any hash in `also`
/// (blobs deleted without a tombstone because they were never logged), are
/// dropped as well. Each changed file is replaced atomically.
///
/// Call with the exclusive lock held and no `LogWriter` open: it would keep
/// appending to the replaced file.
pub fn forget_removed(store: &Store, also: &HashSet<String>) -> Result<Forgotten> {
    let dir = store.log_dir();
    let leftover = dir.join(REWRITING);
    if leftover.exists() {
        fs::remove_file(&leftover).with_context(|| format!("deleting {}", leftover.display()))?;
    }
    let files = log_files(store)?;
    let (records, torn) = read_placed(&files, false)?;
    let mut last_remove: HashMap<&str, usize> = HashMap::new();
    for (rank, r) in records.iter().enumerate() {
        if let Record::Remove { hash, .. } = &r.4 {
            last_remove.insert(hash, rank);
        }
    }
    let mut out = Forgotten::default();
    let mut dropped: HashMap<usize, HashSet<usize>> = HashMap::new();
    for (rank, r) in records.iter().enumerate() {
        let hash = r.4.hash();
        if last_remove.get(hash).is_some_and(|&last| rank < last) {
            dropped.entry(r.2).or_default().insert(r.3);
            out.hashes.insert(hash.to_string());
            out.records += 1;
        }
    }
    let mentioned = |bytes: &[u8]| -> Option<String> {
        let text = String::from_utf8_lossy(bytes);
        last_remove
            .keys()
            .copied()
            .chain(also.iter().map(String::as_str))
            .find(|h| text.contains(h))
            .map(str::to_string)
    };
    for (file_no, line_no, bytes) in &torn {
        if let Some(h) = mentioned(bytes) {
            dropped.entry(*file_no).or_default().insert(*line_no);
            out.hashes.insert(h);
            out.torn += 1;
        }
    }
    let torn_files = torn_aside_mentioning(store, mentioned)?;
    for (_, h) in &torn_files {
        out.hashes.insert(h.clone());
        out.torn += 1;
    }
    drop(records);

    let mut file_nos: Vec<&usize> = dropped.keys().collect();
    file_nos.sort();
    for &file_no in file_nos {
        rewrite_without(&files[file_no], &leftover, &dropped[&file_no])?;
        out.files += 1;
    }
    for (path, _) in &torn_files {
        fs::remove_file(path).with_context(|| format!("deleting {}", path.display()))?;
    }
    if out.files > 0 || !torn_files.is_empty() {
        store::sync_dir(&dir)?;
    }
    Ok(out)
}

/// The files incomplete records were moved aside to that mention a hash
/// (`mentioned` says which), with that hash.
fn torn_aside_mentioning(
    store: &Store,
    mentioned: impl Fn(&[u8]) -> Option<String>,
) -> Result<Vec<(PathBuf, String)>> {
    let dir = store.log_dir();
    let mut found = Vec::new();
    if !dir.is_dir() {
        return Ok(found);
    }
    for entry in fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if is_torn_aside(&name)
            && path.is_file()
            && let Some(h) = mentioned(&fs::read(&path)?)
        {
            found.push((path, h));
        }
    }
    Ok(found)
}

/// Removed content that files with incomplete records still mention (which
/// `forget_removed` deletes). Last lines of logs are not checked: `read_all`
/// warns about those, and the next write moves them aside.
pub fn torn_aside_mentions(store: &Store, removed: &HashSet<&String>) -> Result<Vec<String>> {
    let found = torn_aside_mentioning(store, |bytes| {
        let text = String::from_utf8_lossy(bytes);
        removed
            .iter()
            .find(|h| text.contains(h.as_str()))
            .map(|h| (*h).clone())
    })?;
    Ok(found.into_iter().map(|(_, h)| h).collect())
}

/// Replace the log at `path` with a copy, written via `tmp`, that lacks the
/// lines numbered in `drop` (from 1, as `read_placed` counts them). Every
/// other line is copied byte for byte, streamed rather than held in memory.
fn rewrite_without(path: &Path, tmp: &Path, drop: &HashSet<usize>) -> Result<()> {
    let mut reader = BufReader::new(File::open(path)?);
    let file = store::private_options()
        .write(true)
        .create_new(true)
        .open(tmp)
        .with_context(|| format!("creating {}", tmp.display()))?;
    let mut out = BufWriter::new(file);
    let mut line = Vec::new();
    let mut n = 0;
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        n += 1;
        if !drop.contains(&n) {
            out.write_all(&line)?;
        }
    }
    let file = out.into_inner().map_err(|e| e.into_error())?;
    crate::fsync::sync(&file)?;
    fs::rename(tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

/// The log file name for a device: letters, digits, `-`, `_` and non-leading
/// `.` are kept, every other byte is percent-encoded, so the name is never
/// empty, `.` or `..`, and device names differing in other characters never
/// share a file. On case-insensitive filesystems (the macOS default), names
/// differing only in case do share one; that is harmless, because every record
/// carries its device, and replay reads records, not file names.
pub fn file_name_for(device: &str) -> Result<String> {
    if device.trim().is_empty() {
        bail!("the device name must not be empty");
    }
    let mut out = String::new();
    for (i, b) in device.bytes().enumerate() {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || (b == b'.' && i > 0) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    Ok(out)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::store::tests::temp_dir;

    pub fn ingest_record(hash: &str, device: &str, path: &str, at: i64) -> Record {
        Record::Ingest {
            seq: 0,
            hash: hash.into(),
            size: 5,
            device: device.into(),
            path: path.into(),
            path_hex: None,
            mtime: Some(1),
            mtime_ns: Some(1_000_000_000),
            at,
        }
    }

    fn h(c: char) -> String {
        c.to_string().repeat(64)
    }

    #[test]
    fn path_hex_is_written_only_when_needed_and_checked() {
        let mut r = ingest_record(&h('a'), "d", "/a.txt", 1);
        let line = serde_json::to_string(&r).unwrap();
        assert!(!line.contains("path_hex"), "{line}");
        if let Record::Ingest { path, path_hex, .. } = &mut r {
            *path = "/\\xFF".into();
            *path_hex = Some("2fff".into());
        }
        let line = serde_json::to_string(&r).unwrap();
        assert_eq!(parse_line(line.as_bytes()).unwrap(), r);
        // The text must be what the bytes give.
        let other = line.replace(r#""/\\xFF""#, r#""/\\xFE""#);
        assert_ne!(other, line);
        assert!(parse_line(other.as_bytes()).is_err(), "{other}");
        // Only where the text does not say the bytes already.
        let redundant = serde_json::to_string(&ingest_record(&h('a'), "d", "/a.txt", 1))
            .unwrap()
            .replace(
                r#""path":"/a.txt","#,
                r#""path":"/a.txt","path_hex":"2f612e747874","#,
            );
        assert!(redundant.contains("path_hex"), "{redundant}");
        assert!(parse_line(redundant.as_bytes()).is_err(), "{redundant}");
        for null in [r#""path_hex":null,"#, r#""mtime_ns":null,"#] {
            let line = line.replace(r#""mtime":1,"#, &format!(r#""mtime":1,{null}"#));
            assert!(line.contains(null), "{line}");
            assert!(parse_line(line.as_bytes()).is_err(), "{line}");
        }
        for bad in ["\"2fFF\"", "\"2ff\"", "\"\"", "7"] {
            let line = line.replace("\"2fff\"", bad);
            assert!(parse_line(line.as_bytes()).is_err(), "{line}");
        }
    }

    #[test]
    fn sequence_numbers_order_replay_across_devices() {
        let dir = temp_dir("log-seq");
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        {
            let mut z = LogWriter::open(&store, "zz").unwrap();
            assert_eq!(z.append(ingest_record(&h('a'), "zz", "/a", 10)).unwrap(), 1);
            z.append(Record::Remove {
                seq: 0,
                hash: h('a'),
                at: 10,
            })
            .unwrap();
        }
        {
            // Same second, a log file that sorts first: seq still puts it last.
            let mut a = LogWriter::open(&store, "aa").unwrap();
            assert_eq!(a.append(ingest_record(&h('a'), "aa", "/a", 10)).unwrap(), 3);
        }
        let ops: Vec<(u64, bool)> = read_all(&store)
            .unwrap()
            .iter()
            .map(|r| (r.seq(), matches!(r, Record::Ingest { .. })))
            .collect();
        assert_eq!(ops, [(1, true), (2, false), (3, true)]);
        assert!(store.log_dir().join("aa.jsonl").is_file());
        assert_eq!(file_name_for("desk top/1").unwrap(), "desk%20top%2F1");
        assert_ne!(file_name_for("a/b").unwrap(), file_name_for("a_b").unwrap());
        assert_eq!(file_name_for(".").unwrap(), "%2E");
        assert_eq!(file_name_for("..").unwrap(), "%2E.");
        assert_eq!(file_name_for("host.local").unwrap(), "host.local");
        assert!(file_name_for("").is_err());
        assert!(file_name_for("  ").is_err());
        assert!(LogWriter::open(&store, "").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn annotation_records_round_trip_and_are_checked() {
        let dir = temp_dir("log-annotations");
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let records = [
            Record::Tag {
                seq: 0,
                hash: h('a'),
                tag: "Lisbon 2019".into(),
                at: 1,
            },
            Record::Untag {
                seq: 0,
                hash: h('a'),
                tag: "Lisbon 2019".into(),
                at: 2,
            },
            Record::Correct {
                seq: 0,
                hash: h('a'),
                correction: Correction::TakenAt(Some("2019-06-14T12:30:00".into())),
                at: 3,
            },
            Record::Correct {
                seq: 0,
                hash: h('a'),
                correction: Correction::Location(Some(Location {
                    lat: 38.72,
                    lon: -9.14,
                })),
                at: 4,
            },
            Record::Correct {
                seq: 0,
                hash: h('a'),
                correction: Correction::Location(None),
                at: 5,
            },
        ];
        {
            let mut w = LogWriter::open(&store, "d").unwrap();
            for r in &records {
                w.append(r.clone()).unwrap();
            }
        }
        let read = read_all(&store).unwrap();
        assert_eq!(read.len(), records.len());
        for (i, (got, want)) in read.iter().zip(&records).enumerate() {
            let mut want = want.clone();
            want.set_seq(i as u64 + 1);
            assert_eq!(*got, want);
        }
        let text = fs::read_to_string(store.log_dir().join("d.jsonl")).unwrap();
        assert!(
            text.contains(r#""op":"correct","seq":4,"hash":"#)
                && text.contains(r#""field":"location","value":{"lat":38.72,"lon":-9.14}"#)
                && text.contains(r#""field":"location","value":null"#),
            "{text}"
        );
        assert_eq!(store.format().unwrap(), store::FORMAT);

        for bad in [
            format!(
                r#"{{"op":"tag","hash":"{}","tag":" untrimmed","at":1}}"#,
                h('a')
            ),
            format!(r#"{{"op":"tag","hash":"{}","tag":"a,b","at":1}}"#, h('a')),
            format!(
                r#"{{"op":"correct","hash":"{}","field":"taken_at","value":"2019-02-30","at":1}}"#,
                h('a')
            ),
            format!(
                r#"{{"op":"correct","hash":"{}","field":"location","value":{{"lat":91,"lon":0}},"at":1}}"#,
                h('a')
            ),
            format!(
                r#"{{"op":"correct","hash":"{}","field":"camera","value":"x","at":1}}"#,
                h('a')
            ),
            // Not in the form castle writes.
            format!(
                r#"{{"op":"correct","hash":"{}","field":"taken_at","value":"2019-06-14 12:30","at":1}}"#,
                h('a')
            ),
            // A reset says so: `value` is null, not missing.
            format!(
                r#"{{"op":"correct","hash":"{}","field":"location","at":1}}"#,
                h('a')
            ),
            format!(
                r#"{{"op":"correct","hash":"{}","field":"taken_at","at":1}}"#,
                h('a')
            ),
            format!(
                r#"{{"op":"correct","hash":"{}","field":"taken_at","value":"2019-06-14T12:30:00Z1:00","at":1}}"#,
                h('a')
            ),
            format!(
                r#"{{"op":"correct","hash":"{}","field":"location","value":{{"lat":1,"lon":2,"alt":3}},"at":1}}"#,
                h('a')
            ),
            // Fields the format does not have, and a repeated one.
            format!(
                r#"{{"op":"tag","hash":"{}","tag":"a","at":1,"by":"x"}}"#,
                h('a')
            ),
            format!(r#"{{"op":"remove","hash":"{}","at":1,"at":2}}"#, h('a')),
            format!(r#"{{"op":"rename","hash":"{}","at":1}}"#, h('a')),
        ] {
            assert!(parse_line(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn legacy_records_without_seq_replay_first_by_time() {
        let dir = temp_dir("log-legacy");
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let legacy = format!(
            "{{\"op\":\"ingest\",\"hash\":\"{}\",\"size\":1,\"device\":\"d\",\"path\":\"/x\",\"mtime\":1,\"at\":20}}\n\
             {{\"op\":\"remove\",\"hash\":\"{}\",\"at\":5}}\n",
            h('b'),
            h('c')
        );
        fs::write(store.log_dir().join("d.jsonl"), legacy).unwrap();
        let mut w = LogWriter::open(&store, "d").unwrap();
        assert_eq!(w.append(ingest_record(&h('d'), "d", "/y", 1)).unwrap(), 1);
        drop(w);
        let order: Vec<String> = read_all(&store)
            .unwrap()
            .iter()
            .map(|r| r.hash()[..1].to_string())
            .collect();
        assert_eq!(order, ["c", "b", "d"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_legacy_log_named_dot_jsonl_is_still_read() {
        let dir = temp_dir("log-dotjsonl");
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let line = serde_json::to_string(&ingest_record(&h('a'), "", "/a", 1)).unwrap();
        fs::write(store.log_dir().join(".jsonl"), format!("{line}\n")).unwrap();
        assert_eq!(read_all(&store).unwrap().len(), 1);
        assert!(has_records(&store).unwrap());
    }

    #[test]
    fn torn_tail_is_moved_aside_before_appending() {
        let dir = temp_dir("log-torn");
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let path = store.log_dir().join("d.jsonl");
        {
            let mut w = LogWriter::open(&store, "d").unwrap();
            w.append(ingest_record(&h('a'), "d", "/a", 1)).unwrap();
        }
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(b"{\"op\":\"ingest\",\"ha").unwrap();
        drop(f);
        // Readers skip the torn tail...
        assert_eq!(read_all(&store).unwrap().len(), 1);
        // ...and the next writer moves it aside instead of appending to it.
        {
            let mut w = LogWriter::open(&store, "d").unwrap();
            w.append(ingest_record(&h('b'), "d", "/b", 2)).unwrap();
        }
        let hashes: Vec<String> = read_all(&store)
            .unwrap()
            .iter()
            .map(|r| r.hash()[..1].to_string())
            .collect();
        assert_eq!(hashes, ["a", "b"]);
        let aside: Vec<_> = fs::read_dir(store.log_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".torn-"))
            .collect();
        assert_eq!(aside.len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn complete_last_record_missing_newline_is_kept() {
        let dir = temp_dir("log-newline");
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let path = store.log_dir().join("d.jsonl");
        let mut rec = serde_json::to_vec(&ingest_record(&h('a'), "d", "/a", 1)).unwrap();
        rec.retain(|&b| b != b'\n');
        fs::write(&path, &rec).unwrap();
        {
            let mut w = LogWriter::open(&store, "d").unwrap();
            w.append(ingest_record(&h('b'), "d", "/b", 2)).unwrap();
        }
        assert_eq!(read_all(&store).unwrap().len(), 2);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn forgetting_removed_content_keeps_only_what_replay_needs() {
        let dir = temp_dir("log-forget");
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let remove = |hash: &str| Record::Remove {
            seq: 0,
            hash: hash.into(),
            at: 1,
        };
        let tag = |hash: &str| Record::Tag {
            seq: 0,
            hash: hash.into(),
            tag: "trip".into(),
            at: 1,
        };
        {
            let mut a = LogWriter::open(&store, "a").unwrap();
            a.append(ingest_record(&h('a'), "a", "/first/a.txt", 1))
                .unwrap();
            a.append(ingest_record(&h('b'), "a", "/keep/b.txt", 1))
                .unwrap();
            a.append(tag(&h('a'))).unwrap();
            a.append(remove(&h('a'))).unwrap();
            // Ingested again with --allow-removed, then removed for good.
            a.append(ingest_record(&h('a'), "a", "/second/a.txt", 2))
                .unwrap();
        }
        {
            let mut b = LogWriter::open(&store, "b").unwrap();
            b.append(ingest_record(&h('c'), "b", "/third/c.txt", 3))
                .unwrap();
            b.append(remove(&h('a'))).unwrap();
            // Removed, then ingested again: that ingest stays.
            b.append(remove(&h('c'))).unwrap();
            b.append(ingest_record(&h('c'), "b", "/again/c.txt", 4))
                .unwrap();
        }
        // An interrupted write about removed content, and an older one moved aside.
        let torn = format!(
            r#"{{"op":"ingest","seq":99,"hash":"{}","size":5,"device":"a","path":"/torn"#,
            h('a')
        );
        let mut f = OpenOptions::new()
            .append(true)
            .open(store.log_dir().join("a.jsonl"))
            .unwrap();
        f.write_all(torn.as_bytes()).unwrap();
        drop(f);
        fs::write(store.log_dir().join("a.jsonl.torn-1-1"), &torn).unwrap();
        fs::write(store.log_dir().join("b.jsonl.torn-1-1"), "unrelated").unwrap();

        let done = forget_removed(&store, &HashSet::new()).unwrap();
        assert_eq!(
            (done.hashes.len(), done.records, done.files, done.torn),
            (2, 5, 2, 2),
            "{done:?}"
        );

        let after = read_all(&store).unwrap();
        let ops: Vec<String> = after
            .iter()
            .map(|r| match r {
                Record::Ingest { path, .. } => path.clone(),
                Record::Remove { hash, .. } => format!("-{}", &hash[..1]),
                _ => "?".into(),
            })
            .collect();
        assert_eq!(ops, ["/keep/b.txt", "-a", "-c", "/again/c.txt"]);
        for log in ["a.jsonl", "b.jsonl"] {
            let text = fs::read_to_string(store.log_dir().join(log)).unwrap();
            assert!(
                !text.contains("a.txt") && !text.contains("/torn") && !text.contains("trip"),
                "{text}"
            );
            assert!(text.ends_with('\n'));
        }
        assert!(!store.log_dir().join("a.jsonl.torn-1-1").exists());
        assert!(store.log_dir().join("b.jsonl.torn-1-1").exists());
        assert_eq!(max_seq(&store).unwrap(), 9, "the highest seq survives");
        assert_eq!(
            forget_removed(&store, &HashSet::new()).unwrap(),
            Forgotten::default()
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn forgetting_spares_logs_with_odd_names_and_catches_unlogged_traces() {
        let dir = temp_dir("log-forget-names");
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        // A device name that looks like a file a torn record was moved to, and
        // one so long that its log's name is near the filesystem's limit.
        let odd = "x.jsonl.torn-1-1";
        let long = "d".repeat(245);
        {
            let mut w = LogWriter::open(&store, odd).unwrap();
            w.append(ingest_record(&h('a'), odd, "/x/a.txt", 1))
                .unwrap();
            w.append(ingest_record(&h('b'), odd, "/x/b.txt", 1))
                .unwrap();
        }
        {
            let mut w = LogWriter::open(&store, &long).unwrap();
            w.append(ingest_record(&h('c'), &long, "/long/c.txt", 1))
                .unwrap();
        }
        {
            let mut w = LogWriter::open(&store, "a").unwrap();
            for hash in [h('a'), h('c')] {
                w.append(Record::Remove {
                    seq: 0,
                    hash,
                    at: 2,
                })
                .unwrap();
            }
        }
        // The trace of an ingest of a blob that was never logged.
        let torn = format!(
            r#"{{"op":"ingest","seq":9,"hash":"{}","path":"/torn/e"#,
            h('e')
        );
        fs::write(store.log_dir().join("a.jsonl.torn-2-2"), &torn).unwrap();

        let done = forget_removed(&store, &HashSet::from([h('e')])).unwrap();
        assert_eq!((done.records, done.files, done.torn), (2, 2, 1), "{done:?}");
        let odd_log = fs::read_to_string(store.log_dir().join(format!("{odd}.jsonl"))).unwrap();
        assert!(odd_log.contains("/x/b.txt") && !odd_log.contains("/x/a.txt"));
        let long_log = fs::read_to_string(store.log_dir().join(format!("{long}.jsonl"))).unwrap();
        assert!(long_log.is_empty());
        assert!(!store.log_dir().join("a.jsonl.torn-2-2").exists());
        assert!(!store.log_dir().join(REWRITING).exists());
        assert!(is_torn_aside("a.jsonl.torn-12-345"));
        assert!(!is_torn_aside("x.jsonl.torn-1-1.jsonl"));
        assert!(!is_torn_aside("a.jsonl.torn-1"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_capture_time_castles_before_format_1_wrote_is_read() {
        let line = format!(
            r#"{{"op":"correct","seq":1,"hash":"{}","field":"taken_at","value":"2019-06-14T12:30:00Z01:00","at":1}}"#,
            h('a')
        );
        assert!(parse_line(line.as_bytes()).is_ok());
        assert!(crate::annotate::parse_taken("2019-06-14T12:30:00Z01:00").is_err());
        for bad in [
            "2019-06-14Z01:00",
            "2019-06-14T12:30:00Z",
            "2019-06-14T12:30:00Z+01:00",
        ] {
            assert!(!is_prototype_taken(bad), "{bad}");
        }
    }

    #[test]
    fn a_complete_unreadable_last_line_stops_numbering() {
        let dir = temp_dir("log-max-seq");
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        {
            let mut w = LogWriter::open(&store, "d").unwrap();
            w.append(ingest_record(&h('a'), "d", "/a", 1)).unwrap();
        }
        let path = store.log_dir().join("d.jsonl");
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        // A record of an op format 1 lacks, its newline written.
        writeln!(f, r#"{{"op":"rename","seq":2,"hash":"{}","at":1}}"#, h('a')).unwrap();
        drop(f);
        let err = format!("{:#}", max_seq(&store).unwrap_err());
        assert!(
            err.contains("d.jsonl:2: damaged log record")
                && err.contains("not an interrupted write")
                && err.contains("docs/backups.md")
                && err.contains("castle verify"),
            "{err}"
        );
        assert!(
            LogWriter::open(&store, "d").is_err(),
            "no seq 2 a second time"
        );
        // Without its newline, it is an interrupted write: skipped.
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.trim_end()).unwrap();
        assert_eq!(max_seq(&store).unwrap(), 1);
        // Blank lines after the last record do not matter.
        fs::write(&path, format!("{}\n\n  \n", text.lines().next().unwrap())).unwrap();
        assert_eq!(max_seq(&store).unwrap(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn damaged_records_stop_replay() {
        let dir = temp_dir("log-bad");
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let path = store.log_dir().join("d.jsonl");
        // A syntactically valid record with a shortened hash.
        fs::write(&path, "{\"op\":\"remove\",\"hash\":\"abc\",\"at\":1}\n").unwrap();
        let err = read_all(&store).unwrap_err().to_string();
        assert!(err.contains("d.jsonl:1"), "{err}");
        // Garbage in the middle of a file is an error too, not a skipped line.
        fs::write(
            &path,
            format!(
                "garbage\n{}\n",
                serde_json::to_string(&ingest_record(&h('a'), "d", "/a", 1)).unwrap()
            ),
        )
        .unwrap();
        assert!(read_all(&store).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
