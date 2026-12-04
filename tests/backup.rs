//! `castle backup` and `castle restore`: the real binary with a fake
//! `restic` that records its arguments, and a real backup and restore when
//! restic is installed (skipped where it is not, but for Linux in CI, which
//! installs it).

#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use wait_timeout::ChildExt;

#[path = "../src/test_script.rs"]
mod test_script;

const CASTLE: &str = env!("CARGO_BIN_EXE_castle");

fn clear_restic_env(cmd: &mut Command) {
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("RESTIC_") {
            cmd.env_remove(key);
        }
    }
}

/// A temporary directory, removed when dropped.
struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Dir {
    /// With made-up files in `src/` ingested into the store `store`.
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("castle-backup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("bin")).unwrap();
        let d = Dir(dir.canonicalize().unwrap());
        fs::write(d.path("src/note.txt"), "the quick brown fox").unwrap();
        fs::write(d.path("src/lease.txt"), "a made-up lease agreement").unwrap();
        d
    }

    fn path(&self, p: &str) -> PathBuf {
        self.0.join(p)
    }

    /// castle with `env` and no config file but `config`, nor any of the
    /// user's restic settings.
    fn castle_command(
        &self,
        config: Option<&Path>,
        args: &[&str],
        env: &[(&str, &Path)],
    ) -> Command {
        let mut cmd = Command::new(CASTLE);
        cmd.args(args)
            .env("CASTLE_CONFIG", config.unwrap_or(Path::new("/dev/null")))
            .env_remove("CASTLE_STORE");
        clear_restic_env(&mut cmd);
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd
    }

    fn castle(&self, config: Option<&Path>, args: &[&str], env: &[(&str, &Path)]) -> Output {
        self.castle_command(config, args, env).output().unwrap()
    }

    /// castle on `store`, which must succeed.
    fn ok(&self, store: &Path, args: &[&str], env: &[(&str, &Path)]) -> String {
        let mut all = vec!["--store", store.to_str().unwrap()];
        all.extend(args);
        let out = self.castle(None, &all, env);
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        String::from_utf8(out.stdout).unwrap()
    }

    /// A fake restic in `bin/` that appends its arguments, one per line, to
    /// `args`, then skips the global options and runs `body` (`$1` is the
    /// restic command).
    fn fake_restic(&self, body: &str) -> PathBuf {
        let exe = self.path("bin/restic");
        test_script::write_script(
            &exe,
            &format!(
                r#"#!/bin/sh
here=$(dirname "$0")/..
for a in "$@"; do printf '%s\n' "$a"; done >> "$here/args"
while case "$1" in --repo|--password-command) true ;; *) false ;; esac; do shift 2; done
{body}
"#
            ),
        );
        exe
    }

    fn args(&self) -> Vec<String> {
        fs::read_to_string(self.path("args"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn blobs(store: &Path) -> Vec<String> {
    let mut found: Vec<String> = walkdir::WalkDir::new(store.join("blobs"))
        .into_iter()
        .map(|e| e.unwrap())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    found.sort();
    found
}

#[test]
fn backup_runs_restic_with_the_config_and_passes_args_on() {
    let d = Dir::new("args");
    let store = d.path("store");
    d.ok(&store, &["ingest", d.path("src").to_str().unwrap()], &[]);
    let exe = d.fake_restic("exit 7");
    let config = d.path("config.toml");
    fs::write(
        &config,
        format!(
            "[tools]\nrestic = {:?}\n[backup]\nrepository = \"sftp:nas:/srv/restic\"\n\
             password_command = \"pass show restic\"\n",
            exe.to_str().unwrap()
        ),
    )
    .unwrap();
    let s = store.to_str().unwrap();
    let out = d.castle(
        Some(&config),
        &[
            "--store",
            s,
            "backup",
            "--",
            "--host",
            "laptop",
            "--dry-run",
        ],
        &[],
    );
    // restic's exit status.
    assert_eq!(out.status.code(), Some(7), "{}", stderr(&out));
    let mut want = vec![
        "--repo",
        "sftp:nas:/srv/restic",
        "--password-command",
        "pass show restic",
        "backup",
        "--tag",
        "castle",
    ];
    let excludes = [
        format!("{s}/tmp"),
        format!("{s}/index.sqlite*"),
        format!("{s}/index.rebuilding"),
        format!("{s}/.castle-write-test-*"),
    ];
    for e in &excludes {
        want.extend(["--exclude", e]);
    }
    want.extend(["--host", "laptop", "--dry-run", s]);
    assert_eq!(d.args(), want);

    // `castle config` shows the settings.
    let out = d.castle(Some(&config), &["config"], &[]);
    let shown = String::from_utf8_lossy(&out.stdout);
    assert!(
        shown.contains("backup.repository       = \"sftp:nas:/srv/restic\"  # file, line 4")
            && shown.contains("tools.restic"),
        "{shown}"
    );

    d.fake_restic("kill -TERM $$");
    let out = d.castle(Some(&config), &["--store", s, "backup"], &[]);
    assert_eq!(out.status.code(), Some(143), "{}", stderr(&out));
}

#[test]
fn backup_holds_the_store_lock_until_interrupted_restic_exits() {
    let d = Dir::new("interrupt-backup");
    let store = d.path("store");
    d.ok(&store, &["ingest", d.path("src").to_str().unwrap()], &[]);
    let exe = d.fake_restic(
        r#"trap 'touch "$here/stopping"; until [ -e "$here/proceed" ]; do sleep 0.05; done; exit 7' TERM
touch "$here/started"
while :; do sleep 0.05; done"#,
    );
    let config = d.path("config.toml");
    fs::write(
        &config,
        format!("[tools]\nrestic = {:?}\n", exe.to_str().unwrap()),
    )
    .unwrap();
    let mut child = d
        .castle_command(
            Some(&config),
            &["--store", store.to_str().unwrap(), "backup"],
            &[],
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_for_file(&mut child, &d.path("started"));
    // SAFETY: signal the castle child just started by this test.
    let sent = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    assert_eq!(sent, 0);
    wait_for_file(&mut child, &d.path("stopping"));
    let lock = fs::OpenOptions::new()
        .write(true)
        .open(store.join("lock"))
        .unwrap();
    let while_stopping = lock.try_lock();
    fs::write(d.path("proceed"), "").unwrap();
    let status = wait_for_exit(&mut child);
    assert!(matches!(
        while_stopping,
        Err(std::fs::TryLockError::WouldBlock)
    ));
    assert_eq!(status.code(), Some(7));
    lock.try_lock().unwrap();
}

#[test]
fn a_missing_restic_is_reported() {
    let d = Dir::new("missing");
    let store = d.path("store");
    d.ok(&store, &["ingest", d.path("src").to_str().unwrap()], &[]);
    let empty = d.path("empty");
    fs::create_dir(&empty).unwrap();
    for args in [&["backup"][..], &["restore", "--check"], &["restore", "x"]] {
        let mut all = vec!["--store", store.to_str().unwrap()];
        all.extend(args);
        let out = d.castle(None, &all, &[("PATH", &empty)]);
        let err = stderr(&out);
        assert!(
            !out.status.success()
                && err.contains("`restic` not found")
                && err.contains("tools.restic"),
            "{args:?}: {err}"
        );
    }
}

/// A fake restic with one snapshot, of `from`, which `restore` copies (less
/// what `backup` leaves out). `version` is the restic version it reports.
fn restorer(d: &Dir, from: &Path, version: &str) {
    fs::write(
        d.path("snapshots.json"),
        format!(
            r#"[{{"id":"0123456789abcdef","short_id":"01234567","time":"2024-05-01T12:00:00+02:00","paths":[{:?}],"hostname":"old-laptop","tags":["castle"]}}]"#,
            from.to_str().unwrap()
        ),
    )
    .unwrap();
    d.fake_restic(&format!(
        r#"case "$1" in
version) echo "restic {version} compiled with go1.22 on linux/amd64" ;;
snapshots) cat "$here/snapshots.json" ;;
restore)
    [ "$2" = "0123456789abcdef:{from}" ] && [ "$3" = --target ] || exit 9
    cp -R "{from}/." "$4/" && cd "$4" && rm -rf tmp index.sqlite* ;;
*) exit 2 ;;
esac"#,
        from = from.display()
    ));
}

