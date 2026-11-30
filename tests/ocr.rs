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

/// Whether every tool OCR needs is installed, with English language data.
fn has_tesseract() -> bool {
    let runs = |tool: &str, arg: &str| {
        Command::new(tool)
            .arg(arg)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok()
    };
    let eng = Command::new("tesseract")
        .arg("--list-langs")
        .output()
        .is_ok_and(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .any(|l| l.trim() == "eng")
        });
    let found = eng
        && ["pdftotext", "pdfinfo", "pdftoppm"]
            .iter()
            .all(|t| runs(t, "-v"));
    if !found && std::env::var_os("CI").is_some() && cfg!(target_os = "linux") {
        panic!("OCR tools must be installed in CI");
    }
    found
}

/// A PNG of a page with `text` typed on it, as a photo of a letter is.
fn typed_page(dir: &Path, text: &str) -> Vec<u8> {
    let content = format!("BT /F1 36 Tf 72 700 Td ({text}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
    }
    let xref = pdf.len();
    pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for o in offsets {
        pdf.extend(format!("{o:010} 00000 n \n").bytes());
    }
    pdf.extend(
        format!(
            "trailer << /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .bytes(),
    );
    let src = dir.join("typed.pdf");
    fs::write(&src, pdf).unwrap();
    let ok = Command::new("pdftoppm")
        .args(["-r", "150", "-gray", "-png", "-singlefile"])
        .arg(&src)
        .arg(dir.join("typed"))
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "pdftoppm failed");
    let png = fs::read(dir.join("typed.png")).unwrap();
    fs::remove_file(src).unwrap();
    fs::remove_file(dir.join("typed.png")).unwrap();
    png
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

#[test]
fn text_found_is_searchable_and_edge_cases() {
    if !has_tesseract() {
        return;
    }
    let dir = temp("found");
    fs::write(dir.join("none.toml"), "").unwrap();
    fs::create_dir_all(dir.join("src")).unwrap();
    let work = dir.join("work");
    fs::create_dir_all(&work).unwrap();
    fs::write(
        dir.join("src/letter.png"),
        typed_page(&work, "Pachtvertrag"),
    )
    .unwrap();
    let src = dir.join("src");
    let (ok, _, err) = castle(&dir, &["ingest", src.to_str().unwrap()], "");
    assert!(ok, "{err}");
    let (_, photo, _) = castle(&dir, &["find", "--hashes"], "");
    let photo = photo.trim();

    // Nothing piped in: said so, before anything else.
    let (ok, _, err) = castle(&dir, &["ocr", "-"], "");
    assert!(!ok);
    assert!(err.contains("no hashes given"), "{err}");

    // Named and piped in too: OCRed once, and not refused for the pipe.
    let (ok, _, err) = castle(&dir, &["ocr", photo, "-"], &format!("{photo}\n"));
    assert!(ok, "{err}");
    assert!(err.contains("text found"), "{err}");
    let (_, found, _) = castle(&dir, &["find", "--hashes", "pachtvertrag"], "");
    assert_eq!(found.trim(), photo);
    fs::remove_dir_all(&dir).unwrap();
}
