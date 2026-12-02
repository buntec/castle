//! Files uploaded to `castle serve`: the web UI's *Add files*.
//!
//! An upload is one request holding a few files: a line of JSON naming them
//! (`Manifest`), then their bytes, one after the other. Each file goes
//! where `castle ingest` puts a copy, `tmp/`, and is made read-only, synced,
//! hashed and analysed there, without the store lock: a large upload keeps
//! no other command, and none of the UI's own changes, waiting. Then, under
//! the exclusive lock, each copy is published (linked into `blobs/`), logged
//! and indexed, the log synced once for the request. The write order is
//! `castle ingest`'s.
//!
//! A command that empties `tmp/` meanwhile (`castle ingest` or `replicate`,
//! under the exclusive lock) deletes the copies being made. A copy is held
//! open and worked on through that, so it is still received in full;
//! analysing or publishing it then finds it gone (`store::Interrupted`), and
//! the browser sends it again.
//!
//! Browsers give no file's real path: a dropped or picked folder's files
//! come with paths relative to it. The UI logs them as `/` + that path, under
//! a device named in its dialog, so the Folders view shows them as a tree.

use std::collections::HashSet;
use std::io::{self, Read};
use std::path::Path;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, anyhow, bail};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::db;
use crate::extract::{self, Analysis};
use crate::ingest::{self, Ingested};
use crate::log::LogWriter;
use crate::store::{Busy, Interrupted, Put, Staged, Store, StoreLock};

/// Files in one upload. Each is held open until it is published (see
/// `store::Staged`), so few: with `MAX_UPLOADS` at once, well within the
/// usual limit of 256 open files.
pub const MAX_FILES: usize = 50;
/// Uploads received at once; more wait their turn (`castle serve`).
pub const MAX_UPLOADS: usize = 3;
/// Paths the UI may ask about at once, before uploading (`unchanged`).
pub const MAX_CHECK: usize = 10_000;
/// The manifest line: `MAX_FILES` paths of `MAX_PATH` bytes, and some.
const MAX_MANIFEST: u64 = 1 << 20;
/// Longest source path accepted, as Linux's `PATH_MAX`.
const MAX_PATH: usize = 4096;
/// Longest device name, in characters, as the UI shows it.
const MAX_DEVICE: usize = 80;
/// Longest log file name for a device, before `.jsonl`: with
/// `.jsonl.torn-<pid>-<secs>` (`log::repair_tail`), it fits in 255 bytes.
const MAX_LOG_NAME: usize = 220;
/// How long publishing waits for the exclusive lock (readers hold the
/// shared one only briefly), as tags and corrections do.
const LOCK_PATIENCE: Duration = Duration::from_secs(2);

/// Held while an upload publishes, so uploads in this process take turns.
static PUBLISHING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What an upload holds, sent as its first line.
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Logged as the files' device, as `ingest --device`.
    pub device: String,
    /// Ingest content removed from the store before, as `--allow-removed`.
    #[serde(default)]
    pub allow_removed: bool,
    /// Queue OCR of new PDFs without text once they are stored.
    #[serde(default)]
    pub ocr: bool,
    pub files: Vec<FileEntry>,
}

/// A file of an upload, or of a check before uploading.
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    /// `/` and its path relative to the folder picked or dropped.
    pub path: String,
    pub size: u64,
    /// Modification time as the browser says (`File.lastModified`), in
    /// Unix milliseconds.
    #[serde(default)]
    pub modified: Option<i64>,
}

impl FileEntry {
    fn mtime_ns(&self) -> Option<i64> {
        self.modified?.checked_mul(1_000_000)
    }
}

/// What became of an uploaded file.
#[derive(Serialize, Debug, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Its content was new to the store.
    Stored,
    /// The store had its content already; this path was logged.
    Known,
    /// Its content was removed from the store before; not ingested.
    Removed,
    /// Skipped by name, as `castle ingest` skips it (`.DS_Store`).
    Excluded,
    /// Its copy was deleted before it could be stored (see the module's
    /// comment): to send again.
    Interrupted,
    /// It could not be ingested: see `error`.
    Failed,
}

