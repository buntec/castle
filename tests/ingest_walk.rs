//! `castle ingest` on folder trees that are hard to walk.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("castle-walk-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("in")).unwrap();
    dir
}

/// Ingest `dir/in` with at most 256 open files, macOS's default.
fn ingest(dir: &Path) -> Output {
    Command::new("sh")
        .args(["-c", "ulimit -n 256 && exec \"$@\"", "sh"])
        .arg(env!("CARGO_BIN_EXE_castle"))
        .arg("--store")
        .arg(dir.join("store"))
        .arg("ingest")
        .arg(dir.join("in"))
        .env("CASTLE_CONFIG", "/dev/null")
        .env("XDG_DATA_HOME", dir.join("data"))
        .output()
        .unwrap()
}

#[test]
fn trees_deeper_than_the_open_file_limit_are_ingested() {
    let dir = temp_dir("deep");
    let deepest = dir.join("in").join("d/".repeat(300));
    fs::create_dir_all(&deepest).unwrap();
    fs::write(deepest.join("note.txt"), "a made-up note").unwrap();
    let out = ingest(&dir);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("stored 1 new"), "{err}");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_unreadable_folder_is_reported_with_the_cause() {
    let dir = temp_dir("locked");
    let locked = dir.join("in/locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads it anyway.
    let readable = fs::read_dir(&locked).is_ok();
    let out = ingest(&dir);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    if !readable {
        assert!(!out.status.success(), "{err}");
        assert!(err.contains("Permission denied"), "{err}");
    }
    fs::remove_dir_all(&dir).unwrap();
}
