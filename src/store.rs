//! On-disk layout of a castle store:
//!
//! ```text
//! <store>/castle-store.json      marker; castle refuses to write into other directories
//! <store>/blobs/ab/cd/<blake3>   immutable, read-only files named by their content hash
//! <store>/log/<device>.jsonl     append-only records (see `log`)
//! <store>/tmp/                   copies in progress
//! <store>/index.sqlite           derived from blobs + log; `castle reindex` rebuilds it
//! ```

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};

const MARKER: &str = "castle-store.json";
const MARKER_CONTENT: &str = "{\"castle_store\": 1}\n";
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

impl Store {
    /// A store that may not exist yet. Only `exists`, `has` and `root` are meaningful
    /// until it is created.
    pub fn at(root: &Path) -> Store {
        Store {
            root: root.canonicalize().unwrap_or_else(|_| root.to_path_buf()),
        }
    }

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
        for dir in ["blobs", "log", "tmp"] {
            fs::create_dir_all(root.join(dir))
                .with_context(|| format!("creating {}", root.join(dir).display()))?;
        }
        fs::write(root.join(MARKER), MARKER_CONTENT)?;
        eprintln!("created store at {}", root.display());
        Store::open(root)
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
        self.root
            .join("blobs")
            .join(&hash[0..2])
            .join(&hash[2..4])
            .join(hash)
    }

    pub fn has(&self, hash: &str) -> bool {
        self.blob_path(hash).is_file()
    }

    /// Copy `src`, whose content hashes to `hash`, into the store.
    ///
    /// The copy is written to `tmp/`, synced, hashed again (so the stored bytes are
    /// exactly what `hash` names, even if `src` changed meanwhile), made read-only
    /// and only then renamed into place. On APFS, Btrfs and XFS the copy is a
    /// copy-on-write clone when source and store are on the same volume.
    pub fn put(&self, src: &Path, hash: &str) -> Result<Put> {
        let dest = self.blob_path(hash);
        if dest.is_file() {
            return Ok(Put::Existing);
        }
        let tmp = self.root.join("tmp").join(tmp_name());
        let result = (|| -> Result<()> {
            fs::copy(src, &tmp).with_context(|| format!("copying {}", src.display()))?;
            File::open(&tmp)?.sync_all()?;
            let copied = hash_file(&tmp)?;
            if copied != hash {
                bail!("{} changed while being ingested", src.display());
            }
            let mut perms = fs::metadata(&tmp)?.permissions();
            perms.set_readonly(true);
            fs::set_permissions(&tmp, perms)?;
            let dir = dest.parent().expect("blob path has a parent");
            fs::create_dir_all(dir)?;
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

    /// Hashes of all blobs on disk. Files that are not named like a blob are reported.
    pub fn list_blobs(&self) -> Result<Vec<String>> {
        let mut hashes = Vec::new();
        for entry in walkdir::WalkDir::new(self.root.join("blobs")) {
            let entry = entry?;
            if !entry.file_type().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy();
            if is_hash(&name) {
                hashes.push(name.into_owned());
            } else {
                eprintln!("warn: unexpected file in store: {}", entry.path().display());
            }
        }
        Ok(hashes)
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

/// Make a rename or delete in `dir` durable.
fn sync_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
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
        assert_eq!(store.list_blobs().unwrap(), vec![hash.clone()]);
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
    fn refuses_non_store_directories() {
        let dir = temp_dir("store-refuse");
        fs::write(dir.join("unrelated.txt"), "x").unwrap();
        assert!(Store::open_or_create(&dir).is_err());
        assert!(Store::open(&dir).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