#[derive(Serialize, Debug)]
pub struct FileReply {
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl FileReply {
    fn of(status: Status, hash: Option<&str>) -> FileReply {
        FileReply {
            status,
            hash: hash.map(str::to_string),
            error: None,
        }
    }

    fn failed(hash: Option<&str>, e: &anyhow::Error) -> FileReply {
        FileReply {
            status: Status::Failed,
            hash: hash.map(str::to_string),
            error: Some(format!("{e:#}")),
        }
    }
}

/// What an upload did.
#[derive(Debug)]
pub struct Received {
    /// For each file of the manifest, in its order.
    pub files: Vec<FileReply>,
    /// Stored PDFs without text, to OCR if the manifest asks for it.
    pub without_text: Vec<String>,
    pub ocr: bool,
}

/// Why an upload as a whole failed.
#[derive(Debug)]
pub enum Failure {
    /// The request is malformed: a bug in the UI, or not the UI.
    Bad(anyhow::Error),
    /// Another castle command holds the store: to send again later. The
    /// copies made are deleted.
    Busy,
    /// Copying into the store failed (a full disk, say), or reading the
    /// request did: no file of the upload is stored.
    Store(anyhow::Error),
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Failure {
        if e.is::<Busy>() {
            Failure::Busy
        } else {
            Failure::Store(e)
        }
    }
}

/// Check a device name given in the UI.
pub fn check_device(device: &str) -> Result<()> {
    if device.trim().is_empty() {
        bail!("name the device the files come from");
    }
    if device.trim() != device {
        bail!("the device name starts or ends with spaces");
    }
    if device.chars().count() > MAX_DEVICE {
        bail!("the device name is longer than {MAX_DEVICE} characters");
    }
    if device.chars().any(char::is_control) {
        bail!("the device name holds control characters");
    }
    // Most characters but ASCII letters and digits take 3 bytes or more.
    if crate::log::file_name_for(device)?.len() > MAX_LOG_NAME {
        bail!("the device name is too long for the name of its log file: shorten it");
    }
    Ok(())
}

/// The exact bytes to log for a path the UI gives: absolute, as `castle
/// ingest` logs them, and as plain as a canonical path is (no empty, `.` or
/// `..` parts), so that the Folders view and `export --folder` take it.
pub fn source_path(path: &str) -> Result<Vec<u8>> {
    let Some(rest) = path.strip_prefix('/') else {
        bail!("{path:?} is not an absolute path");
    };
    if path.len() > MAX_PATH {
        bail!("a path is longer than {MAX_PATH} bytes");
    }
    if path.contains('\0') {
        bail!("{path:?} holds a NUL byte");
    }
    if rest
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        bail!("{path:?} has an empty, \".\" or \"..\" part");
    }
    Ok(path.as_bytes().to_vec())
}

/// Whether `castle ingest` would skip a file at this path by default: its
/// name or a folder's on the way is one it skips.
pub fn excluded(path: &str) -> bool {
    path.split('/').any(ingest::excluded_by_default)
}

fn check_manifest(m: &Manifest) -> Result<()> {
    check_device(&m.device)?;
    if m.files.is_empty() {
        bail!("no files given");
    }
    if m.files.len() > MAX_FILES {
        bail!("at most {MAX_FILES} files can be sent at once");
    }
    for f in &m.files {
        source_path(&f.path)?;
    }
    Ok(())
}

