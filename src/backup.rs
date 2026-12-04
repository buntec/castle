//! `castle backup` and `castle restore`: snapshots of the store with restic,
//! and `castle locked`, which `backup` runs restic the way of.
//!
//! - `backup` runs `restic backup` on the store under the shared lock, so no
//!   ingest or removal changes it meanwhile, leaving out what
//!   `store::not_backed_up` lists, with the tag `castle`.
//! - `restore` takes the newest snapshot tagged `castle` (or `--snapshot`),
//!   restores the store in it (at the other machine's path, from the
//!   snapshot's `paths`) into an empty or new directory, makes it private, and
//!   runs `reindex` and `verify --full` on it.
//! - `restore --check` does that in a temporary directory, deleted afterwards:
//!   nothing derived from the store's content stays outside it.
//!
//! restic draws its own progress; castle draws none while restic runs.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use crate::config::Config;
use crate::maintenance;
use crate::store::{self, Store};
use crate::tools;

/// The tag `castle backup` gives its snapshots, by which `restore` finds them.
pub const TAG: &str = "castle";

/// The oldest restic whose `restore` takes `ID:PATH` (a folder of the
/// snapshot, restored straight into the target).
const MIN_VERSION: (u64, u64) = (0, 17);

/// Run the command `command` makes while no ingest or removal can change the
/// store (the shared lock, which reads take too), and return its exit code.
/// `castle locked` and `castle backup` run their commands this way.
pub fn run_locked(root: &Path, command: impl FnOnce(&Store) -> Command) -> Result<i32> {
    // Writable only to make sure the lock file exists; nothing else changes.
    let store = Store::open_writable(root)?;
    let _lock = store.lock_shared()?;
    let status = process_runtime()?.block_on(async {
        let mut stop = Stop::listen()?;
        let (status, _) = run_child(command(&store), &mut stop).await?;
        Ok::<_, anyhow::Error>(status)
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return Ok(128 + signal);
        }
    }
    Ok(status.code().unwrap_or(1))
}

/// The restic to run, with the repository and password command the config
/// file gives (else restic's own environment says).
pub struct Restic {
    exe: PathBuf,
    repository: Option<String>,
    password_command: Option<String>,
}

impl Restic {
    /// restic as `[tools]` and `[backup]` in the config file say. Fails if
    /// it is not installed.
    pub fn new(config: &Config) -> Result<Restic> {
        let exe = tools::RESTIC.path().ok_or_else(|| {
            anyhow!(
                "`restic` not found on PATH: install restic (https://restic.net), \
                 or set tools.restic in the config file"
            )
        })?;
        Ok(Restic {
            exe: exe.to_path_buf(),
            repository: config.backup_repository.value.clone(),
            password_command: config.backup_password_command.value.clone(),
        })
    }

    /// `restic` with `--repo` and `--password-command`, if configured.
    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.exe);
        if let Some(repo) = &self.repository {
            cmd.arg("--repo").arg(repo);
        }
        if let Some(c) = &self.password_command {
            cmd.arg("--password-command").arg(c);
        }
        cmd
    }

    /// What `cmd` prints on stdout; stderr (and a password prompt) go to
    /// the terminal. Fails if it does.
    fn output(&self, mut cmd: Command, what: &str) -> Result<String> {
        let out = cmd
            .stdin(Stdio::inherit())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .output()
            .with_context(|| format!("running {}", self.exe.display()))?;
        if !out.status.success() {
            bail!("`restic {what}` failed ({})", out.status);
        }
        String::from_utf8(out.stdout).with_context(|| format!("reading `restic {what}`"))
    }

    /// Fails unless this restic is new enough for `restore`.
    fn check_version(&self) -> Result<()> {
        // Needs no repository.
        let mut cmd = Command::new(&self.exe);
        cmd.arg("version");
        check_version(&self.output(cmd, "version")?)
    }

    /// The snapshot to restore: `id`, else the newest tagged `castle`.
    fn snapshot(&self, id: Option<&str>) -> Result<Snapshot> {
        let mut cmd = self.command();
        // Select from all hosts, including when RESTIC_HOST sets the hostname
        // to use for new backups on this machine.
        cmd.env_remove("RESTIC_HOST").args(["snapshots", "--json"]);
        match id {
            Some(id) => cmd.arg("--").arg(id),
            None => cmd.args(["--tag", TAG]),
        };
        let json = self.output(cmd, "snapshots")?;
        let snapshots: Vec<Snapshot> =
            serde_json::from_str(&json).context("reading the snapshots restic listed")?;
        pick(snapshots, id)
    }
}

