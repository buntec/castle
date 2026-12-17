//! `castle export` and `castle open`: get stored files out under a readable name.
//!
//! Blobs are named by hash and have no extension, so apps cannot open them
//! directly. Exporting copies a blob (a copy-on-write clone where supported)
//! under the name it was last ingested with and restores that source's
//! modification time. A file is first staged in the destination directory and
//! then published under its final name with a hard link, which fails instead of
//! replacing an existing file, so a competing writer is never overwritten and a
//! failed copy never leaves a partial file under the final name.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

use crate::store::{self, Store};
use crate::{db, source_path};

/// Export blobs (hash prefixes) into `dir` and print the exported paths, or
/// with `json` an [`ExportReply`].
pub fn export(
    store: &Store,
    conn: &Connection,
    prefixes: &[String],
    dir: &Path,
    json: bool,
) -> Result<()> {
    let mut hashes = prefixes
        .iter()
        .map(|p| db::resolve(conn, p))
        .collect::<Result<Vec<_>>>()?;
    // A blob named twice is exported once: a second copy would not be reused
    // (the stager never reuses a file it wrote) but numbered.
    let mut seen = HashSet::new();
    hashes.retain(|h| seen.insert(h.clone()));
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let stager = Stager::new(dir)?;
    let mut files = Vec::new();
    for hash in &hashes {
        let (path, reused) = export_one(store, conn, &stager, hash, dir)?;
        files.push(Exported::new(hash, &source_path::raw(&path), None, reused));
        if !json {
            println!("{}", path.display());
        }
    }
    if json {
        let bytes = hashes
            .iter()
            .map(|h| fs::metadata(store.blob_path(h)).map_or(0, |m| m.len()))
            .sum();
        crate::query::print_json(&ExportReply::new(dir, false, files, bytes))?;
    }
    Ok(())
}

pub fn export_hashes(
    store: &Store,
    conn: &Connection,
    hashes: &[String],
    dir: &Path,
) -> Result<Vec<PathBuf>> {
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let stager = Stager::new(dir)?;
    hashes
        .iter()
        .map(|h| Ok(export_one(store, conn, &stager, h, dir)?.0))
        .collect()
}

/// What `export --json` prints.
#[derive(Serialize)]
pub struct ExportReply {
    /// The directory exported into (with `--folder`: the folder it made, or
    /// reused, for the exported one), or the archive.
    pub to: String,
    /// The exact bytes of `to` in hex, only when `to` does not say them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_hex: Option<String>,
    /// Whether `to` is an archive.
    pub archive: bool,
    pub files: Vec<Exported>,
    /// The size of the files, together.
    pub bytes: u64,
}

impl ExportReply {
    pub fn new(to: &Path, archive: bool, files: Vec<Exported>, bytes: u64) -> Self {
        let raw = source_path::raw(to);
        let text = source_path::text(&raw);
        ExportReply {
            to_hex: source_path::hex_if_needed(&text, &raw),
            to: text,
            archive,
            files,
            bytes,
        }
    }
}

/// One exported file.
#[derive(Serialize)]
pub struct Exported {
    pub hash: String,
    /// Where it was written: its path, or its name in the archive.
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_hex: Option<String>,
    /// With `--all-versions`: the number of an older version, in its name.
    pub version: Option<u32>,
    /// Whether an identical file was already there (and kept).
    pub reused: bool,
}

impl Exported {
    pub fn new(hash: &str, path: &[u8], version: Option<u32>, reused: bool) -> Self {
        let text = source_path::text(path);
        Exported {
            hash: hash.to_string(),
            path_hex: source_path::hex_if_needed(&text, path),
            path: text,
            version,
            reused,
        }
    }
}

/// Export blobs for `castle open`: each into a new private temporary folder.
/// All prefixes are resolved first, so a bad one opens nothing. The folders
/// are left for the OS to clean up with the rest of the temp directory.
pub fn prepare_open(store: &Store, conn: &Connection, prefixes: &[String]) -> Result<Vec<PathBuf>> {
    let hashes = prefixes
        .iter()
        .map(|p| db::resolve(conn, p))
        .collect::<Result<Vec<_>>>()?;
    hashes
        .iter()
        .map(|h| {
            let dir = private_temp_dir()?;
            Ok(export_one(store, conn, &Stager::new(&dir)?, h, &dir)?.0)
        })
        .collect()
}

