//! zip and tar.gz archives of exported files, written as a stream to any
//! `Write`: no `Seek`, no temporary files, one entry at a time. `export
//! --folder` writes them to a file; the web UI can write one to a response.
//!
//! zip entries carry data descriptors (sizes and CRC after the data) and use
//! Zip64 where sizes or offsets need it. Media and archives are stored as they
//! are; other files are deflated. tar.gz is gzip at its fastest level over a
//! tar stream whose names are exact bytes (GNU long names where needed).

use std::io::{self, Read, Write};
use std::path::Path;

use anyhow::{Context, Result};
use flate2::Compression;
use flate2::write::{DeflateEncoder, GzEncoder};

/// Which archive to write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    TarGz,
}

impl Format {
    /// The archive a file name asks for: `.zip`, `.tar.gz` or `.tgz` (any case).
    pub fn of(path: &Path) -> Option<Format> {
        // `out.zip/` is a directory.
        if path.as_os_str().as_encoded_bytes().ends_with(b"/") {
            return None;
        }
        let name = path.file_name()?.to_string_lossy().to_lowercase();
        if name.ends_with(".zip") {
            Some(Format::Zip)
        } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
            Some(Format::TarGz)
        } else {
            None
        }
    }

    /// Whether names in this format are text (zip: UTF-8, flagged as such)
    /// rather than exact bytes (tar).
    pub fn text_names(self) -> bool {
        self == Format::Zip
    }
}

/// An archive being written to `W`. Paths are relative, `/`-separated bytes;
/// for zip they must be UTF-8 (see [`Format::text_names`]).
pub struct Writer<W: Write> {
    inner: Inner<W>,
}

enum Inner<W: Write> {
    Zip(rawzip::ZipArchiveWriter<W>),
    Tar(tar::Builder<GzEncoder<W>>),
}

/// Kinds of content stored in a zip as they are: already compressed.
const STORED_KINDS: [&str; 4] = ["image", "video", "audio", "archive"];

fn zip_time(mtime_ns: Option<i64>) -> rawzip::time::UtcDateTime {
    rawzip::time::UtcDateTime::from_unix(mtime_ns.unwrap_or(0).div_euclid(1_000_000_000))
}

fn tar_time(mtime_ns: Option<i64>) -> u64 {
    mtime_ns.unwrap_or(0).div_euclid(1_000_000_000).max(0) as u64
}

/// Refuse a path that could land outside the folder an archive is
/// extracted into: absolute, empty, or with an empty, `.` or `..` part.
fn check(path: &[u8]) -> Result<()> {
    if path.is_empty()
        || path
            .split(|&c| c == b'/')
            .any(|p| p.is_empty() || p == b"." || p == b"..")
    {
        anyhow::bail!(
            "refusing an archive entry named {:?}",
            path.escape_ascii().to_string()
        );
    }
    Ok(())
}

fn zip_name(path: &[u8]) -> Result<&str> {
    std::str::from_utf8(path).context("a zip entry's name must be UTF-8")
}

fn zip_error(e: rawzip::Error) -> anyhow::Error {
    anyhow::Error::msg(e.to_string())
}

impl<W: Write> Writer<W> {
    pub fn new(format: Format, out: W) -> Self {
        let inner = match format {
            Format::Zip => Inner::Zip(rawzip::ZipArchiveWriter::new(out)),
            Format::TarGz => {
                let mut tar = tar::Builder::new(GzEncoder::new(out, Compression::fast()));
                tar.mode(tar::HeaderMode::Deterministic);
                Inner::Tar(tar)
            }
        };
        Writer { inner }
    }

