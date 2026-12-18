//! Foreground mount session. The caller has released the store lock by run().
pub mod tree;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod filesystem;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod refresh;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use refresh::Snapshot;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use session::run;

#[cfg(target_os = "macos")]
pub fn check_version() -> anyhow::Result<()> {
    let output = std::process::Command::new("/usr/bin/sw_vers")
        .arg("-productVersion")
        .output()?;
    anyhow::ensure!(output.status.success(), "sw_vers failed: {}", output.status);
    require_macos_27(std::str::from_utf8(&output.stdout)?.trim())
}

#[cfg(any(target_os = "macos", test))]
fn require_macos_27(version: &str) -> anyhow::Result<()> {
    let major = version
        .split('.')
        .next()
        .and_then(|s| s.parse::<u32>().ok());
    anyhow::ensure!(
        major.is_some_and(|n| n >= 27),
        "castle mount requires macOS 27 or later (found {version})"
    );
    Ok(())
}

#[test]
fn macos_version_gate() {
    for version in ["", "unknown", "15.7", "26.7.3"] {
        let error = require_macos_27(version).unwrap_err();
        assert!(error.to_string().contains("macOS 27 or later"));
    }
    for version in ["27", "27.0", "27.3.1", "28.0"] {
        require_macos_27(version).unwrap();
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod session {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use anyhow::{Context, Result, ensure};
    use fuser::{Config, MountOption, Session, SessionACL};
    use tokio::signal::unix::{SignalKind, signal};

    use super::{
        filesystem::Filesystem,
        refresh::{self, Current, Snapshot},
    };
    use crate::store::Store;

    // realpath preserves /System/Volumes/Data aliases. The kernel's mount
    // table uses the firmlink path instead, and fuser's watchers compare
    // paths byte for byte. Use the kernel spelling for the store check too.
    #[cfg(target_os = "macos")]
    fn directory_path(path: &Path) -> std::io::Result<PathBuf> {
        use std::ffi::{CStr, OsStr};
        use std::os::fd::AsRawFd;
        use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};

        let dir = std::fs::File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(path)?;
        let mut buf = [0u8; libc::PATH_MAX as usize];
        // SAFETY: dir is open and F_GETPATH takes a writable PATH_MAX buffer.
        if unsafe { libc::fcntl(dir.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) } == -1 {
            return Err(std::io::Error::last_os_error());
        }
        let path = CStr::from_bytes_until_nul(&buf).map_err(std::io::Error::other)?;
        Ok(OsStr::from_bytes(path.to_bytes()).into())
    }

    #[cfg(target_os = "linux")]
    fn directory_path(path: &Path) -> std::io::Result<PathBuf> {
        path.canonicalize()
    }

    fn destination(store: &Store, path: &Path) -> Result<PathBuf> {
        let explain = |err: std::io::Error| {
            let message = if cfg!(target_os = "linux") && err.raw_os_error() == Some(libc::ENOTCONN)
            {
                format!(
                    "an earlier mount is still at {}. Run fusermount3 -u {}",
                    path.display(),
                    path.display()
                )
            } else if err.kind() == std::io::ErrorKind::NotADirectory {
                format!("mount point {} is not a directory", path.display())
            } else {
                format!(
                    "mount point {} must be an existing directory",
                    path.display()
                )
            };
            anyhow::Error::new(err).context(message)
        };
        let dir = directory_path(path).map_err(explain)?;
        ensure!(
            dir.metadata().map_err(explain)?.is_dir(),
            "mount point {} is not a directory",
            dir.display()
        );
        ensure!(
            !dir.starts_with(directory_path(store.root())?),
            "mount point must be outside the store"
        );
        ensure!(
            dir.read_dir()
                .map_err(explain)?
                .next()
                .transpose()
                .map_err(explain)?
                .is_none(),
            "mount point {} must be empty",
            dir.display()
        );
        Ok(dir)
    }

    #[cfg(all(test, target_os = "macos"))]
    #[test]
    fn data_volume_aliases_use_the_same_mount_and_store_paths() {
        use std::fs;
        use std::os::unix::fs::MetadataExt;

        let base = crate::export::private_temp_dir()
            .unwrap()
            .canonicalize()
            .unwrap();
        let alias = Path::new("/System/Volumes/Data").join(base.strip_prefix("/").unwrap());
        let same_dir = alias.metadata().is_ok_and(|a| {
            let b = base.metadata().unwrap();
            (a.dev(), a.ino()) == (b.dev(), b.ino())
        });
        if same_dir {
            let store = Store::open_or_create(&base.join("store")).unwrap();
            let other = Store::open(&alias.join("store")).unwrap();
            fs::create_dir(base.join("mnt")).unwrap();
            assert_eq!(
                destination(&store, &alias.join("mnt")).unwrap(),
                base.join("mnt")
            );
            for (s, path) in [
                (&store, alias.join("store/tmp")),
                (&other, base.join("store/tmp")),
            ] {
                assert!(
                    destination(s, &path)
                        .unwrap_err()
                        .to_string()
                        .contains("outside the store")
                );
            }
        }
        fs::remove_dir_all(base).unwrap();
    }

    #[tokio::main(flavor = "current_thread")]
    pub async fn run(
        store: Store,
        dir: &Path,
        snapshot: Snapshot,
        view: crate::MountView,
    ) -> Result<()> {
        let dir = destination(&store, dir)?;
        #[cfg(target_os = "linux")]
        ensure!(
            Path::new("/dev/fuse").exists(),
            "missing /dev/fuse: install fuse3 and enable the fuse kernel module"
        );
        #[cfg(target_os = "linux")]
        ensure!(
            unsafe { libc::geteuid() } == 0 || crate::tools::find_in_path("fusermount3").is_some(),
            "missing fusermount3: install fuse3"
        );
        let Snapshot { builder, stamp } = snapshot;
        let tree = builder.finish(&store, None);
        let empty = tree.nodes.len() == 1;
        if tree.skipped > 0 {
            say!("skipped {} unsafe or empty source paths", tree.skipped);
        }
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        let mut hangup = signal(SignalKind::hangup())?;
        let mut config = Config::default();
        config.acl = SessionACL::Owner;
        config.mount_options = vec![
            MountOption::FSName("castle".into()),
            MountOption::RO,
            MountOption::NoDev,
            MountOption::NoSuid,
            MountOption::NoExec,
            #[cfg(target_os = "linux")]
            MountOption::DefaultPermissions,
            #[cfg(target_os = "macos")]
            // fuser 0.20 already passes nobrowse to mount_nfs.
            MountOption::AutoUnmount,
        ];
        config.n_threads = Some(4);
        let store = Arc::new(store);
        let current = Current::new(tree);
        let filesystem = Filesystem::new(store.clone(), current.clone());
        #[cfg(target_os = "macos")]
        let stopped = filesystem.stopped.clone();
        #[cfg(target_os = "linux")]
        let mount_error = || {
            format!(
                "mounting {}: check fuse3 and access to /dev/fuse",
                dir.display()
            )
        };
        #[cfg(target_os = "macos")]
        let mount_error = || {
            format!(
                "mounting {} via NFS: make sure you own the mount point. After a crash, retry in a few seconds",
                dir.display()
            )
        };
        let session = Session::new(filesystem, &dir, &config).with_context(mount_error)?;
        // mount_nfs makes requests during startup. spawn waits for the
        // helper to succeed before we tell the user the mount is ready.
        #[cfg(target_os = "macos")]
        let session = session.spawn().with_context(mount_error)?;
        let _refresh = refresh::start(store, current, stamp, view, session.notifier())?;
        if empty {
            say!("no matching files, mounting an empty tree");
        }
        say!("mounted read-only at {} (Ctrl-C to unmount)", dir.display());
        let mut shutdown = async || {
            tokio::select! {
                _ = interrupt.recv() => {},
                _ = terminate.recv() => {},
                _ = hangup.recv() => {},
            }
        };
        // A stalled blob read can outlive the mount. Use plain threads so
        // a second signal can exit without Tokio waiting on a blocking task.
        let (done, mut serving) = tokio::sync::oneshot::channel();
        #[cfg(target_os = "macos")]
        {
            let external = tokio::select! {
                _ = stopped.notified() => true,
                _ = shutdown() => false,
            };
            std::thread::spawn(move || {
                let result = if external {
                    session.join()
                } else {
                    // fuser's final unmount forces a busy mount to detach,
                    // including when Finder still has the folder open.
                    session.umount_and_join()
                };
                let _ = done.send(result);
            });
        }
        #[cfg(target_os = "linux")]
        {
            let mut session = session;
            let mut unmount = session.unmount_callable();
            std::thread::spawn(move || {
                let _ = done.send(session.run());
            });
            loop {
                tokio::select! {
                    result = &mut serving => return Ok(result??),
                    _ = shutdown() => {},
                }
                match unmount.unmount() {
                    Ok(()) => break,
                    Err(err) => say!("could not unmount {}: {err}", dir.display()),
                }
            }
        }
        let mut warned = false;
        loop {
            tokio::select! {
                result = &mut serving => return result?.with_context(|| format!("unmounting {}", dir.display())),
                _ = shutdown() => return Ok(()),
                _ = tokio::time::sleep(Duration::from_millis(500)), if !warned => {
                    warned = true;
                    #[cfg(target_os = "linux")]
                    let reason = "is unmounted but files or directories are still open";
                    #[cfg(target_os = "macos")]
                    let reason = "is still shutting down";
                    say!("{} {reason}. Press Ctrl-C again or send SIGTERM to quit anyway.", dir.display());
                }
            }
        }
    }
}