#[test]
fn restore_onto_a_new_machine() {
    let d = Dir::new("restore");
    let old = d.path("old/store");
    d.ok(&old, &["ingest", d.path("src").to_str().unwrap()], &[]);
    restorer(&d, &old, "0.17.0");
    let path = format!(
        "{}:{}",
        d.path("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let path = Path::new(&path);

    // The configured store (here --store) is the target by default.
    let new = d.path("new/home/castle/store");
    let out = d.castle(
        None,
        &["--store", new.to_str().unwrap(), "restore"],
        &[("PATH", path)],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("restored 01234567 into"),
        "{}",
        stderr(&out)
    );
    assert_eq!(blobs(&new), blobs(&old));
    let hits = d.ok(&new, &["find", "lease", "--hashes"], &[]);
    assert_eq!(hits.lines().count(), 1);
    d.ok(&new, &["verify", "--full"], &[]);

    // Never into a store or a directory with anything in it.
    let before = d.args().len();
    for target in [&new, &d.path("src")] {
        let out = d.castle(
            None,
            &["restore", target.to_str().unwrap()],
            &[("PATH", path)],
        );
        let err = stderr(&out);
        assert!(
            !out.status.success() && err.contains("not an empty directory"),
            "{err}"
        );
    }
    assert_eq!(d.args().len(), before, "restic was run");
    // --check restores elsewhere.
    let out = d.castle(None, &["restore", "--check", "x"], &[("PATH", path)]);
    assert!(!out.status.success() && stderr(&out).contains("cannot be used with"));

    // --check: into $TMPDIR, deleted afterwards.
    let tmp = d.path("tmpdir");
    fs::create_dir(&tmp).unwrap();
    let out = d.castle(
        None,
        &["restore", "--check", "--snapshot", "0123456789abcdef"],
        &[("PATH", path), ("TMPDIR", &tmp)],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("01234567 (old-laptop:"),
        "{}",
        stderr(&out)
    );
    assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0);
    let args = d.args();
    assert!(
        args.windows(4)
            .any(|w| w == ["snapshots", "--json", "--", "0123456789abcdef"]),
        "{args:?}"
    );
    let out = d.castle(
        None,
        &["--store", new.to_str().unwrap(), "restore", "--check"],
        &[("PATH", path), ("TMPDIR", &new.join("tmp"))],
    );
    assert!(
        !out.status.success() && stderr(&out).contains("TMPDIR is inside the configured store"),
        "{}",
        stderr(&out)
    );

    // Too old a restic for `restore ID:PATH`.
    restorer(&d, &old, "0.16.4");
    let out = d.castle(
        None,
        &["restore", d.path("newer").to_str().unwrap()],
        &[("PATH", path)],
    );
    let err = stderr(&out);
    assert!(
        !out.status.success() && err.contains("restic 0.17 or later"),
        "{err}"
    );
    assert!(!d.path("newer").exists());
}

#[test]
fn interrupted_check_stops_restic_and_cleans_up() {
    let d = Dir::new("interrupt");
    let tmp = d.path("tmpdir");
    fs::create_dir(&tmp).unwrap();
    fs::write(
        d.path("snapshots.json"),
        r#"[{"id":"0123456789abcdef","paths":["/old/store"]}]"#,
    )
    .unwrap();
    d.fake_restic(
        r#"case "$1" in
version) echo "restic 0.17.0" ;;
snapshots) cat "$here/snapshots.json" ;;
restore)
    echo "partially restored" > "$4/note"
    chmod a-w "$4"
    # Told to stop, it does not.
    trap 'touch "$here/told"' INT
    echo "$$" > "$here/restic.pid"
    while :; do sleep 0.05; done ;;