/// Open exported files with the default application (`open` on macOS,
/// `xdg-open` elsewhere, or `opener`). Waits for the opener to exit and fails if
/// it reports an error; `open` and `xdg-open` exit as soon as they have handed
/// the file to an app. Needs no store access, so call it after releasing the
/// store lock: a viewer that stays open must not block ingests.
pub fn launch(paths: &[PathBuf], opener: &str) -> Result<()> {
    for path in paths {
        let status = run_opener(opener, path)?;
        if !status.success() {
            bail!("{opener} could not open {} ({status})", path.display());
        }
        println!("{}", path.display());
    }
    Ok(())
}

#[cfg(test)]
fn open(
    store: &Store,
    conn: &Connection,
    prefixes: &[String],
    opener: &str,
) -> Result<Vec<PathBuf>> {
    let paths = prepare_open(store, conn, prefixes)?;
    launch(&paths, opener)?;
    Ok(paths)
}

/// `opener` on `arg`, with no stdin (it must not eat input meant for a
/// caller's loop) and its stdout on our stderr (our stdout may be read by a
/// script). For `serve`, which does not wait for it.
pub fn opener_command(opener: &str, arg: &Path) -> Command {
    let mut command = Command::new(opener);
    command
        .arg(arg)
        .stdin(std::process::Stdio::null())
        .stdout(std::io::stderr());
    command
}

/// Runs `opener` on `arg` (see [`opener_command`]) and returns its exit
/// status. Not `output()`: an app the opener starts (as xdg-open may start a
/// browser) inherits captured pipes, and reading them to the end would wait
/// until the app quits. The app may keep writing to our stderr.
pub fn run_opener(opener: &str, arg: &Path) -> Result<std::process::ExitStatus> {
    opener_command(opener, arg)
        .status()
        .with_context(|| format!("running {opener}"))
}

pub fn default_opener() -> String {
    std::env::var("CASTLE_OPENER").unwrap_or_else(|_| {
        if cfg!(target_os = "macos") {
            "open".into()
        } else {
            "xdg-open".into()
        }
    })
}

/// A fresh directory under the system temp dir, created atomically with mode
/// 0700 so no other user can read or replace what is exported into it.
pub(crate) fn private_temp_dir() -> Result<PathBuf> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let base = std::env::temp_dir();
    loop {
        let nanos = crate::ingest::unix_nanos(std::time::SystemTime::now()).unwrap_or(0);
        let dir = base.join(format!(
            "castle-open-{}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("creating {}", dir.display())),
        }
    }
}

/// Export one blob into `dir` under its [`export_name`]: its path, and
/// whether an identical file was there already.
fn export_one(
    store: &Store,
    conn: &Connection,
    stager: &Stager,
    hash: &str,
    dir: &Path,
) -> Result<(PathBuf, bool)> {
    let (name, mtime_ns) = export_name(store, conn, hash)?;
    let size = fs::metadata(store.blob_path(hash)).map_or(0, |m| m.len());
    stager.put(
        store,
        hash,
        size,
        mtime_ns,
        dir,
        &source_path::raw(Path::new(&name)),
    )
}

/// Copies blobs into a destination: each is staged in a private directory
/// there (one for the whole export), then published under its final name.
/// The staging directory is removed when this is dropped.
pub(crate) struct Stager {
    dir: PathBuf,
    /// What a new file gets by default (the umask applies).
    perms: fs::Permissions,
    /// The files this export has written or reused: never reused again for
    /// another, though a name may lead to one (a case-insensitive
    /// filesystem, a name that became text).
    taken: RefCell<HashSet<FileId>>,
}

/// A file, whatever name leads to it.
type FileId = (u64, u64);

fn file_id(md: &fs::Metadata) -> FileId {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (md.dev(), md.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = md;
        (0, 0)
    }
}

impl Stager {
    /// A stager for exports into `dest` (and folders below it, on the same
    /// filesystem).
    pub(crate) fn new(dest: &Path) -> Result<Self> {
        let dir = staging_dir(dest)?;
        // Creating a file reveals the default mode for new files.
        let probe = dir.join("probe");
        let perms = File::create(&probe)
            .and_then(|_| fs::metadata(&probe))
            .map(|m| m.permissions());
        let _ = fs::remove_file(&probe);
        match perms {
            Ok(perms) => Ok(Stager {
                dir,
                perms,
                taken: RefCell::default(),
            }),
            Err(e) => {
                let _ = fs::remove_dir_all(&dir);
                Err(e).with_context(|| format!("writing to {}", dest.display()))
            }
        }
    }

