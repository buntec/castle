//! Reading entries of a zip blob (EPUB, Office documents, and later comics
//! archives), for extraction. Untrusted input: what an archive's entries
//! inflate to is capped per entry and in total (zip bombs), as is the
//! number of entries listed, and any error just means no data.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use rawzip::{CompressionMethod, FileReader, ZipArchive, ZipArchiveEntryWayfinder};

/// Entries in the central directory, at most (directories and repeated
/// names included): more is not a document.
const MAX_ENTRIES: usize = 100_000;

/// Bytes one entry may inflate to, by default.
pub const MAX_ENTRY: u64 = 16 * 1024 * 1024;

/// Bytes all entries read from one archive may inflate to together.
pub const MAX_TOTAL: u64 = 64 * 1024 * 1024;

/// A zip archive opened for reading entries by name.
pub struct Zip {
    archive: ZipArchive<FileReader>,
    /// Entry names (as text, invalid UTF-8 replaced) and where they are.
    /// A name that appears twice is found as its first entry.
    entries: HashMap<String, (ZipArchiveEntryWayfinder, CompressionMethod)>,
    /// Inflated bytes still allowed from this archive.
    budget: u64,
}

impl Zip {
    /// Open the zip at `path`; None if it is not one, or its central
    /// directory is malformed.
    pub fn open(path: &Path) -> Option<Zip> {
        let file = File::open(path).ok()?;
        let mut buf = vec![0u8; rawzip::RECOMMENDED_BUFFER_SIZE];
        let archive = ZipArchive::from_file(file, &mut buf).ok()?;
        let mut entries = HashMap::new();
        {
            let mut it = archive.entries(&mut buf);
            let mut seen = 0usize;
            while let Some(e) = it.next_entry().ok()? {
                seen += 1;
                if seen > MAX_ENTRIES {
                    return None;
                }
                if e.is_dir() {
                    continue;
                }
                let name = String::from_utf8_lossy(e.file_path().as_ref()).into_owned();
                entries
                    .entry(name)
                    .or_insert((e.wayfinder(), e.compression_method()));
            }
        }
        Some(Zip {
            archive,
            entries,
            budget: MAX_TOTAL,
        })
    }

    /// The names of its file entries (not directories), in no particular
    /// order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// The inflated content of entry `name`, if it is stored or deflated,
    /// inflates to at most `cap` bytes (and to no more than is left of the
    /// archive's total), and its size and CRC check out.
    pub fn read(&mut self, name: &str, cap: u64) -> Option<Vec<u8>> {
        let &(way, method) = self.entries.get(name)?;
        let cap = cap.min(self.budget);
        // The size the directory claims is only a hint, but one beyond the
        // cap needs no reading.
        if way.uncompressed_size_hint() > cap {
            return None;
        }
        let entry = self.archive.get_entry(way).ok()?;
        let mut out = Vec::new();
        let read = match method {
            CompressionMethod::STORE => entry
                .verifying_reader(entry.reader())
                .take(cap + 1)
                .read_to_end(&mut out),
            CompressionMethod::DEFLATE => {
                let inflate = flate2::read::DeflateDecoder::new(entry.reader());
                entry
                    .verifying_reader(inflate)
                    .take(cap + 1)
                    .read_to_end(&mut out)
            }
            _ => return None,
        };
        // Charged whatever came of it: a failed entry cost the inflating.
        self.budget = self.budget.saturating_sub(out.len() as u64);
        read.ok()?;
        (out.len() as u64 <= cap).then_some(out)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    /// A zip of these entries, deflated unless the name starts with `mimetype`
    /// (stored, as EPUB wants it).
    pub(crate) fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut archive = rawzip::ZipArchiveWriter::new(&mut out);
        for (name, data) in entries {
            let stored = name.starts_with("mimetype");
            let method = if stored {
                CompressionMethod::STORE
            } else {
                CompressionMethod::DEFLATE
            };
            let (mut entry, config) = archive
                .new_file(name)
                .compression_method(method)
                .start()
                .unwrap();
            if stored {
                let mut w = config.wrap(&mut entry);
                w.write_all(data).unwrap();
                let (_, d) = w.finish().unwrap();
                entry.finish(d).unwrap();
            } else {
                let enc =
                    flate2::write::DeflateEncoder::new(&mut entry, flate2::Compression::default());
                let mut w = config.wrap(enc);
                w.write_all(data).unwrap();
                let (enc, d) = w.finish().unwrap();
                enc.finish().unwrap();
                entry.finish(d).unwrap();
            }
        }
        archive.finish().unwrap();
        out
    }

    fn write(dir: &Path, bytes: &[u8]) -> std::path::PathBuf {
        let p = dir.join("a.zip");
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn reads_stored_and_deflated_entries() {
        let dir = crate::store::tests::temp_dir("zipread-1");
        let p = write(
            &dir,
            &zip_of(&[("mimetype", b"plain"), ("dir/a.txt", b"hello hello hello")]),
        );
        let mut z = Zip::open(&p).unwrap();
        assert_eq!(z.read("mimetype", 100).unwrap(), b"plain");
        assert_eq!(z.read("dir/a.txt", 100).unwrap(), b"hello hello hello");
        assert_eq!(z.read("missing", 100), None);
    }

    #[test]
    fn caps_entries_and_the_total() {
        let dir = crate::store::tests::temp_dir("zipread-2");
        let big = vec![b'x'; 1_000_000];
        let p = write(&dir, &zip_of(&[("a", &big), ("b", &big)]));
        let mut z = Zip::open(&p).unwrap();
        assert_eq!(z.read("a", 999_999), None);
        z.budget = 1_500_000;
        assert_eq!(z.read("a", MAX_ENTRY).map(|v| v.len()), Some(1_000_000));
        // Half a million left: not enough for the second.
        assert_eq!(z.read("b", MAX_ENTRY), None);
    }

    #[test]
    fn garbage_is_no_zip() {
        let dir = crate::store::tests::temp_dir("zipread-3");
        assert!(Zip::open(&write(&dir, b"PK\x03\x04 not really")).is_none());
        let mut bytes = zip_of(&[("a", b"some text that deflates")]);
        // Corrupt the deflated data (right after the local header's name).
        let at = 30 + 1;
        for b in &mut bytes[at..at + 8] {
            *b ^= 0x5a;
        }
        let mut z = Zip::open(&write(&dir, &bytes)).unwrap();
        assert_eq!(z.read("a", 100), None);
    }
}