/// A snapshot as `restic snapshots --json` lists it.
#[derive(Debug, Deserialize)]
struct Snapshot {
    id: String,
    #[serde(default)]
    short_id: String,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    hostname: String,
}

impl Snapshot {
    fn short(&self) -> &str {
        if self.short_id.is_empty() {
            self.id.get(..8).unwrap_or(&self.id)
        } else {
            &self.short_id
        }
    }

    /// Where the store was on the machine backed up: the one path backed up.
    fn store_path(&self) -> Result<&str> {
        match self.paths.as_slice() {
            [path] if path.starts_with('/') => Ok(path),
            [path] => bail!(
                "snapshot {} backed up {path:?}, which is not an absolute path; \
                 castle cannot tell where the store is in it",
                self.short()
            ),
            paths => bail!(
                "snapshot {} backed up {} paths ({}), so castle cannot tell which is the \
                 store: restore it with restic, or pick a snapshot `castle backup` made \
                 with --snapshot",
                self.short(),
                paths.len(),
                paths.join(", ")
            ),
        }
    }
}

/// The snapshot `id` names, else the newest of `snapshots` (all tagged
/// `castle`). Notes when they are of more than one store.
fn pick(mut snapshots: Vec<Snapshot>, id: Option<&str>) -> Result<Snapshot> {
    if let Some(id) = id {
        return match <[Snapshot; 1]>::try_from(snapshots) {
            Ok([s]) => Ok(s),
            Err(v) if v.is_empty() => bail!("restic found no snapshot {id}"),
            Err(v) => bail!("{id} names {} snapshots; give a longer ID", v.len()),
        };
    }
    // Since 0.17, restic lists ungrouped JSON snapshots in ascending order, using
    // the timestamps' actual instants even when they have different offsets.
    let newest = snapshots.pop().ok_or_else(|| {
        anyhow!(
            "the repository has no snapshot tagged `{TAG}`: make one with `castle backup`, \
                 or pick another with --snapshot"
        )
    })?;
    let stores: std::collections::BTreeSet<_> = std::iter::once(&newest)
        .chain(&snapshots)
        .map(|s| (s.hostname.as_str(), s.paths.as_slice()))
        .collect();
    if stores.len() > 1 {
        say!(
            "note: the repository has `{TAG}` snapshots of {} stores ({}); taking the newest, \
             of {}. Pick another with --snapshot (`restic snapshots --tag {TAG}` lists them)",
            stores.len(),
            stores
                .iter()
                .map(|(host, paths)| format!("{host}:{}", paths.join(",")))
                .collect::<Vec<_>>()
                .join(", "),
            newest.hostname
        );
    }
    Ok(newest)
}

/// Fails unless `restic version` printed a version of at least `MIN_VERSION`.
fn check_version(output: &str) -> Result<()> {
    let (min_major, min_minor) = MIN_VERSION;
    let version = output
        .split_whitespace()
        .skip_while(|w| *w != "restic")
        .nth(1)
        .and_then(|v| {
            let mut parts = v.split('.').map(|p| {
                p.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse::<u64>()
                    .ok()
            });
            Some((parts.next()??, parts.next()??))
        });
    match version {
        Some(v) if v >= MIN_VERSION => Ok(()),
        Some((major, minor)) => bail!(
            "castle restore needs restic {min_major}.{min_minor} or later; this is restic \
             {major}.{minor}. Upgrade restic (`restic self-update`, or your package manager)"
        ),
        None => bail!(
            "cannot tell restic's version from `restic version`: {:?}",
            output.trim()
        ),
    }
}

/// `path` as a restic pattern matching just that path: glob characters
/// escaped. (restic expands no variables in patterns given as arguments.)
fn literal_pattern(path: &Path) -> OsString {
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    };
    #[cfg(not(unix))]
    let bytes = path.to_string_lossy().into_owned().into_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    for b in bytes {
        if matches!(b, b'*' | b'?' | b'[' | b']' | b'\\') {
            out.push(b'\\');
        }
        out.push(b);
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(out)
    }
    #[cfg(not(unix))]
    OsString::from(String::from_utf8_lossy(&out).into_owned())
}