*) exit 1 ;;
esac"#,
    );
    let path = format!(
        "{}:{}",
        d.path("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut child = d
        .castle_command(
            None,
            &[
                "--store",
                d.path("unused").to_str().unwrap(),
                "restore",
                "--check",
            ],
            &[("PATH", Path::new(&path)), ("TMPDIR", &tmp)],
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid_file = d.path("restic.pid");
    wait_for_file(&mut child, &pid_file);
    // castle passes Ctrl-C on to restic; a second one kills it.
    for told in [d.path("told"), d.path("restic.pid")] {
        // SAFETY: signal the castle child just started by this test.
        let sent = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGINT) };
        assert_eq!(sent, 0);
        wait_for_file(&mut child, &told);
    }
    assert_eq!(wait_for_exit(&mut child).code(), Some(130));
    let pid = fs::read_to_string(pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // SAFETY: signal 0 only checks whether the fake restic process still exists.
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0);
}

fn wait_for_file(child: &mut std::process::Child, path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        if child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("fake restic did not create {}", path.display());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn wait_for_exit(child: &mut std::process::Child) -> std::process::ExitStatus {
    if let Some(status) = child.wait_timeout(Duration::from_secs(10)).unwrap() {
        return status;
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("castle did not exit after being interrupted");
}

/// Whether restic is installed, and new enough; in CI on Linux it must be.
fn has_restic() -> bool {
    let version = Command::new("restic").arg("version").output().ok();
    let supported = version.as_ref().is_some_and(|out| {
        if !out.status.success() {
            return false;
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut parts = stdout.split_whitespace().nth(1).unwrap_or("").split('.');
        match (parts.next(), parts.next()) {
            (Some(major), Some(minor)) => {
                major.parse::<u64>().unwrap_or(0) > 0 || minor.parse::<u64>().unwrap_or(0) >= 17
            }
            _ => false,
        }
    });
    if !supported && std::env::var_os("CI").is_some() && cfg!(target_os = "linux") {
        panic!("restic 0.17 or newer must be installed in CI");
    }
    supported
}

#[test]
fn backup_and_restore_with_restic() {
    if !has_restic() {
        eprintln!("restic 0.17 or newer unavailable; skipping");
        return;
    }
    let d = Dir::new("restic");
    // Glob characters and a space in the store's path.
    let store = d.path("my [old]* store");
    d.ok(&store, &["ingest", d.path("src").to_str().unwrap()], &[]);
    let first_blobs = blobs(&store);
    let hash = &first_blobs[0];
    let ocr = format!("ocr/{}/{}/{hash}", &hash[..2], &hash[2..4]);
    fs::create_dir_all(store.join(&ocr).parent().unwrap()).unwrap();
    fs::write(store.join(&ocr), "made-up OCR text").unwrap();
    let transient = [
        "tmp/partial",
        "index.sqlite.new",
        "index.rebuilding",
        ".castle-write-test-sample",
    ];
    for path in transient {
        fs::write(store.join(path), "sample").unwrap();
    }
    let (repo, cache) = (d.path("repo"), d.path("cache"));
    let password = d.path("password");
    fs::write(&password, "made-up password\n").unwrap();
    let env = [
        ("RESTIC_REPOSITORY", repo.as_path()),
        ("RESTIC_PASSWORD_FILE", password.as_path()),
        ("RESTIC_CACHE_DIR", cache.as_path()),
    ];
    let restic = |args: &[&str]| -> String {
        let mut cmd = Command::new("restic");
        cmd.args(args);
        clear_restic_env(&mut cmd);
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "restic {args:?}: {}", stderr(&out));
        String::from_utf8(out.stdout).unwrap()
    };
    restic(&["init"]);
    d.ok(
        &store,
        &["backup", "--", "--quiet", "--host", "old-laptop"],
        &env,
    );
    let snapshots: serde_json::Value =
        serde_json::from_str(&restic(&["snapshots", "--json", "--tag", "castle"])).unwrap();
    let first = snapshots[0]["id"].as_str().unwrap().to_string();

    // Derived and transient files are left out; the rest is in.
    let listed = restic(&["ls", "latest"]);
    let s = store.to_str().unwrap();
    for out in ["index.sqlite", "tmp"].into_iter().chain(transient) {
        assert!(!listed.contains(&format!("{s}/{out}")), "{listed}");
    }
    for kept in ["castle-store.json", "log", "blobs", &ocr] {
        assert!(listed.contains(&format!("{s}/{kept}")), "{listed}");
    }

    // A later backup has more; restore takes the newest.
    for path in transient {
        fs::remove_file(store.join(path)).unwrap();
    }
    fs::create_dir(d.path("more")).unwrap();
    fs::write(d.path("more/new.txt"), "a made-up invoice").unwrap();
    d.ok(&store, &["ingest", d.path("more").to_str().unwrap()], &[]);
    d.ok(
        &store,
        &["backup", "--", "--quiet", "--host", "old-desktop"],
        &env,
    );

    let mut restore_env = env.to_vec();
    restore_env.push(("RESTIC_HOST", Path::new("new-laptop")));
    let new = d.path("restored/store");
    d.ok(&new, &["restore"], &restore_env);
    assert_eq!(blobs(&new), blobs(&store));
    assert_eq!(
        fs::read_to_string(new.join(&ocr)).unwrap(),
        "made-up OCR text"
    );
    d.ok(&new, &["verify", "--full"], &[]);
    assert_eq!(
        d.ok(&new, &["find", "invoice", "--hashes"], &[])
            .lines()
            .count(),
        1
    );

    // An older snapshot, by its ID.
    let older = d.path("older");
    d.ok(&older, &["restore", "--snapshot", &first], &env);
    assert_eq!(blobs(&older), first_blobs);

    // --check leaves nothing behind.
    let tmp = d.path("tmpdir");
    fs::create_dir(&tmp).unwrap();
    restore_env.push(("TMPDIR", tmp.as_path()));
    d.ok(&store, &["restore", "--check"], &restore_env);
    assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0);
    // restic's cache holds the repository's files as they are there:
    // encrypted, nothing of the store readable.
    for entry in walkdir::WalkDir::new(&cache) {
        let entry = entry.unwrap();
        if entry.file_type().is_file() {
            let bytes = fs::read(entry.path()).unwrap();
            for plain in [&b"castle-store.json"[..], b"made-up"] {
                assert!(
                    !bytes.windows(plain.len()).any(|w| w == plain),
                    "{} holds plain text",
                    entry.path().display()
                );
            }
        }
    }
}
