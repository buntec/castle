//! `castle open` keeps its stdout for the opened paths and its stdin for the
//! caller. Runs the real binary on a store it ingests into.
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

#[test]
fn the_opener_writes_to_stderr_and_reads_no_stdin() {
    let dir = std::env::temp_dir().join(format!("castle-cli-open-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/note.txt"), "the quick brown fox\n").unwrap();
    let store = dir.join("store");
    let castle = |args: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_castle"));
        c.arg("--store")
            .arg(&store)
            .args(args)
            .env_remove("CASTLE_STORE")
            .env("CASTLE_CONFIG", "/dev/null");
        c
    };
    let out = castle(&["ingest", dir.join("src").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = castle(&["find", "fox", "--hashes"]).output().unwrap();
    let hash = String::from_utf8(out.stdout).unwrap().trim().to_string();
    assert_eq!(hash.len(), 64, "{hash:?}");

    let opener = dir.join("opener");
    fs::write(
        &opener,
        "#!/bin/sh\necho opener chatter\nread line && echo \"opener read $line\"\nexit 0\n",
    )
    .unwrap();
    fs::set_permissions(&opener, fs::Permissions::from_mode(0o755)).unwrap();
    let mut child = castle(&["open", &hash[..8]])
        .env("CASTLE_OPENER", &opener)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // castle may already have exited (a broken pipe): then nobody read it.
    let _ = child.stdin.take().unwrap().write_all(b"next line\n");
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    let opened: Vec<&str> = stdout.lines().collect();
    assert_eq!(opened.len(), 1, "{stdout:?}");
    assert!(opened[0].ends_with("note.txt"), "{stdout:?}");
    assert!(stderr.contains("opener chatter"), "{stderr:?}");
    assert!(!stderr.contains("opener read"), "{stderr:?}");

    fs::remove_dir_all(std::path::Path::new(opened[0]).parent().unwrap()).unwrap();
    fs::remove_dir_all(&dir).unwrap();
}
