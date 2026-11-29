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
//! (`correct`). Records of these need store format 2 (`store::FORMAT_ANNOTATIONS`),
//! to which the store is upgraded before the first one is written, so that an
//! older castle refuses the store instead of failing on a record it cannot read.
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
        path: String,
        /// Whole seconds; kept for older readers.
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

    /// The store format a log holding this record needs.
    fn format(&self) -> u64 {
        match self {
            Record::Ingest { .. } | Record::Remove { .. } => 1,
            Record::Tag { .. } | Record::Untag { .. } | Record::Correct { .. } => {
                store::FORMAT_ANNOTATIONS
            }
        }
    }

    /// Whether the record's own values are well-formed: they were checked
    /// before it was written, so anything else is damage. Only invariants
    /// that cannot drift: re-normalizing a tag with a later castle (or newer
    /// Unicode tables) need not give the same string, and a record that was
    /// valid when written must stay readable.
    fn check(&self) -> Result<()> {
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
                Correction::TakenAt(Some(t)) => {
                    if crate::annotate::parse_taken(t).is_err() {
                        bail!("invalid capture time {t:?}");
                    }
                }
                Correction::Location(Some(l)) if !l.is_valid() => {
                    bail!("invalid location {},{}", l.lat, l.lon);
                }
                _ => {}
            },
            Record::Ingest { .. } | Record::Remove { .. } => {}
        }
        Ok(())
    }
}

/// Appends records to this device's log. Open only under the exclusive lock.
pub struct LogWriter {
    out: BufWriter<File>,
    path: PathBuf,
    next_seq: u64,
    store_root: PathBuf,
    /// The store's format, raised before a record that needs more is written.
    format: u64,
}

