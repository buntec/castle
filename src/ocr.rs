//! OCR of PDFs without a text layer (scans), for `--ocr`: each page is
//! rendered with `pdftoppm` and read with `tesseract`. Slow (seconds per page),
//! so the result is kept in the store (`Store::write_ocr`) and later analyses
//! of the same blob, with or without `--ocr`, read it from there.

use std::path::Path;
use std::process::Command;

use anyhow::{Result, bail};

use crate::store::Store;
use crate::tools::{self, PDFINFO, PDFTOPPM, PDFTOTEXT, TESSERACT, Tool};

/// Pages beyond this are not read: a long scan is usually a book, and the
/// first pages are enough to find it.
pub const MAX_PAGES: u32 = 100;
/// Rendering resolution; tesseract works best on text 20–30 pixels high.
const DPI: &str = "300";

#[derive(Clone, Debug)]
pub struct Options {
    /// Tesseract languages, e.g. `eng` or `deu+eng`.
    pub langs: String,
}

impl Options {
    /// Fails unless every tool OCR needs is installed, with the language data.
    pub fn new(langs: &str) -> Result<Options> {
        let missing: Vec<&Tool> = [&PDFTOTEXT, &PDFINFO, &PDFTOPPM, &TESSERACT]
            .into_iter()
            .filter(|t| t.path().is_none())
            .collect();
        if !missing.is_empty() {
            let names: Vec<String> = missing
                .iter()
                .map(|t| format!("`{}` ({})", t.name, t.package))
                .collect();
            bail!("--ocr needs {}; install it and try again", names.join(", "));
        }
        let langs = langs.trim();
        if langs.is_empty() {
            bail!("--ocr-lang must not be empty");
        }
        let installed = installed_langs()?;
        let unknown: Vec<&str> = langs
            .split('+')
            .filter(|l| !installed.iter().any(|i| i == l))
            .collect();
        if !unknown.is_empty() {
            bail!(
                "tesseract has no language data for {}; `tesseract --list-langs` lists \
                 what is installed",
                unknown.join(", ")
            );
        }
        Ok(Options {
            langs: langs.to_string(),
        })
    }
}

fn installed_langs() -> Result<Vec<String>> {
    let exe = TESSERACT.path().expect("checked by the caller");
    let out = Command::new(exe).arg("--list-langs").output()?;
    if !out.status.success() {
        bail!("`tesseract --list-langs` failed");
    }
    // The first line is a header: `List of available languages in "…" (3):`.
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .skip(1)
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect())
}

/// Text recognised in the PDF at `pdf`, at most `limit` bytes, with pages
/// separated by form feeds. Rendered pages go to the store's private `tmp/`.
/// Some("") if no text was found; None if the PDF could not be read at all,
/// so there is no result worth keeping.
pub fn pdf_text(store: &Store, pdf: &Path, langs: &str, limit: u64) -> Option<String> {
    let pages = page_count(pdf)?;
    let mut text = String::new();
    for page in 1..=pages.min(MAX_PAGES) {
        let remaining = limit.saturating_sub(text.len() as u64);
        if remaining == 0 {
            break;
        }
        let root = store.tmp_path();
        let png = root.with_extension("png");
        let page_s = page.to_string();
        let mut render = Command::new(PDFTOPPM.path()?);
        render
            .args(["-r", DPI, "-gray", "-png", "-singlefile"])
            .args(["-f", &page_s, "-l", &page_s])
            .arg(pdf)
            .arg(&root);
        let rendered = tools::capture(render, "pdftoppm", pdf, 0).is_some_and(|o| o.success);
        if rendered && png.is_file() {
            let mut read = Command::new(TESSERACT.path()?);
            read.arg(&png).arg("-").args(["-l", langs]);
            // Pages are read in parallel already; tesseract's own threads would
            // only compete with them.
            read.env("OMP_THREAD_LIMIT", "1");
            if let Some(out) = tools::capture(read, "tesseract", pdf, remaining) {
                if !text.is_empty() {
                    text.push('\u{c}');
                }
                text.push_str(out.stdout.trim_end());
            }
        } else {
            eprintln!("warn: {}: could not render page {page}", pdf.display());
        }
        let _ = std::fs::remove_file(&png);
    }
    if pages > MAX_PAGES {
        eprintln!(
            "note: {}: OCR read the first {MAX_PAGES} of {pages} pages",
            pdf.display()
        );
    }
    Some(text)
}

