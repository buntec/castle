//! On-disk layout of a castle store:
//!
//! ```text
//! <store>/castle-store.json      marker with the format version; castle refuses other directories
//! <store>/lock                   advisory lock: exclusive for changes, shared for reads
//! <store>/blobs/ab/cd/<blake3>   immutable, read-only files named by their content hash
//! <store>/log/<device>.jsonl     append-only records (see `log`)
//! <store>/ocr/ab/cd/<blake3>     text recognised in a scan or photo (OCR); kept
//!                                because it is slow to redo; empty if none was found
//! <store>/tmp/                   copies in progress
//! <store>/index.sqlite           derived from blobs + log; `castle reindex` rebuilds it
//! ```
//!
//! `not_backed_up` lists what of this a backup leaves out.
//!
//! Everything under the store is private to its owner (directories 0700, files
//! 0600, blobs 0400): the index and log hold file names and text of private files.
//! Store files are created with these modes. The one exception is a copy in
//! progress: `fs::copy` (which can clone instead of copying) gives it the
//! source's mode until it is made read-only, but it sits in `tmp/`, which only
//! the owner can enter.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};

const MARKER: &str = "castle-store.json";
const LOCK: &str = "lock";
const BLOBS: &str = "blobs";
const TMP: &str = "tmp";
/// The index; SQLite keeps working files next to it (`-wal`, `-journal`, ...).
const INDEX: &str = "index.sqlite";
/// Present while an index is being swapped in; an index next to it is not trusted.
pub const INDEX_REBUILDING: &str = "index.rebuilding";
/// Files `Store::can_write` creates and removes again at once.
const WRITE_PROBE: &str = ".castle-write-test-";

/// What a backup of the store leaves out, as glob patterns relative to the
/// store (restic's `--exclude` syntax): the index and its working files,
/// which are derived (`reindex` rebuilds them), and what is transient: copies
/// in progress in `tmp/` and write probes. `ocr/` is kept, because OCR is slow
/// to redo; the lock file is kept, so a restored store has one.
pub fn not_backed_up() -> Vec<String> {
    vec![
        TMP.to_string(),
        format!("{INDEX}*"),
        INDEX_REBUILDING.to_string(),
        format!("{WRITE_PROBE}*"),
    ]
}
/// The store format this castle reads and writes, specified in
/// `docs/store-format.md`. A store of a newer format is refused, not misread.
pub const FORMAT: u64 = 1;
/// What `format` says for a store from before format 1, whose marker is
/// `{"castle_store": 1}` or `{"castle_store": 2}`: its blobs and log are
/// format 1 already, so it is read as it is, and its marker is replaced by a
/// format 1 marker before castle first appends to its log (`upgrade_format`).
pub const PROTOTYPE: u64 = 0;
/// The key of the marker's one field.
const MARKER_KEY: &str = "castle_store_format";

/// The marker of a store of the current format, byte for byte.
pub fn marker_text() -> String {
    format!("{{\"{MARKER_KEY}\": {FORMAT}}}\n")
}

pub struct Store {
    root: PathBuf,
}

#[derive(Debug, PartialEq)]
pub enum Put {
    /// The blob was copied into the store.
    New,
    /// The store already had this content.
    Existing,
}

/// Blobs found on disk.
#[derive(Debug, Default)]
pub struct Listing {
    /// Hashes of files at their canonical path `blobs/ab/cd/<hash>`.
    pub blobs: Vec<String>,
    /// Anything else under `blobs/`: misnamed or moved files.
    pub misplaced: Vec<PathBuf>,
}

/// Held for the duration of a command; released on drop.
pub struct StoreLock {
    _file: File,
}

impl Store {
    /// A store that may not exist yet. Only `exists`, `has` and `root` are meaningful
    /// until it is created.
    pub fn at(root: &Path) -> Store {
        Store {
            root: root.canonicalize().unwrap_or_else(|_| root.to_path_buf()),
        }
    }

    /// True if `root` has a marker file, valid or not; see `open` for validation.
    pub fn exists(&self) -> bool {
        self.root.join(MARKER).is_file()
    }

    /// Open an existing store for reading. Changes nothing on disk.
    pub fn open(root: &Path) -> Result<Store> {
        let store = Store::at(root);
        if !store.exists() {
            bail!(
                "no castle store at {} (`castle ingest` creates one)",
                root.display()
            );
        }
        store.check_marker()?;
        Ok(store)
    }