/// Read the manifest line.
pub fn read_manifest(body: &mut dyn Read) -> Result<Manifest, Failure> {
    let mut line = Vec::new();
    let mut byte = [0u8];
    loop {
        match body.read(&mut byte) {
            Ok(0) => return Err(Failure::Bad(anyhow!("the upload ended in its first line"))),
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) => line.push(byte[0]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(Failure::Store(anyhow!(e).context("reading the upload"))),
        }
        if line.len() as u64 > MAX_MANIFEST {
            return Err(Failure::Bad(anyhow!("the upload's first line is too long")));
        }
    }
    let manifest: Manifest = serde_json::from_slice(&line)
        .map_err(|e| Failure::Bad(anyhow!("the upload's first line: {e}")))?;
    check_manifest(&manifest).map_err(Failure::Bad)?;
    Ok(manifest)
}

/// A file received, before it is published.
enum Pending {
    Done(FileReply),
    /// Staged, with its analysis unless the store had its content already
    /// when it arrived.
    Staged(Box<(Staged, Option<Result<Analysis>>)>),
}

/// Receive an upload: its manifest, then its files, from `body`, into the
/// store at `root`; then publish, log and index them.
pub fn receive(root: &Path, body: &mut dyn Read) -> Result<Received, Failure> {
    let manifest = read_manifest(body)?;
    let store = Store::open_writable(root)?;
    let mut pending = Vec::with_capacity(manifest.files.len());
    for f in &manifest.files {
        if excluded(&f.path) {
            let skipped = io::copy(&mut io::Read::take(&mut *body, f.size), &mut io::sink())
                .context("reading the upload")?;
            if skipped != f.size {
                return Err(Failure::Store(anyhow!("the upload ended early")));
            }
            pending.push(Pending::Done(FileReply::of(Status::Excluded, None)));
            continue;
        }
        let staged = store
            .stage(&mut *body, f.size)
            .with_context(|| format!("receiving {}", f.path))?;
        let analysis = (!store.has(&staged.hash))
            .then(|| extract::analyze_staged(&store, staged.path(), &staged.hash));
        pending.push(Pending::Staged(Box::new((staged, analysis))));
    }
    // Every byte belongs to a file: more than the manifest says is a
    // malformed upload, whose files may not be what they are said to be.
    let mut more = [0u8; 1];
    loop {
        match body.read(&mut more) {
            Ok(0) => break,
            Ok(_) => {
                return Err(Failure::Bad(anyhow!(
                    "the upload is longer than the files it names"
                )));
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(Failure::Store(anyhow!(e).context("reading the upload"))),
        }
    }
    // Uploads received at once publish one after the other: waiting for
    // each other is no reason to give up (`Busy`) and have the browser send
    // their files again. Only other holders of the lock count against
    // `LOCK_PATIENCE`.
    let _turn = PUBLISHING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let lock = lock_exclusive(&store)?;
    let received = publish(&store, &manifest, pending)?;
    drop(lock);
    Ok(received)
}

/// The exclusive lock, waiting `LOCK_PATIENCE` for it.
fn lock_exclusive(store: &Store) -> Result<StoreLock, Failure> {
    let start = std::time::Instant::now();
    loop {
        match store.try_lock_exclusive() {
            Ok(lock) => return Ok(lock),
            Err(e) if e.is::<Busy>() && start.elapsed() < LOCK_PATIENCE => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Publish, log and index what was received. Call under the exclusive lock.
fn publish(store: &Store, manifest: &Manifest, pending: Vec<Pending>) -> Result<Received> {
    crate::rebuild_if_needed(store)?;
    let mut conn = db::open(&store.index_path())?;
    let removed = if manifest.allow_removed {
        HashSet::new()
    } else {
        db::removed_set(&conn)?
    };
    let mut log = LogWriter::open(store, &manifest.device)?;
    let now = ingest::unix_secs(SystemTime::now()).unwrap_or(0);
    let mut without_text = Vec::new();
    let tx = conn.transaction()?;
    let mut files = Vec::with_capacity(pending.len());
    for (f, p) in manifest.files.iter().zip(pending) {
        let reply = match p {
            Pending::Done(reply) => reply,
            Pending::Staged(staged) => {
                let (staged, analysis) = *staged;
                publish_one(
                    store,
                    &tx,
                    &mut log,
                    manifest,
                    f,
                    &staged,
                    analysis,
                    &removed,
                    now,
                    &mut without_text,
                )?
            }
        };
        files.push(reply);
    }
    log.sync()?;
    db::set_applied(&tx, log.last_seq())?;
    tx.commit()?;
    Ok(Received {
        files,
        without_text,
        ocr: manifest.ocr,
    })
}

/// Publish one file. Its own failures are in the reply; the store's (the
/// log or index cannot be written) are the request's.
#[allow(clippy::too_many_arguments)]
fn publish_one(
    store: &Store,
    tx: &Connection,
    log: &mut LogWriter,
    manifest: &Manifest,
    f: &FileEntry,
    staged: &Staged,
    analysis: Option<Result<Analysis>>,
    removed: &HashSet<String>,
    now: i64,
    without_text: &mut Vec<String>,
) -> Result<FileReply> {
    let hash = staged.hash.as_str();
    if removed.contains(hash) {
        return Ok(FileReply::of(Status::Removed, Some(hash)));
    }
    let interrupted = || FileReply::of(Status::Interrupted, Some(hash));
    let indexed = db::has_blob(tx, hash)?;
    // Analysed before it is published: content that cannot be analysed is
    // not stored, rather than stored unlogged.
    let new = match (indexed, analysis) {
        (true, _) => None,
        (false, Some(Ok(a))) => Some(a),
        // The store had it when it arrived, and has lost it since (removed,
        // and ingested again with `allow_removed`): analysed now.
        (false, None) => match extract::analyze_staged(store, staged.path(), hash) {
            Ok(a) => Some(a),
            Err(_) if !staged.is_present()? => return Ok(interrupted()),
            Err(e) => return Ok(FileReply::failed(Some(hash), &e)),
        },
        // Deleted while it was analysed: that is why it failed.
        (false, Some(Err(_))) if !staged.is_present()? => return Ok(interrupted()),
        (false, Some(Err(e))) => return Ok(FileReply::failed(Some(hash), &e)),
    };
    match store.publish(staged) {
        Ok(Put::New | Put::Existing) => {}
        Err(e) if e.is::<Interrupted>() => return Ok(interrupted()),
        Err(e) => return Ok(FileReply::failed(Some(hash), &e)),
    }
    let raw = source_path(&f.path)?;
    ingest::log_and_index(
        tx,
        log,
        &Ingested {
            device: &manifest.device,
            raw: &raw,
            hash,
            size: staged.size,
            mtime_ns: f.mtime_ns(),
            analysis: new.as_ref(),
            allow_removed: manifest.allow_removed,
            at: now,
        },
    )?;
    if new.as_ref().is_some_and(extract::is_pdf_without_text) {
        without_text.push(hash.to_string());
    }
    Ok(FileReply::of(
        if indexed {
            Status::Known
        } else {
            Status::Stored
        },
        Some(hash),
    ))
}

/// For each file, whether it need not be uploaded: as `castle ingest`
/// skips a file, the same device and path were ingested before with the
/// same size and modification time, and that content is still stored.
/// Paths it would exclude are not: the UI skips them itself, and the
/// server reports them as excluded if sent.
pub fn unchanged(
    store: &Store,
    conn: &Connection,
    device: &str,
    files: &[FileEntry],
) -> Result<Vec<bool>> {
    files
        .iter()
        .map(|f| {
            if excluded(&f.path) {
                return Ok(false);
            }
            let Some(mtime_ns) = f.mtime_ns() else {
                return Ok(false);
            };
            let raw = source_path(&f.path)?;
            Ok(match db::last_ingest(conn, device, &raw)? {
                // At the browser's precision (milliseconds): `castle ingest`
                // may have logged this path with nanoseconds.
                Some((size, Some(m), hash)) => {
                    size == f.size as i64
                        && m.div_euclid(1_000_000).checked_mul(1_000_000) == Some(mtime_ns)
                        && store.has(&hash)
                }
                _ => false,
            })
        })
        .collect()
}

/// Bytes free for the store's files, if the system says.
pub fn free_bytes(root: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(root.as_os_str().as_bytes()).ok()?;
        let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: `path` is a NUL-terminated string and `stat` is written by
        // the call before it is read, which happens only if it succeeded.
        let stat = unsafe {
            if libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) != 0 {
                return None;
            }
            stat.assume_init()
        };
        #[allow(clippy::unnecessary_cast)]
        Some((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
    }
    #[cfg(not(unix))]
    {
        let _ = root;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::tests::{count, setup};
    use crate::log::Record;

    fn upload(manifest: serde_json::Value, files: &[&[u8]]) -> Vec<u8> {
        let mut body = serde_json::to_vec(&manifest).unwrap();
        body.push(b'\n');
        for f in files {
            body.extend_from_slice(f);
        }
        body
    }

    fn file(path: &str, content: &[u8], modified: Option<i64>) -> serde_json::Value {
        serde_json::json!({"path": path, "size": content.len(), "modified": modified})
    }

    fn statuses(r: &Received) -> Vec<Status> {
        r.files.iter().map(|f| f.status).collect()
    }

    #[test]
    fn uploads_are_logged_and_indexed_as_ingest_does() {
        let (_dir, store, _) = setup("web-ingest-basic");
        let body = upload(
            serde_json::json!({
                "device": "phone",
                "files": [
                    file("/Pictures/a.txt", b"alpha", Some(1_700_000_000_123)),
                    file("/Pictures/.DS_Store", b"litter", None),
                    file("/Pictures/again.txt", b"alpha", None),
                ],
            }),
            &[b"alpha", b"litter", b"alpha"],
        );
        let r = receive(store.root(), &mut &body[..]).unwrap();
        assert_eq!(
            statuses(&r),
            [Status::Stored, Status::Excluded, Status::Known]
        );
        let hash = r.files[0].hash.clone().unwrap();
        assert_eq!(std::fs::read(store.blob_path(&hash)).unwrap(), b"alpha");

        let records = crate::log::read_all(&store).unwrap();
        let ingests: Vec<_> = records
            .iter()
            .filter_map(|r| match r {
                Record::Ingest {
                    device,
                    path,
                    mtime,
                    mtime_ns,
                    size,
                    ..
                } => Some((device.as_str(), path.as_str(), *size, *mtime, *mtime_ns)),
                _ => None,
            })
            .collect();
        assert_eq!(
            ingests,
            [
                (
                    "phone",
                    "/Pictures/a.txt",
                    5,
                    Some(1_700_000_000),
                    Some(1_700_000_000_123_000_000)
                ),
                ("phone", "/Pictures/again.txt", 5, None, None),
            ]
        );
        // Nothing is left behind in tmp/.
        assert_eq!(
            std::fs::read_dir(store.root().join("tmp")).unwrap().count(),
            0
        );

        // The index is what reindex makes of it.
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(count(&conn, "SELECT count(*) FROM provenance"), 2);
        drop(conn);
        crate::maintenance::reindex(&store, None).unwrap();
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(count(&conn, "SELECT count(*) FROM provenance"), 2);

        // Asked again, the first is unchanged; the second has no mtime.
        let files: Vec<FileEntry> = vec![
            serde_json::from_value(file("/Pictures/a.txt", b"alpha", Some(1_700_000_000_123)))
                .unwrap(),
            serde_json::from_value(file("/Pictures/a.txt", b"alpha", Some(1_700_000_000_124)))
                .unwrap(),
            serde_json::from_value(file("/Pictures/again.txt", b"alpha", None)).unwrap(),
            serde_json::from_value(file("/x/.DS_Store", b"", None)).unwrap(),
        ];
        assert_eq!(
            unchanged(&store, &conn, "phone", &files).unwrap(),
            [true, false, false, false]
        );
        assert_eq!(
            unchanged(&store, &conn, "laptop", &files[..1]).unwrap(),
            [false]
        );
    }

    #[test]
    fn removed_content_needs_allowing() {
        let (_dir, store, mut conn) = setup("web-ingest-removed");
        let body = |allow: bool| {
            upload(
                serde_json::json!({"device": "web", "allow_removed": allow,
                    "files": [file("/a.txt", b"gone", None)]}),
                &[b"gone"],
            )
        };
        let r = receive(store.root(), &mut &body(false)[..]).unwrap();
        let hash = r.files[0].hash.clone().unwrap();
        crate::maintenance::remove(&store, &mut conn, std::slice::from_ref(&hash), "host", true)
            .unwrap();
        drop(conn);

        let r = receive(store.root(), &mut &body(false)[..]).unwrap();
        assert_eq!(statuses(&r), [Status::Removed]);
        assert!(!store.has(&hash));
        let r = receive(store.root(), &mut &body(true)[..]).unwrap();
        assert_eq!(statuses(&r), [Status::Stored]);
        assert!(store.has(&hash));
    }

    #[test]
    fn a_copy_deleted_before_publishing_is_interrupted() {
        let (_dir, store, _) = setup("web-ingest-interrupted");
        let staged = store.stage(&mut &b"content"[..], 7).unwrap();
        assert!(staged.path().starts_with(store.root().join("tmp")));
        // What `castle ingest` does when it starts.
        store.clean_tmp().unwrap();
        let e = store.publish(&staged).unwrap_err();
        assert!(e.is::<Interrupted>(), "{e:#}");
        assert!(!store.has(&staged.hash));

        // Another file under its name is not taken for it either.
        let staged = store.stage(&mut &b"content"[..], 7).unwrap();
        std::fs::remove_file(staged.path()).unwrap();
        std::fs::write(staged.path(), b"other").unwrap();
        assert!(store.publish(&staged).unwrap_err().is::<Interrupted>());
        let path = staged.path().to_path_buf();
        drop(staged);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"other",
            "not ours to delete"
        );
    }

    /// An upload during which `castle ingest` empties `tmp/`, after `at`
    /// bytes of it have been read.
    struct CleanedMidway<'a> {
        body: &'a [u8],
        read: usize,
        at: usize,
        store: &'a Store,
    }

    impl Read for CleanedMidway<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.read >= self.at && self.at != usize::MAX {
                self.store.clean_tmp().unwrap();
                self.at = usize::MAX;
            }
            let n = buf.len().min(self.body.len()).min(16);
            buf[..n].copy_from_slice(&self.body[..n]);
            self.body = &self.body[n..];
            self.read += n;
            Ok(n)
        }
    }

    #[test]
    fn copies_deleted_while_received_are_interrupted() {
        let (_dir, store, _) = setup("web-ingest-cleaned");
        let content = vec![b'x'; 200];
        let body = upload(
            serde_json::json!({"device": "web", "files": [
                file("/a.txt", &content, None), file("/b.txt", b"second", None)]}),
            &[&content, b"second"],
        );
        let manifest_len = body.iter().position(|&b| b == b'\n').unwrap() + 1;
        // Deleted while the first file streams in: it, not the request,
        // is interrupted; the second, staged after, is stored.
        let r = receive(
            store.root(),
            &mut CleanedMidway {
                body: &body,
                read: 0,
                at: manifest_len + 50,
                store: &store,
            },
        )
        .unwrap();
        assert_eq!(statuses(&r), [Status::Interrupted, Status::Stored]);
        let hash = r.files[0].hash.clone().unwrap();
        assert!(!store.has(&hash));
        assert_eq!(
            std::fs::read_dir(store.root().join("tmp")).unwrap().count(),
            0
        );
    }

    #[test]
    fn a_rebuild_keeps_copies_being_received() {
        let (_dir, store, _) = setup("web-ingest-rebuild");
        let staged = store.stage(&mut &b"content"[..], 7).unwrap();
        crate::maintenance::reindex(&store, None).unwrap();
        assert!(staged.is_present().unwrap());
        assert_eq!(store.publish(&staged).unwrap(), Put::New);
    }

    #[test]
    fn a_long_upload_is_refused() {
        let (_dir, store, _) = setup("web-ingest-long");
        let body = upload(
            serde_json::json!({"device": "web", "files": [file("/a.txt", b"one", None)]}),
            &[b"one", b"more"],
        );
        assert!(matches!(
            receive(store.root(), &mut &body[..]),
            Err(Failure::Bad(_))
        ));
        assert!(crate::log::read_all(&store).unwrap().is_empty());
        assert_eq!(
            std::fs::read_dir(store.root().join("tmp")).unwrap().count(),
            0
        );
    }

    #[test]
    fn device_names_must_make_log_file_names() {
        assert!(check_device(&"x".repeat(80)).is_ok());
        assert!(check_device(&"東".repeat(24)).is_ok());
        assert!(check_device(&"東".repeat(25)).is_err());
        // Punctuation is `%XX` in the file name.
        assert!(check_device(&"!".repeat(73)).is_ok());
        assert!(check_device(&"!".repeat(74)).is_err());
    }

    #[test]
    fn a_short_upload_stores_nothing() {
        let (_dir, store, _) = setup("web-ingest-short");
        let mut body = upload(
            serde_json::json!({"device": "web", "files": [
                file("/a.txt", b"first", None), file("/b.txt", b"second", None)]}),
            &[b"first", b"second"],
        );
        body.truncate(body.len() - 1);
        assert!(matches!(
            receive(store.root(), &mut &body[..]),
            Err(Failure::Store(_))
        ));
        assert_eq!(
            std::fs::read_dir(store.root().join("tmp")).unwrap().count(),
            0
        );
        assert!(crate::log::read_all(&store).unwrap().is_empty());
    }

    #[test]
    fn a_busy_store_is_reported() {
        let (_dir, store, _) = setup("web-ingest-busy");
        let body = upload(
            serde_json::json!({"device": "web", "files": [file("/a.txt", b"x", None)]}),
            &[b"x"],
        );
        let lock = store.lock_exclusive().unwrap();
        assert!(matches!(
            receive(store.root(), &mut &body[..]),
            Err(Failure::Busy)
        ));
        drop(lock);
        assert_eq!(
            std::fs::read_dir(store.root().join("tmp")).unwrap().count(),
            0
        );
    }

    #[test]
    fn manifests_are_checked() {
        let bad = |m: serde_json::Value| {
            let body = upload(m, &[]);
            matches!(read_manifest(&mut &body[..]), Err(Failure::Bad(_)))
        };
        let files = |path: &str| serde_json::json!([{"path": path, "size": 0}]);
        assert!(!bad(
            serde_json::json!({"device": "web", "files": files("/a/b.txt")})
        ));
        for path in ["a.txt", "/a//b", "/a/./b", "/a/../b", "/a/", "/", "/a\0b"] {
            assert!(
                bad(serde_json::json!({"device": "web", "files": files(path)})),
                "{path}"
            );
        }
        for device in ["", " ", " web", "web\n", &"x".repeat(81)] {
            assert!(
                bad(serde_json::json!({"device": device, "files": files("/a")})),
                "{device:?}"
            );
        }
        assert!(bad(serde_json::json!({"device": "web", "files": []})));
        assert!(bad(
            serde_json::json!({"device": "web", "files": files("/a"), "other": 1})
        ));
        assert!(!excluded("/Pictures/a.jpg"));
        assert!(excluded("/Pictures/.stversions/a.jpg"));
        assert!(excluded("/Pictures/.syncthing.a.jpg.tmp"));
    }

    #[test]
    fn free_space_is_known() {
        let (_dir, store, _) = setup("web-ingest-free");
        assert!(free_bytes(store.root()).is_some_and(|b| b > 0));
    }
}