fn page_count(pdf: &Path) -> Option<u32> {
    let mut cmd = Command::new(PDFINFO.path()?);
    cmd.arg(pdf);
    let out = tools::capture(cmd, "pdfinfo", pdf, 64 * 1024)?;
    out.stdout
        .lines()
        .find_map(|l| l.strip_prefix("Pages:"))
        .and_then(|n| n.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract;
    use crate::ingest::tests::{count, opts, setup};
    use crate::maintenance;
    use crate::query::{FindArgs, search};
    use crate::store::tests::mode;
    use crate::tools::tests::scanned_pdf;

    fn found(conn: &rusqlite::Connection, a: FindArgs) -> usize {
        search(conn, &a).unwrap().0.len()
    }

    #[test]
    fn scans_are_listed_ocred_and_the_text_is_kept() {
        let Ok(ocr) = Options::new("eng") else {
            eprintln!("OCR tools not installed; skipping");
            return;
        };
        let (dir, store, mut conn) = setup("ocr");
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let pdf = scanned_pdf(&dir.join("work"), "Mietvertrag Hofgut").unwrap();
        std::fs::write(src.join("scan.pdf"), pdf).unwrap();

        // Without OCR: stored without text, and listed as such.
        crate::ingest::ingest(&store, &mut conn, &[src], &opts()).unwrap();
        let hash: String = conn
            .query_row(
                "SELECT hash FROM blobs WHERE mime = 'application/pdf'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let no_text = || FindArgs {
            no_text: true,
            ..Default::default()
        };
        assert_eq!(found(&conn, no_text()), 1);
        assert!(store.read_ocr(&hash).is_none());
        drop(conn);

        // With OCR: the text is found, and kept privately in the store.
        maintenance::reindex(&store, Some(&ocr)).unwrap();
        let text = store.read_ocr(&hash).unwrap();
        assert!(text.contains("Hofgut"), "{text:?}");
        assert_eq!(mode(&store.ocr_path(&hash)), 0o600);
        assert_eq!(mode(store.ocr_path(&hash).parent().unwrap()), 0o700);
        let leftovers = std::fs::read_dir(store.root().join("tmp")).unwrap().count();
        assert_eq!(leftovers, 0, "rendered pages are deleted");

        // A rebuild without OCR keeps the text.
        maintenance::reindex(&store, None).unwrap();
        let conn = crate::db::open(&store.index_path()).unwrap();
        let hofgut = FindArgs {
            text: Some("Hofgut".into()),
            ..Default::default()
        };
        assert_eq!(found(&conn, hofgut), 1);
        assert_eq!(found(&conn, no_text()), 0);
        assert_eq!(count(&conn, "SELECT count(*) FROM blobs"), 3);

        // Removing the blob removes its OCR text.
        assert!(store.delete(&hash).unwrap());
        assert!(!store.ocr_path(&hash).exists());
    }

    #[test]
    fn kept_ocr_text_is_used_without_ocr_and_empty_means_none() {
        let Some(pdf) = scanned_pdf(
            &std::env::temp_dir().join(format!("castle-ocr-kept-{}", std::process::id())),
            "x",
        ) else {
            return;
        };
        if PDFTOTEXT.path().is_none() {
            return;
        }
        let (dir, store, _conn) = setup("ocr-kept");
        let file = dir.join("scan.pdf");
        std::fs::write(&file, pdf).unwrap();
        let hash = crate::store::hash_file(&file).unwrap();
        store.put(&file, &hash).unwrap();

        assert_eq!(extract::analyze(&store, &hash, None).unwrap().text, None);
        store.write_ocr(&hash, "Pachtvertrag").unwrap();
        let a = extract::analyze(&store, &hash, None).unwrap();
        assert_eq!(a.text.as_deref(), Some("Pachtvertrag"));
        // OCR that found nothing is kept too, so it does not run again.
        store.write_ocr(&hash, " \n").unwrap();
        assert_eq!(extract::analyze(&store, &hash, None).unwrap().text, None);
    }
}