    /// Open an existing store for changes: also makes sure it is private and
    /// has its lock file.
    pub fn open_writable(root: &Path) -> Result<Store> {
        let store = Store::open(root)?;
        make_private(&store.root, 0o700)?;
        store.ensure_lock_file()?;
        Ok(store)
    }

    /// Whether this process can create files in the store's directory, as a
    /// rebuild of the index must; not on a read-only copy or mount, or in
    /// another user's store. Tested with a file that is removed again at once,
    /// named uniquely so that threads testing at once do not collide.
    pub fn can_write(&self) -> bool {
        static PROBES: AtomicU64 = AtomicU64::new(0);
        let probe = self.root.join(format!(
            "{WRITE_PROBE}{}-{}",
            std::process::id(),
            PROBES.fetch_add(1, Ordering::Relaxed)
        ));
        match private_options().write(true).create_new(true).open(&probe) {
            Ok(_) => {
                let _ = fs::remove_file(&probe);
                true
            }
            Err(_) => false,
        }
    }

    /// Open a store for changes, creating it if `root` is missing or an empty
    /// directory.
    pub fn open_or_create(root: &Path) -> Result<Store> {
        if Store::at(root).exists() {
            return Store::open_writable(root);
        }
        check_creatable(root)?;
        create_dirs_synced(root)?;
        make_private(root, 0o700)?;
        for dir in [BLOBS, "log", TMP] {
            create_dirs_synced(&root.join(dir))?;
        }
        write_private(&root.join(MARKER), marker_text().as_bytes())?;
        sync_dir(root)?;
        say!("created store at {}", root.display());
        Store::open_writable(root)
    }

    fn check_marker(&self) -> Result<()> {
        self.format().map(|_| ())
    }

    /// The store's format, from its marker: `FORMAT`, or `PROTOTYPE` for a
    /// store from before format 1. A newer format, or anything else, is an
    /// error, so that a store this castle does not understand is never used.
    pub fn format(&self) -> Result<u64> {
        let path = self.root.join(MARKER);
        let text =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        match parse_marker(&text) {
            Some(v @ (PROTOTYPE | FORMAT)) => Ok(v),
            Some(v) => bail!(
                "{} uses store format {v}; this castle ({}) reads only format {FORMAT}. \
                 Upgrade castle.",
                self.root.display(),
                env!("CARGO_PKG_VERSION"),
            ),
            None => bail!(
                "{} is not a valid castle store marker; refusing to use {}",
                path.display(),
                self.root.display()
            ),
        }
    }

    fn ensure_lock_file(&self) -> Result<()> {
        let path = self.root.join(LOCK);
        match private_options().write(true).create_new(true).open(&path) {
            Ok(_) => sync_dir(&self.root),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => make_private(&path, 0o600),
            Err(e) => Err(e).with_context(|| format!("creating {}", path.display())),
        }
    }

    /// Take the exclusive lock, for anything that changes the store. Waits (with
    /// a message) while another castle process holds the lock.
    pub fn lock_exclusive(&self) -> Result<StoreLock> {
        self.ensure_lock_file()?;
        let file = OpenOptions::new().write(true).open(self.root.join(LOCK))?;
        acquire(file, true)
    }