/// The arguments of `restic backup` for the store at `root`.
fn backup_args(root: &Path, extra: &[OsString]) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["backup".into(), "--tag".into(), TAG.into()];
    let base = literal_pattern(root);
    for pattern in store::not_backed_up() {
        let mut p = base.clone();
        p.push("/");
        p.push(pattern);
        args.push("--exclude".into());
        args.push(p);
    }
    args.extend(extra.iter().cloned());
    args.push(root.as_os_str().to_owned());
    args
}

/// `castle backup`: `restic backup` of the store at `root` under the lock,
/// with `extra` passed on. Returns restic's exit code.
pub fn backup(root: &Path, restic: &Restic, extra: &[OsString]) -> Result<i32> {
    run_locked(root, |store| {
        say!(
            "backing up {} with restic (tag `{TAG}`); ingests and removals wait until it is done",
            store.root().display()
        );
        let mut cmd = restic.command();
        cmd.args(backup_args(store.root(), extra));
        cmd
    })
}

/// Fails unless `target` is missing or an empty directory.
fn check_empty(target: &Path) -> Result<()> {
    let md = match fs::symlink_metadata(target) {
        Ok(md) => md,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", target.display())),
    };
    let empty = md.is_dir()
        && fs::read_dir(target)
            .with_context(|| format!("reading {}", target.display()))?
            .next()
            .is_none();
    if !empty {
        bail!(
            "{} exists and is not an empty directory: castle restores only into a new or empty \
             one, never over or into an existing store. Give another DIR, or check the backup \
             with `castle restore --check`",
            target.display()
        );
    }
    Ok(())
}

/// `castle restore`: the snapshot `id` (else the newest tagged `castle`)
/// into `target`, a new or empty directory; then `reindex` and `verify
/// --full` there.
pub fn restore(restic: &Restic, target: &Path, id: Option<&str>) -> Result<()> {
    // Strip trailing slashes and "." so the emptiness check sees a symlink
    // at the destination itself, even if it leads to an empty directory.
    let mut target: PathBuf = std::path::absolute(target)?.components().collect();
    check_empty(&target)?;
    if target.file_name().is_none() {
        target = target
            .canonicalize()
            .with_context(|| format!("reading {}", target.display()))?;
    }
    let parent = target
        .parent()
        .context("the restore target has no parent")?;
    restic.check_version()?;
    let snapshot = restic.snapshot(id)?;
    let from = snapshot.store_path()?;
    store::create_dirs_synced(parent)?;
    let parent = parent
        .canonicalize()
        .with_context(|| format!("reading {}", parent.display()))?;
    let target = parent.join(
        target
            .file_name()
            .context("missing restore directory name")?,
    );
    check_empty(&target)?;
    let checked = restore_staged(restic, &snapshot, from, &parent, |staged| {
        // On Unix a directory rename can only replace an empty directory.
        // If the target filled up while restic or verify ran, leave it alone.
        check_empty(&target)?;
        fs::rename(staged, &target)
            .with_context(|| format!("installing the restored store at {}", target.display()))?;
        store::sync_dir(&parent)
    })?;
    // A store with problems is still the snapshot's, and may be repaired
    // (a damaged log, a blob missing since a purge): keep it, and say so.
    checked.with_context(|| {
        format!(
            "restored {} into {}, but it has problems: see above, and `castle verify` there \
             (docs/backups.md, \"A damaged log\")",
            snapshot.short(),
            target.display()
        )
    })?;
    say!(
        "restored {} into {}; reindexed and verified",
        snapshot.short(),
        target.display()
    );
    Ok(())
}

/// Restore and check in a private workspace on the destination filesystem.
/// `checked` can move the checked store out before the workspace is deleted.
/// Fails if restic does, on an interrupt, or if the restored tree holds what
/// no store does; else returns what reindex and verify found (`check_restored`).
fn restore_staged(
    restic: &Restic,
    snapshot: &Snapshot,
    from: &str,
    parent: &Path,
    checked: impl FnOnce(&Path) -> Result<()>,
) -> Result<Result<()>> {
    let rt = process_runtime()?;
    let result = rt.block_on(async {
        let mut stop = Stop::listen()?;
        let dir = RestoreDir::create(parent)?;
        let root = dir.0.join("store");
        store::create_dirs_synced(&root)?;
        store::make_private(&root, 0o700)?;
        restore_into(restic, snapshot, from, &root, &mut stop).await?;
        let restored = root.clone();
        let mut check = tokio::task::spawn_blocking(move || check_restored(&restored));
        let found = tokio::select! {
            biased;
            _ = stop.next() => {
                // reindex and verify --full can take hours, and cannot be
                // stopped: delete the copy under them (they may still write
                // a file meanwhile, hence the retries), and leave them to
                // the process's exit.
                say!("interrupted; deleting the restored copy");
                crate::progress::only_this_thread();
                dir.delete_now();
                return Err(Interrupted.into());
            }
            result = &mut check => result.context("checking the restored store")??,
        };
        checked(&root)?;
        dir.close()?;
        Ok(found)
    });
    // Dropped, the runtime would wait for an interrupted check to finish.
    rt.shutdown_background();
    result
}

