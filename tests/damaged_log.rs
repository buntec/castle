//! A complete log line that is not a record stops every command with the same
//! actionable message, and `castle verify` lists it. Runs the real binary on a
//! copy of `testdata/store-v1`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn copy_fixture(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("castle-cli-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/store-v1");
    for entry in walkdir::WalkDir::new(&src) {
        let entry = entry.unwrap();
        let to = dir.join(entry.path().strip_prefix(&src).unwrap());
        if entry.file_type().is_dir() {
            fs::create_dir_all(&to).unwrap();
        } else {
            fs::copy(entry.path(), &to).unwrap();
        }
    }
    dir
}

/// Runs castle on `store`; (success, stderr).
fn castle(store: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_castle"))
        .arg("--store")
        .arg(store)
        .args(args)
        .env_remove("CASTLE_STORE")
        .env("CASTLE_CONFIG", "/dev/null")
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_damaged_last_line_is_reported_the_same_by_every_command() {
    let store = copy_fixture("damaged");
    assert!(castle(&store, &["reindex"]).0, "a current index first");
    let log = store.join("log/laptop.jsonl");
    let mut text = fs::read_to_string(&log).unwrap();
    text.push_str("{\"op\":\"rename\",\"seq\":19,\"hash\":\"x\",\"at\":1}\n");
    fs::write(&log, text).unwrap();
    let canonical = fs::canonicalize(&log).unwrap();
    let want = format!("{}:4: damaged log record", canonical.display());

    for args in [&["find", "fixture"][..], &["tag", "x", "1988ee24"]] {
        let (ok, err) = castle(&store, args);
        assert!(!ok, "{args:?}");
        assert!(
            err.contains(&want)
                && err.contains("not an interrupted write")
                && err.contains("docs/backups.md")
                && err.contains("castle verify"),
            "{args:?}: {err}"
        );
    }
    let (ok, err) = castle(&store, &["verify"]);
    assert!(!ok);
    assert!(
        err.contains(&format!("damaged log record: {}:4:", canonical.display()))
            && err.contains("docs/backups.md")
            && err.contains("verify found 1 problems"),
        "{err}"
    );
    fs::remove_dir_all(&store).unwrap();
}