    /// Copy blob `hash` (`size` bytes) into `dir` as `name` (exact bytes),
    /// with mtime `mtime_ns`, never replacing a file: an identical one is
    /// reused (unless this export wrote or reused it for another), a
    /// different one makes it `stem (1).ext`, ... Only a name the filesystem
    /// refuses (not UTF-8, on APFS) is tried as text. Returns the path, and
    /// whether an identical file was there already.
    pub(crate) fn put(
        &self,
        store: &Store,
        hash: &str,
        size: u64,
        mtime_ns: Option<i64>,
        dir: &Path,
        name: &[u8],
    ) -> Result<(PathBuf, bool)> {
        let blob = store.blob_path(hash);
        if !blob.is_file() {
            bail!(
                "blob {} is missing from the store (run `castle verify`)",
                &hash[..12]
            );
        }
        if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') {
            bail!(
                "cannot write a file named {:?}",
                name.escape_ascii().to_string()
            );
        }
        let text = String::from_utf8_lossy(name);
        let taken = &mut *self.taken.borrow_mut();
        let result = existing(dir, name, hash, size, taken)
            .map(|path| Ok((path, true)))
            .unwrap_or_else(|| {
                let staged = self.dir.join("file");
                let _ = fs::remove_file(&staged);
                let result = stage(&blob, &staged, self.perms.clone(), mtime_ns).and_then(|()| {
                    match publish(&staged, dir, name, hash, size, taken) {
                        Ok(done) => Ok(done),
                        // A name that is not valid UTF-8 is refused by some
                        // filesystems (APFS, many network shares): fall back to
                        // it as text, there already or not.
                        Err(Unpublished::Name(e)) if text.as_bytes() != name => {
                            match existing(dir, text.as_bytes(), hash, size, taken) {
                                Some(path) => Ok((path, true)),
                                None => publish(&staged, dir, text.as_bytes(), hash, size, taken)
                                    .map_err(|again| {
                                        e.context(format!("and as text: {:#}", again.error()))
                                    }),
                            }
                        }
                        Err(e) => Err(e.error()),
                    }
                });
                // Not left linked to the published file: the next copy goes here.
                let _ = fs::remove_file(&staged);
                result
            })?;
        if let Ok(md) = fs::metadata(&result.0) {
            taken.insert(file_id(&md));
        }
        Ok(result)
    }
}

impl Drop for Stager {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// An identical file already under `name` or its numbered names in `dir`
/// (up to the first name that is free), other than the `taken` ones.
fn existing(
    dir: &Path,
    name: &[u8],
    hash: &str,
    size: u64,
    taken: &HashSet<FileId>,
) -> Option<PathBuf> {
    for n in 0.. {
        let candidate = dir.join(source_path::os_string(&numbered(name, n)));
        if fs::symlink_metadata(&candidate).is_err() {
            return None;
        }
        if identical(&candidate, hash, size, taken) {
            return Some(candidate);
        }
    }
    None
}

/// Whether `path` is a regular file with this content, not one of `taken`.
fn identical(path: &Path, hash: &str, size: u64, taken: &HashSet<FileId>) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|m| m.is_file() && m.len() == size && !taken.contains(&file_id(&m)))
        && store::hash_file(path).ok().as_deref() == Some(hash)
}

/// A new hidden directory inside `dir`, created atomically with mode 0700: no
/// one else can place or replace anything under the staging name in it.
fn staging_dir(dir: &Path) -> Result<PathBuf> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    loop {
        let candidate = dir.join(format!(
            ".castle-export-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("writing to {}", dir.display())),
        }
    }
}

/// Copy the blob to `staged`, with permissions `perms` and the source's mtime.
fn stage(blob: &Path, staged: &Path, perms: fs::Permissions, mtime_ns: Option<i64>) -> Result<()> {
    // Copying to a path that does not exist lets the OS clone the file.
    fs::copy(blob, staged)?;
    finish_copy(staged, perms, mtime_ns);
    Ok(())
}

/// Permissions and mtime for an exported copy. Filesystems that cannot store
/// them (FAT, some network shares) are no reason to fail the export, and
/// neither is a copy left read-only because its permissions could not be set.
fn finish_copy(path: &Path, perms: fs::Permissions, mtime_ns: Option<i64>) {
    let _ = fs::set_permissions(path, perms);
    if let Some(ns) = mtime_ns
        && let Ok(file) = File::options().write(true).open(path)
    {
        let _ = file.set_modified(crate::ingest::from_unix_nanos(ns));
    }
}