    /// A folder (without a trailing `/`).
    pub fn add_dir(&mut self, path: &[u8], mtime_ns: Option<i64>) -> Result<()> {
        check(path)?;
        match &mut self.inner {
            Inner::Zip(zip) => {
                let name = format!("{}/", zip_name(path)?);
                zip.new_dir(name.as_str())
                    .unix_permissions(0o755)
                    .last_modified(zip_time(mtime_ns))
                    .create()
                    .map_err(zip_error)?;
            }
            Inner::Tar(tar) => {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(tar::EntryType::Directory);
                header.set_mode(0o755);
                header.set_size(0);
                header.set_mtime(tar_time(mtime_ns));
                append_tar(tar, &mut header, path, io::empty())?;
            }
        }
        Ok(())
    }

    /// A file of `size` bytes read from `data`, which must give exactly that
    /// many. `kind` (as `extract` gives it) decides whether a zip deflates it.
    pub fn add_file(
        &mut self,
        path: &[u8],
        size: u64,
        mtime_ns: Option<i64>,
        kind: &str,
        data: &mut dyn Read,
    ) -> Result<()> {
        check(path)?;
        match &mut self.inner {
            Inner::Zip(zip) => {
                let deflate = !STORED_KINDS.contains(&kind);
                let method = if deflate {
                    rawzip::CompressionMethod::DEFLATE
                } else {
                    rawzip::CompressionMethod::STORE
                };
                let (mut entry, config) = zip
                    .new_file(zip_name(path)?)
                    .compression_method(method)
                    .unix_permissions(0o644)
                    .last_modified(zip_time(mtime_ns))
                    .start()
                    .map_err(zip_error)?;
                let descriptor = if deflate {
                    let encoder = DeflateEncoder::new(&mut entry, Compression::default());
                    let mut writer = config.wrap(encoder);
                    copy_exactly(data, &mut writer, size)?;
                    let (encoder, descriptor) = writer.finish().map_err(zip_error)?;
                    encoder.finish()?;
                    descriptor
                } else {
                    let mut writer = config.wrap(&mut entry);
                    copy_exactly(data, &mut writer, size)?;
                    writer.finish().map_err(zip_error)?.1
                };
                entry.finish(descriptor).map_err(zip_error)?;
            }
            Inner::Tar(tar) => {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(tar::EntryType::Regular);
                header.set_mode(0o644);
                header.set_size(size);
                header.set_mtime(tar_time(mtime_ns));
                let mut counted = Exactly {
                    inner: data,
                    left: size,
                };
                append_tar(tar, &mut header, path, &mut counted)?;
                counted.check()?;
            }
        }
        Ok(())
    }

    /// Ends the archive (zip: its central directory) and returns the writer,
    /// with everything written to it.
    pub fn finish(self) -> Result<W> {
        Ok(match self.inner {
            Inner::Zip(zip) => zip.finish().map_err(zip_error)?,
            Inner::Tar(tar) => tar.into_inner()?.finish()?,
        })
    }
}

/// Append a tar entry named `path` (exact bytes, already [`check`]ed), with a
/// GNU long-name entry first when it does not fit the header's 100 bytes.
/// Not `tar`'s own naming: it needs a long name to start with UTF-8.
fn append_tar<W: Write>(
    tar: &mut tar::Builder<W>,
    header: &mut tar::Header,
    path: &[u8],
    data: impl Read,
) -> Result<()> {
    let field = &mut header.as_old_mut().name;
    if path.len() > field.len() {
        let mut long = tar::Header::new_gnu();
        let link = b"././@LongLink";
        long.as_old_mut().name[..link.len()].copy_from_slice(link);
        long.set_mode(0o644);
        long.set_mtime(0);
        // With a NUL at the end, as GNU tar writes it.
        long.set_size(path.len() as u64 + 1);
        long.set_entry_type(tar::EntryType::GNULongName);
        long.set_cksum();
        tar.append(&long, path.chain(&[0u8][..]))?;
    }
    let n = path.len().min(field.len());
    field[..n].copy_from_slice(&path[..n]);
    header.set_cksum();
    tar.append(header, data)?;
    Ok(())
}

