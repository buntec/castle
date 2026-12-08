//! The config file changes what castle does and where, never what `reindex`
//! derives from the blobs and the log. Runs the real binary on a copy of
//! `testdata/store-v1`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(unix)]
#[path = "../src/test_script.rs"]
mod test_script;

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
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name))
        .find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    let Ok(md) = fs::metadata(p) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        md.is_file() && md.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    md.is_file()
}

/// Runs castle with no config but what `env` and `args` name; (success,
/// stdout, stderr).
fn run(args: &[&str], env: &[(&str, &Path)]) -> (bool, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_castle"));
    cmd.args(args)
        .env_remove("CASTLE_STORE")
        .env_remove("CASTLE_CONFIG")
        .env_remove("XDG_CONFIG_HOME");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn config_init_and_show() {
    let dir = temp("init");
    // --config and CASTLE_CONFIG may name a file that does not exist yet.
    let a = dir.join("a/config.toml");
    let (ok, _, err) = run(&["--config", a.to_str().unwrap(), "config", "init"], &[]);
    assert!(ok && a.exists(), "{err}");
    let b = dir.join("b.toml");
    let (ok, _, err) = run(&["config", "init"], &[("CASTLE_CONFIG", &b)]);
    assert!(ok && b.exists(), "{err}");
    // The default location.
    let xdg = dir.join("xdg");
    let (ok, _, err) = run(&["config", "init"], &[("XDG_CONFIG_HOME", &xdg)]);
    assert!(ok && xdg.join("castle/config.toml").exists(), "{err}");

    // Never replaced, even if it does not parse.
    fs::write(&b, "[serve\n").unwrap();
    let (ok, _, err) = run(&["config", "init"], &[("CASTLE_CONFIG", &b)]);
    assert!(!ok && err.contains("already exists"), "{err}");
    assert_eq!(fs::read_to_string(&b).unwrap(), "[serve\n");
    // But showing it names the error.
    let (ok, _, err) = run(&["config"], &[("CASTLE_CONFIG", &b)]);
    assert!(!ok && err.contains(&format!("{}:1:", b.display())), "{err}");

    fs::write(
        &b,
        "[find]\nlimit = 3\n[tools]\nffmpeg = \"/nonexistent/ffmpeg\"\n",
    )
    .unwrap();
    // `show` works with a bad tool path; other commands stop on it.
    let (ok, out, err) = run(&["config", "show"], &[("CASTLE_CONFIG", &b)]);
    assert!(ok, "{err}");
    assert!(
        out.contains(&format!(
            "# config file: {} (env CASTLE_CONFIG)",
            b.display()
        )),
        "{out}"
    );
    assert!(
        out.contains("find.limit              = 3  # file, line 2"),
        "{out}"
    );
    let (ok, _, err) = run(
        &["--store", dir.join("s").to_str().unwrap(), "stats"],
        &[("CASTLE_CONFIG", &b)],
    );
    assert!(
        !ok && err.contains(&format!("{}:4: tools.ffmpeg: ", b.display())),
        "{err}"
    );
    fs::remove_dir_all(&dir).unwrap();
}

/// A configured tool is run instead of the one on PATH; `ocr.on_ingest`
/// needs the OCR tools, and `--no-ocr` turns it off.
#[cfg(unix)]
#[test]
fn configured_tools_and_ocr_on_ingest() {
    let dir = temp("tools");
    // No tools on the PATH at all.
    let empty = dir.join("empty-path");
    fs::create_dir_all(&empty).unwrap();
    let fake = dir.join("bin/pdftotext");
    fs::create_dir_all(fake.parent().unwrap()).unwrap();
    test_script::write_script(&fake, "#!/bin/sh\necho zebracorn\n");
    fs::create_dir_all(dir.join("in")).unwrap();
    fs::write(dir.join("in/2019-06-14 scan.pdf"), "%PDF-1.4\n%%EOF\n").unwrap();
    let config = dir.join("config.toml");
    fs::write(
        &config,
        format!(
            "store = {:?}\n[tools]\npdftotext = {:?}\n[ocr]\non_ingest = true\n",
            dir.join("store").to_str().unwrap(),
            fake.to_str().unwrap()
        ),
    )
    .unwrap();
    let env = [
        ("CASTLE_CONFIG", config.as_path()),
        ("PATH", empty.as_path()),
    ];
    let input = dir.join("in");
    let input = input.to_str().unwrap();

    let (ok, _, err) = run(&["ingest", input], &env);
    assert!(
        !ok && err.contains("OCR needs") && err.contains("ocr.on_ingest in"),
        "{err}"
    );
    assert!(!dir.join("store").exists());
    let (ok, _, err) = run(
        &[
            "ingest",
            "--dry-run",
            "--no-ocr",
            "--ocr-lang",
            "deu",
            input,
        ],
        &env,
    );
    assert!(!ok && err.contains("--ocr-lang"), "{err}");
    let (ok, _, err) = run(&["ingest", "--no-ocr", input], &env);
    assert!(ok, "{err}");
    // pdfinfo is missing on empty PATH: reported, while filename dates still apply.
    assert!(
        err.contains("without their date from the PDF: `pdfinfo` not found"),
        "{err}"
    );
    let (ok, out, err) = run(&["find", "zebracorn", "--hashes"], &env);
    assert!(ok && out.lines().count() == 1, "{out}{err}");
    let hash = out.trim();
    let (ok, shown, err) = run(&["show", hash, "--json"], &env);
    assert!(ok, "{err}");
    let blob: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(blob["taken_at"], "2019-06-14");
    assert_eq!(blob["taken_source"], "filename");
    fs::remove_dir_all(&dir).unwrap();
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
         [serve]\nport = 9999\nopen_browser = false\ntheme = \"dark\"\n\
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
        "bsdtar",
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