/// Run `restic restore ID:FROM --target TARGET`.
async fn restore_into(
    restic: &Restic,
    snapshot: &Snapshot,
    from: &str,
    target: &Path,
    stop: &mut Stop,
) -> Result<()> {
    // restic says which snapshot it restores, from where, to where.
    let mut cmd = restic.command();
    cmd.arg("restore")
        .arg(format!("{}:{from}", snapshot.id))
        .arg("--target")
        .arg(target);
    let (status, stopped) = run_child(cmd, stop).await?;
    if stopped {
        return Err(Interrupted.into());
    }
    if !status.success() {
        bail!("`restic restore` failed ({status})");
    }
    if !Store::at(target).exists() {
        bail!(
            "snapshot {} holds no castle store at {from} (no castle-store.json): was it made by \
             `castle backup`?",
            snapshot.short()
        );
    }
    Ok(())
}

/// Make the restored store at `root` private, then rebuild its index and
/// verify it, as `castle reindex` and `castle verify --full` do. Fails if
/// the tree cannot be a store; else returns an error if reindex or verify
/// found a problem.
fn check_restored(root: &Path) -> Result<Result<()>> {
    store::make_tree_private(root)?;
    let store = Store::open_writable(root)?;
    let reindexed = {
        let _lock = store.lock_exclusive()?;
        maintenance::reindex(&store, None).and_then(crate::finish_reindex)
    };
    if let Err(e) = &reindexed {
        say!("error: reindex: {e:#}");
    }
    let verified = (|| -> Result<usize> {
        let _lock = store.lock_shared()?;
        let conn = crate::read_index(&store)?;
        Ok(maintenance::verify(&store, &conn, true)?.problems())
    })();
    Ok(match (reindexed, verified) {
        (Ok(()), Ok(0)) => Ok(()),
        (Ok(()), Ok(n)) => Err(anyhow!("verify found {n} problems in the restored store")),
        (Err(_), Ok(n)) => Err(anyhow!(
            "the restored store could not be reindexed (see above); verify found {n} problems"
        )),
        (_, Err(e)) => Err(e.context("verifying the restored store")),
    })
}

/// `castle restore --check`: `restore` into a new temporary directory in
/// `std::env::temp_dir()` ($TMPDIR), deleted afterwards.
pub fn check(restic: &Restic, id: Option<&str>, live_store: &Path) -> Result<()> {
    check_in(restic, id, &std::env::temp_dir(), live_store)
}

fn check_in(restic: &Restic, id: Option<&str>, parent: &Path, live_store: &Path) -> Result<()> {
    let parent = parent
        .canonicalize()
        .with_context(|| format!("reading {}", parent.display()))?;
    if parent.starts_with(Store::at(live_store).root()) {
        bail!("TMPDIR is inside the configured store; choose a temporary directory outside it");
    }
    restic.check_version()?;
    let snapshot = restic.snapshot(id)?;
    let from = snapshot.store_path()?;
    restore_staged(restic, &snapshot, from, &parent, |_| Ok(()))??;
    say!(
        "snapshot {} ({}:{from}) restores, and its store verifies; deleted the restored copy",
        snapshot.short(),
        snapshot.hostname,
    );
    Ok(())
}

/// A new, private temporary directory, deleted when dropped.
struct RestoreDir(PathBuf);

