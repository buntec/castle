//! Foreground mount session. The caller has released the store lock by run().
pub mod tree;

#[cfg(target_os = "linux")]
mod filesystem;

#[cfg(target_os = "linux")]
pub use linux::run;

#[cfg(target_os = "linux")]
mod linux {
    use std::path::{Path, PathBuf};

    use anyhow::{Context, Result, ensure};
    use fuser::{Config, MountOption, Session, SessionACL};
    use tokio::signal::unix::{SignalKind, signal};

    use super::{filesystem::Filesystem, tree::Tree};
    use crate::{store::Store, tools};

    fn destination(store: &Store, path: &Path) -> Result<PathBuf> {
        let dir = path.canonicalize().with_context(|| {
            format!(
                "mount point {} must be an existing directory",
                path.display()
            )
        })?;
        ensure!(
            dir.is_dir(),
            "mount point {} is not a directory",
            dir.display()
        );
        ensure!(
            !dir.starts_with(store.root().canonicalize()?),
            "mount point must be outside the store"
        );
        ensure!(
            dir.read_dir()?.next().transpose()?.is_none(),
            "mount point {} must be empty",
            dir.display()
        );
        Ok(dir)
    }

    #[tokio::main(flavor = "current_thread")]
    pub async fn run(store: Store, dir: &Path, tree: Tree) -> Result<()> {
        let dir = destination(&store, dir)?;
        ensure!(
            Path::new("/dev/fuse").exists(),
            "missing /dev/fuse: install fuse3 and enable the fuse kernel module"
        );
        ensure!(
            unsafe { libc::geteuid() } == 0 || tools::find_in_path("fusermount3").is_some(),
            "missing fusermount3: install fuse3"
        );
        if tree.skipped > 0 {
            say!("skipped {} unsafe or empty source paths", tree.skipped);
        }
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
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
        let mut session =
            Session::new(Filesystem::new(store, tree), &dir, &config).with_context(|| {
                format!(
                    "mounting {}: check fuse3 and access to /dev/fuse",
                    dir.display()
                )
            })?;
        let mut unmount = session.unmount_callable();
        let mut serving = tokio::task::spawn_blocking(move || session.run());
        say!("mounted read-only at {} (Ctrl-C to unmount)", dir.display());
        loop {
            tokio::select! {
                result = &mut serving => return Ok(result??),
                _ = interrupt.recv() => {},
                _ = terminate.recv() => {},
            }
            if let Err(err) = unmount.unmount() {
                say!("could not unmount {}: {err}", dir.display());
            }
        }
    }
}