/// Why `publish` failed.
enum Unpublished {
    /// No file could be created under the name: the filesystem may refuse it.
    Name(anyhow::Error),
    /// Anything else, such as writing the copy.
    Other(anyhow::Error),
}

impl Unpublished {
    fn error(self) -> anyhow::Error {
        match self {
            Unpublished::Name(e) | Unpublished::Other(e) => e,
        }
    }
}

/// Give the staged file its final name without ever replacing a file: try
/// `name`, then `stem (1).ext`, ...; an identical existing file is reused.
/// Returns the path, and whether it was reused.
fn publish(
    staged: &Path,
    dir: &Path,
    name: &[u8],
    hash: &str,
    size: u64,
    taken: &HashSet<FileId>,
) -> Result<(PathBuf, bool), Unpublished> {
    for n in 0.. {
        let candidate = dir.join(source_path::os_string(&numbered(name, n)));
        let writing = || format!("writing {}", candidate.display());
        match fs::hard_link(staged, &candidate) {
            Ok(()) => return Ok((candidate, false)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if identical(&candidate, hash, size, taken) {
                    return Ok((candidate, true));
                }
            }
            // No hard links here (e.g. FAT/exFAT): fall back to an exclusive create.
            Err(_) => match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(out) => {
                    return copy_into(staged, out, &candidate)
                        .map(|()| (candidate.clone(), false))
                        .with_context(writing)
                        .map_err(Unpublished::Other);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    if identical(&candidate, hash, size, taken) {
                        return Ok((candidate, true));
                    }
                }
                Err(e) => return Err(Unpublished::Name(anyhow::Error::from(e).context(writing()))),
            },
        }
    }
    unreachable!()
}

/// Copy into `out`, newly created at `to`, keeping the staged file's
/// permissions and mtime; on failure, `to` is deleted again.
fn copy_into(from: &Path, mut out: File, to: &Path) -> io::Result<()> {
    let result = fs::metadata(from).and_then(|md| {
        io::copy(&mut File::open(from)?, &mut out)?;
        out.sync_all()?;
        Ok(md)
    });
    drop(out);
    match result {
        Ok(md) => {
            let mtime = md.modified().ok().and_then(crate::ingest::unix_nanos);
            finish_copy(to, md.permissions(), mtime);
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(to);
            Err(e)
        }
    }
}

/// Most filesystems limit a name to 255 bytes.
pub(crate) const MAX_NAME: usize = 255;

/// `name` (bytes, not necessarily UTF-8), or `stem (n).ext` for n > 0,
/// shortened (not inside a UTF-8 sequence) to fit `MAX_NAME` bytes; the
/// extension and number are kept.
pub(crate) fn numbered(name: &[u8], n: u32) -> Vec<u8> {
    let suffix = if n == 0 {
        String::new()
    } else {
        format!(" ({n})")
    };
    with_suffix(name, suffix.as_bytes(), true)
}

/// `name` with `suffix` added, before the extension if `before_ext`,
/// shortened (not inside a UTF-8 sequence) to fit `MAX_NAME` bytes. The
/// suffix is always kept, and so is the extension unless it is too long to
/// leave room for it.
pub(crate) fn with_suffix(name: &[u8], suffix: &[u8], before_ext: bool) -> Vec<u8> {
    let (stem, ext) = match split_name(name) {
        (stem, ext) if before_ext && suffix.len() + ext.len() < MAX_NAME => (stem, ext),
        _ => (name, &b""[..]),
    };
    let room = MAX_NAME.saturating_sub(suffix.len() + ext.len());
    let end = cut(stem, room);
    [&stem[..end], suffix, ext].concat()
}

/// Where to shorten `name` to at most `room` bytes: not inside a valid UTF-8
/// character, but anywhere in bytes that are not valid UTF-8.
pub(crate) fn cut(name: &[u8], room: usize) -> usize {
    if name.len() <= room {
        return name.len();
    }
    let mut at = 0;
    for chunk in name.utf8_chunks() {
        let valid = chunk.valid();
        if at + valid.len() > room {
            let mut take = room - at;
            while !valid.is_char_boundary(take) {
                take -= 1;
            }
            return at + take;
        }
        at += valid.len() + chunk.invalid().len();
        if at >= room {
            return room;
        }
    }
    room
}

