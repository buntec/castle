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
use std::process::{Command, Stdio};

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
    let mut cmd = command(&store);
    let status = cmd
        .status()
        .with_context(|| format!("running {}", cmd.get_program().to_string_lossy()))?;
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
        cmd.args(["snapshots", "--json"]);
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
#[derive(Debug, Clone, Deserialize)]
struct Snapshot {
    id: String,
    #[serde(default)]
    short_id: String,
    time: String,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    hostname: String,
}

impl Snapshot {
    fn short(&self) -> &str {
        if self.short_id.is_empty() {
            &self.id[..self.id.len().min(8)]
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
fn pick(snapshots: Vec<Snapshot>, id: Option<&str>) -> Result<Snapshot> {
    if let Some(id) = id {
        return match <[Snapshot; 1]>::try_from(snapshots) {
            Ok([s]) => Ok(s),
            Err(v) if v.is_empty() => bail!("restic found no snapshot {id}"),
            Err(v) => bail!("{id} names {} snapshots; give a longer ID", v.len()),
        };
    }
    let mut dated = Vec::new();
    for s in snapshots {
        let at = unix_nanos(&s.time)
            .ok_or_else(|| anyhow!("snapshot {}: cannot read its time {:?}", s.short(), s.time))?;
        dated.push((at, s));
    }
    let mut stores: Vec<(&str, &[String])> = dated
        .iter()
        .map(|(_, s)| (s.hostname.as_str(), s.paths.as_slice()))
        .collect();
    stores.sort();
    stores.dedup();
    let newest = dated
        .iter()
        .max_by_key(|(at, _)| *at)
        .map(|(_, s)| s.clone())
        .ok_or_else(|| {
            anyhow!(
                "the repository has no snapshot tagged `{TAG}`: make one with `castle backup`, \
                 or pick another with --snapshot"
            )
        })?;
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

/// An RFC 3339 time (`2024-05-01T12:34:56.123456789+02:00`) as nanoseconds
/// since 1970, to order snapshots taken in different time zones.
fn unix_nanos(time: &str) -> Option<i128> {
    let num = |s: &str| -> Option<i64> {
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse().ok())
            .flatten()
    };
    let (date, rest) = time.split_once(['T', 't', ' '])?;
    let mut d = date.splitn(3, '-');
    let (y, mo, day) = (num(d.next()?)?, num(d.next()?)?, num(d.next()?)?);
    let zone_at = rest.find(['Z', 'z', '+', '-'])?;
    let (clock, zone) = rest.split_at(zone_at);
    let (hms, frac) = clock.split_once('.').unwrap_or((clock, ""));
    let mut t = hms.splitn(3, ':');
    let (h, mi, s) = (num(t.next()?)?, num(t.next()?)?, num(t.next()?)?);
    let mut nanos = 0i128;
    if !frac.is_empty() {
        num(frac)?;
        let digits: String = frac.chars().chain(std::iter::repeat('0')).take(9).collect();
        nanos = digits.parse().ok()?;
    }
    let offset = match zone {
        "Z" | "z" => 0,
        _ => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            let (oh, om) = zone[1..].split_once(':')?;
            sign * (num(oh)? * 3600 + num(om)? * 60)
        }
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&day) {
        return None;
    }
    // Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant).
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + h * 3600 + mi * 60 + s - offset;
    Some(i128::from(secs) * 1_000_000_000 + nanos)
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
    check_empty(target)?;
    restic.check_version()?;
    let snapshot = restic.snapshot(id)?;
    let from = snapshot.store_path()?;
    // Private before restic writes anything into it.
    store::create_dirs_synced(target)?;
    store::make_private(target, 0o700)?;
    let target = target
        .canonicalize()
        .with_context(|| format!("reading {}", target.display()))?;
    restore_into(restic, &snapshot, from, &target).map_err(|e| {
        e.context(format!(
            "{} may hold part of the snapshot: delete it before trying again",
            target.display()
        ))
    })?;
    check_restored(&target)?;
    say!(
        "restored {} into {}; reindexed and verified",
        snapshot.short(),
        target.display()
    );
    Ok(())
}

/// Run `restic restore ID:FROM --target TARGET`.
fn restore_into(restic: &Restic, snapshot: &Snapshot, from: &str, target: &Path) -> Result<()> {
    // restic says which snapshot it restores, from where, to where.
    let mut cmd = restic.command();
    cmd.arg("restore")
        .arg(format!("{}:{from}", snapshot.id))
        .arg("--target")
        .arg(target);
    let mut child = cmd
        .spawn()
        .with_context(|| format!("running {}", restic.exe.display()))?;
    interrupt::set_child(Some(child.id()));
    let status = child.wait();
    interrupt::set_child(None);
    // Stopped by a signal: the handler deletes what was restored and exits.
    interrupt::wait_if_stopping();
    let status = status.context("waiting for restic")?;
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
/// either finds a problem.
fn check_restored(root: &Path) -> Result<()> {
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
    match (reindexed, verified) {
        (Ok(()), Ok(0)) => Ok(()),
        (Ok(()), Ok(n)) => bail!("verify found {n} problems in the restored store"),
        (Err(_), Ok(n)) => bail!(
            "the restored store could not be reindexed (see above); verify found {n} problems"
        ),
        (_, Err(e)) => Err(e.context("verifying the restored store")),
    }
}

/// `castle restore --check`: `restore` into a new temporary directory in
/// `std::env::temp_dir()` ($TMPDIR), deleted afterwards.
pub fn check(restic: &Restic, id: Option<&str>) -> Result<()> {
    check_in(restic, id, &std::env::temp_dir(), true)
}

/// `check`, with the temporary directory in `parent`; with `signals`, also
/// deleted on Ctrl-C.
fn check_in(restic: &Restic, id: Option<&str>, parent: &Path, signals: bool) -> Result<()> {
    restic.check_version()?;
    let snapshot = restic.snapshot(id)?;
    let from = snapshot.store_path()?;
    let dir = CheckDir::create(parent)?;
    if signals {
        interrupt::delete_on_signal(dir.0.clone());
    }
    restore_into(restic, &snapshot, from, &dir.0)?;
    check_restored(&dir.0)?;
    drop(dir);
    say!(
        "snapshot {} ({}:{from}) restores, and its store verifies; deleted the restored copy",
        snapshot.short(),
        snapshot.hostname,
    );
    Ok(())
}

/// A new, private temporary directory, deleted when dropped.
struct CheckDir(PathBuf);

impl CheckDir {
    fn create(parent: &Path) -> Result<CheckDir> {
        let parent = parent
            .canonicalize()
            .with_context(|| format!("reading {}", parent.display()))?;
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        for n in 0..100 {
            let path = parent.join(format!("castle-restore-check-{}-{n}", std::process::id()));
            match builder.create(&path) {
                Ok(()) => {
                    // The mode is masked by the umask; this is not.
                    store::make_private(&path, 0o700)?;
                    return Ok(CheckDir(path));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e).with_context(|| format!("creating {}", path.display())),
            }
        }
        bail!(
            "cannot create a temporary directory in {}",
            parent.display()
        )
    }
}

impl Drop for CheckDir {
    fn drop(&mut self) {
        delete(&self.0);
    }
}

/// Delete `dir` and everything in it, saying so if that fails.
fn delete(dir: &Path) {
    if let Err(e) = remove_all(dir) {
        say!(
            "warning: could not delete {}: {e}; delete it yourself, it holds a copy of the store",
            dir.display()
        );
    }
}

fn remove_all(dir: &Path) -> std::io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// Ctrl-C (and SIGTERM, SIGHUP) during `restore --check`: stop restic and
/// delete the temporary directory before exiting. Best effort: a store being
/// reindexed may still get a file written after it was deleted.
mod interrupt {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    /// The restic running, if any (0 if none).
    static CHILD: AtomicU32 = AtomicU32::new(0);
    /// A signal to stop came; the handler is cleaning up.
    static STOPPING: AtomicBool = AtomicBool::new(false);

    pub fn set_child(pid: Option<u32>) {
        CHILD.store(pid.unwrap_or(0), Ordering::SeqCst);
    }

    /// Once a signal to stop came, never return: the handler exits.
    pub fn wait_if_stopping() {
        while STOPPING.load(Ordering::SeqCst) {
            std::thread::park();
        }
    }

    #[cfg(not(unix))]
    pub fn delete_on_signal(_dir: PathBuf) {}

    /// From now on, a signal to stop deletes `dir` and exits.
    #[cfg(unix)]
    pub fn delete_on_signal(dir: PathBuf) {
        use tokio::signal::unix::{SignalKind, signal};
        let (ready, registered) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                let _ = ready.send(());
                return;
            };
            let stop = rt.block_on(async {
                let kinds = [
                    SignalKind::interrupt(),
                    SignalKind::terminate(),
                    SignalKind::hangup(),
                ];
                let signals: Result<Vec<_>, _> = kinds.into_iter().map(signal).collect();
                let _ = ready.send(());
                let Ok(mut signals) = signals else {
                    return false;
                };
                let [int, term, hup] = &mut signals[..] else {
                    return false;
                };
                tokio::select! {
                    _ = int.recv() => {}
                    _ = term.recv() => {}
                    _ = hup.recv() => {}
                }
                true
            });
            if !stop {
                return;
            }
            STOPPING.store(true, Ordering::SeqCst);
            let pid = CHILD.load(Ordering::SeqCst);
            if pid != 0 {
                // SAFETY: kill(2) on a child process we started.
                unsafe {
                    libc::kill(pid as libc::pid_t, libc::SIGTERM);
                }
            }
            // restic may still be writing for a moment: try again.
            for _ in 0..50 {
                if super::remove_all(&dir).is_ok() && !dir.exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            if dir.exists() {
                super::delete(&dir);
            } else {
                say!("interrupted; deleted {}", dir.display());
            }
            std::process::exit(130);
        });
        let _ = registered.recv();
    }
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

    fn snapshot(id: &str, time: &str, host: &str, paths: &[&str]) -> Snapshot {
        Snapshot {
            id: id.to_string(),
            short_id: id[..4].to_string(),
            time: time.to_string(),
            paths: paths.iter().map(|p| p.to_string()).collect(),
            hostname: host.to_string(),
        }
    }

    #[test]
    fn times_order_across_time_zones() {
        let a = unix_nanos("2024-05-01T12:00:00.5+02:00").unwrap();
        let b = unix_nanos("2024-05-01T10:00:00.4Z").unwrap();
        assert_eq!(a - b, 100_000_000);
        assert_eq!(unix_nanos("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            unix_nanos("2000-03-01T00:00:01-00:30"),
            Some((951_868_800 + 1 + 1800) * 1_000_000_000)
        );
        assert_eq!(
            unix_nanos("2024-12-04T08:43:32.399139123+01:00").unwrap() % 1_000_000_000,
            399_139_123
        );
        for bad in [
            "",
            "2024-05-01",
            "2024-13-01T00:00:00Z",
            "2024-05-01T00:00:00",
        ] {
            assert_eq!(unix_nanos(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_newest_snapshot_is_picked() {
        let json = r#"[
            {"id":"aaaa1111","short_id":"aaaa","time":"2024-05-01T12:00:00+02:00",
             "paths":["/home/sam/store"],"hostname":"laptop","tags":["castle"]},
            {"id":"bbbb2222","short_id":"bbbb","time":"2024-05-01T11:30:00Z",
             "paths":["/home/sam/store"],"hostname":"laptop","tags":["castle"]},
            {"id":"cccc3333","short_id":"cccc","time":"2024-05-01T11:00:00Z",
             "paths":["/srv/castle"],"hostname":"nas","tags":["castle"],"program_version":"x"}
        ]"#;
        let snapshots: Vec<Snapshot> = serde_json::from_str(json).unwrap();
        let s = pick(snapshots.clone(), None).unwrap();
        assert_eq!(s.id, "bbbb2222");
        assert_eq!(s.store_path().unwrap(), "/home/sam/store");
        // An ID asked for is taken as restic found it.
        let s = pick(vec![snapshots[2].clone()], Some("cccc")).unwrap();
        assert_eq!(s.store_path().unwrap(), "/srv/castle");
        let e = pick(Vec::new(), Some("dddd")).unwrap_err().to_string();
        assert!(e.contains("no snapshot dddd"), "{e}");
        let e = pick(Vec::new(), None).unwrap_err().to_string();
        assert!(e.contains("no snapshot tagged `castle`"), "{e}");
        let bad = snapshot("eeee5555", "yesterday", "laptop", &["/s"]);
        assert!(pick(vec![bad], None).is_err());
    }

    #[test]
    fn the_store_path_must_be_unambiguous() {
        let two = snapshot("aaaa1111", "2024-05-01T12:00:00Z", "h", &["/a", "/b"]);
        let e = two.store_path().unwrap_err().to_string();
        assert!(
            e.contains("2 paths (/a, /b)") && e.contains("--snapshot"),
            "{e}"
        );
        let none = snapshot("aaaa1111", "2024-05-01T12:00:00Z", "h", &[]);
        assert!(none.store_path().is_err());
        let relative = snapshot("aaaa1111", "2024-05-01T12:00:00Z", "h", &["store"]);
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
        drop(store.try_lock_exclusive().unwrap());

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
        for target in [store.root().to_path_buf(), dir.join("src/a/note.txt")] {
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
    fn restore_makes_a_private_verified_store() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, store, mut conn) = setup("restore");
        crate::ingest::ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let exe = fake_restorer(&dir, "0.18.1", store.root(), "chmod -R go+rX .");
        let target = dir.join("new/machine/store");
        restore(&restic(&exe), &target, None).unwrap();
        let restored = Store::open(&target).unwrap();
        assert_eq!(
            restored.list_blobs().unwrap().blobs,
            store.list_blobs().unwrap().blobs
        );
        for entry in walkdir::WalkDir::new(&target) {
            let entry = entry.unwrap();
            let mode = entry.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{}", entry.path().display());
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
        check_in(&restic(&exe), None, &parent, false).unwrap();
        assert!(empty());
        assert!(!store.root().join("tmp").read_dir().unwrap().any(|_| true));

        // restic fails halfway.
        let failing = dir.join("failing");
        fs::create_dir(&failing).unwrap();
        let exe = fake_restorer(&failing, "0.17.0", store.root(), "exit 1");
        assert!(check_in(&restic(&exe), None, &parent, false).is_err());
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
        let e = check_in(&restic(&exe), None, &parent, false).unwrap_err();
        assert!(e.to_string().contains("problems"), "{e:#}");
        assert!(empty());

        // The snapshot holds something else than a store.
        let other = dir.join("other");
        fs::create_dir(&other).unwrap();
        let exe = fake_restorer(&other, "0.17.0", &dir.join("src"), "true");
        let e = check_in(&restic(&exe), None, &parent, false).unwrap_err();
        assert!(e.to_string().contains("holds no castle store"), "{e:#}");
        assert!(empty());
    }
}