    /// Take the shared lock, for reading. Opens the lock file read-only and never
    /// creates it, so reading changes nothing on disk. A store that has never
    /// been changed by this version of castle has no lock file; then there is
    /// nothing to wait for and this returns None.
    pub fn lock_shared(&self) -> Result<Option<StoreLock>> {
        match File::open(self.root.join(LOCK)) {
            Ok(file) => acquire(file, false).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).context("opening the store lock"),
        }
    }

    /// Like `lock_shared`, but fails with `Busy` instead of waiting while
    /// another castle process changes the store.
    pub fn try_lock_shared(&self) -> Result<Option<StoreLock>> {
        match File::open(self.root.join(LOCK)) {
            Ok(file) => try_acquire(file, false).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).context("opening the store lock"),
        }
    }

    /// Like `lock_exclusive`, but fails with `Busy` instead of waiting.
    pub fn try_lock_exclusive(&self) -> Result<StoreLock> {
        self.ensure_lock_file()?;
        let file = OpenOptions::new().write(true).open(self.root.join(LOCK))?;
        try_acquire(file, true)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn index_path(&self) -> PathBuf {
        self.root.join(INDEX)
    }

    pub fn log_dir(&self) -> PathBuf {
        self.root.join("log")
    }

    pub fn blob_path(&self, hash: &str) -> PathBuf {
        assert!(is_hash(hash), "not a blob hash: {hash:?}");
        self.root
            .join(BLOBS)
            .join(&hash[0..2])
            .join(&hash[2..4])
            .join(hash)
    }

    pub fn has(&self, hash: &str) -> bool {
        self.blob_path(hash).is_file()
    }

    /// Where OCR text of a blob is kept.
    pub fn ocr_path(&self, hash: &str) -> PathBuf {
        assert!(is_hash(hash), "not a blob hash: {hash:?}");
        self.root
            .join("ocr")
            .join(&hash[0..2])
            .join(&hash[2..4])
            .join(hash)
    }

    /// OCR text kept for a blob; Some("") if OCR found none, None if it never
    /// ran (or the file cannot be read, which is reported).
    pub fn read_ocr(&self, hash: &str) -> Option<String> {
        let path = self.ocr_path(hash);
        match fs::read(&path) {
            Ok(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => {
                say!("warn: {}: {e}; ignoring it", path.display());
                None
            }
        }
    }

    /// Keep OCR text for a blob: written to `tmp/`, synced, then renamed into
    /// place, so a reader never sees a partial file. Call only under the
    /// exclusive lock.
    pub fn write_ocr(&self, hash: &str, text: &str) -> Result<()> {
        let dest = self.ocr_path(hash);
        let tmp = self.tmp_path();
        let result = (|| -> Result<()> {
            // A store restored from a backup may lack tmp/.
            create_dirs_synced(tmp.parent().expect("tmp/ path has a parent"))?;
            write_private(&tmp, text.as_bytes())?;
            let dir = dest.parent().expect("OCR path has a parent");
            create_dirs_synced(dir)?;
            fs::rename(&tmp, &dest)?;
            sync_dir(dir)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result.with_context(|| format!("writing {}", dest.display()))
    }

    /// A new, unused path in `tmp/`, which only the owner can enter. Files
    /// left there by a crash are deleted by the next ingest.
    pub fn tmp_path(&self) -> PathBuf {
        self.root.join(TMP).join(tmp_name())
    }

    /// Make sure `tmp/` exists (a store restored from a backup may lack it),
    /// keeping what is in it.
    pub fn ensure_tmp(&self) -> Result<()> {
        create_dirs_synced(&self.root.join(TMP))
    }

    /// Delete leftovers of interrupted copies. Call only under the exclusive
    /// lock. Deletes uploads `castle serve` is staging too (see `stage`).
    pub fn clean_tmp(&self) -> Result<()> {
        let tmp = self.root.join(TMP);
        create_dirs_synced(&tmp)?;
        for entry in fs::read_dir(&tmp)? {
            let path = entry?.path();
            let _ = fs::remove_file(&path);
        }
        Ok(())
    }

    /// Copy `src`, whose content hashes to `hash`, into the store. Call only
    /// under the exclusive lock.
    ///
    /// The copy is written to `tmp/`, synced, hashed again (so the stored bytes are
    /// exactly what `hash` names, even if `src` changed meanwhile), made read-only
    /// and published with a hard link, which fails if another worker published the
    /// same content first; every new directory entry on the way is synced before
    /// this returns. On APFS, Btrfs and XFS the copy is a copy-on-write clone when
    /// source and store are on the same volume.
    pub fn put(&self, src: &Path, hash: &str) -> Result<Put> {
        self.put_with(
            hash,
            |tmp| {
                // tmp/ is 0700, so the source's mode on the copy exposes
                // nothing before it is tightened.
                fs::copy(src, tmp).with_context(|| format!("copying {}", src.display()))?;
                Ok(())
            },
            || format!("{} changed while being ingested", src.display()),
        )
    }

    /// Like `put`, with the content read from `src` (another store's blob
    /// received over SSH). Reads nothing if the store has the blob already.
    pub fn put_from(&self, src: &mut dyn io::Read, hash: &str) -> Result<Put> {
        self.put_with(
            hash,
            |tmp| {
                let mut file = private_options()
                    .write(true)
                    .create_new(true)
                    .open(tmp)
                    .with_context(|| format!("creating {}", tmp.display()))?;
                io::copy(src, &mut file)?;
                Ok(())
            },
            || format!("blob {} arrived incomplete or corrupted", &hash[..12]),
        )
    }

    /// `put`, with the copy in `tmp/` made by `copy`; `changed` describes a
    /// copy that does not hash to `hash`.
    fn put_with(
        &self,
        hash: &str,
        copy: impl FnOnce(&Path) -> Result<()>,
        changed: impl FnOnce() -> String,
    ) -> Result<Put> {
        if self.blob_path(hash).is_file() {
            return Ok(Put::Existing);
        }
        let tmp = self.tmp_path();
        let result = (|| -> Result<Put> {
            copy(&tmp)?;
            make_private(&tmp, 0o400)?;
            crate::fsync::sync(&File::open(&tmp)?)?;
            let copied = hash_file(&tmp)?;
            if copied != hash {
                bail!("{}", changed());
            }
            self.link(&tmp, hash)
        })();
        let _ = fs::remove_file(&tmp);
        result
    }

    /// Publish `tmp`, a read-only, synced copy that hashes to `hash`, as
    /// that blob, and sync the new directory entries.
    fn link(&self, tmp: &Path, hash: &str) -> Result<Put> {
        let dest = self.blob_path(hash);
        let dir = dest.parent().expect("blob path has a parent");
        create_dirs_synced(dir)?;
        let put = match fs::hard_link(tmp, &dest) {
            Ok(()) => Put::New,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Put::Existing,
            // Filesystems without hard links: a rename, checked first.
            Err(_) if !dest.exists() => {
                fs::rename(tmp, &dest)?;
                Put::New
            }
            Err(_) => Put::Existing,
        };
        sync_dir(dir)?;
        Ok(put)
    }

    /// Copy exactly `size` bytes of `src` (a file uploaded to `castle serve`)
    /// into `tmp/`, make the copy read-only, sync and hash it: everything
    /// `put` does but publishing it, which `publish` does. Needs no lock, so
    /// an upload keeps nothing else waiting. In return, the copy can be
    /// deleted meanwhile by a command emptying `tmp/` (`clean_tmp`, under the
    /// exclusive lock), which `publish` finds out.
    ///
    /// Fails if `src` ends early; reads no more than `size` bytes of it.
    /// Once the copy is created, works on it through its open file, never
    /// its path: deleted meanwhile, it is still written, synced and hashed,
    /// and `publish` finds out.
    pub fn stage(&self, src: &mut dyn io::Read, size: u64) -> Result<Staged> {
        create_dirs_synced(&self.root.join(TMP))?;
        // A name left by a crashed process that had this pid is taken: try
        // the next.
        let mut tries = 0;
        let (path, mut file) = loop {
            let path = self.tmp_path();
            match private_options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => break (path, file),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && tries < 100 => tries += 1,
                Err(e) => return Err(e).with_context(|| format!("creating {}", path.display())),
            }
        };
        let identity = match file.metadata() {
            Ok(md) => file_identity(&md),
            Err(e) => {
                let _ = fs::remove_file(&path);
                return Err(e).with_context(|| format!("reading {}", path.display()));
            }
        };
        // From here on, dropped on failure, the copy is deleted.
        let copied = io::copy(&mut io::Read::take(src, size), &mut file);
        let mut staged = Staged {
            identity,
            file,
            path,
            hash: String::new(),
            size,
        };
        let copied = copied?;
        if copied != size {
            bail!("the file ended after {copied} of {size} bytes");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            staged
                .file
                .set_permissions(fs::Permissions::from_mode(0o400))?;
        }
        crate::fsync::sync(&staged.file)?;
        io::Seek::rewind(&mut staged.file)?;
        let mut hasher = blake3::Hasher::new();
        hasher.update_reader(BufReader::with_capacity(1 << 20, &staged.file))?;
        staged.hash = hasher.finalize().to_hex().to_string();
        Ok(staged)
    }

    /// Publish a copy made by `stage` as its blob. Call only under the
    /// exclusive lock. Fails with `Interrupted` if the copy is no longer in
    /// `tmp/`.
    pub fn publish(&self, staged: &Staged) -> Result<Put> {
        // Not ours if another file took its name (`tmp_name` is unique to
        // this process, but a process with this pid may have run before).
        if !staged.is_present()? {
            return Err(Interrupted.into());
        }
        self.link(&staged.path, &staged.hash)
    }

    /// Delete a blob and its OCR text. Returns false if the blob was not there.
    pub fn delete(&self, hash: &str) -> Result<bool> {
        // First, so that an interruption leaves the blob, which `remove`
        // cleans up, rather than OCR text of content that is gone.
        let ocr = self.ocr_path(hash);
        match fs::remove_file(&ocr) {
            Ok(()) => sync_dir(ocr.parent().expect("OCR path has a parent"))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("deleting {}", ocr.display())),
        }
        let path = self.blob_path(hash);
        match fs::remove_file(&path) {
            Ok(()) => {
                sync_dir(path.parent().expect("blob path has a parent"))?;
                Ok(true)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e).with_context(|| format!("deleting {}", path.display())),
        }
    }

    /// Every file under `blobs/`, split into canonical blobs and misplaced files.
    pub fn list_blobs(&self) -> Result<Listing> {
        let mut listing = Listing::default();
        let blobs = self.root.join(BLOBS);
        for entry in walkdir::WalkDir::new(&blobs) {
            let entry = entry?;
            if entry.file_type().is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy();
            if is_hash(&name) && entry.path() == self.blob_path(&name) {
                listing.blobs.push(name.into_owned());
            } else {
                listing.misplaced.push(entry.into_path());
            }
        }
        listing.blobs.sort();
        listing.misplaced.sort();
        Ok(listing)
    }

    /// Blobs on disk whose hash starts with `prefix` (at least 4 hex characters):
    /// all of them live in one shard directory, so only that one is read.
    pub fn blobs_with_prefix(&self, prefix: &str) -> Result<Vec<String>> {
        let prefix = prefix.to_ascii_lowercase();
        if prefix.len() < 4 || !prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("{prefix}: give at least 4 hex characters of a hash");
        }
        let shard = self
            .root
            .join(BLOBS)
            .join(&prefix[0..2])
            .join(&prefix[2..4]);
        let entries = match fs::read_dir(&shard) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", shard.display())),
        };
        let mut found = Vec::new();
        for entry in entries {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if is_hash(&name) && name.starts_with(&prefix) {
                found.push(name);
            }
        }
        found.sort();
        Ok(found)
    }
}