impl RestoreDir {
    fn create(parent: &Path) -> Result<Self> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|e| anyhow!("no random numbers: {e}"))?;
        let path = parent.join(format!(
            ".castle-restore-{:032x}",
            u128::from_le_bytes(random)
        ));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .create(&path)
            .with_context(|| format!("creating {}", path.display()))?;
        let dir = Self(path);
        // The creation mode is masked by the umask.
        store::make_private(&dir.0, 0o700)?;
        Ok(dir)
    }

    fn close(self) -> Result<()> {
        remove_all(&self.0).with_context(|| format!("deleting {}", self.0.display()))
    }

    /// Delete it while something may still write into it: try again for a
    /// few seconds. Dropping it then says if that failed.
    fn delete_now(&self) {
        for _ in 0..50 {
            if remove_all(&self.0).is_ok() && !self.0.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

impl Drop for RestoreDir {
    fn drop(&mut self) {
        if let Err(e) = remove_all(&self.0) {
            say!(
                "warning: could not delete {}: {e}; delete it yourself, it may hold a copy of the store",
                self.0.display()
            );
        }
    }
}

fn remove_all(dir: &Path) -> std::io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        #[cfg(unix)]
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            // On failure, restic may have applied read-only directory modes
            // before Castle could normalize them.
            make_dirs_removable(dir)?;
            fs::remove_dir_all(dir)
        }
        r => r,
    }
}

#[cfg(unix)]
fn make_dirs_removable(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            make_dirs_removable(&entry.path())?;
        }
    }
    Ok(())
}

#[derive(Debug)]
pub struct Interrupted;

impl std::fmt::Display for Interrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("restore interrupted")
    }
}

impl std::error::Error for Interrupted {}

#[cfg(unix)]
type StopSignal = libc::c_int;
#[cfg(not(unix))]
type StopSignal = ();

fn process_runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting the command runtime")
}

/// Signals to stop: Ctrl-C, SIGTERM, SIGHUP. Listening, castle no longer
/// dies of them, so it can stop what it runs and clean up first.
struct Stop {
    #[cfg(unix)]
    signals: [tokio::signal::unix::Signal; 3],
}

