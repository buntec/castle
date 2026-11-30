//! The config file changes what castle does and where, never what `reindex`
//! derives from the blobs and the log. Runs the real binary on a copy of
//! `testdata/store-v1`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("castle-config-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn copy_fixture(to: &Path) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/store-v1");
    for entry in walkdir::WalkDir::new(&src) {
        let entry = entry.unwrap();
        let dest = to.join(entry.path().strip_prefix(&src).unwrap());
        if entry.file_type().is_dir() {
            fs::create_dir_all(&dest).unwrap();
        } else {
            fs::copy(entry.path(), &dest).unwrap();
        }
    }
}

/// Runs castle with `config` as its config file; stdout, or a panic with
/// stderr.
fn castle(config: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_castle"))
        .arg("--config")
        .arg(config)
        .args(args)
        .env_remove("CASTLE_STORE")
        .env_remove("CASTLE_CONFIG")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// Everything the index says: `stats`, and `show` of every blob.
fn index_of(config: &Path, store: &Path) -> String {
    let store = store.to_str().unwrap();
    let mut all = castle(config, &["--store", store, "stats"]);
    for hash in castle(config, &["--store", store, "find", "--hashes"]).lines() {
        all.push_str(&castle(config, &["--store", store, "show", hash]));
    }
    all
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

#[test]
fn config_does_not_change_what_reindex_derives() {
    let dir = temp("reindex");
    let store = dir.join("store");
    copy_fixture(&store);
    let plain = dir.join("empty.toml");
    fs::write(&plain, "").unwrap();
    castle(&plain, &["--store", store.to_str().unwrap(), "reindex"]);
    let before = index_of(&plain, &store);
    assert!(before.contains("blobs"), "{before}");

    // Every setting away from its default; tools at the paths PATH gives.
    let mut text = format!(
        "store = {:?}\n\
         [ocr]\nlanguages = [\"deu\", \"fra\"]\non_ingest = true\n\
         [serve]\nport = 9999\nopen_browser = false\n\
         [find]\nlimit = 1\n\
         [tools]\n",
        store.to_str().unwrap()
    );
    for tool in [
        "pdftotext",
        "pdfinfo",
        "djvutxt",
        "ffprobe",
        "ffmpeg",
        "pdftoppm",
        "tesseract",
    ] {
        if let Some(p) = find_in_path(tool) {
            text.push_str(&format!("{tool} = {:?}\n", p.to_str().unwrap()));
        }
    }
    let full = dir.join("full.toml");
    fs::write(&full, text).unwrap();
    // The store comes from the file here.
    castle(&full, &["reindex"]);
    assert_eq!(index_of(&full, &store), before);
    // find.limit applies to a plain `find`, not to what is indexed.
    let found = castle(&full, &["find"]);
    assert!(
        found.lines().count()
            < castle(&plain, &["--store", store.to_str().unwrap(), "find"])
                .lines()
                .count()
    );

    fs::remove_dir_all(&dir).unwrap();
}