/// The format a marker names: its `castle_store_format`, or `PROTOTYPE` for
/// the marker of a store from before format 1. None if it is not a marker:
/// not a JSON object with exactly one of these keys, as a positive integer.
fn parse_marker(text: &str) -> Option<u64> {
    let OneMember(key, value) = serde_json::from_str(text).ok()?;
    match key.as_str() {
        MARKER_KEY => value.as_u64().filter(|v| *v >= 1),
        // Prototype formats: 1 without tags and corrections, 2 with them.
        "castle_store" => value
            .as_u64()
            .filter(|v| matches!(v, 1 | 2))
            .map(|_| PROTOTYPE),
        _ => None,
    }
}

/// A JSON object with exactly one member. Read entry by entry rather than
/// as a map, which would keep only the last of repeated keys.
struct OneMember(String, serde_json::Value);

impl<'de> serde::Deserialize<'de> for OneMember {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = OneMember;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object with exactly one member")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<OneMember, A::Error> {
                use serde::de::Error;
                let Some((k, v)) = map.next_entry::<String, serde_json::Value>()? else {
                    return Err(A::Error::custom("no member"));
                };
                if map.next_entry::<String, serde_json::Value>()?.is_some() {
                    return Err(A::Error::custom("more than one member"));
                }
                Ok(OneMember(k, v))
            }
        }
        d.deserialize_map(Visitor)
    }
}

