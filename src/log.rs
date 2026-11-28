//! The append-only record of what happened to a store, one JSON object per line,
//! one file per device (`log/<device>.jsonl`). Together with the blobs it is the
//! source of truth: the index is rebuilt from it by replaying all records in
//! time order.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::store::Store;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Record {
    /// `path` on `device` (size, mtime as found there) was ingested as `hash`.
    Ingest {
        hash: String,
        size: u64,
        device: String,
        path: String,
        mtime: Option<i64>,
        at: i64,
    },
    /// The blob was deliberately deleted. Later ingests of the same content are
    /// refused unless explicitly allowed, which then appends a new `Ingest`.
    Remove { hash: String, at: i64 },
}

impl Record {
    pub fn at(&self) -> i64 {
        match self {
            Record::Ingest { at, .. } | Record::Remove { at, .. } => *at,
        }
    }
}

pub struct LogWriter {
    out: BufWriter<File>,
    path: PathBuf,
}

impl LogWriter {
    pub fn open(store: &Store, device: &str) -> Result<LogWriter> {
        let path = store.log_dir().join(format!("{}.jsonl", file_safe(device)));
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        Ok(LogWriter {
            out: BufWriter::new(file),
            path,
        })
    }

    pub fn append(&mut self, record: &Record) -> Result<()> {
        serde_json::to_writer(&mut self.out, record)?;
        self.out.write_all(b"\n")?;
        Ok(())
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

/// All records from all devices, ordered by time. Lines that do not parse (for
/// example one cut short by a crash) are reported and skipped.
pub fn read_all(store: &Store) -> Result<Vec<Record>> {
    let mut files: Vec<PathBuf> = fs::read_dir(store.log_dir())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    files.sort();

    let mut records = Vec::new();
    for path in files {
        let reader = BufReader::new(File::open(&path)?);
        for (n, line) in reader.lines().enumerate() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Record>(&line) {
                Ok(r) => records.push(r),
                Err(e) => eprintln!(
                    "warn: {}:{}: skipping unreadable record: {e}",
                    path.display(),
                    n + 1
                ),
            }
        }
    }
    // Stable: records with equal times keep their per-file order.
    records.sort_by_key(Record::at);
    Ok(records)
}

fn file_safe(device: &str) -> String {
    device
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::temp_dir;

    #[test]
    fn round_trip_in_time_order_across_devices() {
        let dir = temp_dir("log");
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let ingest = |at, device: &str| Record::Ingest {
            hash: "ab".repeat(32),
            size: 5,
            device: device.into(),
            path: "/x/a.txt".into(),
            mtime: Some(1),
            at,
        };
        {
            let mut a = LogWriter::open(&store, "laptop").unwrap();
            a.append(&ingest(10, "laptop")).unwrap();
            a.append(&Record::Remove {
                hash: "ab".repeat(32),
                at: 30,
            })
            .unwrap();
            let mut b = LogWriter::open(&store, "desk top/1").unwrap();
            b.append(&ingest(20, "desk top/1")).unwrap();
        }
        // A torn last line is skipped, not fatal.
        let laptop = store.log_dir().join("laptop.jsonl");
        let mut f = OpenOptions::new().append(true).open(&laptop).unwrap();
        f.write_all(b"{\"op\":\"ingest\",\"ha").unwrap();

        let records = read_all(&store).unwrap();
        assert_eq!(
            records.iter().map(Record::at).collect::<Vec<_>>(),
            [10, 20, 30]
        );
        assert!(store.log_dir().join("desk_top_1.jsonl").is_file());
        let line = fs::read_to_string(&laptop).unwrap();
        assert!(line.starts_with("{\"op\":\"ingest\",\"hash\":"), "{line}");
        fs::remove_dir_all(&dir).unwrap();
    }
}