impl Stop {
    fn listen() -> Result<Stop> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            Ok(Stop {
                signals: [
                    signal(SignalKind::interrupt())?,
                    signal(SignalKind::terminate())?,
                    signal(SignalKind::hangup())?,
                ],
            })
        }
        #[cfg(not(unix))]
        Ok(Stop {})
    }

    /// The next signal to stop.
    async fn next(&mut self) -> StopSignal {
        #[cfg(unix)]
        {
            let [int, term, hup] = &mut self.signals;
            tokio::select! {
                _ = int.recv() => libc::SIGINT,
                _ = term.recv() => libc::SIGTERM,
                _ = hup.recv() => libc::SIGHUP,
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

/// How long a command told to stop gets before it is killed, unless a
/// second signal comes first. restic uses it to remove its repository lock,
/// which over a slow connection takes a while.
const GRACE: std::time::Duration = std::time::Duration::from_secs(30);

/// Run `cmd`, and wait for it to exit even when castle is told to stop, so
/// the caller can safely release the store lock or delete what it wrote.
/// Returns its status, and whether castle was told to stop.
async fn run_child(cmd: Command, stop: &mut Stop) -> Result<(ExitStatus, bool)> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let mut child = tokio::process::Command::from(cmd)
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("running {program}"))?;
    let (status, stopped) = tokio::select! {
        biased;
        signal = stop.next() => (stop_child(&mut child, signal, stop, &program).await, true),
        result = child.wait() => (result, false),
    };
    Ok((
        status.with_context(|| format!("waiting for {program}"))?,
        stopped,
    ))
}

/// Pass `signal` on to `child` (which a Ctrl-C at the terminal reached
/// already), and wait for it to exit: at most `GRACE`, or until the next
/// signal; then kill it.
async fn stop_child(
    child: &mut tokio::process::Child,
    signal: StopSignal,
    stop: &mut Stop,
    program: &str,
) -> std::io::Result<ExitStatus> {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: pid is the ID of the child we have not yet reaped.
        unsafe { libc::kill(pid as libc::pid_t, signal) };
        say!("waiting for {program} to stop; Ctrl-C again to kill it");
        tokio::select! {
            status = child.wait() => return status,
            _ = stop.next() => {}
            _ = tokio::time::sleep(GRACE) => {}
        }
    }
    #[cfg(not(unix))]
    let _ = (signal, stop, program);
    child.start_kill()?;
    child.wait().await
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::ingest::tests::{opts, setup};
    use crate::test_script::write_script;

    fn restic(exe: &Path) -> Restic {
        Restic {
            exe: exe.to_path_buf(),
            repository: None,
            password_command: None,
        }
    }

    fn snapshot(id: &str, host: &str, paths: &[&str]) -> Snapshot {
        Snapshot {
            id: id.to_string(),
            short_id: id[..4].to_string(),
            paths: paths.iter().map(|p| p.to_string()).collect(),
            hostname: host.to_string(),
        }
    }

    #[test]
    fn the_newest_snapshot_is_picked() {
        let json = r#"[
            {"id":"aaaa1111","short_id":"aaaa","time":"2024-05-01T12:00:00+02:00",
             "paths":["/home/sam/store"],"hostname":"laptop","tags":["castle"]},
            {"id":"cccc3333","short_id":"cccc","time":"2024-05-01T11:00:00Z",
             "paths":["/srv/castle"],"hostname":"nas","tags":["castle"],"program_version":"x"},
            {"id":"bbbb2222","short_id":"bbbb","time":"2024-05-01T11:30:00Z",
             "paths":["/home/sam/store"],"hostname":"laptop","tags":["castle"]}
        ]"#;
        let snapshots: Vec<Snapshot> = serde_json::from_str(json).unwrap();
        let s = pick(snapshots, None).unwrap();
        assert_eq!(s.id, "bbbb2222");
        assert_eq!(s.store_path().unwrap(), "/home/sam/store");
        // An ID asked for is taken as restic found it.
        let s = pick(
            vec![snapshot("cccc3333", "nas", &["/srv/castle"])],
            Some("cccc"),
        )
        .unwrap();
        assert_eq!(s.store_path().unwrap(), "/srv/castle");
        let e = pick(Vec::new(), Some("dddd")).unwrap_err().to_string();
        assert!(e.contains("no snapshot dddd"), "{e}");
        let e = pick(Vec::new(), None).unwrap_err().to_string();
        assert!(e.contains("no snapshot tagged `castle`"), "{e}");
    }

    #[test]
    fn the_store_path_must_be_unambiguous() {
        let two = snapshot("aaaa1111", "h", &["/a", "/b"]);
        let e = two.store_path().unwrap_err().to_string();
        assert!(
            e.contains("2 paths (/a, /b)") && e.contains("--snapshot"),
            "{e}"
        );
        let none = snapshot("aaaa1111", "h", &[]);
        assert!(none.store_path().is_err());
        let relative = snapshot("aaaa1111", "h", &["store"]);
        assert!(relative.store_path().is_err());
    }

    #[test]
    fn restic_must_be_0_17_or_later() {
        for ok in [
            "restic 0.17.0 compiled with go1.22.5 on linux/amd64",
            "restic 0.18.1-dev (compiled manually) compiled with go1.24 on darwin/arm64",
            "restic 1.0.0 compiled with go1.30 on linux/arm64\n",
        ] {
            check_version(ok).unwrap();
        }
        let e = check_version("restic 0.16.4 compiled with go1.22.2 on linux/amd64")
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("needs restic 0.17 or later") && e.contains("0.16"),
            "{e}"
        );
        let e = check_version("something else").unwrap_err().to_string();
        assert!(e.contains("cannot tell restic's version"), "{e}");
    }

    #[test]
    fn backup_excludes_derived_files_and_escapes_the_path() {
        let args = backup_args(Path::new("/x/my [old]*store"), &["--dry-run".into()]);
        let args: Vec<&str> = args.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            [
                "backup",
                "--tag",
                "castle",
                "--exclude",
                "/x/my \\[old\\]\\*store/tmp",
                "--exclude",
                "/x/my \\[old\\]\\*store/index.sqlite*",
                "--exclude",
                "/x/my \\[old\\]\\*store/index.rebuilding",
                "--exclude",
                "/x/my \\[old\\]\\*store/.castle-write-test-*",
                "--dry-run",
                "/x/my [old]*store",
            ]
        );
    }

    /// A fake restic that writes its arguments, one per line, to `args`
    /// next to it, then runs `body`.
    fn fake(dir: &Path, body: &str) -> PathBuf {
        let exe = dir.join("restic");
        write_script(
            &exe,
            &format!(
                "#!/bin/sh\nhere=$(dirname \"$0\")\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done \
                 >> \"$here/args\"\n{body}\n"
            ),
        );
        exe
    }

    #[test]
    fn backup_holds_the_lock_while_restic_runs() {
        let (dir, store, _conn) = setup("backup-lock");
        let exe = fake(
            &dir,
            r#"touch "$here/started"
n=0
while [ ! -e "$here/go" ] && [ $n -lt 200 ]; do sleep 0.05; n=$((n+1)); done
exit 3"#,
        );
        let mut r = restic(&exe);
        r.repository = Some("sftp:nas:/srv/restic".into());
        r.password_command = Some("pass show restic".into());
        let root = store.root().to_path_buf();
        let running = std::thread::spawn(move || backup(&root, &r, &["--one-file-system".into()]));
        let mut waited = 0;
        while !dir.join("started").exists() {
            assert!(waited < 200, "restic did not start");
            std::thread::sleep(std::time::Duration::from_millis(50));
            waited += 1;
        }
        // Ingests and removals wait; reads do not.
        let e = store
            .try_lock_exclusive()
            .err()
            .expect("the store is locked");
        assert!(e.is::<store::Busy>(), "{e:#}");
        drop(store.try_lock_shared().unwrap());
        fs::write(dir.join("go"), "").unwrap();
        assert_eq!(running.join().unwrap().unwrap(), 3);
        // Released. A process another test thread forked while backup held
        // the lock keeps a copy of it until it execs, so allow a moment.
        let mut waited = 0;
        while let Err(e) = store.try_lock_exclusive() {
            assert!(e.is::<store::Busy>(), "{e:#}");
            assert!(waited < 100, "backup did not release the lock");
            std::thread::sleep(std::time::Duration::from_millis(50));
            waited += 1;
        }

        let args = fs::read_to_string(dir.join("args")).unwrap();
        let root = store.root().display().to_string();
        let mut want = vec![
            "--repo",
            "sftp:nas:/srv/restic",
            "--password-command",
            "pass show restic",
            "backup",
            "--tag",
            "castle",
        ]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        for p in store::not_backed_up() {
            want.push("--exclude".into());
            want.push(format!(
                "{}/{p}",
                literal_pattern(Path::new(&root)).to_str().unwrap()
            ));
        }
        want.push("--one-file-system".into());
        want.push(root);
        assert_eq!(args.lines().collect::<Vec<_>>(), want);
    }

    /// A fake restic of `version` that restores the store at `from` (with
    /// `body` run after the copy, in the target).
    fn fake_restorer(dir: &Path, version: &str, from: &Path, body: &str) -> PathBuf {
        let snapshots = format!(
            r#"[{{"id":"abcd1234ef","short_id":"abcd1234","time":"2024-05-01T12:00:00Z","paths":[{:?}],"hostname":"old","tags":["castle"]}}]"#,
            from.to_str().unwrap()
        );
        fs::write(dir.join("snapshots.json"), snapshots).unwrap();
        fake(
            dir,
            &format!(
                r#"case "$1" in
version) echo "restic {version} compiled with go1.22 on linux/amd64" ;;
snapshots) cat "$here/snapshots.json" ;;
restore)
    [ "$2" = "abcd1234ef:{from}" ] || exit 9
    target=$4
    cp -R "{from}/." "$target/" || exit 8
    cd "$target" && rm -rf tmp index.sqlite* && {{ {body}
    }} ;;