/// Give a store from before format 1 a format 1 marker: replaces the marker
/// atomically and durably, so that castles from before format 1 refuse the
/// store from then on. Call under the exclusive lock, before appending to the
/// log.
pub fn upgrade_format(root: &Path) -> Result<()> {
    let store = Store::at(root);
    if store.format()? >= FORMAT {
        return Ok(());
    }
    let tmp = root.join(format!("{MARKER}.new"));
    let _ = fs::remove_file(&tmp);
    write_private(&tmp, marker_text().as_bytes())?;
    fs::rename(&tmp, root.join(MARKER))
        .with_context(|| format!("upgrading the store format of {}", root.display()))?;
    sync_dir(root)?;
    say!(
        "note: upgraded the store to format {FORMAT}; castle versions from before \
         format {FORMAT} can no longer open it"
    );
    Ok(())
}

/// Fails unless a new store may be created at `root`: it must be missing or an
/// empty directory. Changes nothing.
pub fn check_creatable(root: &Path) -> Result<()> {
    if root.exists() && fs::read_dir(root)?.next().is_some() {
        bail!(
            "{} is not empty and not a castle store; refusing to write into it",
            root.display()
        );
    }
    Ok(())
}

fn acquire(file: File, exclusive: bool) -> Result<StoreLock> {
    let attempt = if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    };
    match attempt {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            say!("waiting for another castle process using this store to finish...");
            if exclusive {
                file.lock()?
            } else {
                file.lock_shared()?
            }
        }
        Err(TryLockError::Error(e)) => return Err(e).context("locking the store"),
    }
    Ok(StoreLock { _file: file })
}