impl LogWriter {
    pub fn open(store: &Store, device: &str) -> Result<LogWriter> {
        let dir = store.log_dir();
        store::create_dirs_synced(&dir)?;
        let path = dir.join(format!("{}.jsonl", file_name_for(device)?));
        let created = !path.exists();
        let file = store::private_options()
            .create(true)
            .read(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        store::make_private(&path, 0o600)?;
        if created {
            file.sync_all()?;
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
    /// A record that needs a newer store format first upgrades the store.
    pub fn append(&mut self, mut record: Record) -> Result<u64> {
        if record.format() > self.format {
            store::upgrade_format(&self.store_root, record.format())?;
            self.format = record.format();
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
        self.out.get_ref().sync_data()?;
        Ok(())
    }
}

impl Drop for LogWriter {
    fn drop(&mut self) {
        let _ = self.sync();
    }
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
        eprintln!(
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
        eprintln!(
            "warn: {}: moved an incomplete last record (interrupted write) to {}",
            path.display(),
            aside.display()
        );
    }
    file.sync_all()?;
    Ok(())
}

/// The highest sequence number in any log file, read from each file's tail.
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
            // Complete lines only: skip a partial first line unless we read from 0.
            let lines: Vec<&[u8]> = buf.split(|&b| b == b'\n').collect();
            let complete = if from == 0 { &lines[..] } else { &lines[1..] };
            let found = complete.iter().rev().find_map(|l| parse_line(l).ok());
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

fn log_files(store: &Store) -> Result<Vec<PathBuf>> {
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

fn parse_line(line: &[u8]) -> Result<Record> {
    let record: Record = serde_json::from_slice(line)?;
    record.check()?;
    Ok(record)
}

/// One line of a log file, as read.
struct Line {
    /// Without its newline.
    raw: Vec<u8>,
    terminated: bool,
    /// `None` for a blank line or an unreadable last line without newline.
    record: Option<Record>,
}

struct LogFile {
    path: PathBuf,
    lines: Vec<Line>,
}

/// Every log file with its lines. A final line without newline that does not
/// parse is the trace of an interrupted write and is kept without a record;
/// any other unreadable line is an error, so that a damaged log never produces
/// a silently incomplete index.
fn read_files(store: &Store) -> Result<Vec<LogFile>> {
    let mut files = Vec::new();
    for path in log_files(store)? {
        let mut reader = BufReader::new(File::open(&path)?);
        let mut lines = Vec::new();
        loop {
            let mut raw = Vec::new();
            if reader.read_until(b'\n', &mut raw)? == 0 {
                break;
            }
            let n = lines.len() + 1;
            let terminated = raw.ends_with(b"\n");
            if terminated {
                raw.pop();
            }
            let record = if raw.iter().all(u8::is_ascii_whitespace) {
                None
            } else {
                match parse_line(&raw) {
                    Ok(r) => Some(r),
                    Err(e) if !terminated => {
                        eprintln!(
                            "warn: {}:{n}: skipping incomplete last record (interrupted write): {e}",
                            path.display()
                        );
                        None
                    }
                    Err(e) => bail!(
                        "{}:{n}: unreadable log record: {e:#}. The log is the source of truth, \
                         so castle stops here; repair or remove this line by hand.",
                        path.display()
                    ),
                }
            };
            lines.push(Line {
                raw,
                terminated,
                record,
            });
        }
        files.push(LogFile { path, lines });
    }
    Ok(files)
}

/// (file, line) of every record, in replay order.
fn replay_order(files: &[LogFile]) -> Vec<(usize, usize)> {
    let mut order: Vec<(u64, i64, usize, usize)> = Vec::new();
    for (f, file) in files.iter().enumerate() {
        for (l, line) in file.lines.iter().enumerate() {
            if let Some(r) = &line.record {
                order.push((r.seq(), r.at(), f, l));
            }
        }
    }
    order.sort_unstable();
    order.into_iter().map(|(_, _, f, l)| (f, l)).collect()
}

/// All records from all devices, in replay order (see `read_files` for
/// unreadable lines).
pub fn read_all(store: &Store) -> Result<Vec<Record>> {
    let mut files = read_files(store)?;
    let order = replay_order(&files);
    Ok(order
        .into_iter()
        .map(|(f, l)| {
            files[f].lines[l]
                .record
                .take()
                .expect("ordered lines have records")
        })
        .collect())
}

/// What `forget_removed` found (and, unless it was a dry run, dropped).
#[derive(Debug, Default, PartialEq)]
pub struct Forgotten {
    /// Removed content the log still had history of.
    pub hashes: BTreeSet<String>,
    /// Records dropped from the logs.
    pub records: usize,
    /// Log files rewritten.
    pub files: usize,
    /// Incomplete records (torn last lines, or files they were moved aside to)
    /// dropped because they mention removed content.
    pub torn: usize,
}

/// Suffix of a log file being rewritten; a leftover one is deleted.
const REWRITING: &str = "rewriting";

/// Forget the history of removed content: every record of a hash that
/// replays before that hash's last `remove` (its ingests with their source
/// paths, tags, corrections, earlier removals) is dropped, so only the
/// tombstone remains. Replay gives the same result without them: a removal
/// discards everything before it. Records after it (content ingested again
/// with `--allow-removed`) stay. Incomplete records that mention removed
/// content are dropped as well. Each changed file is replaced atomically.
///
/// With `apply` false, only reports what would be dropped. Call with the
/// exclusive lock held and no `LogWriter` open: it would keep appending to
/// the replaced file.
pub fn forget_removed(store: &Store, apply: bool) -> Result<Forgotten> {
    let files = read_files(store)?;
    let order = replay_order(&files);
    let mut last_remove: HashMap<&str, usize> = HashMap::new();
    for (rank, &(f, l)) in order.iter().enumerate() {
        if let Some(Record::Remove { hash, .. }) = &files[f].lines[l].record {
            last_remove.insert(hash, rank);
        }
    }
    let mut out = Forgotten::default();
    let mut dropped: HashSet<(usize, usize)> = HashSet::new();
    for (rank, &(f, l)) in order.iter().enumerate() {
        let hash = files[f].lines[l]
            .record
            .as_ref()
            .expect("has a record")
            .hash();
        if last_remove.get(hash).is_some_and(|&last| rank < last) {
            dropped.insert((f, l));
            out.hashes.insert(hash.to_string());
        }
    }
    let mentions_removed = |bytes: &[u8]| -> Option<&str> {
        let text = String::from_utf8_lossy(bytes);
        last_remove.keys().find(|h| text.contains(**h)).copied()
    };
    for (f, file) in files.iter().enumerate() {
        for (l, line) in file.lines.iter().enumerate() {
            if line.record.is_none()
                && !line.terminated
                && let Some(h) = mentions_removed(&line.raw)
            {
                dropped.insert((f, l));
                out.hashes.insert(h.to_string());
                out.torn += 1;
            }
        }
    }
    out.records = dropped.len() - out.torn;

    let dir = store.log_dir();
    let mut torn_files = Vec::new();
    if dir.is_dir() {
        for entry in fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
            let path = entry?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if name.ends_with(&format!(".jsonl.{REWRITING}")) {
                if apply {
                    fs::remove_file(&path)
                        .with_context(|| format!("deleting {}", path.display()))?;
                }
            } else if name.contains(".jsonl.torn-")
                && path.is_file()
                && let Some(h) = mentions_removed(&fs::read(&path)?)
            {
                out.hashes.insert(h.to_string());
                out.torn += 1;
                torn_files.push(path);
            }
        }
    }
    if !apply {
        out.files = (0..files.len())
            .filter(|f| dropped.iter().any(|d| d.0 == *f))
            .count();
        return Ok(out);
    }

    for (f, file) in files.iter().enumerate() {
        if !file
            .lines
            .iter()
            .enumerate()
            .any(|(l, _)| dropped.contains(&(f, l)))
        {
            continue;
        }
        let mut content = Vec::new();
        for (l, line) in file.lines.iter().enumerate() {
            if !dropped.contains(&(f, l)) {
                content.extend_from_slice(&line.raw);
                if line.terminated {
                    content.push(b'\n');
                }
            }
        }
        let mut tmp = file.path.clone().into_os_string();
        tmp.push(format!(".{REWRITING}"));
        let tmp = PathBuf::from(tmp);
        store::write_private(&tmp, &content)?;
        fs::rename(&tmp, &file.path)
            .with_context(|| format!("replacing {}", file.path.display()))?;
        out.files += 1;
    }
    for path in &torn_files {
        fs::remove_file(path).with_context(|| format!("deleting {}", path.display()))?;
    }
    store::sync_dir(&dir)?;
    Ok(out)
}

/// The log file name for a device: letters, digits, `-`, `_` and non-leading
/// `.` are kept, every other byte is percent-encoded, so the name is never
/// empty, `.` or `..`, and device names differing in other characters never
/// share a file. On case-insensitive filesystems (the macOS default), names
/// differing only in case do share one; that is harmless, because every record
/// carries its device, and replay reads records, not file names.
fn file_name_for(device: &str) -> Result<String> {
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
            mtime: Some(1),
            mtime_ns: Some(1_000_000_000),
            at,
        }
    }

    fn h(c: char) -> String {
        c.to_string().repeat(64)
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
        // Writing them upgraded the store, so older castles refuse it.
        assert_eq!(store.format().unwrap(), store::FORMAT_ANNOTATIONS);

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

        let before = read_all(&store).unwrap();
        let dry = forget_removed(&store, false).unwrap();
        assert_eq!(
            read_all(&store).unwrap(),
            before,
            "a dry run changes nothing"
        );
        let done = forget_removed(&store, true).unwrap();
        assert_eq!(dry, done);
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
        assert_eq!(forget_removed(&store, true).unwrap(), Forgotten::default());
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
