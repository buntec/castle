//! `castle replicate HOST:PATH` end to end, with a stand-in for `ssh` on the
//! PATH that runs the command on this machine, as ssh would on the other.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

const CASTLE: &str = env!("CARGO_BIN_EXE_castle");

/// A temporary directory with a fake `ssh` (and `castle`) in `bin/`, removed
/// when dropped.
struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Fixture {
    fn new(name: &str) -> Fixture {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "castle-ssh-{name}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::create_dir_all(dir.join("src")).unwrap();
        let f = Fixture(dir);
        f.script(
            "ssh",
            r#"echo "$*" >> "$(dirname "$0")/../ssh-args"
while [ $# -gt 0 ]; do
    case "$1" in --) shift; break ;; -*) shift ;; *) break ;; esac
done
shift
exec sh -c "$*""#,
        );
        std::os::unix::fs::symlink(CASTLE, f.0.join("bin/castle")).unwrap();
        fs::write(f.0.join("src/note.txt"), "the quick brown fox").unwrap();
        fs::write(f.0.join("src/other.txt"), "something else").unwrap();
        let out = f.castle(&["ingest", f.0.join("src").to_str().unwrap()]);
        assert!(out.status.success(), "{}", stderr(&out));
        f
    }

    fn path(&self, p: &str) -> PathBuf {
        self.0.join(p)
    }

    /// An executable shell script in `bin/`.
    fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.0.join("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// castle with the store `a` and the fake ssh first on the PATH.
    fn castle(&self, args: &[&str]) -> Output {
        self.castle_in(&self.path("a"), args)
    }

    fn castle_in(&self, store: &Path, args: &[&str]) -> Output {
        // No config file of the user's applies.
        self.castle_env(store, args, &[("CASTLE_CONFIG", "/dev/null".as_ref())])
    }

    fn castle_env(&self, store: &Path, args: &[&str], env: &[(&str, &Path)]) -> Output {
        let path = format!(
            "{}:{}",
            self.0.join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut cmd = Command::new(CASTLE);
        cmd.arg("--store")
            .arg(store)
            .args(args)
            .env("PATH", path)
            .env_remove("CASTLE_STORE")
            .env_remove("CASTLE_CONFIG");
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn blobs(store: &Path) -> Vec<String> {
    let mut found: Vec<String> = walk(&store.join("blobs"))
        .into_iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    found.sort();
    found
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}

#[test]
fn the_remote_end_reads_no_config_file() {
    let f = Fixture::new("config");
    // A config file that would break castle, or send it to another store.
    let broken = f.path("xdg/castle/config.toml");
    fs::create_dir_all(broken.parent().unwrap()).unwrap();
    let elsewhere = f.path("elsewhere");
    fs::write(
        &broken,
        format!("store = {:?}\n[serve]\nprot = 1\n", elsewhere),
    )
    .unwrap();
    let fine = f.path("fine.toml");
    fs::write(&fine, "").unwrap();
    let b = f.path("b");
    let to = format!("user@fake:{}", b.display());
    // Here, --config names a good file; the other end gets the same
    // environment, with both a broken CASTLE_CONFIG and XDG_CONFIG_HOME.
    let out = f.castle_env(
        &f.path("a"),
        &["--config", fine.to_str().unwrap(), "replicate", &to],
        &[
            ("CASTLE_CONFIG", &broken),
            ("XDG_CONFIG_HOME", &f.path("xdg")),
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(blobs(&b), blobs(&f.path("a")));
    assert!(!elsewhere.exists());
}

#[test]
fn replicates_to_a_store_over_ssh() {
    let f = Fixture::new("push");
    // Spaces and quotes survive the shell on the other end.
    let b = f.path("b c'd");
    let to = format!("user@fake:{}", b.display());

    let out = f.castle(&["replicate", "--dry-run", &to]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stderr(&out).contains("dry run: would copy 2 log records, 2 blobs"));
    assert!(!b.exists());

    let out = f.castle(&["replicate", &to]);
    let said = stderr(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("copied 2 log records, 2 blobs"), "{said}");
    assert!(!said.contains("castle-progress"), "{said}");
    assert_eq!(blobs(&b), blobs(&f.path("a")));
    // Never a terminal: it would mangle the bytes.
    let args = fs::read_to_string(f.path("ssh-args")).unwrap();
    assert!(
        args.lines().all(|a| a.starts_with("-T -- user@fake ")),
        "{args}"
    );
    let out = f.castle_in(&b, &["verify", "--full"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let out = f.castle_in(&b, &["find", "fox"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("note.txt"));

    // Only what is new is copied.
    let out = f.castle(&["replicate", &to]);
    assert!(stderr(&out).contains("is up to date"), "{}", stderr(&out));
    fs::write(f.path("src/new.txt"), "a new file").unwrap();
    let out = f.castle(&["ingest", f.path("src").to_str().unwrap()]);
    assert!(out.status.success());
    let out = f.castle(&["replicate", "--dry-run", &to]);
    assert!(stderr(&out).contains("would copy 1 log records, 1 blobs"));
    let out = f.castle(&["replicate", &to]);
    assert!(stderr(&out).contains("copied 1 log records, 1 blobs"));
    assert_eq!(blobs(&b).len(), 3);

    // Removals reach it too.
    let gone = blobs(&b)[0].clone();
    let out = f.castle(&["remove", "--yes", &gone[..12]]);
    assert!(out.status.success(), "{}", stderr(&out));
    let out = f.castle(&["replicate", &to]);
    assert!(
        stderr(&out).contains("deleted 1 removed blobs"),
        "{}",
        stderr(&out)
    );
    assert!(!blobs(&b).contains(&gone));
}

#[test]
fn a_missing_remote_castle_is_reported() {
    let f = Fixture::new("missing");
    let to = format!("fake:{}", f.path("b").display());
    let nope = f.path("bin/nope");
    let out = f.castle(&["replicate", "--remote-castle", nope.to_str().unwrap(), &to]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("could not run"), "{}", stderr(&out));
    assert!(!f.path("b").exists());
}

#[test]
fn an_incompatible_remote_castle_is_reported() {
    let f = Fixture::new("incompatible");
    let to = format!("fake:{}", f.path("b").display());
    let cases = [
        // One from before replicating over SSH, as clap answers.
        (
            "echo \"error: unrecognized subcommand 'replicate-receive'\" >&2; exit 2",
            "too old",
        ),
        // One that speaks another protocol.
        (
            r#"echo '{"op":"hello","protocol":99,"version":"9.0.0"}'; cat >/dev/null"#,
            "castle there is version 9.0.0 (replication protocol 99)",
        ),
        // A shell startup file that prints something.
        (r#"echo Welcome; exec castle "$@""#, "said \"Welcome\""),
    ];
    for (i, (body, expected)) in cases.into_iter().enumerate() {
        let other = f.script(&format!("other{i}"), body);
        let out = f.castle(&["replicate", "--remote-castle", other.to_str().unwrap(), &to]);
        assert!(!out.status.success(), "{body}");
        assert!(stderr(&out).contains(expected), "{body}: {}", stderr(&out));
        assert!(!f.path("b").exists());
    }
}

#[test]
fn a_store_in_use_there_is_not_waited_for() {
    let f = Fixture::new("busy-other");
    let out = f.castle(&["replicate", &format!("fake:{}", f.path("b").display())]);
    assert!(out.status.success(), "{}", stderr(&out));
    // Another castle command changes it meanwhile.
    let lock = fs::OpenOptions::new()
        .write(true)
        .open(f.path("b/lock"))
        .unwrap();
    lock.lock().unwrap();
    let to = format!("fake:{}", f.path("b").display());
    for dry_run in [true, false] {
        let mut args = vec!["replicate", &to];
        if dry_run {
            args.insert(1, "--dry-run");
        }
        let out = f.castle(&args);
        assert!(!out.status.success());
        assert!(
            stderr(&out).contains("in use by another castle command"),
            "{}",
            stderr(&out)
        );
    }
    drop(lock);
}

#[test]
fn ssh_failing_is_reported() {
    let f = Fixture::new("ssh-fails");
    f.script(
        "ssh",
        "echo 'ssh: connect to host fake port 22: Connection refused' >&2; exit 255",
    );
    let out = f.castle(&["replicate", &format!("fake:{}", f.path("b").display())]);
    assert!(!out.status.success());
    let said = stderr(&out);
    assert!(said.contains("Connection refused"), "{said}");
    assert!(said.contains("ssh to fake failed"), "{said}");
}

#[test]
fn remote_castle_is_only_for_another_machine() {
    let f = Fixture::new("local-remote-castle");
    let local = f.path("nas/castle");
    let out = f.castle(&[
        "replicate",
        "--remote-castle",
        "castle",
        local.to_str().unwrap(),
    ]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("only for a store on another machine"));
    assert!(!f.path("nas").exists());
}

#[test]
fn the_source_itself_is_in_use() {
    let f = Fixture::new("busy");
    // Replicating to the source itself: it holds the shared lock, so the
    // other end cannot take the exclusive one.
    let to = format!("fake:{}", f.path("a").display());
    let out = f.castle(&["replicate", &to]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("in use by another castle command"),
        "{}",
        stderr(&out)
    );
}
