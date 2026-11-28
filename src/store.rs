//! On-disk layout of a castle store:
//!
//! ```text
//! <store>/castle-store.json      marker with the format version; castle refuses other directories
//! <store>/lock                   advisory lock: exclusive for changes, shared for reads
//! <store>/blobs/ab/cd/<blake3>   immutable, read-only files named by their content hash
//! <store>/log/<device>.jsonl     append-only records (see `log`)
//! <store>/tmp/                   copies in progress
//! <store>/index.sqlite           derived from blobs + log; `castle reindex` rebuilds it
//! ```
//!
//! Everything under the store is private to its owner (directories 0700, files
//! 0600, blobs 0400): the index and log hold file names and text of private files.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};

const MARKER: &str = "castle-store.json";
const FORMAT: u64 = 1;
/// Files above this are hashed with multiple threads.
const PARALLEL_HASH_MIN: u64 = 16 * 1024 * 1024;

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

    /// Open an existing store.
    pub fn open(root: &Path) -> Result<Store> {
        let store = Store::at(root);
        if !store.exists() {
            bail!(
                "no castle store at {} (`castle ingest` creates one)",
                root.display()
            );
        }
        store.check_marker()?;
        make_private(&store.root, 0o700)?;
        Ok(store)
    }

    /// Open a store, creating it if `root` is missing or an empty directory.
    pub fn open_or_create(root: &Path) -> Result<Store> {
        if Store::at(root).exists() {
            return Store::open(root);
        }
        if root.exists() && fs::read_dir(root)?.next().is_some() {
            bail!(
                "{} is not empty and not a castle store; refusing to write into it",
                root.display()
            );
        }
        create_dirs_synced(root)?;
        make_private(root, 0o700)?;
        for dir in ["blobs", "log", "tmp"] {
            create_dirs_synced(&root.join(dir))?;
        }
        write_private(
            &root.join(MARKER),
            format!("{{\"castle_store\": {FORMAT}}}\n").as_bytes(),
        )?;
        sync_dir(root)?;
        eprintln!("created store at {}", root.display());
        Store::open(root)
    }

    fn check_marker(&self) -> Result<()> {
        let path = self.root.join(MARKER);
        let text = fs::read_to_string(&path)?;
        let version = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v.get("castle_store")?.as_u64());
        match version {
            Some(FORMAT) => Ok(()),
            Some(v) if v > FORMAT => bail!(
                "{} uses store format {v}; this castle supports format {FORMAT}. Upgrade castle.",
                self.root.display()
            ),
            _ => bail!(
                "{} is not a valid castle store marker; refusing to use {}",
                path.display(),
                self.root.display()
            ),
        }
    }

    /// Take the store lock: exclusive for anything that changes the store, shared
    /// for reads. Waits (with a message) while another castle process holds it.
    pub fn lock(&self, exclusive: bool) -> Result<StoreLock> {
        let path = self.root.join("lock");
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        make_private(&path, 0o600)?;
        let attempt = if exclusive {
            file.try_lock()
        } else {
            file.try_lock_shared()
        };
        match attempt {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                eprintln!("waiting for another castle process using this store to finish...");
                if exclusive {
                    file.lock()?
                } else {
                    file.lock_shared()?
                }
            }
            Err(TryLockError::Error(e)) => {
                return Err(e).with_context(|| format!("locking {}", path.display()));
            }
        }
        Ok(StoreLock { _file: file })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn index_path(&self) -> PathBuf {
        self.root.join("index.sqlite")
    }

    pub fn log_dir(&self) -> PathBuf {
        self.root.join("log")
    }

    pub fn blob_path(&self, hash: &str) -> PathBuf {
        assert!(is_hash(hash), "not a blob hash: {hash:?}");
        self.root
            .join("blobs")
            .join(&hash[0..2])
            .join(&hash[2..4])
            .join(hash)
    }

    pub fn has(&self, hash: &str) -> bool {
        self.blob_path(hash).is_file()
    }

    /// Delete leftovers of interrupted copies. Call only under the exclusive lock.
    pub fn clean_tmp(&self) -> Result<()> {
        let tmp = self.root.join("tmp");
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
    /// and renamed into place; every new directory entry on the way is synced
    /// before this returns. On APFS, Btrfs and XFS the copy is a copy-on-write
    /// clone when source and store are on the same volume.
    pub fn put(&self, src: &Path, hash: &str) -> Result<Put> {
        let dest = self.blob_path(hash);
        if dest.is_file() {
            return Ok(Put::Existing);
        }
        let tmp = self.root.join("tmp").join(tmp_name());
        let result = (|| -> Result<()> {
            fs::copy(src, &tmp).with_context(|| format!("copying {}", src.display()))?;
            make_private(&tmp, 0o400)?;
            File::open(&tmp)?.sync_all()?;
            let copied = hash_file(&tmp)?;
            if copied != hash {
                bail!("{} changed while being ingested", src.display());
            }
            let dir = dest.parent().expect("blob path has a parent");
            create_dirs_synced(dir)?;
            fs::rename(&tmp, &dest)?;
            sync_dir(dir)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result.map(|()| Put::New)
    }

    /// Delete a blob. Returns false if it was not there.
    pub fn delete(&self, hash: &str) -> Result<bool> {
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
        let blobs = self.root.join("blobs");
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
}

/// BLAKE3 of a file's content, as lowercase hex.
pub fn hash_file(path: &Path) -> Result<String> {
    let size = fs::metadata(path)?.len();
    let mut hasher = blake3::Hasher::new();
    if size >= PARALLEL_HASH_MIN {
        hasher.update_mmap_rayon(path)
    } else {
        hasher.update_mmap(path)
    }
    .with_context(|| format!("hashing {}", path.display()))?;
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

/// Write a new file readable only by its owner.
pub fn write_private(path: &Path, content: &[u8]) -> Result<()> {
    fs::write(path, content)?;
    make_private(path, 0o600)?;
    File::open(path)?.sync_all()?;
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

/// Make a rename, creation or deletion in `dir` durable.
pub fn sync_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(dir)
        .and_then(|d| d.sync_all())
        .with_context(|| format!("syncing {}", dir.display()))?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("castle-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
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

        assert!(store.delete(&hash).unwrap());
        assert!(!store.delete(&hash).unwrap());
        assert!(!store.has(&hash));
        fs::remove_dir_all(&dir).unwrap();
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
        fs::remove_dir_all(&dir).unwrap();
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
        fs::write(dir.join(MARKER), "{\"castle_store\": 2}").unwrap();
        let err = Store::open(&dir).err().unwrap().to_string();
        assert!(err.contains("Upgrade castle"), "{err}");
        assert!(!dir.join("index.sqlite").exists());
        fs::remove_dir_all(&dir).unwrap();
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
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn exclusive_lock_excludes() {
        let dir = temp_dir("store-lock");
        let store = Store::open_or_create(&dir.join("store")).unwrap();
        let _held = store.lock(true).unwrap();
        let other = File::options()
            .write(true)
            .open(dir.join("store/lock"))
            .unwrap();
        assert!(matches!(
            other.try_lock_shared(),
            Err(TryLockError::WouldBlock)
        ));
        drop(_held);
        assert!(other.try_lock().is_ok());
        fs::remove_dir_all(&dir).unwrap();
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
        let blob = store.blob_path(&hash_file(&src).unwrap());
        assert_eq!(mode(&blob), 0o400);
        assert_eq!(mode(blob.parent().unwrap()), 0o700);
        fs::remove_dir_all(&dir).unwrap();
    }
}
