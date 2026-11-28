//! The append-only record of what happened to a store, one JSON object per line,
//! one file per device (`log/<device>.jsonl`). Together with the blobs it is the
//! source of truth: the index is rebuilt from it by replaying all records.
//!
//! Every record carries `seq`, a sequence number assigned under the store's
//! exclusive lock and increasing across all log files of the store. Replay
//! follows `seq`. Records written before sequence numbers existed have none
//! (read as 0) and are replayed first, ordered by their `at` timestamp.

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
    Remove {
        #[serde(default)]
        seq: u64,
        hash: String,
        at: i64,
    },
}

impl Record {
    pub fn at(&self) -> i64 {
        match self {
            Record::Ingest { at, .. } | Record::Remove { at, .. } => *at,
        }
    }

    pub fn seq(&self) -> u64 {
        match self {
            Record::Ingest { seq, .. } | Record::Remove { seq, .. } => *seq,
        }
    }

    fn set_seq(&mut self, n: u64) {
        match self {
            Record::Ingest { seq, .. } | Record::Remove { seq, .. } => *seq = n,
        }
    }

    pub fn hash(&self) -> &str {
        match self {
            Record::Ingest { hash, .. } | Record::Remove { hash, .. } => hash,
        }
    }
}

/// Appends records to this device's log. Open only under the exclusive lock.
pub struct LogWriter {
    out: BufWriter<File>,
    path: PathBuf,
    next_seq: u64,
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
        })
    }

    /// Append a record, assigning it the next sequence number, which is returned.
    pub fn append(&mut self, mut record: Record) -> Result<u64> {
        let seq = self.next_seq;
        record.set_seq(seq);
        // One write per record, newline included.
        let mut line = serde_json::to_vec(&record)?;
        line.push(b'\n');
        self.out.write_all(&line)?;
        self.next_seq += 1;
        Ok(seq)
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
fn max_seq(store: &Store) -> Result<u64> {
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
    if !store::is_hash(record.hash()) {
        bail!("invalid blob hash {:?}", record.hash());
    }
    Ok(record)
}

/// All records from all devices, in replay order. A final line without newline
/// that does not parse is the trace of an interrupted write and is skipped;
/// any other unreadable line is an error, so that a damaged log never produces
/// a silently incomplete index.
pub fn read_all(store: &Store) -> Result<Vec<Record>> {
    let mut records = Vec::new();
    for (file_no, path) in log_files(store)?.into_iter().enumerate() {
        let mut reader = BufReader::new(File::open(&path)?);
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
                Err(e) if !terminated => eprintln!(
                    "warn: {}:{n}: skipping incomplete last record (interrupted write): {e}",
                    path.display()
                ),
                Err(e) => bail!(
                    "{}:{n}: unreadable log record: {e:#}. The log is the source of truth, \
                     so castle stops here; repair or remove this line by hand.",
                    path.display()
                ),
            }
        }
    }
    records.sort_by_key(|r| (r.0, r.1, r.2, r.3));
    Ok(records.into_iter().map(|r| r.4).collect())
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