/// The file name the blob was most recently ingested with (exactly, even if it
/// is not valid UTF-8), with an extension added from the detected type if it
/// has none, and that source's mtime (ns).
pub(crate) fn export_name(
    store: &Store,
    conn: &Connection,
    hash: &str,
) -> Result<(OsString, Option<i64>)> {
    let (name, mtime) = source_name(conn, hash)?;
    Ok((
        add_extension(name, || sniff_extension(&store.blob_path(hash)).suffix()),
        mtime,
    ))
}

/// Separate the index lookup from blob I/O so mounts can release the lock first.
pub(crate) fn source_name(conn: &Connection, hash: &str) -> Result<(OsString, Option<i64>)> {
    let latest: Option<(Vec<u8>, Option<i64>, Option<i64>)> = conn
        .prepare_cached(
            "SELECT raw, mtime_ns, mtime FROM provenance WHERE hash = ?1
             ORDER BY last_seq DESC, last_at DESC, raw LIMIT 1",
        )?
        .query_row([hash], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    let (raw, mtime_ns) = match latest {
        Some((p, ns, secs)) => (
            p,
            ns.or_else(|| secs.map(|s| s.saturating_mul(1_000_000_000))),
        ),
        None => (Vec::new(), None),
    };
    let path = PathBuf::from(source_path::os_string(&raw));
    let name = path
        .file_name()
        .map(|n| n.to_os_string())
        .filter(|n| !n.is_empty() && n != "." && n != "..")
        .unwrap_or_else(|| hash[..12].into());
    Ok((name, mtime_ns))
}

pub(crate) enum Extension {
    Complete(Option<&'static str>),
    // A failed archive listing still gives us the generic ZIP or RAR suffix.
    Incomplete(Option<&'static str>),
}

impl Extension {
    pub fn suffix(self) -> Option<&'static str> {
        match self {
            Self::Complete(ext) | Self::Incomplete(ext) => ext,
        }
    }
}

pub(crate) fn add_extension(
    mut name: OsString,
    detect: impl FnOnce() -> Option<&'static str>,
) -> OsString {
    if Path::new(&name).extension().is_none()
        && let Some(ext) = detect()
    {
        name.push(format!(".{ext}"));
    }
    name
}

pub(crate) fn sniff_extension(path: &Path) -> Extension {
    let mut head = Vec::new();
    if File::open(path)
        .and_then(|f| f.take(8192).read_to_end(&mut head))
        .is_err()
    {
        return Extension::Incomplete(None);
    }
    // RAW first, as `extract` does: most look like TIFF to `infer`; and
    // FictionBooks, which it takes for XML or zip.
    if let Some(ext) = crate::raw::sniff(&head)
        .and_then(crate::raw::extension)
        .or_else(|| crate::fb2::sniff(&head).and_then(crate::fb2::extension))
    {
        return Extension::Complete(Some(ext));
    }
    let Some(t) = infer::get(&head) else {
        return Extension::Complete(None);
    };
    // A comic is a zip or RAR to `infer`, as `extract` refines it.
    let Some(comic) = crate::comic::checked_sniff(path, t.mime_type()) else {
        return Extension::Incomplete(Some(t.extension()));
    };
    Extension::Complete(Some(match comic {
        Some(crate::comic::CBZ) => "cbz",
        Some(crate::comic::CBR) => "cbr",
        _ => t.extension(),
    }))
}

/// `photo.tar.gz` → ("photo.tar", ".gz"); `notes` → ("notes", "").
pub(crate) fn split_name(name: &[u8]) -> (&[u8], &[u8]) {
    match name.iter().rposition(|&b| b == b'.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, b""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::ingest;
    use crate::ingest::tests::{opts, setup};
    use std::time::{Duration, UNIX_EPOCH};

    fn hash_of(conn: &Connection, suffix: &str) -> String {
        conn.query_row(
            "SELECT hash FROM provenance WHERE path LIKE '%' || ?1",
            [suffix],
            |r| r.get(0),
        )
        .unwrap()
    }

    fn leftovers(dir: &Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".castle-export-")
            })
            .count()
    }

    #[test]
    fn exports_under_original_name_without_overwriting() {
        let (dir, store, mut conn) = setup("export");
        let src = dir.join("src/a/note.txt");
        let mtime = UNIX_EPOCH + Duration::new(1_000_000_000, 123_456_789);
        File::options()
            .write(true)
            .open(&src)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let out = dir.join("out");

        let first = export_hashes(&store, &conn, std::slice::from_ref(&fox), &out).unwrap();
        let name = first[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(name == "note.txt" || name == "copy.txt", "{name}");
        assert_eq!(
            fs::read_to_string(&first[0]).unwrap(),
            "the quick brown fox"
        );
        let md = fs::metadata(&first[0]).unwrap();
        assert!(!md.permissions().readonly());

        // Exporting again reuses the identical file.
        let again = export_hashes(&store, &conn, std::slice::from_ref(&fox), &out).unwrap();
        assert_eq!(again, first);

        // A different file with the same name is never overwritten.
        fs::write(&first[0], "mine").unwrap();
        let third = export_hashes(&store, &conn, std::slice::from_ref(&fox), &out).unwrap();
        let (stem, ext) = name.split_once('.').unwrap();
        assert_eq!(third, vec![out.join(format!("{stem} (1).{ext}"))]);
        assert_eq!(fs::read_to_string(&first[0]).unwrap(), "mine");
        assert_eq!(leftovers(&out), 0, "no staging files left behind");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn restores_the_mtime_with_subsecond_precision() {
        let (dir, store, mut conn) = setup("export-mtime");
        fs::remove_file(dir.join("src/b/copy.txt")).unwrap();
        let src = dir.join("src/a/note.txt");
        let mtime = UNIX_EPOCH + Duration::new(1_000_000_000, 123_456_000);
        File::options()
            .write(true)
            .open(&src)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let out = export_hashes(&store, &conn, &[fox], &dir.join("out")).unwrap();
        assert_eq!(out, vec![dir.join("out/note.txt")]);
        assert_eq!(fs::metadata(&out[0]).unwrap().modified().unwrap(), mtime);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn adds_an_extension_from_the_content() {
        let (dir, store, mut conn) = setup("export-ext");
        fs::write(dir.join("src/scan"), b"%PDF-1.4\n%%EOF\n").unwrap();
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let pdf = hash_of(&conn, "/scan");
        let out = export_hashes(&store, &conn, &[pdf], &dir.join("out")).unwrap();
        assert_eq!(out, vec![dir.join("out/scan.pdf")]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn adds_a_comic_extension_from_the_content() {
        let (dir, store, mut conn) = setup("export-comic-ext");
        fs::write(dir.join("src/issue"), crate::comic::tests::cbz()).unwrap();
        let rar = crate::rar::tests::rar5_of(&[("ComicInfo.xml", b"<ComicInfo/>")]);
        fs::write(dir.join("src/other"), rar).unwrap();
        let pages = crate::zipread::tests::zip_of(&[("01.jpg", b"\xff\xd8\xff")]);
        fs::write(dir.join("src/pages"), pages).unwrap();
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        for (name, want) in [
            ("issue", "issue.cbz"),
            ("other", "other.cbr"),
            ("pages", "pages.zip"),
        ] {
            let h = hash_of(&conn, &format!("/{name}"));
            let out = export_hashes(&store, &conn, &[h], &dir.join("out")).unwrap();
            assert_eq!(out, vec![dir.join("out").join(want)]);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn adds_a_raw_extension_from_the_content() {
        use crate::raw::tests::{V, tiff};
        let (dir, store, mut conn) = setup("export-raw-ext");
        let ifd0 = vec![
            (0x010f, V::Ascii("NIKON CORPORATION")),
            (0x014a, V::Long(0)),
        ];
        fs::write(
            dir.join("src/shot"),
            tiff(false, 42, &[], ifd0, vec![], vec![]),
        )
        .unwrap();
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let nef = hash_of(&conn, "/shot");
        let out = export_hashes(&store, &conn, &[nef], &dir.join("out")).unwrap();
        assert_eq!(out, vec![dir.join("out/shot.nef")]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn latest_ingest_name_wins_even_for_a_path_seen_before() {
        let (dir, store, mut conn) = setup("export-latest");
        fs::remove_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("src")).unwrap();
        let (a, z) = (dir.join("src/a.txt"), dir.join("src/z.txt"));
        fs::write(&a, "same").unwrap();
        ingest(&store, &mut conn, std::slice::from_ref(&a), &opts()).unwrap();
        fs::write(&z, "same").unwrap();
        ingest(&store, &mut conn, std::slice::from_ref(&z), &opts()).unwrap();
        let h = hash_of(&conn, "a.txt");
        let name = |conn: &Connection| {
            let out = export_hashes(
                &store,
                conn,
                std::slice::from_ref(&h),
                &dir.join(format!("out-{}", rand_suffix())),
            )
            .unwrap();
            out[0].file_name().unwrap().to_string_lossy().into_owned()
        };
        assert_eq!(name(&conn), "z.txt");
        // a.txt is ingested again, within the same second: it is the latest now.
        let again = crate::ingest::Options {
            rehash: true,
            ..opts()
        };
        ingest(&store, &mut conn, &[a], &again).unwrap();
        assert_eq!(name(&conn), "a.txt");
        fs::remove_dir_all(&dir).unwrap();
    }

    fn rand_suffix() -> u64 {
        static N: AtomicU64 = AtomicU64::new(0);
        N.fetch_add(1, Ordering::Relaxed)
    }

    #[test]
    fn open_uses_a_private_folder_and_reports_opener_failures() {
        let (dir, store, mut conn) = setup("open");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        // `true` stands in for the desktop opener.
        let opened = open(&store, &conn, &[fox[..8].to_string()], "true").unwrap();
        assert!(opened[0].is_file());
        let folder = opened[0].parent().unwrap().to_path_buf();
        #[cfg(unix)]
        assert_eq!(crate::store::tests::mode(&folder), 0o700);
        // Each open gets its own folder.
        let second = open(&store, &conn, &[fox[..8].to_string()], "true").unwrap();
        assert_ne!(second[0].parent().unwrap(), folder);

        let err = open(&store, &conn, &[fox[..8].to_string()], "false").unwrap_err();
        assert!(err.to_string().contains("could not open"), "{err}");
        assert!(
            open(
                &store,
                &conn,
                &[fox[..8].to_string()],
                "castle-no-such-opener"
            )
            .is_err()
        );
        for p in [&opened[0], &second[0]] {
            fs::remove_dir_all(p.parent().unwrap()).unwrap();
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// An opener that leaves an app running with its stdout and stderr (as
    /// xdg-open may start a browser) must not make `open` wait for the app.
    #[cfg(unix)]
    #[test]
    fn open_waits_for_the_opener_not_the_app_it_starts() {
        let (dir, store, mut conn) = setup("open-app");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        // The script finds its own folder, so no path is quoted into it.
        let opener = dir.join("opener");
        crate::test_script::write_script(
            &opener,
            "#!/bin/sh\nsleep 60 &\necho $! > \"$(dirname \"$0\")/app.pid\"\n",
        );
        let start = std::time::Instant::now();
        let opened = open(
            &store,
            &conn,
            &[fox[..8].to_string()],
            opener.to_str().unwrap(),
        );
        let elapsed = start.elapsed();
        // Only while the app may still run: after that its pid may be reused.
        if elapsed.as_secs() < 50
            && let Ok(pid) = fs::read_to_string(dir.join("app.pid"))
        {
            let _ = Command::new("kill").arg(pid.trim()).status();
        }
        let opened = opened.unwrap();
        assert!(elapsed.as_secs() < 30, "waited {elapsed:?}");
        fs::remove_dir_all(opened[0].parent().unwrap()).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn explicit_exports_follow_the_default_permissions() {
        let (dir, store, mut conn) = setup("export-perms");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        let probe = out.join("probe");
        File::create(&probe).unwrap();
        let expected = crate::store::tests::mode(&probe);
        fs::remove_file(&probe).unwrap();
        let exported = export_hashes(&store, &conn, &[fox], &out).unwrap();
        assert_eq!(crate::store::tests::mode(&exported[0]), expected);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn long_names_are_shortened_to_fit() {
        let long = format!("{}.jpg", "ä".repeat(200));
        for n in [0, 1, 12] {
            let name = numbered(long.as_bytes(), n);
            assert!(name.len() <= MAX_NAME, "{}", name.len());
            let name = String::from_utf8(name).expect("not cut inside a character");
            assert!(name.ends_with(".jpg"));
        }
        assert!(numbered(long.as_bytes(), 3).ends_with(b" (3).jpg"));
        assert_eq!(numbered(b"a.txt", 0), b"a.txt");
        assert_eq!(numbered(b"a.txt", 2), b"a (2).txt");
        // Bytes that are not UTF-8 are kept as they are.
        assert_eq!(numbered(b"caf\xe9.txt", 1), b"caf\xe9 (1).txt");
        let long = [vec![0xff; 300], b".jpg".to_vec()].concat();
        let name = numbered(&long, 2);
        assert_eq!(name.len(), MAX_NAME);
        assert!(name.ends_with(b" (2).jpg"));
        // Bytes that only look like the middle of a character are not dropped.
        for ext in [&b".jpg"[..], b""] {
            let long = [&[0xa9; 260][..], ext].concat();
            let name = numbered(&long, 0);
            assert_eq!(name, [&[0xa9; 255][..MAX_NAME - ext.len()], ext].concat());
        }
        // Valid characters after invalid bytes are still cut whole.
        let mixed = [&[0xff; 250][..], "ääää".as_bytes()].concat();
        assert_eq!(
            numbered(&mixed, 0),
            [&[0xff; 250][..], "ää".as_bytes()].concat()
        );
    }

    #[test]
    fn open_resolves_every_prefix_before_opening_anything() {
        let (dir, store, mut conn) = setup("open-bad-prefix");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        assert!(prepare_open(&store, &conn, &[fox[..8].to_string(), "ffffff".into()]).is_err());
    }

    #[test]
    fn name_splitting() {
        assert_eq!(
            split_name(b"photo.tar.gz"),
            (&b"photo.tar"[..], &b".gz"[..])
        );
        assert_eq!(split_name(b"notes"), (&b"notes"[..], &b""[..]));
        assert_eq!(split_name(b".bashrc"), (&b".bashrc"[..], &b""[..]));
    }

    /// Whether this filesystem takes names that are not UTF-8 (APFS does not).
    fn takes_bytes(dir: &Path) -> bool {
        let probe = dir.join(source_path::os_string(b"probe-\xff"));
        let ok = File::create(&probe).is_ok();
        let _ = fs::remove_file(&probe);
        ok
    }

    #[test]
    fn exact_names_come_before_their_text() {
        let (dir, store, mut conn) = setup("export-exact-first");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        // A file named as the text of the name, with the same content.
        fs::write(out.join("caf\u{fffd}.txt"), "the quick brown fox").unwrap();
        let stager = Stager::new(&out).unwrap();
        let (path, reused) = stager
            .put(&store, &fox, 19, None, &out, b"caf\xff.txt")
            .unwrap();
        if takes_bytes(&out) {
            assert_eq!(path, out.join(source_path::os_string(b"caf\xff.txt")));
            assert!(!reused);
        } else {
            // The name is refused: its text is the next best, and is there.
            assert_eq!(path, out.join("caf\u{fffd}.txt"));
            assert!(reused);
        }
    }

    #[test]
    fn a_file_written_by_this_export_is_not_reused_for_another() {
        let (dir, store, mut conn) = setup("export-same-run");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        // Two paths that end up under one name (as `README` and `readme` do
        // on a case-insensitive filesystem): both are written.
        let stager = Stager::new(&out).unwrap();
        let first = stager.put(&store, &fox, 19, None, &out, b"a.txt").unwrap();
        let second = stager.put(&store, &fox, 19, None, &out, b"a.txt").unwrap();
        assert_eq!(first, (out.join("a.txt"), false));
        assert_eq!(second, (out.join("a (1).txt"), false));
        drop(stager);
        // A later export reuses each once.
        let stager = Stager::new(&out).unwrap();
        let again = [
            stager.put(&store, &fox, 19, None, &out, b"a.txt").unwrap(),
            stager.put(&store, &fox, 19, None, &out, b"a.txt").unwrap(),
        ];
        assert_eq!(
            again,
            [(out.join("a.txt"), true), (out.join("a (1).txt"), true)]
        );
        assert!(stager.put(&store, &fox, 19, None, &out, b"..").is_err());
    }

    #[test]
    fn a_long_extension_does_not_push_a_name_past_the_limit() {
        let name = [b"1.".to_vec(), vec![b'x'; 252]].concat();
        for n in [0, 1, 99] {
            let numbered = numbered(&name, n);
            assert!(numbered.len() <= MAX_NAME, "{}", numbered.len());
        }
        assert!(numbered(&name, 3).ends_with(b" (3)"));
        // An ordinary extension is still kept.
        assert!(
            numbered(&[vec![b'y'; 300], b".jpeg".to_vec()].concat(), 2).ends_with(b" (2).jpeg")
        );
    }
}
