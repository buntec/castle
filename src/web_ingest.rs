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
//! Tags given in the dialog go to every file the run logs, as `castle ingest
//! --tag` gives them: each upload tags what it stores or finds stored, after
//! logging it, in the same log sync and index transaction. Files the browser
//! does not send, as unchanged (`unchanged`), are tagged by a request of
//! their own (`tag_unchanged`). Both log in the device's log, as `ingest
//! --device` does.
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

use crate::annotate;
use crate::db;
use crate::extract::{self, Analysis};
use crate::ingest::{self, Ingested, Tagged, Tagger};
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
/// Unchanged files' content tagged at once (`tag_unchanged`), as the bulk
/// changes of `castle serve` take.
pub const MAX_TAG: usize = 10_000;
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
    /// Scan uploads must not silently create a new version of an existing path.
    #[serde(default)]
    scan: Option<Scan>,
    /// Ingest content removed from the store before, as `--allow-removed`.
    #[serde(default)]
    pub allow_removed: bool,
    /// Queue OCR of new PDFs without text once they are stored.
    #[serde(default)]
    pub ocr: bool,
    /// Given to the content of every file logged, as `ingest --tag`.
    /// Normalized, each once, once read (`read_manifest`).
    #[serde(default)]
    pub tags: Vec<String>,
    pub files: Vec<FileEntry>,
}

#[derive(Deserialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Scan {
    Pdf,
    PdfWithOriginals,
    Capture,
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

/// What tagging did, as `castle ingest --tag` sums it up.
#[derive(Serialize, Debug, Default, PartialEq, Eq)]
pub struct TagReply {
    /// The tags as written: in the store's spelling if it had the tag.
    pub tags: Vec<String>,
    /// Content that gained at least one of them.
    pub tagged: Vec<String>,
    /// Content that had them all already.
    pub already_tagged: Vec<String>,
}

impl TagReply {
    fn of(tagger: &Tagger) -> TagReply {
        TagReply {
            tags: tagger.spellings(),
            ..TagReply::default()
        }
    }

    fn add(&mut self, hash: &str, tagged: Tagged) {
        match tagged {
            Tagged::Gained => self.tagged.push(hash.to_string()),
            Tagged::Already => self.already_tagged.push(hash.to_string()),
            Tagged::Skipped => {}
        }
    }
}

/// What an upload did.
#[derive(Debug)]
pub struct Received {
    /// For each file of the manifest, in its order.
    pub files: Vec<FileReply>,
    /// What its tags did.
    pub tags: TagReply,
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

/// Normalize the tags given in the UI, as `ingest --tag` does.
pub fn check_tags(tags: &[String]) -> Result<Vec<String>> {
    annotate::normalize_tags(tags).context("tags")
}

/// Check a manifest, and normalize its tags.
fn check_manifest(m: &mut Manifest) -> Result<()> {
    check_device(&m.device)?;
    m.tags = check_tags(&m.tags)?;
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
    let mut manifest: Manifest = serde_json::from_slice(&line)
        .map_err(|e| Failure::Bad(anyhow!("the upload's first line: {e}")))?;
    check_manifest(&mut manifest).map_err(Failure::Bad)?;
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
    let _turn = my_turn();
    let lock = lock_exclusive(&store)?;
    let received = publish(&store, &manifest, pending)?;
    drop(lock);
    Ok(received)
}

/// Uploads received at once publish one after the other (and tag unchanged
/// files): waiting for each other is no reason to give up (`Busy`) and have
/// the browser send their files again. Only other holders of the lock count
/// against `LOCK_PATIENCE`.
fn my_turn() -> std::sync::MutexGuard<'static, ()> {
    PUBLISHING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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
    let mut tagger = Tagger::new(&tx, &manifest.tags, now)?;
    let mut tags = TagReply::of(&tagger);
    let mut files = Vec::with_capacity(pending.len());
    for (f, p) in manifest.files.iter().zip(pending) {
        let reply = match p {
            Pending::Done(reply) => reply,
            Pending::Staged(staged) => {
                let (staged, analysis) = *staged;
                let reply = publish_one(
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
                )?;
                // Tagged after its ingest record, as `castle ingest` does.
                if let (Status::Stored | Status::Known, Some(hash)) = (reply.status, &reply.hash) {
                    tags.add(hash, tagger.tag(&tx, Some(&mut log), hash)?);
                }
                reply
            }
        };
        files.push(reply);
    }
    log.sync()?;
    db::set_applied(&tx, log.last_seq())?;
    tx.commit()?;
    Ok(Received {
        files,
        tags,
        without_text,
        ocr: manifest.ocr,
    })
}

