//! Making store files durable, with the drive's write cache flushed.
//!
//! On Linux, `fsync` writes a file's data and metadata to the drive and
//! flushes the drive's cache. On macOS, `fsync` only hands the data to the
//! drive; flushing its cache takes `fcntl(F_FULLFSYNC)` (what Rust's
//! `File::sync_all` does there), and that flushes everything the drive has
//! cached, not just one file's data. It is slow (milliseconds), and an ingest
//! of many small files needs several per file.
//!
//! So on macOS, `sync` is `fsync` and then a full flush shared with the other
//! threads syncing at the same time (group commit): a thread returns only once
//! a flush that started after its `fsync` returned has completed, which makes
//! its file exactly as durable as its own `F_FULLFSYNC` would. Each thread
//! still syncs its own files at the same point as before, so the order of
//! writes in the store does not change; only threads that sync at once share
//! a flush instead of waiting for one each.
//!
//! - A failed `fsync` or flush is the caller's error, as with `sync_all`. A
//!   failed flush covers no one: the threads waiting for it each flush
//!   themselves, and see an error if theirs fails too.
//! - Flushes are shared per device (`st_dev`). APFS volumes of one drive
//!   are separate devices: they do not share, which is merely slower.

use std::fs::File;
use std::io;

/// Make `file`'s data and metadata durable, like `File::sync_all`.
pub fn sync(file: &File) -> io::Result<()> {
    imp::sync(file)
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::fs::File;
    use std::io;

    pub fn sync(file: &File) -> io::Result<()> {
        file.sync_all()
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::collections::HashMap;
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, LazyLock, Mutex};

    /// Flushes of one device (a flush covers only the drive it is sent to).
    #[derive(Default)]
    struct Group {
        /// Tickets handed out: one per `fsync` that has returned.
        issued: AtomicU64,
        /// The highest ticket a completed flush covers. Held during a flush,
        /// so flushes of a device run one at a time.
        flushed: Mutex<u64>,
    }

    static GROUPS: LazyLock<Mutex<HashMap<u64, Arc<Group>>>> = LazyLock::new(Default::default);

    fn check(r: libc::c_int) -> io::Result<()> {
        if r == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub fn sync(file: &File) -> io::Result<()> {
        let dev = file.metadata()?.dev();
        let group = GROUPS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(dev)
            .or_default()
            .clone();
        // SAFETY: plain system calls on a file descriptor `file` owns.
        check(unsafe { libc::fsync(file.as_raw_fd()) })?;
        let ticket = group.issued.fetch_add(1, Ordering::SeqCst) + 1;
        let mut flushed = group.flushed.lock().unwrap_or_else(|e| e.into_inner());
        if *flushed >= ticket {
            // A flush that started after our fsync has completed.
            return Ok(());
        }
        // Every ticket up to here was taken after its fsync returned, which
        // is before this flush starts, so the flush covers all of them.
        let covers = group.issued.load(Ordering::SeqCst);
        // SAFETY: as above.
        check(unsafe { libc::fcntl(file.as_raw_fd(), libc::F_FULLFSYNC) })?;
        *flushed = covers;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn syncs_from_many_threads() {
        let dir = crate::store::tests::temp_dir("fsync");
        std::thread::scope(|s| {
            for t in 0..8 {
                let dir = &dir;
                s.spawn(move || {
                    for i in 0..20 {
                        let path = dir.join(format!("{t}-{i}"));
                        let mut f = File::create(&path).unwrap();
                        f.write_all(b"x").unwrap();
                        sync(&f).unwrap();
                        sync(&File::open(dir.as_path()).unwrap()).unwrap();
                    }
                });
            }
        });
        assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 160);
    }
}
