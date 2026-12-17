//! Foreground mount session. The caller has released the store lock by run().
pub mod tree;

#[cfg(target_os = "linux")]
mod filesystem;
#[cfg(target_os = "linux")]
mod refresh;
#[cfg(target_os = "linux")]
pub use refresh::Snapshot;

#[cfg(target_os = "linux")]
pub use linux::run;

#[cfg(target_os = "linux")]
mod linux {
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
    use crate::{store::Store, tools};

    fn destination(store: &Store, path: &Path) -> Result<PathBuf> {
        let explain = |err: std::io::Error| {
            let message = if err.raw_os_error() == Some(libc::ENOTCONN) {
                format!(
                    "an earlier mount is still at {}. Run fusermount3 -u {}",
                    path.display(),
                    path.display()
                )
            } else {
                format!(
                    "mount point {} must be an existing directory",
                    path.display()
                )
            };
            anyhow::Error::new(err).context(message)
        };
        let dir = path.canonicalize().map_err(explain)?;
        ensure!(
            dir.metadata().map_err(explain)?.is_dir(),
            "mount point {} is not a directory",
            dir.display()
        );
        ensure!(
            !dir.starts_with(store.root().canonicalize()?),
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

    #[tokio::main(flavor = "current_thread")]
    pub async fn run(
        store: Store,
        dir: &Path,
        snapshot: Snapshot,
        filter: crate::query::FilterArgs,
    ) -> Result<()> {
        let dir = destination(&store, dir)?;
        ensure!(
            Path::new("/dev/fuse").exists(),
            "missing /dev/fuse: install fuse3 and enable the fuse kernel module"
        );
        ensure!(
            unsafe { libc::geteuid() } == 0 || tools::find_in_path("fusermount3").is_some(),
            "missing fusermount3: install fuse3"
        );
        let Snapshot { builder, stamp } = snapshot;
        let tree = builder.finish(None);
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
            MountOption::DefaultPermissions,
        ];
        config.n_threads = Some(4);
        let store = Arc::new(store);
        let current = Current::new(tree);
        let mut session = Session::new(
            Filesystem::new(store.clone(), current.clone()),
            &dir,
            &config,
        )
        .with_context(|| {
            format!(
                "mounting {}: check fuse3 and access to /dev/fuse",
                dir.display()
            )
        })?;
        let _refresh = refresh::start(store, current, stamp, filter, session.notifier())?;
        let mut unmount = session.unmount_callable();
        // Linux detaches lazily. A reader can keep run() alive indefinitely.
        // A plain thread lets a second signal exit without the runtime waiting
        // for a blocking task during shutdown.
        let (done, mut serving) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = done.send(session.run());
        });
        let mut detached = false;
        if empty {
            say!("no matching files, mounting an empty tree");
        }
        say!("mounted read-only at {} (Ctrl-C to unmount)", dir.display());
        loop {
            tokio::select! {
                result = &mut serving => return Ok(result??),
                _ = interrupt.recv() => {},
                _ = terminate.recv() => {},
                _ = hangup.recv() => {},
            }
            if detached {
                return Ok(());
            }
            if let Err(err) = unmount.unmount() {
                say!("could not unmount {}: {err}", dir.display());
                continue;
            }
            detached = true;
            if let Ok(result) = tokio::time::timeout(Duration::from_millis(500), &mut serving).await
            {
                return Ok(result??);
            }
            say!(
                "{} is unmounted but files or directories are still open. Press Ctrl-C again or send SIGTERM to quit anyway.",
                dir.display()
            );
        }
    }
}
