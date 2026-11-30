//! `castle ocr`: the real binary, its hashes read from stdin as from
//! `castle find --hashes`. Skipped where tesseract is not installed, but
//! for Linux in CI, which installs it.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("castle-ocr-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn has_tesseract() -> bool {
    let found = Command::new("tesseract")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
        && Command::new("pdftoppm")
            .arg("-v")
            .stderr(Stdio::null())
            .status()
            .is_ok();
    if !found && std::env::var_os("CI").is_some() && cfg!(target_os = "linux") {
        panic!("OCR tools must be installed in CI");
    }
    found
}

/// Runs castle on `store` with no config; (success, stdout, stderr).
fn castle(dir: &Path, args: &[&str], stdin: &str) -> (bool, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_castle"))
        .arg("--store")
        .arg(dir.join("store"))
        .args(args)
        .env("CASTLE_CONFIG", dir.join("none.toml"))
        .env_remove("CASTLE_STORE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn ocr_from_hashes_piped_in() {
    if !has_tesseract() {
        return;
    }
    let dir = temp("piped");
    fs::write(dir.join("none.toml"), "").unwrap();
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/note.txt"), "the quick brown fox").unwrap();
    // A blank page, photographed.
    image::GrayImage::from_pixel(300, 200, image::Luma([250]))
        .save(dir.join("src/page.png"))
        .unwrap();
    let src = dir.join("src");
    let (ok, _, err) = castle(&dir, &["ingest", src.to_str().unwrap()], "");
    assert!(ok, "{err}");
    let (_, photo, _) = castle(&dir, &["find", "--mime", "image/png", "--hashes"], "");
    let (_, all, _) = castle(&dir, &["find", "--hashes"], "");

    // Unknown languages are refused before anything runs.
    let (ok, _, err) = castle(&dir, &["ocr", "--lang", "xx_nope", "-"], &all);
    assert!(!ok);
    assert!(err.contains("no language data for xx_nope"), "{err}");

    // Piped in, photos need --images; a text file is never OCRed.
    let (ok, _, err) = castle(&dir, &["ocr", "-"], &all);
    assert!(!ok);
    assert!(err.contains("pass --images"), "{err}");
    assert!(err.contains("nothing to OCR"), "{err}");
    let (ok, _, err) = castle(&dir, &["ocr", "--images", "-"], &photo);
    assert!(ok, "{err}");
    assert!(err.contains("no text found"), "{err}");
    // Found nothing, which is kept: not OCRed again.
    let (ok, _, err) = castle(&dir, &["ocr", photo.trim()], "");
    assert!(!ok);
    assert!(err.contains("already OCRed"), "{err}");
    let (ok, _, err) = castle(&dir, &["verify"], "");
    assert!(ok, "{err}");
    fs::remove_dir_all(&dir).unwrap();
}