/// A file staged in `tmp/` by `Store::stage`, read-only and synced. Dropped,
/// it is deleted (if it is still there: a blob links to it, not the reverse).
#[derive(Debug)]
pub struct Staged {
    path: PathBuf,
    /// Held open: while it is, no other file gets its inode number, which
    /// `identity` is.
    file: File,
    identity: (u64, u64),
    /// Its content hash.
    pub hash: String,
    pub size: u64,
}

impl Staged {
    /// Where the copy is, to analyse it before it is published.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the copy is still in `tmp/` under its name. (Held open, it
    /// keeps its inode number, which no other file can take meanwhile.)
    pub fn is_present(&self) -> Result<bool> {
        match fs::symlink_metadata(&self.path) {
            Ok(md) => Ok(file_identity(&md) == self.identity),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e).with_context(|| format!("reading {}", self.path.display())),
        }
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if self.is_present().unwrap_or(false) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Device and inode: which file a path names.
fn file_identity(md: &fs::Metadata) -> (u64, u64) {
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

/// A staged copy was deleted before it could be published: a command
/// emptied `tmp/` meanwhile. Staging it again succeeds.
#[derive(Debug)]
pub struct Interrupted;

impl std::fmt::Display for Interrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("interrupted by another castle command; send it again")
    }
}

impl std::error::Error for Interrupted {}

/// Another castle process holds the store lock.
#[derive(Debug)]
pub struct Busy;

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("another castle process is changing the store")
    }
}

impl std::error::Error for Busy {}

fn try_acquire(file: File, exclusive: bool) -> Result<StoreLock> {
    let attempt = if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    };
    match attempt {
        Ok(()) => Ok(StoreLock { _file: file }),
        Err(TryLockError::WouldBlock) => Err(Busy.into()),
        Err(TryLockError::Error(e)) => Err(e).context("locking the store"),
    }
}

/// BLAKE3 of a file's content, as lowercase hex. Reads the file in a stream
/// rather than memory-mapping it: a file truncated by another program while it
/// is being hashed, or a read error from a failing disk, then is an ordinary
/// error instead of a crash (SIGBUS).
pub fn hash_file(path: &Path) -> Result<String> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = blake3::Hasher::new();
    hasher
        .update_reader(BufReader::with_capacity(1 << 20, file))
        .with_context(|| format!("reading {}", path.display()))?;
    Ok(hasher.finalize().to_hex().to_string())
}

pub fn is_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn tmp_name() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// Create `dir` and any missing parents (mode 0700), syncing each parent after
/// adding an entry to it, so the new path survives a power loss.
pub fn create_dirs_synced(dir: &Path) -> Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        create_dirs_synced(parent)?;
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    match builder.create(dir) {
        Ok(()) => {}
        // Created concurrently (by another worker); its parent sync is theirs.
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && dir.is_dir() => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("creating {}", dir.display())),
    }
    if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        sync_dir(parent)?;
    }
    Ok(())
}

/// OpenOptions that create files readable and writable only by their owner.
pub fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

/// Write a file readable only by its owner (created with mode 0600), and sync it.
pub fn write_private(path: &Path, content: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut file = private_options()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .with_context(|| format!("writing {}", path.display()))?;
    // In case it existed before with other permissions.
    make_private(path, 0o600)?;
    file.write_all(content)?;
    crate::fsync::sync(&file)?;
    Ok(())
}

/// Restrict permissions to the owner (no-op where modes do not exist).
pub fn make_private(path: &Path, mode: u32) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let current = fs::metadata(path)?.permissions().mode() & 0o777;
        if current != mode {
            fs::set_permissions(path, fs::Permissions::from_mode(mode))
                .with_context(|| format!("setting permissions of {}", path.display()))?;
        }
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

/// Restore Castle's modes and refuse special files or symlinks before any
/// store operation follows a path in the restored tree.
pub fn make_tree_private(root: &Path) -> Result<()> {
    #[cfg(unix)]
    let blobs = root.join(BLOBS);
    for entry in walkdir::WalkDir::new(root).follow_root_links(false) {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        #[cfg(unix)]
        use walkdir::os::unix::PermissionsExt as _;
        let entry = entry?;
        let kind = entry.file_type();
        if !kind.is_dir() && !kind.is_file() {
            bail!(
                "unexpected file type in the restored store: {}",
                entry.path().display()
            );
        }
        #[cfg(unix)]
        {
            let mode = if kind.is_dir() {
                0o700
            } else if entry.path().starts_with(&blobs) {
                0o400
            } else {
                0o600
            };
            if entry.metadata()?.permissions().mode() & 0o7777 != mode {
                fs::set_permissions(entry.path(), fs::Permissions::from_mode(mode)).with_context(
                    || format!("setting permissions of {}", entry.path().display()),
                )?;
            }
        }
    }
    Ok(())
}