*) exit 7 ;;
esac"#,
                from = from.display()
            ),
        )
    }

    #[test]
    fn restore_refuses_a_target_that_is_not_empty() {
        let (dir, store, _conn) = setup("restore-refuse");
        let exe = fake_restorer(&dir, "0.17.0", store.root(), "true");
        let r = restic(&exe);
        let empty = dir.join("empty");
        fs::create_dir(&empty).unwrap();
        let link = dir.join("link");
        std::os::unix::fs::symlink(&empty, &link).unwrap();
        for target in [
            store.root().to_path_buf(),
            dir.join("src/a/note.txt"),
            link.join("."),
        ] {
            let e = restore(&r, &target, None).unwrap_err().to_string();
            assert!(e.contains("is not an empty directory"), "{e}");
        }
        // restic was never run.
        assert!(!dir.join("args").exists());
        // Too old a restic: nothing is restored.
        let old = dir.join("old");
        fs::create_dir(&old).unwrap();
        let exe = fake_restorer(&old, "0.16.4", store.root(), "true");
        let e = restore(&restic(&exe), &dir.join("new"), None).unwrap_err();
        assert!(e.to_string().contains("0.17 or later"), "{e:#}");
        assert!(!dir.join("new").exists());
    }

    #[test]
    fn restore_refuses_a_destination_populated_during_restore() {
        let (dir, store, _conn) = setup("restore-target-race");
        let target = dir.join("destination");
        let exe = fake_restorer(
            &dir,
            "0.17.0",
            store.root(),
            r#"mkdir "$here/destination" && echo "keep this" > "$here/destination/note""#,
        );
        let err = restore(&restic(&exe), &target, None).unwrap_err();
        assert!(
            err.to_string().contains("not an empty directory"),
            "{err:#}"
        );
        assert_eq!(
            fs::read_to_string(target.join("note")).unwrap(),
            "keep this\n"
        );
        assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
        assert!(!fs::read_dir(&dir).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".castle-restore-")
        }));
    }

    #[test]
    fn restore_makes_a_private_verified_store() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, store, mut conn) = setup("restore");
        crate::ingest::ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let exe = fake_restorer(&dir, "0.18.1", store.root(), "chmod -R a+rwX .");
        let target = dir.join("new/machine/store");
        fs::create_dir_all(&target).unwrap();
        restore(&restic(&exe), &target, None).unwrap();
        let restored = Store::open(&target).unwrap();
        assert_eq!(
            restored.list_blobs().unwrap().blobs,
            store.list_blobs().unwrap().blobs
        );
        for entry in walkdir::WalkDir::new(&target) {
            let entry = entry.unwrap();
            let mode = if entry.file_type().is_dir() {
                0o700
            } else if entry.path().starts_with(target.join("blobs")) {
                0o400
            } else {
                0o600
            };
            assert_eq!(
                entry.metadata().unwrap().permissions().mode() & 0o7777,
                mode,
                "{}",
                entry.path().display()
            );
        }
        assert!(restored.index_path().exists());
    }

    #[test]
    fn check_deletes_its_copy_whatever_happens() {
        let (dir, store, mut conn) = setup("restore-check");
        crate::ingest::ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let parent = dir.join("tmpdir");
        fs::create_dir(&parent).unwrap();
        let empty = || fs::read_dir(&parent).unwrap().next().is_none();

        let ok = dir.join("ok");
        fs::create_dir(&ok).unwrap();
        let exe = fake_restorer(&ok, "0.17.0", store.root(), "true");
        check_in(&restic(&exe), None, &parent, store.root()).unwrap();
        assert!(empty());
        assert!(!store.root().join("tmp").read_dir().unwrap().any(|_| true));

        // restic fails halfway.
        let failing = dir.join("failing");
        fs::create_dir(&failing).unwrap();
        let exe = fake_restorer(&failing, "0.17.0", store.root(), "chmod -R a-w .; exit 1");
        assert!(check_in(&restic(&exe), None, &parent, store.root()).is_err());
        assert!(empty());

        // The restored store does not verify: a blob is damaged.
        let corrupt = dir.join("corrupt");
        fs::create_dir(&corrupt).unwrap();
        let exe = fake_restorer(
            &corrupt,
            "0.17.0",
            store.root(),
            "for f in blobs/*/*/*; do chmod u+w \"$f\"; echo x >> \"$f\"; break; done",
        );
        let e = check_in(&restic(&exe), None, &parent, store.root()).unwrap_err();
        assert!(e.to_string().contains("problems"), "{e:#}");
        assert!(empty());
        // A restore keeps it, but fails: it may be repaired.
        let target = dir.join("unverified");
        let e = restore(&restic(&exe), &target, None).unwrap_err();
        assert!(format!("{e:#}").contains("but it has problems"), "{e:#}");
        assert_eq!(
            Store::open(&target).unwrap().list_blobs().unwrap().blobs,
            store.list_blobs().unwrap().blobs
        );
        assert!(!fs::read_dir(&dir).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".castle-restore-")
        }));

        let symlink = dir.join("symlink");
        fs::create_dir(&symlink).unwrap();
        let exe = fake_restorer(&symlink, "0.17.0", store.root(), r#"ln -s "$here" tmp"#);
        let e = check_in(&restic(&exe), None, &parent, store.root()).unwrap_err();
        assert!(e.to_string().contains("unexpected file type"), "{e:#}");
        assert!(empty());

        // The snapshot holds something else than a store.
        let other = dir.join("other");
        fs::create_dir(&other).unwrap();
        let exe = fake_restorer(&other, "0.17.0", &dir.join("src"), "true");
        let e = check_in(&restic(&exe), None, &parent, store.root()).unwrap_err();
        assert!(e.to_string().contains("holds no castle store"), "{e:#}");
        assert!(empty());
    }
}
