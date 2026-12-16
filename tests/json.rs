//! `--json` on the read commands: one JSON value on stdout and nothing else,
//! notes on stderr, errors with a non-zero exit. Runs the real binary on a
//! store it ingests into.

use std::fs;
use std::io::Write;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

struct Castle {
    dir: std::path::PathBuf,
    config: std::path::PathBuf,
}

impl Castle {
    fn new(name: &str) -> Castle {
        let dir = std::env::temp_dir().join(format!("castle-cli-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src/copies")).unwrap();
        Castle {
            dir,
            config: "/dev/null".into(),
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_castle"));
        cmd.current_dir(&self.dir)
            .arg("--store")
            .arg(self.dir.join("store"))
            .args(args)
            .env_remove("CASTLE_STORE")
            .env("CASTLE_CONFIG", &self.config);
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Runs a command that must succeed and print one line of JSON.
    fn json(&self, args: &[&str]) -> (Value, String) {
        let out = self.run(args);
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{args:?}: {stderr}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(stdout.lines().count(), 1, "{args:?}: {stdout:?}");
        assert!(stdout.ends_with('\n'), "{args:?}: {stdout:?}");
        (serde_json::from_str(&stdout).unwrap(), stderr)
    }
}

impl Drop for Castle {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn mp3(title: &str, artist: &str, album: &str) -> Vec<u8> {
    let mut frame = vec![0; 417];
    frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x64]);
    let mut mp3 = frame.repeat(8);
    let mut tag = [0; 128];
    tag[..3].copy_from_slice(b"TAG");
    for (start, value) in [(3, title), (33, artist), (63, album)] {
        tag[start..start + value.len()].copy_from_slice(value.as_bytes());
    }
    mp3.extend(tag);
    mp3
}

#[test]
fn find_audio_by_title_artist_and_album() {
    let c = Castle::new("audio-find");
    fs::write(
        c.dir.join("src/song.mp3"),
        mp3("Lighthouse", "Ada Quill", "Harbour"),
    )
    .unwrap();
    fs::write(
        c.dir.join("src/other.mp3"),
        mp3("Gulls", "Bea Reed", "Island"),
    )
    .unwrap();
    assert!(c.run(&["ingest", "src"]).status.success());
    for args in [
        &["find", "--json", "lighthouse"][..],
        &["find", "--json", "author:quill"],
        &["find", "--json", "album:harbour"],
        &[
            "find",
            "--json",
            "--artist",
            "QUIL",
            "--album",
            "har",
            "--no-text",
        ],
    ] {
        let (found, _) = c.json(args);
        let hits = found["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 1, "{args:?}");
        assert!(hits[0]["paths"][0].as_str().unwrap().ends_with("song.mp3"));
    }
}

#[test]
fn show_audio_keeps_control_characters_out_of_the_terminal() {
    let c = Castle::new("audio-show");
    let title = "Wind\x1b[31m";
    fs::write(c.dir.join("src/song.mp3"), mp3(title, "", "")).unwrap();
    assert!(c.run(&["ingest", "src"]).status.success());
    let (found, _) = c.json(&["find", "--json"]);
    let hash = found["hits"][0]["hash"].as_str().unwrap();
    let (blob, _) = c.json(&["show", hash, "--json"]);
    assert_eq!(blob["audio"]["title"], title);
    let out = c.run(&["show", hash]);
    assert!(out.status.success());
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(shown.contains("Wind�[31m"));
    assert!(!shown.contains('\x1b'));
}

#[test]
fn read_commands_print_json() {
    let c = Castle::new("json");
    let src = c.dir.join("src");
    fs::write(src.join("lease.txt"), "the lease for the flat\n").unwrap();
    fs::write(src.join("copies/lease.txt"), "the lease for the flat\n").unwrap();
    fs::write(src.join("recipe.txt"), "pancakes with syrup\n").unwrap();
    let out = c.run(&["ingest", src.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // find: the API's reply.
    let (found, _) = c.json(&["find", "lease", "--json"]);
    assert_eq!(found["truncated"], json!(false));
    assert_eq!(found["near_place"], Value::Null);
    let hits = found["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    let hash = hit["hash"].as_str().unwrap().to_string();
    assert_eq!(hash.len(), 64);
    assert_eq!(hit["mime"], json!("text/plain"));
    assert_eq!(hit["paths"].as_array().unwrap().len(), 2);
    assert!(
        hit.get("paths_hex").is_none(),
        "only for paths not in UTF-8"
    );

    // A cut-off list says so in the data, and in a note on stderr.
    let (found, stderr) = c.json(&["find", "--json", "--limit", "1"]);
    assert_eq!(found["truncated"], json!(true));
    assert!(stderr.contains("--limit"), "{stderr}");
    // Without --limit, all matches: `find.limit` is for the table.
    let mut c = c;
    c.config = c.dir.join("config.toml");
    fs::write(&c.config, "[find]\nlimit = 1\n").unwrap();
    let (found, _) = c.json(&["find", "--json"]);
    assert_eq!(found["hits"].as_array().unwrap().len(), 2);
    assert_eq!(found["truncated"], json!(false));
    let table = c.run(&["find"]);
    assert_eq!(String::from_utf8(table.stdout).unwrap().lines().count(), 1);
    c.config = "/dev/null".into();
    let (found, stderr) = c.json(&["find", "--json", "zebra"]);
    assert_eq!(found["hits"], json!([]));
    assert!(stderr.contains("no matches"), "{stderr}");

    // show: the API's details, with where the blob is stored.
    let (blob, _) = c.json(&["show", &hash[..8], "--json"]);
    assert_eq!(blob.get("audio"), Some(&serde_json::Value::Null));
    assert_eq!(blob["hash"], json!(hash));
    assert_eq!(blob["text"], json!("the lease for the flat\n"));
    assert_eq!(blob["text_truncated"], json!(false));
    assert_eq!(blob["name"], json!("lease.txt"));
    assert_eq!(blob["similar"], json!([]));
    assert_eq!(blob["sources"].as_array().unwrap().len(), 2);
    assert!(blob.get("name_hex").is_none() && blob.get("stored_at_hex").is_none());
    let stored = blob["stored_at"].as_str().unwrap();
    assert_eq!(
        fs::read_to_string(stored).unwrap(),
        "the lease for the flat\n"
    );

    // stats
    let (stats, _) = c.json(&["stats", "--json"]);
    assert_eq!(stats["sources"], json!(3));
    assert_eq!(stats["blobs"], json!(2));
    assert_eq!(stats["texts"], json!(2));

    // dups, and similar photos (none here)
    let (dups, _) = c.json(&["dups", "--json"]);
    assert_eq!(dups.as_array().unwrap().len(), 1);
    assert_eq!(dups[0]["hash"], json!(hash));
    assert_eq!(dups[0]["copies"], json!(2));
    let (similar, _) = c.json(&["dups", "--similar", "--json"]);
    assert_eq!(similar, json!([]));

    // tags
    let (tags, stderr) = c.json(&["tags", "--json"]);
    assert_eq!(tags, json!([]));
    assert!(stderr.contains("no tags yet"), "{stderr}");
    let out = c.run(&["tag", "Flat", &hash[..8]]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (tags, _) = c.json(&["tags", "--json"]);
    assert_eq!(tags, json!([{"tag": "Flat", "count": 1}]));
    let (found, _) = c.json(&["find", "--tag", "flat", "--json"]);
    assert_eq!(found["hits"][0]["tags"], json!(["Flat"]));

    // Errors: a message on stderr, nothing on stdout, a non-zero exit.
    let out = c.run(&["show", "ffffffff", "--json"]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty(), "{:?}", out.stdout);
    assert!(!out.stderr.is_empty());

    // --json is a format of its own, like --paths and --hashes.
    for other in ["--paths", "--hashes", "--export=out"] {
        let out = c.run(&["find", "--json", other]);
        assert!(!out.status.success(), "{other}");
        assert!(out.stdout.is_empty(), "{other}");
    }
}

#[test]
fn paths_from_combines_files_directories_and_arguments_in_one_preview() {
    let c = Castle::new("paths-from-preview");
    fs::write(c.dir.join("src/note"), "same").unwrap();
    fs::write(c.dir.join("src/copies/note"), "same").unwrap();
    fs::write(c.dir.join("src/copies/skip"), "excluded").unwrap();
    fs::write(c.dir.join("src/other"), "other").unwrap();
    // Relative to the working directory, even when the list lives elsewhere.
    fs::write(c.dir.join("src/list"), b"\0src/copies\0\0src/other").unwrap();
    let out = c.run(&[
        "ingest",
        "src/note",
        "--paths-from",
        "src/list",
        "--exclude",
        "skip",
        "--root-path",
        "src",
        "--device",
        "old-disk",
        "--skip-dups",
        "--dry-run",
    ]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    assert_eq!(stderr.matches("files processed").count(), 1, "{stderr}");
    assert!(
        stderr.contains("dry run: 3 files processed: would store 2 new"),
        "{stderr}"
    );
    assert!(
        stderr.contains("1 already in store (1 path not recorded)"),
        "{stderr}"
    );
    assert!(stderr.contains("would record /other"), "{stderr}");
    assert!(!c.dir.join("store").exists());
}

#[test]
fn paths_from_stdin_preserves_newlines_and_spaces() {
    let c = Castle::new("paths-from-stdin");
    fs::write(c.dir.join("src/line\nbreak "), "a note").unwrap();
    fs::write(c.dir.join("src/other"), "another").unwrap();
    let mut child = c
        .command(&[
            "ingest",
            "--paths-from",
            "-",
            "--root-path",
            "src",
            "--device",
            "disk",
        ])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"src/line\nbreak \0src/other\0")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    let (found, _) = c.json(&["find", "--json"]);
    let hits = found["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2);
    assert!(
        hits.iter()
            .any(|hit| hit["paths"] == json!(["/line\nbreak "]))
    );
}

#[cfg(unix)]
#[test]
fn paths_from_preserves_non_utf8_bytes() {
    use std::os::unix::ffi::OsStrExt;

    let c = Castle::new("paths-from-bytes");
    let name = std::ffi::OsStr::from_bytes(b"src/\xfe.txt");
    // APFS rejects these names. Always run the full test on Linux.
    match fs::write(c.dir.join(name), "a note") {
        Ok(()) => {}
        Err(e) if cfg!(target_os = "linux") => panic!("{e}"),
        Err(_) => return,
    }
    fs::write(c.dir.join("list"), name.as_bytes()).unwrap();
    let out = c.run(&[
        "ingest",
        "--paths-from",
        "list",
        "--root-path",
        "src",
        "--device",
        "disk",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (found, _) = c.json(&["find", "--json"]);
    assert_eq!(found["hits"][0]["paths_hex"], json!(["2ffe2e747874"]));
}

#[test]
fn paths_from_empty_list_is_a_noop() {
    let c = Castle::new("paths-from-empty");
    fs::write(c.dir.join("src/note"), "do not ingest").unwrap();
    for list in [b"".as_slice(), b"\0\0"] {
        fs::write(c.dir.join("list"), list).unwrap();
        let out = c.run(&["ingest", "--paths-from", "list"]);
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{stderr}");
        assert!(stderr.contains("note: --paths-from"), "{stderr}");
        assert!(stderr.contains("done: 0 files processed"), "{stderr}");
        assert!(!c.dir.join("store").exists());
    }
}

#[test]
fn paths_from_input_errors_precede_store_creation() {
    let c = Castle::new("paths-from-errors");
    for (args, message) in [
        (vec!["ingest"], "<PATHS>"),
        (
            vec!["ingest", "--paths-from", "-", "--paths-from", "-"],
            "--paths-from",
        ),
        (
            vec!["ingest", "src", "--paths-from", "missing"],
            "reading --paths-from missing",
        ),
    ] {
        let out = c.run(&args);
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(!out.status.success(), "{args:?}");
        assert!(stderr.contains(message), "{stderr}");
        assert!(!c.dir.join("store").exists());
    }
}

#[test]
fn paths_from_checks_every_entry_before_ingesting() {
    let c = Castle::new("paths-from-validation");
    fs::write(c.dir.join("src/note"), "a note").unwrap();
    for (last, message) in [
        ("missing", "resolving missing"),
        ("list", "outside --root-path"),
    ] {
        fs::write(c.dir.join("list"), format!("src/note\0{last}\0")).unwrap();
        let out = c.run(&[
            "ingest",
            "--paths-from",
            "list",
            "--root-path",
            "src",
            "--device",
            "disk",
        ]);
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(!out.status.success());
        assert!(stderr.contains(message), "{stderr}");
        assert_eq!(c.json(&["stats", "--json"]).0["sources"], json!(0));
    }
}

#[test]
fn root_path_requires_an_explicit_device_before_opening_the_store() {
    let c = Castle::new("root-path-device");
    let src = c.dir.join("src");
    let path = src.to_str().unwrap();
    for extra in [&[][..], &["--dry-run"], &["--device", " "]] {
        let mut args = vec!["ingest", path, "--root-path", path];
        args.extend_from_slice(extra);
        let out = c.run(&args);
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(!out.status.success(), "{args:?}");
        assert!(stderr.contains("--device"), "{stderr}");
        assert!(!c.dir.join("store").exists());
    }
}

#[test]
fn root_path_previews_and_records_the_same_source() {
    let c = Castle::new("root-path");
    let src = c.dir.join("src");
    let copies = src.join("copies");
    fs::write(copies.join("note.txt"), "one note").unwrap();
    let ingest = |extra: &[&str]| {
        let mut args = vec![
            "ingest",
            copies.to_str().unwrap(),
            "--root-path",
            src.to_str().unwrap(),
            "--device",
            "old-disk",
        ];
        args.extend_from_slice(extra);
        let out = c.run(&args);
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{stderr}");
        stderr
    };
    let preview = ingest(&["--dry-run"]);
    assert!(
        preview
            .lines()
            .any(|l| l == "would record /copies/note.txt"),
        "{preview}"
    );
    assert!(!preview.contains(src.to_str().unwrap()));
    assert!(!c.dir.join("store").exists());

    ingest(&[]);
    let (found, _) = c.json(&["find", "--json"]);
    let hit = &found["hits"][0];
    assert_eq!(hit["paths"], json!(["/copies/note.txt"]));
    let (blob, _) = c.json(&["show", hit["hash"].as_str().unwrap(), "--json"]);
    assert_eq!(blob["sources"][0]["device"], "old-disk");
    assert_eq!(blob["sources"][0]["path"], "/copies/note.txt");
    assert_eq!(blob["text"], "one note");
    let again = ingest(&[]);
    assert!(
        again.contains("0 files processed") && again.contains("1 unchanged"),
        "{again}"
    );

    // --skip-dups still refreshes this source when rehashing.
    let preview = ingest(&["--dry-run", "--rehash", "--skip-dups"]);
    assert!(
        preview.contains("would record /copies/note.txt"),
        "{preview}"
    );
    let again = ingest(&["--rehash", "--skip-dups"]);
    assert!(!again.contains("path not recorded"), "{again}");

    // Nothing is recorded for removed content. Identify the file on disk.
    let out = c.run(&["remove", "--yes", hit["hash"].as_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let file = copies.join("note.txt").canonicalize().unwrap();
    let skip = format!("skip: {} (content ", file.display());
    for report in [ingest(&["--dry-run"]), ingest(&[])] {
        assert!(report.contains(&skip), "{report}");
        assert!(!report.contains("would record"), "{report}");
    }
}

#[test]
fn root_path_preview_keeps_each_filename_on_one_line() {
    let c = Castle::new("root-path-lines");
    let src = c.dir.join("src");
    let path = src.to_str().unwrap();
    fs::write(src.join("line\nbreak\t.txt"), "a note").unwrap();
    let out = c.run(&[
        "ingest",
        path,
        "--root-path",
        path,
        "--device",
        "old-disk",
        "--dry-run",
    ]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr
            .lines()
            .any(|line| line == r#"would record "/line\nbreak\t.txt""#),
        "{stderr}"
    );
}

#[test]
fn root_path_preview_skips_an_unchanged_file_ahead_of_the_index() {
    let c = Castle::new("root-path-replay");
    let src = c.dir.join("src");
    let path = src.to_str().unwrap();
    let mut args = vec!["ingest", path, "--root-path", path, "--device", "old-disk"];
    assert!(c.run(&args).status.success());
    let index = c.dir.join("store/index.sqlite");
    let before = fs::read(&index).unwrap();

    // Simulate interruption between syncing the log and committing the index.
    fs::write(src.join("note.txt"), "a note").unwrap();
    assert!(c.run(&args).status.success());
    fs::write(&index, &before).unwrap();
    args.push("--dry-run");
    let out = c.run(&args);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains("0 files to process, 1 unchanged"),
        "{stderr}"
    );
    assert!(!stderr.contains("would record"), "{stderr}");
    assert!(
        fs::read(index).unwrap() == before,
        "dry run changed the index"
    );
}

#[test]
fn tag_dups_requires_skip_dups_and_a_tag() {
    let c = Castle::new("tag-dups-requires");
    let src = c.dir.join("src");
    let path = src.to_str().unwrap();
    for args in [
        vec!["ingest", "--tag-dups", path],
        vec!["ingest", "--tag-dups", "--skip-dups", path],
        vec!["ingest", "--tag-dups", "--tag", "trip", path],
    ] {
        let out = c.run(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(!c.dir.join("store").exists());
    }
}

#[test]
fn skip_dups_counts_copies_without_adding_duplicates() {
    let c = Castle::new("skip-dups");
    let src = c.dir.join("src");
    fs::write(src.join("lease.txt"), "lease").unwrap();
    fs::write(src.join("copies/lease.txt"), "lease").unwrap();
    let path = src.to_str().unwrap();

    let check = |args: &[&str], new: usize, known: usize| {
        let out = c.run(args);
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{stderr}");
        assert!(stderr.contains(&format!("{new} new (")), "{stderr}");
        assert!(
            stderr.contains(&format!("{known} already in store (1 path not recorded)")),
            "{stderr}"
        );
    };
    check(&["ingest", "--skip-dups", "--dry-run", path], 1, 1);
    check(&["ingest", "--skip-dups", path], 1, 1);
    // Rehash both files. Only the path chosen on the first run is refreshed.
    check(
        &["ingest", "--skip-dups", "--rehash", "--dry-run", path],
        0,
        2,
    );
    check(&["ingest", "--skip-dups", "--rehash", path], 0, 2);
    assert_eq!(c.json(&["stats", "--json"]).0["sources"], json!(1));
    assert_eq!(c.json(&["dups", "--json"]).0, json!([]));

    // A normal ingest still records the other path.
    let out = c.run(&["ingest", path]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains("1 already in store; 1 unchanged"),
        "{stderr}"
    );
    assert_eq!(c.json(&["dups", "--json"]).0[0]["copies"], json!(2));
}

#[test]
fn skip_dups_preview_reads_sources_and_tags_ahead_of_the_index() {
    let c = Castle::new("skip-dups-replay");
    let src = c.dir.join("src");
    let path = src.to_str().unwrap();
    let index = c.dir.join("store/index.sqlite");
    fs::write(src.join("lease.txt"), "lease").unwrap();
    assert!(c.run(&["ingest", path]).status.success());
    let before = fs::read(&index).unwrap();

    // Simulate interruption after the second path and tag reached the log.
    fs::write(src.join("copies/lease.txt"), "lease").unwrap();
    assert!(c.run(&["ingest", "--tag", "Flat", path]).status.success());
    fs::write(&index, &before).unwrap();
    let out = c.run(&[
        "ingest",
        "--skip-dups",
        "--tag-dups",
        "--dry-run",
        "--rehash",
        "--tag",
        "flat",
        path,
    ]);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    assert!(
        stderr.contains("2 already in store; 0 unchanged"),
        "{stderr}"
    );
    assert!(
        stderr.contains("would tag 0 blob(s) \"Flat\"; 1 already had it"),
        "{stderr}"
    );
    assert!(
        fs::read(index).unwrap() == before,
        "dry run changed the index"
    );
    assert_eq!(c.json(&["dups", "--json"]).0[0]["copies"], json!(2));
}

#[test]
fn export_prints_json() {
    let c = Castle::new("json-export");
    let src = c.dir.join("src");
    fs::write(src.join("copies/lease.txt"), "the lease for the flat\n").unwrap();
    fs::write(src.join("recipe.txt"), "pancakes with syrup\n").unwrap();
    let out = c.run(&["ingest", "--device", "laptop", src.to_str().unwrap()]);
    assert!(out.status.success());
    let (found, _) = c.json(&["find", "pancakes", "--json"]);
    let hash = found["hits"][0]["hash"].as_str().unwrap().to_string();
    // The ingested path (the temp dir may be behind a symlink).
    let ingested = found["hits"][0]["paths"][0].as_str().unwrap();
    let folder = format!("laptop:{}", ingested.trim_end_matches("/recipe.txt"));

    let to = c.dir.join("out");
    let (exported, _) = c.json(&["export", &hash[..8], "-o", to.to_str().unwrap(), "--json"]);
    assert_eq!(exported["archive"], json!(false));
    assert_eq!(exported["bytes"], json!(20));
    assert_eq!(exported["files"][0]["hash"], json!(hash));
    assert_eq!(exported["files"][0]["reused"], json!(false));
    assert_eq!(exported["files"][0]["version"], Value::Null);

    let (tree, stderr) = c.json(&[
        "export",
        "--folder",
        &folder,
        "-o",
        to.to_str().unwrap(),
        "--json",
    ]);
    assert!(stderr.contains("exported 2 files"), "{stderr}");
    assert!(tree["to"].as_str().unwrap().ends_with("/out/src"));
    let files = tree["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert!(files.iter().all(|f| f["reused"] == json!(false)));

    let zip = c.dir.join("src.zip");
    let (archive, _) = c.json(&[
        "export",
        "--folder",
        &folder,
        "-o",
        zip.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(archive["archive"], json!(true));
    let names: Vec<&str> = archive["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["src/recipe.txt", "src/copies/lease.txt"]);

    // Errors: nothing on stdout.
    let out = c.run(&["export", "--folder", "laptop:/no/such", "--json"]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
}

#[test]
fn info_prints_json_without_a_store() {
    let mut c = Castle::new("info");
    c.config = c.dir.join("config.toml");
    // Any executable will do for a tool's configured path.
    fs::write(&c.config, "[tools]\nbsdtar = \"/bin/cat\"\n").unwrap();
    let (info, _) = c.json(&["info", "--json"]);
    assert_eq!(info["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(info["store_exists"], false);
    assert!(!c.dir.join("store").exists(), "info creates no store");
    assert_eq!(
        info["config"],
        json!({"path": c.config.display().to_string(), "exists": true, "loaded": true})
    );
    let bsdtar = info["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "bsdtar")
        .unwrap();
    assert_eq!(
        bsdtar,
        &json!({
            "name": "bsdtar",
            "found": true,
            "path": "/bin/cat",
            "from": "config",
            "package": "libarchive",
            "without": "comic metadata",
        })
    );

    let out = c.run(&["info"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("castle "), "{text}");
    assert!(text.contains("/bin/cat (from config)"), "{text}");
}

#[test]
fn info_reports_a_configured_tool_that_is_not_there() {
    let mut c = Castle::new("info-missing");
    c.config = c.dir.join("config.toml");
    let gone = c.dir.join("no-such/bsdtar");
    fs::write(
        &c.config,
        format!("[tools]\nbsdtar = \"{}\"\n", gone.display()),
    )
    .unwrap();
    // Other commands refuse such a config ...
    let out = c.run(&["stats"]);
    assert!(!out.status.success());
    // ... but info reports it, with everything else.
    let (info, _) = c.json(&["info", "--json"]);
    assert_eq!(info["version"], env!("CARGO_PKG_VERSION"));
    let tools = info["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 9);
    let bsdtar = tools.iter().find(|t| t["name"] == "bsdtar").unwrap();
    assert_eq!(bsdtar["found"], false);
    assert_eq!(bsdtar["path"], gone.display().to_string());
    assert_eq!(bsdtar["from"], "config");
    assert_eq!(bsdtar["package"], "libarchive");

    let out = c.run(&["info"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("(from config: not an executable file)"),
        "{text}"
    );
}
