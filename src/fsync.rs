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
//! - Only on local APFS and HFS+. Elsewhere (SMB, NFS, FUSE) a full flush
//!   may cover only its own file, so each file gets its own.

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
    use super::group::Group;
    use std::collections::HashMap;
    use std::ffi::CStr;
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    use std::sync::{Arc, LazyLock, Mutex};

    static GROUPS: LazyLock<Mutex<HashMap<u64, Arc<Group>>>> = LazyLock::new(Default::default);

    fn check(r: libc::c_int) -> io::Result<()> {
        if r == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// Whether a full flush through any file of this file system flushes the
    /// whole drive: local APFS and HFS+. Network and FUSE file systems may
    /// flush only the file they are given, so their files each flush alone.
    fn flush_covers_drive(file: &File) -> io::Result<bool> {
        // SAFETY: `statfs` is plain data; `fstatfs` fills it in.
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        check(unsafe { libc::fstatfs(file.as_raw_fd(), &mut st) })?;
        // SAFETY: the kernel NUL-terminates the type name.
        let kind = unsafe { CStr::from_ptr(st.f_fstypename.as_ptr()) };
        let local = st.f_flags & libc::MNT_LOCAL as u32 != 0;
        Ok(local && matches!(kind.to_bytes(), b"apfs" | b"hfs"))
    }

    pub fn sync(file: &File) -> io::Result<()> {
        if !flush_covers_drive(file)? {
            return file.sync_all();
        }
        let dev = file.metadata()?.dev();
        let group = GROUPS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(dev)
            .or_default()
            .clone();
        let fsync = || loop {
            // SAFETY: a plain system call on a file descriptor `file` owns.
            match check(unsafe { libc::fsync(file.as_raw_fd()) }) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                r => return r,
            }
        };
        // `sync_all` is `F_FULLFSYNC` on macOS.
        group.sync(fsync, || file.sync_all())
    }
}

/// Flushes shared between threads: the part of `sync` that is the same
/// everywhere, so it is tested everywhere.
#[cfg(any(target_os = "macos", test))]
mod group {
    use std::io;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Flushes of one device (a flush covers only the drive it is sent to).
    #[derive(Default)]
    pub struct Group {
        /// Tickets handed out: one per `fsync` that has returned.
        pub(super) issued: AtomicU64,
        /// The highest ticket a completed flush covers. Held during a flush,
        /// so flushes of a device run one at a time.
        pub(super) flushed: Mutex<u64>,
    }

    impl Group {
        /// `fsync`, then wait for a `flush` that started after it returned:
        /// run one, or find that another thread's covered it.
        pub fn sync(
            &self,
            fsync: impl FnOnce() -> io::Result<()>,
            flush: impl FnOnce() -> io::Result<()>,
        ) -> io::Result<()> {
            fsync()?;
            let ticket = self.issued.fetch_add(1, Ordering::SeqCst) + 1;
            let mut flushed = self.flushed.lock().unwrap_or_else(|e| e.into_inner());
            if *flushed >= ticket {
                // A flush that started after our fsync has completed.
                return Ok(());
            }
            // Every ticket up to here was taken after its fsync returned,
            // which is before this flush starts, so the flush covers them.
            let covers = self.issued.load(Ordering::SeqCst);
            flush()?;
            *flushed = covers;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    use super::group::Group;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn wait_for(cond: impl Fn() -> bool) {
        for _ in 0..2000 {
            if cond() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out");
    }

    #[test]
    fn a_flush_that_started_before_an_fsync_returned_does_not_cover_it() {
        let group = Group::default();
        let flushes = AtomicUsize::new(0);
        std::thread::scope(|s| {
            group
                .sync(
                    || Ok(()),
                    || {
                        flushes.fetch_add(1, Ordering::SeqCst);
                        // Another thread's fsync returns during this flush.
                        s.spawn(|| {
                            group.sync(
                                || Ok(()),
                                || {
                                    flushes.fetch_add(1, Ordering::SeqCst);
                                    Ok(())
                                },
                            )
                        });
                        wait_for(|| group.issued.load(Ordering::SeqCst) == 2);
                        Ok(())
                    },
                )
                .unwrap();
        });
        assert_eq!(flushes.load(Ordering::SeqCst), 2);
    }

    /// Two threads whose fsyncs return while the device is busy flushing;
    /// `fail_first` makes the first flush after that fail.
    fn two_waiters(fail_first: bool) -> (usize, Vec<io::Result<()>>) {
        let group = Group::default();
        let flushes = AtomicUsize::new(0);
        let busy = group.flushed.lock().unwrap();
        let results = std::thread::scope(|s| {
            let threads: Vec<_> = (0..2)
                .map(|_| {
                    s.spawn(|| {
                        group.sync(
                            || Ok(()),
                            || {
                                let n = flushes.fetch_add(1, Ordering::SeqCst);
                                if fail_first && n == 0 {
                                    Err(io::Error::other("flush failed"))
                                } else {
                                    Ok(())
                                }
                            },
                        )
                    })
                })
                .collect();
            wait_for(|| group.issued.load(Ordering::SeqCst) == 2);
            drop(busy);
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        (flushes.load(Ordering::SeqCst), results)
    }

    #[test]
    fn threads_waiting_together_share_a_flush() {
        let (flushes, results) = two_waiters(false);
        assert_eq!(flushes, 1);
        assert!(results.iter().all(|r| r.is_ok()));
    }

    #[test]
    fn a_failed_flush_covers_no_one() {
        let (flushes, results) = two_waiters(true);
        assert_eq!(flushes, 2, "the other thread flushes for itself");
        assert_eq!(results.iter().filter(|r| r.is_err()).count(), 1);
    }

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