// Check under the publishing lock, using the staged hash. A timestamp and
// size match is not proof of equality for generated files. An exact replay
// after a lost reply needs only the usual idempotent tag handling.
fn scan_path(
    store: &Store,
    tx: &Connection,
    manifest: &Manifest,
    path: &str,
    hash: &str,
) -> Result<Option<FileReply>> {
    let latest = |name: &str| db::last_ingest(tx, &manifest.device, name.as_bytes());
    let has_children = |name: &str| {
        // All raw paths starting with "name/" precede "name0".
        tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM provenance WHERE device=?1 AND raw>=?2 AND raw<?3)",
            (
                &manifest.device,
                format!("{name}/").as_bytes(),
                format!("{name}0").as_bytes(),
            ),
            |row| row.get::<_, bool>(0),
        )
    };
    let collision = || {
        let message = if manifest.scan == Some(Scan::Capture) {
            "Original path already in use. Turn off Keep original captures to finish without the remaining originals."
        } else {
            "Path already in use. Choose another PDF name or folder."
        };
        Some(FileReply::failed(None, &anyhow!(message)))
    };
    if let Some((_, _, previous)) = latest(path)? {
        if previous != hash {
            return Ok(collision());
        }
        // Still publish if the blob itself is missing.
        return Ok(store
            .has(hash)
            .then(|| FileReply::of(Status::Known, Some(hash))));
    }
    if has_children(path)? {
        return Ok(collision());
    }
    for (i, _) in path.match_indices('/').skip(1) {
        if latest(&path[..i])?.is_some() {
            return Ok(collision());
        }
    }
    // An unrelated folder (or captures left after removing just the PDF)
    // must not be merged into a new scan.
    if manifest.scan == Some(Scan::PdfWithOriginals)
        && let Some(folder) = path.strip_suffix(".pdf")
        && (latest(folder)?.is_some() || has_children(folder)?)
    {
        return Ok(collision());
    }
    Ok(None)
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
    if manifest.scan.is_some()
        && let Some(reply) = scan_path(store, tx, manifest, &f.path, hash)?
    {
        return Ok(reply);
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

/// For each file, whether it need not be uploaded, and if so, its content:
/// as `castle ingest` skips a file, the same device and path were ingested
/// before with the same size and modification time, and that content is
/// still stored. Paths it would exclude are not: the UI skips them itself,
/// and the server reports them as excluded if sent.
pub fn unchanged(
    store: &Store,
    conn: &Connection,
    device: &str,
    files: &[FileEntry],
) -> Result<Vec<Option<String>>> {
    files
        .iter()
        .map(|f| {
            if excluded(&f.path) {
                return Ok(None);
            }
            let Some(mtime_ns) = f.mtime_ns() else {
                return Ok(None);
            };
            let raw = source_path(&f.path)?;
            Ok(match db::last_ingest(conn, device, &raw)? {
                // At the browser's precision (milliseconds): `castle ingest`
                // may have logged this path with nanoseconds.
                Some((size, Some(m), hash))
                    if size == f.size as i64
                        && m.div_euclid(1_000_000).checked_mul(1_000_000) == Some(mtime_ns)
                        && store.has(&hash) =>
                {
                    Some(hash)
                }
                _ => None,
            })
        })
        .collect()
}

/// Tag the content of files the UI did not send, as unchanged (`unchanged`
/// gave their hashes), as `castle ingest --tag` tags files it skips: logged
/// in `device`'s log. Content removed (or no longer stored) since is not
/// tagged. `tags` as given; at most `MAX_TAG` hashes.
pub fn tag_unchanged(
    root: &Path,
    device: &str,
    tags: &[String],
    hashes: &[String],
) -> Result<TagReply, Failure> {
    check_device(device).map_err(Failure::Bad)?;
    let tags = check_tags(tags).map_err(Failure::Bad)?;
    if tags.is_empty() {
        return Err(Failure::Bad(anyhow!("no tags given")));
    }
    if hashes.len() > MAX_TAG {
        return Err(Failure::Bad(anyhow!(
            "at most {MAX_TAG} files can be tagged at once"
        )));
    }
    if let Some(h) = hashes.iter().find(|h| !crate::store::is_hash(h)) {
        return Err(Failure::Bad(anyhow!("{h:?} is not a content hash")));
    }
    let store = Store::open_writable(root)?;
    let _turn = my_turn();
    let lock = lock_exclusive(&store)?;
    crate::rebuild_if_needed(&store)?;
    let mut conn = db::open(&store.index_path())?;
    let removed = db::removed_set(&conn)?;
    let now = ingest::unix_secs(SystemTime::now()).unwrap_or(0);
    let tx = conn.transaction().map_err(anyhow::Error::from)?;
    let mut tagger = Tagger::new(&tx, &tags, now)?;
    let mut reply = TagReply::of(&tagger);
    // Opened only once a record is to be written: content that has the
    // tags already makes no log for the device, nor syncs one.
    let mut log: Option<LogWriter> = None;
    for hash in hashes {
        if removed.contains(hash) || !db::has_blob(&tx, hash)? || !store.has(hash) {
            continue;
        }
        if log.is_none() && tagger.would_log(&tx, hash)? {
            log = Some(LogWriter::open(&store, device)?);
        }
        // Without a log, it has every tag: nothing is written.
        reply.add(hash, tagger.tag(&tx, log.as_mut(), hash)?);
    }
    if let Some(log) = &mut log {
        log.sync()?;
        db::set_applied(&tx, log.last_seq())?;
    }
    tx.commit().map_err(anyhow::Error::from)?;
    drop(lock);
    Ok(reply)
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
    use crate::ingest::tests::{count, indexed_tags, logged_tags, pairs, setup, sorted};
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
            [Some(hash.clone()), None, None, None]
        );
        assert_eq!(
            unchanged(&store, &conn, "laptop", &files[..1]).unwrap(),
            [None]
        );
    }

    /// The ops of a device's log, in order, with the hash of each.
    fn device_log(store: &Store, device: &str) -> Vec<(String, String)> {
        let text = std::fs::read_to_string(store.log_dir().join(format!("{device}.jsonl")))
            .unwrap_or_default();
        text.lines()
            .map(|l| {
                let v: serde_json::Value = serde_json::from_str(l).unwrap();
                (
                    v["op"].as_str().unwrap().to_string(),
                    v["hash"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn uploads_with_tags_tag_what_they_log_once() {
        let (_dir, store, mut conn) = setup("web-ingest-tags");
        let tagged_upload = |tags: &[&str], files: &[(&str, &[u8])]| {
            let manifest = serde_json::json!({
                "device": "phone",
                "tags": tags,
                "files": files.iter().map(|(p, c)| file(p, c, Some(1_700_000_000_000)))
                    .collect::<Vec<_>>(),
            });
            let contents: Vec<&[u8]> = files.iter().map(|(_, c)| *c).collect();
            let body = upload(manifest, &contents);
            receive(store.root(), &mut &body[..]).unwrap()
        };
        let set = |v: &[&String]| v.iter().map(|h| h.to_string()).collect::<Vec<_>>();

        // Already in the store before: from another device, without tags.
        let r = tagged_upload(&[], &[("/Old/known.txt", b"known")]);
        let known = r.files[0].hash.clone().unwrap();
        assert_eq!(r.tags, TagReply::default());
        // Removed before.
        let r = tagged_upload(&[], &[("/Old/gone.txt", b"gone")]);
        let gone = r.files[0].hash.clone().unwrap();
        crate::maintenance::remove(&store, &mut conn, std::slice::from_ref(&gone), "host", true)
            .unwrap();

        let before = device_log(&store, "phone").len();
        let r = tagged_upload(
            &["  Lisbon   trip ", "LISBON TRIP", "family"],
            &[
                ("/Trip/a.txt", b"alpha"),
                ("/Trip/copy-of-a.txt", b"alpha"),
                ("/Trip/known.txt", b"known"),
                ("/Trip/.DS_Store", b"litter"),
                ("/Trip/gone.txt", b"gone"),
            ],
        );
        assert_eq!(
            statuses(&r),
            [
                Status::Stored,
                Status::Known,
                Status::Known,
                Status::Excluded,
                Status::Removed
            ]
        );
        let alpha = r.files[0].hash.clone().unwrap();
        // Normalized, each once; each blob tagged once.
        assert_eq!(r.tags.tags, ["Lisbon trip", "family"]);
        assert_eq!(r.tags.tagged, set(&[&alpha, &known]));
        assert!(r.tags.already_tagged.is_empty());
        let want = pairs(&[&alpha, &known], &["Lisbon trip", "family"]);
        assert_eq!(sorted(logged_tags(&store)), want);
        assert_eq!(indexed_tags(&conn), want);

        // In the device's log, each blob's tags right after its first
        // ingest of the upload.
        let ops = device_log(&store, "phone").split_off(before);
        let ingest_at = |h: &str| ops.iter().position(|o| o.0 == "ingest" && o.1 == h);
        for h in [&alpha, &known] {
            let i = ingest_at(h).unwrap();
            assert_eq!(ops[i + 1], ("tag".to_string(), h.to_string()));
            assert_eq!(ops[i + 2], ("tag".to_string(), h.to_string()));
        }
        assert!(!ops.iter().any(|o| o.0 == "tag" && o.1 == gone));

        // Sent again, unchanged: the UI asks, and tags their content alone.
        // known.txt has changed since.
        let files: Vec<FileEntry> = [
            ("/Trip/a.txt", &b"alpha"[..]),
            ("/Trip/copy-of-a.txt", b"alpha"),
            ("/Trip/known.txt", b"known, edited"),
        ]
        .iter()
        .map(|(p, c)| serde_json::from_value(file(p, c, Some(1_700_000_000_000))).unwrap())
        .collect();
        let hashes = unchanged(&store, &conn, "phone", &files).unwrap();
        assert_eq!(hashes, [Some(alpha.clone()), Some(alpha.clone()), None]);
        let hashes: Vec<String> = hashes.into_iter().flatten().collect();
        drop(conn);
        let r = tag_unchanged(store.root(), "phone", &["beach".into()], &hashes).unwrap();
        assert_eq!(r.tags, ["beach"]);
        assert_eq!(r.tagged, set(&[&alpha]));
        assert!(r.already_tagged.is_empty());
        // The store's spelling of a tag it has.
        let r = tag_unchanged(
            store.root(),
            "phone",
            &["FAMILY".into(), "Beach".into()],
            &[alpha.clone(), gone.clone()],
        )
        .unwrap();
        assert_eq!(r.tags, ["family", "beach"]);
        assert!(r.tagged.is_empty());
        assert_eq!(r.already_tagged, set(&[&alpha]));
        // Content that has the tags already: no log for another device.
        let r = tag_unchanged(
            store.root(),
            "tablet",
            &["beach".into()],
            std::slice::from_ref(&alpha),
        )
        .unwrap();
        assert_eq!(r.already_tagged, set(&[&alpha]));
        assert!(!store.log_dir().join("tablet.jsonl").exists());
        assert_eq!(
            device_log(&store, "phone").last().unwrap(),
            &("tag".to_string(), alpha.clone())
        );

        let mut want = want;
        want.push((alpha.clone(), "beach".into()));
        let want = sorted(want);
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(indexed_tags(&conn), want);
        drop(conn);
        crate::maintenance::reindex(&store, None).unwrap();
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(indexed_tags(&conn), want, "reindex reproduces the tags");
    }

    #[test]
    fn bad_tags_are_refused_before_anything_is_stored() {
        let (_dir, store, _) = setup("web-ingest-bad-tags");
        for bad in ["a,b", " ", &"x".repeat(101)] {
            let body = upload(
                serde_json::json!({"device": "web", "tags": ["fine", bad],
                    "files": [file("/a.txt", b"one", None)]}),
                &[b"one"],
            );
            assert!(
                matches!(receive(store.root(), &mut &body[..]), Err(Failure::Bad(_))),
                "{bad:?}"
            );
            assert!(matches!(
                tag_unchanged(store.root(), "web", &[bad.into()], &[]),
                Err(Failure::Bad(_))
            ));
        }
        assert!(!store.has(&blake3::hash(b"one").to_hex()));
        assert!(crate::log::read_all(&store).unwrap().is_empty());
        assert_eq!(
            std::fs::read_dir(store.root().join("tmp")).unwrap().count(),
            0
        );
        // Nothing to tag with, or not content hashes.
        assert!(matches!(
            tag_unchanged(store.root(), "web", &[], &[]),
            Err(Failure::Bad(_))
        ));
        assert!(matches!(
            tag_unchanged(store.root(), "web", &["a".into()], &["../x".into()]),
            Err(Failure::Bad(_))
        ));
        // Nothing stored to tag: no log for the device.
        let r = tag_unchanged(store.root(), "web", &["a".into()], &["0".repeat(64)]).unwrap();
        assert_eq!((r.tagged.len(), r.already_tagged.len()), (0, 0));
        assert!(!store.log_dir().join("web.jsonl").exists());
    }

    #[test]
    fn scans_protect_paths_and_allow_exact_retries() {
        let (_dir, store, _) = setup("scan-paths");
        let send = |path: &str, data: &[u8], scan: Option<&str>| {
            let body = upload(
                serde_json::json!({"device": "web", "scan": scan,
                    "files": [file(path, data, Some(123))]}),
                &[data],
            );
            receive(store.root(), &mut &body[..]).unwrap().files[0].status
        };
        let pdf = Some("pdf_with_originals");
        assert_eq!(send("/a.pdf", b"one", pdf), Status::Stored);
        assert_eq!(send("/a.pdf", b"two", pdf), Status::Failed);
        assert_eq!(send("/a/001.jpg", b"img", Some("capture")), Status::Stored);
        assert_eq!(send("/a/001.jpg", b"new", Some("capture")), Status::Failed);
        assert_eq!(send("/a.pdf", b"one", pdf), Status::Known);
        assert_eq!(send("/a.pdf/b.pdf", b"two", pdf), Status::Failed);
        assert_eq!(send("/a", b"two", Some("capture")), Status::Failed);
        assert_eq!(send("/b/old", b"old", None), Status::Stored);
        assert_eq!(send("/b.pdf", b"two", pdf), Status::Failed);
        assert_eq!(send("/b.pdf", b"two", Some("pdf")), Status::Stored);
        assert_eq!(send("/a.pdf", b"two", None), Status::Known);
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