/// Make a rename, creation or deletion in `dir` durable.
pub fn sync_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(dir)
        .and_then(|d| crate::fsync::sync(&d))
        .with_context(|| format!("syncing {}", dir.display()))?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A temporary directory for one test, removed when dropped, also when the
    /// test fails.
    pub struct TestDir(PathBuf);

    impl std::ops::Deref for TestDir {
        type Target = PathBuf;
        fn deref(&self) -> &PathBuf {
            &self.0
        }
    }

    impl AsRef<Path> for TestDir {
        fn as_ref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            // Read-only test files (0000, blobs at 0400) do not stop removal on
            // Unix, where it depends on directory permissions only.
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub fn temp_dir(name: &str) -> TestDir {
        let dir = std::env::temp_dir().join(format!("castle-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        TestDir(dir)
    }

    #[cfg(unix)]
    pub fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn put_is_idempotent_and_read_only() {
        let dir = temp_dir("store-put");
        let src = dir.join("a.txt");
        fs::write(&src, "hello").unwrap();
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let hash = hash_file(&src).unwrap();

        assert_eq!(store.put(&src, &hash).unwrap(), Put::New);
        assert_eq!(store.put(&src, &hash).unwrap(), Put::Existing);
        let blob = store.blob_path(&hash);
        assert_eq!(fs::read(&blob).unwrap(), b"hello");
        assert!(fs::metadata(&blob).unwrap().permissions().readonly());
        assert_eq!(store.list_blobs().unwrap().blobs, vec![hash.clone()]);
        assert_eq!(fs::read_dir(dir.join("store/tmp")).unwrap().count(), 0);
        assert_eq!(
            store.blobs_with_prefix(&hash[..6]).unwrap(),
            vec![hash.clone()]
        );
        assert!(store.blobs_with_prefix("ffff").unwrap().is_empty());

        assert!(store.delete(&hash).unwrap());
        assert!(!store.delete(&hash).unwrap());
        assert!(!store.has(&hash));
    }

    #[test]
    fn concurrent_puts_of_the_same_content_store_it_once() {
        let dir = temp_dir("store-race");
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let sources: Vec<PathBuf> = (0..16)
            .map(|i| {
                let p = dir.join(format!("copy{i}"));
                fs::write(&p, "same content").unwrap();
                p
            })
            .collect();
        let hash = hash_file(&sources[0]).unwrap();
        let results: Vec<Put> = std::thread::scope(|s| {
            let handles: Vec<_> = sources
                .iter()
                .map(|p| s.spawn(|| store.put(p, &hash).unwrap()))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(results.iter().filter(|r| **r == Put::New).count(), 1);
        assert_eq!(fs::read_dir(dir.join("store/tmp")).unwrap().count(), 0);
    }

    #[test]
    fn put_rejects_content_that_does_not_match_the_hash() {
        let dir = temp_dir("store-mismatch");
        let src = dir.join("a.txt");
        fs::write(&src, "hello").unwrap();
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let wrong = "0".repeat(64);
        assert!(store.put(&src, &wrong).is_err());
        assert!(!store.has(&wrong));
        assert_eq!(fs::read_dir(dir.join("store/tmp")).unwrap().count(), 0);
    }

    #[test]
    fn hashing_a_missing_or_unreadable_file_is_an_error() {
        let dir = temp_dir("store-hash");
        assert!(hash_file(&dir.join("nope")).is_err());
    }

    #[test]
    fn refuses_non_store_directories_and_bad_markers() {
        let dir = temp_dir("store-refuse");
        fs::write(dir.join("unrelated.txt"), "x").unwrap();
        assert!(Store::open_or_create(&dir).is_err());
        assert!(Store::open(&dir).is_err());

        // A file merely named like the marker is not a store.
        fs::write(dir.join(MARKER), "hello").unwrap();
        let err = Store::open(&dir).err().unwrap().to_string();
        assert!(err.contains("not a valid castle store marker"), "{err}");
        // A store from a newer castle is not silently used.
        fs::write(dir.join(MARKER), "{\"castle_store_format\": 2}").unwrap();
        let err = Store::open(&dir).err().unwrap().to_string();
        assert!(err.contains("Upgrade castle"), "{err}");
        assert!(!dir.join("index.sqlite").exists());
        for bad in [
            "{\"castle_store_format\": 0}",
            "{\"castle_store_format\": 1.0}",
            "{\"castle_store_format\": \"1\"}",
            "{\"castle_store_format\": 1, \"castle_store\": 2}",
            "{\"castle_store_format\": 1, \"x\": 1}",
            "{\"castle_store_format\": 2, \"castle_store_format\": 1}",
            "{\"castle_store\": 99, \"castle_store\": 1}",
            "{\"castle_store\": 1, \"castle_store\": 2}",
            "{}",
            "{\"castle_store\": 3}",
            "[1]",
        ] {
            fs::write(dir.join(MARKER), bad).unwrap();
            let err = Store::open(&dir).err().unwrap().to_string();
            assert!(
                err.contains("not a valid castle store marker"),
                "{bad}: {err}"
            );
        }
    }

    #[test]
    fn markers() {
        assert_eq!(marker_text(), "{\"castle_store_format\": 1}\n");
        assert_eq!(parse_marker(&marker_text()), Some(FORMAT));
        assert_eq!(parse_marker("{\"castle_store_format\":7}"), Some(7));
        assert_eq!(parse_marker("{\"castle_store\": 1}\n"), Some(PROTOTYPE));
        assert_eq!(parse_marker("{\"castle_store\": 2}\n"), Some(PROTOTYPE));
    }

    #[test]
    fn a_store_from_before_format_1_is_read_and_upgraded_on_writing() {
        let dir = temp_dir("store-prototype");
        let root = dir.join("store");
        Store::open_or_create(&root).unwrap();
        assert_eq!(
            fs::read_to_string(root.join(MARKER)).unwrap(),
            marker_text()
        );
        fs::write(root.join(MARKER), "{\"castle_store\": 2}\n").unwrap();
        let store = Store::open_writable(&root).unwrap();
        assert_eq!(store.format().unwrap(), PROTOTYPE);
        // Opening, even for writing, does not change the marker...
        assert_eq!(
            fs::read_to_string(root.join(MARKER)).unwrap(),
            "{\"castle_store\": 2}\n"
        );
        // ...appending to the log does.
        upgrade_format(&root).unwrap();
        assert_eq!(
            fs::read_to_string(root.join(MARKER)).unwrap(),
            marker_text()
        );
        assert_eq!(store.format().unwrap(), FORMAT);
        assert!(!root.join(format!("{MARKER}.new")).exists());
    }

    #[test]
    fn misplaced_blobs_are_listed_separately() {
        let dir = temp_dir("store-misplaced");
        let src = dir.join("a.txt");
        fs::write(&src, "hello").unwrap();
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let hash = hash_file(&src).unwrap();
        store.put(&src, &hash).unwrap();
        let moved = store.root().join("blobs").join(&hash);
        fs::rename(store.blob_path(&hash), &moved).unwrap();
        let listing = store.list_blobs().unwrap();
        assert!(listing.blobs.is_empty());
        assert_eq!(listing.misplaced, vec![moved]);
    }

    #[test]
    fn exclusive_lock_excludes() {
        let dir = temp_dir("store-lock");
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let held = store.lock_exclusive().unwrap();
        let other = File::open(dir.join("store/lock")).unwrap();
        assert!(matches!(
            other.try_lock_shared(),
            Err(TryLockError::WouldBlock)
        ));
        drop(held);
        assert!(store.lock_shared().unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn reading_changes_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("store-read-only");
        let root = dir.join("store");
        Store::open_or_create(&root).unwrap();
        fs::remove_file(root.join(LOCK)).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o500)).unwrap();
        // A store we may not write to can still be opened and locked for reading.
        let store = Store::open(&root).unwrap();
        assert!(store.lock_shared().unwrap().is_none());
        assert_eq!(mode(&root), 0o500);
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn store_is_private() {
        let dir = temp_dir("store-private");
        let src = dir.join("a.txt");
        fs::write(&src, "hello").unwrap();
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        store.put(&src, &hash_file(&src).unwrap()).unwrap();
        assert_eq!(mode(store.root()), 0o700);
        assert_eq!(mode(&store.root().join(MARKER)), 0o600);
        assert_eq!(mode(&store.root().join(LOCK)), 0o600);
        let blob = store.blob_path(&hash_file(&src).unwrap());
        assert_eq!(mode(&blob), 0o400);
        assert_eq!(mode(blob.parent().unwrap()), 0o700);
    }
}