/// Copy `size` bytes from `data`, failing if it gives more or fewer: the
/// size is written before the data (tar) or must match what was planned.
fn copy_exactly(data: &mut dyn Read, out: &mut dyn Write, size: u64) -> Result<()> {
    let mut counted = Exactly {
        inner: data,
        left: size,
    };
    io::copy(&mut counted, out)?;
    counted.check()
}

/// A reader that gives at most `left` more bytes of `inner`.
struct Exactly<'a> {
    inner: &'a mut dyn Read,
    left: u64,
}

impl Exactly<'_> {
    /// Whether exactly the expected bytes were read: none left, none more.
    fn check(&mut self) -> Result<()> {
        if self.left > 0 {
            anyhow::bail!("file ended {} bytes early", self.left);
        }
        if self.inner.read(&mut [0])? > 0 {
            anyhow::bail!("file is larger than its recorded size");
        }
        Ok(())
    }
}

impl Read for Exactly<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let max = buf
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        if max == 0 {
            return Ok(0);
        }
        let n = self.inner.read(&mut buf[..max])?;
        self.left -= n as u64;
        Ok(n)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The entries of a zip: (name, is dir, content, mtime secs, stored).
    pub(crate) fn read_zip(bytes: &[u8]) -> Vec<(String, bool, Vec<u8>, i64, bool)> {
        let archive = rawzip::ZipArchive::from_slice(bytes).unwrap();
        let mut out = Vec::new();
        let mut entries = archive.entries();
        while let Some(e) = entries.next_entry().unwrap() {
            let name = String::from_utf8(e.file_path().as_ref().to_vec()).unwrap();
            let stored = e.compression_method() == rawzip::CompressionMethod::STORE;
            let mtime = match e.last_modified() {
                rawzip::time::ZipDateTimeKind::Utc(t) => t.to_unix(),
                other => panic!("no UTC time: {other:?}"),
            };
            let local = archive.get_entry(e.wayfinder()).unwrap();
            let mut data = Vec::new();
            if stored {
                local.verifying_reader(local.data()).read_to_end(&mut data)
            } else {
                let d = flate2::bufread::DeflateDecoder::new(local.data());
                local.verifying_reader(d).read_to_end(&mut data)
            }
            .unwrap();
            out.push((name.clone(), e.is_dir(), data, mtime, stored));
        }
        out
    }

    /// The entries of a tar.gz: (exact name, is dir, content, mtime secs).
    pub(crate) fn read_tar_gz(bytes: &[u8]) -> Vec<(Vec<u8>, bool, Vec<u8>, i64)> {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
        let mut out = Vec::new();
        for e in archive.entries().unwrap() {
            let mut e = e.unwrap();
            let name = e.path_bytes().into_owned();
            let dir = e.header().entry_type() == tar::EntryType::Directory;
            let mtime = e.header().mtime().unwrap() as i64;
            let mut data = Vec::new();
            e.read_to_end(&mut data).unwrap();
            out.push((name, dir, data, mtime));
        }
        out
    }

    #[test]
    fn formats_by_name() {
        assert_eq!(Format::of(Path::new("a/b.ZIP")), Some(Format::Zip));
        assert_eq!(Format::of(Path::new("b.tar.gz")), Some(Format::TarGz));
        assert_eq!(Format::of(Path::new("b.tgz")), Some(Format::TarGz));
        assert_eq!(Format::of(Path::new("b.tar")), None);
        assert_eq!(Format::of(Path::new("photos")), None);
        // A trailing `/` says it is a directory.
        assert_eq!(Format::of(Path::new("out.zip/")), None);
        assert_eq!(Format::of(Path::new("out.tgz/")), None);
    }

    #[test]
    fn zip_round_trip_stores_media_and_deflates_text() {
        let mut w = Writer::new(Format::Zip, Vec::new());
        w.add_dir(b"top", Some(1_000_000_000 * 1_600_000_000))
            .unwrap();
        let text = "hello ".repeat(1000);
        let t = 1_500_000_000;
        w.add_file(
            b"top/a.txt",
            text.len() as u64,
            Some(t * 1_000_000_000 + 5),
            "text",
            &mut text.as_bytes(),
        )
        .unwrap();
        w.add_file(b"top/b.jpg", 3, None, "image", &mut &b"jpg"[..])
            .unwrap();
        let bytes = w.finish().unwrap();
        let entries = read_zip(&bytes);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].0, "top/");
        assert!(entries[0].1);
        assert_eq!(entries[1].0, "top/a.txt");
        assert_eq!(entries[1].2, text.as_bytes());
        assert_eq!(entries[1].3, t);
        assert!(!entries[1].4, "text is deflated");
        assert_eq!(entries[2].2, b"jpg");
        assert!(entries[2].4, "images are stored");
        assert!(bytes.len() < text.len());
    }

    #[test]
    fn a_file_must_have_its_recorded_size() {
        let mut w = Writer::new(Format::TarGz, Vec::new());
        assert!(w.add_file(b"a", 5, None, "text", &mut &b"abc"[..]).is_err());
        let mut w = Writer::new(Format::Zip, Vec::new());
        assert!(w.add_file(b"a", 2, None, "text", &mut &b"abc"[..]).is_err());
    }

    #[test]
    fn tar_gz_keeps_exact_names() {
        let mut w = Writer::new(Format::TarGz, Vec::new());
        w.add_dir(b"top", None).unwrap();
        let long = [b"top/".to_vec(), vec![b'x'; 200], b"caf\xe9.txt".to_vec()].concat();
        w.add_file(&long, 2, Some(42_000_000_000), "text", &mut &b"hi"[..])
            .unwrap();
        let entries = read_tar_gz(&w.finish().unwrap());
        assert_eq!(entries[0].0, b"top");
        assert!(entries[0].1);
        assert_eq!(entries[1].0, long);
        assert_eq!(entries[1].2, b"hi");
        assert_eq!(entries[1].3, 42);
    }

    #[test]
    fn tar_gz_keeps_long_names_that_start_with_bytes_that_are_not_utf8() {
        let mut w = Writer::new(Format::TarGz, Vec::new());
        w.add_dir(b"\xe9t\xe9", None).unwrap();
        let long = [b"\xe9t\xe9/".to_vec(), vec![b'x'; 200]].concat();
        w.add_dir(&long, None).unwrap();
        let file = [&long[..], b"/a.txt"].concat();
        w.add_file(&file, 2, None, "text", &mut &b"hi"[..]).unwrap();
        // Exactly 100 bytes: fits the header, no long name.
        let hundred = [b"\xe9t\xe9/".to_vec(), vec![b'y'; 96]].concat();
        assert_eq!(hundred.len(), 100);
        w.add_file(&hundred, 1, None, "text", &mut &b"!"[..])
            .unwrap();
        let entries = read_tar_gz(&w.finish().unwrap());
        let names: Vec<&[u8]> = entries.iter().map(|e| &e.0[..]).collect();
        assert_eq!(names, [&b"\xe9t\xe9"[..], &long, &file, &hundred]);
        assert!(entries[1].1);
        assert_eq!(entries[2].2, b"hi");
        assert_eq!(entries[3].2, b"!");
    }

    #[test]
    fn entries_cannot_leave_the_archive_folder() {
        for format in [Format::Zip, Format::TarGz] {
            let mut w = Writer::new(format, Vec::new());
            for bad in [
                &b"../x"[..],
                b"/abs",
                b"a/../b",
                b"a//b",
                b"./a",
                b"",
                b"..",
            ] {
                assert!(w.add_dir(bad, None).is_err(), "{}", bad.escape_ascii());
                assert!(
                    w.add_file(bad, 0, None, "text", &mut io::empty()).is_err(),
                    "{}",
                    bad.escape_ascii()
                );
            }
        }
    }
}
