//! OCR of PDFs without a text layer (scans), for `--ocr`, `castle ocr` and
//! the web UI: each page is rendered with `pdftoppm` and read with
//! `tesseract`. Photos of documents are read too, but only when asked for
//! one by one (`castle ocr`, the web UI): never by `--ocr`, which would read
//! every photo. Slow (seconds per page), so a complete result is kept in the
//! store (`Store::write_ocr`) and later analyses of the same blob, with or
//! without `--ocr`, read it from there. An incomplete one (a page failed) is
//! indexed but not kept, so OCR runs again.
//!
//! Pages go from pdftoppm to tesseract through memory, never a file: OCR
//! needs no lock, and nothing derived from a blob lands on disk (`castle
//! serve` runs it while other commands may change the store).
//!
//! Callers OCR a blob at most once per command (ingest: only the worker that
//! stored it), and pages are read one at a time per worker: as many at once
//! as there are cores, each bounded in size by `MAX_SIDE`.

pub mod searchable;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Result, bail};

use crate::store::Store;
use crate::thumb;
use crate::tools::{self, PDFINFO, PDFTOPPM, PDFTOTEXT, TESSERACT, Tool};

/// Set to stop OCR early: its tools are killed, and the result is incomplete.
pub type Cancel<'a> = Option<&'a AtomicBool>;

/// What OCR reads in a blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// A PDF: OCRed only if it has no text layer.
    Pdf,
    /// A photo (of a document, one hopes): only when asked for by itself.
    Image,
}

/// What OCR reads in a blob of type `mime`, if anything. Kept OCR text of
/// these types is what the index holds for them (`extract`).
pub fn source_of(mime: &str) -> Option<Source> {
    if mime == "application/pdf" {
        Some(Source::Pdf)
    } else if thumb::DOCUMENT_TYPES.contains(&mime) {
        Some(Source::Image)
    } else {
        None
    }
}

/// Pages beyond this are not read: a long scan is usually a book, and the
/// first pages are enough to find it.
pub const MAX_PAGES: u32 = 100;
/// Rendering resolution; tesseract works best on text 20–30 pixels high.
const DPI: u32 = 300;
/// Longest side of a rendered page, in pixels: A4 at 300 DPI is 3508. Larger
/// pages (posters, drawings) are rendered at a lower resolution, so a page
/// never takes more than about 30 MB as an image.
const MAX_SIDE: u32 = 6000;
/// A rendered page, as PNG: a 6000 × 6000 grey page that does not compress
/// at all, and then some.
const MAX_PAGE_BYTES: u64 = 40 << 20;
/// Rendering or reading one page: generous, since a single-threaded
/// tesseract with several languages on a slow machine takes minutes, and a
/// page that times out is retried on every run.
const PAGE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// PDFs whose OCR failed, entirely or on some page, since the last report.
static INCOMPLETE: AtomicU64 = AtomicU64::new(0);

/// OCR settings for one command.
#[derive(Clone)]
pub struct Options {
    /// Tesseract languages, e.g. `eng` or `deu+eng`.
    pub langs: String,
    tools: Tools,
}

#[derive(Clone)]
struct Tools {
    pdfinfo: PathBuf,
    pdftoppm: PathBuf,
    tesseract: PathBuf,
}

/// Poppler reads a stored file by path or an unsaved scan from stdin.
#[derive(Clone, Copy)]
struct Pdf<'a> {
    path: &'a Path,
    stdin: Option<&'a [u8]>,
}

impl<'a> Pdf<'a> {
    fn new(path: Option<&'a Path>, bytes: &'a [u8]) -> Self {
        match path {
            Some(path) => Self::file(path),
            None => Self {
                path: Path::new("-"),
                stdin: Some(bytes),
            },
        }
    }

    fn file(path: &'a Path) -> Self {
        Self { path, stdin: None }
    }
}

/// Width and height in points, by page number.
type PageSizes = HashMap<u32, (f64, f64)>;

/// The result of reading one PDF.
pub struct Recognized {
    /// Pages separated by form feeds.
    pub text: String,
    /// Every page read was rendered and recognised, so the text is worth keeping.
    pub complete: bool,
    /// Why not, if not: the first thing that failed.
    pub problem: Option<String>,
}

impl Recognized {
    fn failed(problem: String) -> Recognized {
        Recognized {
            text: String::new(),
            complete: false,
            problem: Some(problem),
        }
    }
}

/// Languages one OCR may ask for at most: each is a model tesseract loads.
const MAX_LANGS: usize = 8;

/// Why OCR cannot run, if a tool it needs is missing.
pub fn missing_tools() -> Option<String> {
    let missing: Vec<String> = [&PDFTOTEXT, &PDFINFO, &PDFTOPPM, &TESSERACT]
        .into_iter()
        .filter(|t| t.path().is_none())
        .map(|t| format!("`{}` ({})", t.name, t.package))
        .collect();
    (!missing.is_empty())
        .then(|| format!("OCR needs {}; install it and try again", missing.join(", ")))
}

impl Options {
    /// Fails unless every tool OCR needs is installed, with the language data.
    /// `origin` says where `langs` came from, for errors.
    pub fn new(langs: &str, origin: &str) -> Result<Options> {
        Options::with_tools(langs, origin, installed_tools()?)
    }

    /// Like `new`, with `installed` the languages tesseract has (as
    /// `installed_languages` gives them), so it is not asked again.
    pub fn with_installed(langs: &str, installed: &[String], origin: &str) -> Result<Options> {
        let tools = installed_tools()?;
        let langs = check_langs(langs, installed, origin)?;
        Ok(Options { langs, tools })
    }

    /// Options naming tools that do not exist, for tests that never run them.
    #[cfg(test)]
    pub fn for_tests(langs: &str) -> Options {
        let none = || PathBuf::from("/nonexistent");
        Options {
            langs: langs.to_string(),
            tools: Tools {
                pdfinfo: none(),
                pdftoppm: none(),
                tesseract: none(),
            },
        }
    }

    fn with_tools(langs: &str, origin: &str, tools: Tools) -> Result<Options> {
        let installed = installed_langs(&tools.tesseract)?;
        let langs = check_langs(langs, &installed, origin)?;
        Ok(Options { langs, tools })
    }

    /// Text of a stored PDF without a text layer, at most `limit` bytes: kept
    /// OCR text if there is some, else the result of OCR, kept if complete.
    /// None if no text was found or the PDF could not be read.
    pub fn text_of(&self, store: &Store, hash: &str, limit: u64) -> Option<String> {
        let text = match store.read_ocr(hash) {
            Some(kept) => kept,
            None => self.recognize(store, hash, limit),
        };
        (!text.trim().is_empty()).then_some(text)
    }

    fn recognize(&self, store: &Store, hash: &str, limit: u64) -> String {
        let r = self.pdf_text(&store.blob_path(hash), limit, None);
        let found = if r.text.trim().is_empty() {
            "no text"
        } else {
            "text"
        };
        if !r.complete {
            INCOMPLETE.fetch_add(1, Ordering::Relaxed);
            say!("ocr: {}: {found}, but OCR failed in part", &hash[..12]);
            return r.text;
        }
        say!("ocr: {}: {found}", &hash[..12]);
        if let Err(e) = store.write_ocr(hash, &r.text) {
            say!("warn: {e:#}; OCR will run again next time");
        }
        r.text
    }

    /// Text recognised in the file at `path`, of type `mime`, read as
    /// `source_of` says; at most `limit` bytes.
    pub fn file_text(&self, path: &Path, mime: &str, limit: u64, cancel: Cancel) -> Recognized {
        match source_of(mime) {
            Some(Source::Pdf) => self.pdf_text(path, limit, cancel),
            Some(Source::Image) => self.image_text(path, mime, limit, cancel),
            None => Recognized::failed(format!("OCR does not read {mime}")),
        }
    }

    /// Text recognised in the photo at `path`, of type `mime`, at most
    /// `limit` bytes. Upright, at most `MAX_SIDE` on each side, as a page is.
    pub fn image_text(&self, path: &Path, mime: &str, limit: u64, cancel: Cancel) -> Recognized {
        if is_cancelled(cancel) {
            return Recognized::failed("cancelled".into());
        }
        let img = match thumb::document_picture(path, mime, MAX_SIDE, PAGE_TIMEOUT, cancel) {
            Ok(img) => img.into_luma8(),
            Err(e) => {
                if is_cancelled(cancel) {
                    return Recognized::failed("cancelled".into());
                }
                say!("warn: {}: could not decode it: {e:#}", path.display());
                return Recognized::failed(format!("could not decode the photo: {e:#}"));
            }
        };
        // Binary PGM, which tesseract reads without castle encoding it.
        let mut pgm = format!("P5\n{} {}\n255\n", img.width(), img.height()).into_bytes();
        pgm.extend_from_slice(img.as_raw());
        drop(img);
        match self.tesseract(path, pgm, limit, cancel) {
            Some(text) => Recognized {
                text: text.trim_end().to_string(),
                complete: true,
                problem: None,
            },
            None if is_cancelled(cancel) => Recognized::failed("cancelled".into()),
            None => {
                say!("warn: {}: could not read it", path.display());
                Recognized::failed("tesseract could not read it".into())
            }
        }
    }

    /// Text tesseract reads in `image` (any type it knows), at most `limit`
    /// bytes; None if it failed. `file` is for warnings.
    fn tesseract(&self, file: &Path, image: Vec<u8>, limit: u64, cancel: Cancel) -> Option<String> {
        let mut read = Command::new(&self.tools.tesseract);
        read.args(["stdin", "-", "-l", &self.langs]);
        // Pages are read in parallel already; tesseract's own threads would
        // only compete with them.
        read.env("OMP_THREAD_LIMIT", "1");
        let out = tools::capture_with(
            read,
            "tesseract",
            file,
            limit,
            PAGE_TIMEOUT,
            &[&image],
            cancel,
        )?;
        if !(out.success || out.truncated) {
            return None;
        }
        let mut bytes = out.stdout;
        tools::trim_partial_char(&mut bytes);
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Text recognised in the PDF at `pdf`, at most `limit` bytes.
    pub fn pdf_text(&self, pdf: &Path, limit: u64, cancel: Cancel) -> Recognized {
        if is_cancelled(cancel) {
            return Recognized::failed("cancelled".into());
        }
        let Some((pages, sizes)) = self.page_info(Pdf::file(pdf), cancel) else {
            say!("warn: {}: pdfinfo cannot read it; not OCRed", pdf.display());
            return Recognized::failed("pdfinfo cannot read it".into());
        };
        let mut text = String::new();
        let mut complete = true;
        let mut problem = None;
        for page in 1..=pages.min(MAX_PAGES) {
            // A page after the first needs room for its separator.
            let separator = u64::from(!text.is_empty());
            let remaining = limit.saturating_sub(text.len() as u64 + separator);
            if remaining == 0 {
                break;
            }
            if is_cancelled(cancel) {
                complete = false;
                problem = Some("cancelled".to_string());
                break;
            }
            match self.read_page(pdf, page, sizes.get(&page).copied(), remaining, cancel) {
                Ok(page_text) => {
                    if separator == 1 {
                        text.push('\u{c}');
                    }
                    text.push_str(page_text.trim_end());
                }
                Err(why) => {
                    complete = false;
                    problem.get_or_insert(why);
                }
            }
        }
        if pages > MAX_PAGES {
            say!(
                "note: {}: OCR read the first {MAX_PAGES} of {pages} pages",
                pdf.display()
            );
        }
        Recognized {
            text,
            complete,
            problem,
        }
    }

    /// Render one page and read it. Err (with a warning) saying which failed.
    fn read_page(
        &self,
        pdf: &Path,
        page: u32,
        size: Option<(f64, f64)>,
        limit: u64,
        cancel: Cancel,
    ) -> Result<String, String> {
        let cancelled = || is_cancelled(cancel);
        let Some(png) = self.render_page(Pdf::file(pdf), page, size, false, cancel) else {
            if cancelled() {
                return Err("cancelled".into());
            }
            say!("warn: {}: could not render page {page}", pdf.display());
            return Err(format!("could not render page {page}"));
        };
        match self.tesseract(pdf, png, limit, cancel) {
            Some(text) => Ok(text),
            None if cancelled() => Err("cancelled".into()),
            None => {
                say!("warn: {}: could not read page {page}", pdf.display());
                Err(format!("tesseract could not read page {page}"))
            }
        }
    }

    fn render_page(
        &self,
        pdf: Pdf<'_>,
        page: u32,
        size: Option<(f64, f64)>,
        crop: bool,
        cancel: Cancel,
    ) -> Option<Vec<u8>> {
        let page_s = page.to_string();
        let mut render = Command::new(&self.tools.pdftoppm);
        render.args(["-gray", "-png", "-singlefile"]);
        if crop {
            render.arg("-cropbox");
        }
        match size {
            Some((w, h)) => render.args(["-r", &dpi_for(w, h).to_string()]),
            // Size unknown: fit the page into the pixel limit instead.
            None => render.args(["-scale-to", &MAX_SIDE.to_string()]),
        };
        // No output root: the page goes to stdout.
        render.args(["-f", &page_s, "-l", &page_s]).arg(pdf.path);
        tools::capture_with(
            render,
            "pdftoppm",
            pdf.path,
            MAX_PAGE_BYTES,
            PAGE_TIMEOUT,
            pdf.stdin.as_slice(),
            cancel,
        )
        .filter(|o| o.success && !o.truncated && !o.stdout.is_empty())
        .map(|o| o.stdout)
    }

    /// The number of pages, and the size in points of each of the first
    /// `MAX_PAGES`.
    fn page_info(&self, pdf: Pdf<'_>, cancel: Cancel) -> Option<(u32, PageSizes)> {
        let mut cmd = Command::new(&self.tools.pdfinfo);
        cmd.args(["-f", "1", "-l", &MAX_PAGES.to_string()])
            .arg(pdf.path);
        let out = tools::capture_with(
            cmd,
            "pdfinfo",
            pdf.path,
            256 * 1024,
            tools::TIMEOUT,
            pdf.stdin.as_slice(),
            cancel,
        )?;
        let info = String::from_utf8_lossy(&out.stdout);
        let pages = info
            .lines()
            .find_map(|l| l.strip_prefix("Pages:"))
            .and_then(|n| n.trim().parse().ok())?;
        Some((pages, page_sizes(&info)))
    }
}

/// Print a warning if OCR failed on some PDFs, and reset the count.
pub fn report_incomplete(then: &str) {
    let n = INCOMPLETE.swap(0, Ordering::Relaxed);
    if n > 0 {
        say!(
            "warning: OCR failed on {n} PDFs, entirely or on some pages (see above); \
             what was read is searchable but not kept; {then} to try again"
        );
    }
}

/// Resolution for a page of `w` × `h` points: `DPI`, or less if the page would
/// be larger than `MAX_SIDE` pixels.
fn dpi_for(w: f64, h: f64) -> u32 {
    let side = w.max(h);
    if !side.is_finite() || side <= 0.0 {
        return DPI;
    }
    let fit = (f64::from(MAX_SIDE) * 72.0 / side).floor() as u32;
    fit.clamp(1, DPI)
}

/// `Page    3 size:  612 x 792 pts (letter)` lines of `pdfinfo -f -l`.
fn page_sizes(info: &str) -> PageSizes {
    info.lines()
        .filter_map(|l| {
            let rest = l.strip_prefix("Page")?;
            let (n, size) = rest.split_once("size:")?;
            let mut dims = size.split_whitespace();
            let w = dims.next()?.parse().ok()?;
            (dims.next()? == "x").then_some(())?;
            let h = dims.next()?.parse().ok()?;
            Some((n.trim().parse().ok()?, (w, h)))
        })
        .collect()
}

fn is_cancelled(cancel: Cancel) -> bool {
    cancel.is_some_and(|c| c.load(Ordering::Relaxed))
}

/// The tools OCR runs, if all are installed (pdftotext too, which tells a
/// scan from a PDF with a text layer).
fn installed_tools() -> Result<Tools> {
    if let Some(why) = missing_tools() {
        bail!("{why}");
    }
    let path = |t: &Tool| t.path().expect("checked above").to_path_buf();
    Ok(Tools {
        pdfinfo: path(&PDFINFO),
        pdftoppm: path(&PDFTOPPM),
        tesseract: path(&TESSERACT),
    })
}

/// `langs` (`deu+eng`) with every language one of `installed`, trimmed, each
/// once, at most `MAX_LANGS`. `origin` says where it came from, for errors.
pub fn check_langs(langs: &str, installed: &[String], origin: &str) -> Result<String> {
    let langs = langs.trim();
    if langs.is_empty() {
        bail!("{origin} must not be empty");
    }
    let mut distinct: Vec<&str> = Vec::new();
    for l in langs.split('+') {
        if l.is_empty() {
            bail!("{origin}: {langs:?} names an empty language; join them like deu+eng");
        }
        if !distinct.contains(&l) {
            distinct.push(l);
        }
    }
    if distinct.len() > MAX_LANGS {
        bail!("{origin}: at most {MAX_LANGS} languages at once");
    }
    let unknown: Vec<&str> = distinct
        .iter()
        .copied()
        .filter(|l| !installed.iter().any(|i| i == l))
        .collect();
    if !unknown.is_empty() {
        bail!(
            "tesseract has no language data for {} (from {origin}); \
             `tesseract --list-langs` lists what is installed",
            unknown.join(", ")
        );
    }
    Ok(distinct.join("+"))
}

/// Read only the header lines of a reviewed scan for a transient name suggestion.
/// The browser sends the top 40% at a maximum full-page long side of 4000.
/// Decode as bounded JPEG here so the OCR process only sees pixel data.
pub fn scan_header(jpeg: &[u8], langs: &str, cancel: &AtomicBool) -> Option<Vec<String>> {
    use image::ImageDecoder;
    let decoder = image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(jpeg)).ok()?;
    let (w, h) = decoder.dimensions();
    if w > 4000 || h > 1600 {
        return None;
    }
    let gray = image::DynamicImage::from_decoder(decoder)
        .ok()?
        .into_luma8();
    let mut pgm = format!("P5\n{w} {h}\n255\n").into_bytes();
    pgm.extend_from_slice(gray.as_raw());
    drop(gray);
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let mut read = Command::new(TESSERACT.path()?);
    read.args(["stdin", "-", "-l", langs, "-c", "tessedit_create_tsv=1"]);
    read.env("OMP_THREAD_LIMIT", "1");
    let out = tools::capture_with(
        read,
        "tesseract",
        Path::new("scan"),
        1 << 20,
        Duration::from_secs(15),
        &[&pgm],
        Some(cancel),
    )?;
    out.success
        .then(|| header_lines(&String::from_utf8_lossy(&out.stdout)))
}

// TSV level 4 starts a line, level 5 carries each word and its confidence.
// Keep a blank in place of an uncertain line, never splice its words together.
fn header_lines(tsv: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut confident = false;
    for row in tsv.lines() {
        if row.starts_with("4\t") {
            if lines.len() == 16 {
                break;
            }
            lines.push(String::new());
            confident = true;
        } else if confident && row.starts_with("5\t") {
            let mut fields = row.splitn(12, '\t');
            let score = fields.nth(10).and_then(|s| s.parse::<f32>().ok());
            let word = fields.next().unwrap_or_default().trim();
            let line = lines.last_mut().unwrap();
            if !score.is_some_and(|s| s >= 75.) || word.is_empty() || line.len() + word.len() > 512
            {
                confident = false;
                line.clear();
            } else {
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(word);
            }
        }
    }
    lines
}

/// The languages the installed tesseract has data for, sorted.
pub fn installed_languages() -> Result<Vec<String>> {
    let Some(tesseract) = TESSERACT.path() else {
        bail!("OCR needs `tesseract`; install it and try again");
    };
    let mut langs = installed_langs(tesseract)?;
    langs.sort();
    Ok(langs)
}

fn installed_langs(tesseract: &Path) -> Result<Vec<String>> {
    let out = Command::new(tesseract).arg("--list-langs").output()?;
    if !out.status.success() {
        bail!("`tesseract --list-langs` failed");
    }
    Ok(parse_langs(&String::from_utf8_lossy(&out.stdout)))
}

/// The languages in `tesseract --list-langs` output, as it lists them.
pub fn parse_langs(list: &str) -> Vec<String> {
    // The first line is a header: `List of available languages in "…" (3):`.
    // `osd` (orientation and script detection) reads no text.
    list.lines()
        .skip(1)
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty() && l != "osd")
        .collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::extract;
    use crate::ingest::tests::{count, opts, setup};
    use crate::maintenance;
    use crate::query::{FilterArgs, FindArgs, search};
    use crate::store::tests::mode;
    use crate::tools::tests::scanned_pdf;

    #[test]
    fn uncertain_words_discard_the_whole_header_line() {
        let word = |score, text| format!("5\t1\t1\t1\t1\t1\t0\t0\t50\t10\t{score}\t{text}\n");
        let tsv = [
            "4\t1\n",
            &word(96, "Green"),
            &word(88, "Energy"),
            "4\t2\n",
            &word(95, "Total"),
            &word(31, "123"),
            &word(99, "USD"),
        ]
        .concat();
        assert_eq!(header_lines(&tsv), ["Green Energy", ""]);
        assert!(scan_header(b"bad jpeg", "eng", &AtomicBool::new(false)).is_none());
    }

    /// Real OCR options, or None (the test is skipped) where the tools are
    /// missing. CI installs them on Linux, so there they must be present.
    pub fn real() -> Option<Options> {
        match Options::new("eng", "--ocr-lang") {
            Ok(o) => Some(o),
            Err(e) if std::env::var_os("CI").is_some() && cfg!(target_os = "linux") => {
                panic!("OCR tools must be installed in CI: {e:#}")
            }
            Err(_) => {
                say!("OCR tools not installed; skipping");
                None
            }
        }
    }

    /// OCR options with `tesseract` replaced by a shell script; `$REAL` in it
    /// is the real tesseract.
    pub fn with_script(dir: &Path, script: &str) -> Options {
        let real = TESSERACT.path().unwrap();
        let fake = dir.join("fake-tesseract");
        let body = format!(
            "#!/bin/sh\nREAL='{}'\ncase \"$1\" in --list-langs) exec \"$REAL\" \"$@\";; esac\n{script}\n",
            real.display()
        );
        crate::test_script::write_script(&fake, &body);
        Options::with_tools(
            "eng",
            "--ocr-lang",
            Tools {
                pdfinfo: PDFINFO.path().unwrap().to_path_buf(),
                pdftoppm: PDFTOPPM.path().unwrap().to_path_buf(),
                tesseract: fake,
            },
        )
        .unwrap()
    }

    fn found(conn: &rusqlite::Connection, a: FindArgs) -> usize {
        search(conn, &a).unwrap().0.len()
    }

    fn hofgut() -> FindArgs {
        FindArgs::from(FilterArgs {
            text: Some("Hofgut".into()),
            ..Default::default()
        })
    }

    fn no_text() -> FindArgs {
        FindArgs::from(FilterArgs {
            no_text: true,
            ..Default::default()
        })
    }

    fn pdf_hash(conn: &rusqlite::Connection) -> String {
        conn.query_row(
            "SELECT hash FROM blobs WHERE mime = 'application/pdf'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// A test store with one scan among the setup's text files.
    fn store_with_scan(name: &str, copies: usize) -> Option<(crate::store::tests::TestDir, Store)> {
        real()?;
        let (dir, store, conn) = setup(name);
        drop(conn);
        let pdf = scanned_pdf(&dir.join("work"), "Mietvertrag Hofgut").unwrap();
        for i in 0..copies {
            std::fs::write(dir.join(format!("src/scan{i}.pdf")), &pdf).unwrap();
        }
        Some((dir, store))
    }

    #[test]
    fn scans_are_listed_ocred_and_the_text_is_kept() {
        let Some((dir, store)) = store_with_scan("ocr", 1) else {
            return;
        };
        let mut conn = crate::db::open(&store.index_path()).unwrap();

        // Without OCR: stored without text, and listed as such.
        crate::ingest::ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let hash = pdf_hash(&conn);
        assert_eq!(found(&conn, no_text()), 1);
        assert!(store.read_ocr(&hash).is_none());
        drop(conn);

        // With OCR, in a store restored without tmp/: the text is found, and
        // kept privately in the store.
        std::fs::remove_dir(store.root().join("tmp")).unwrap();
        maintenance::reindex(&store, Some(&real().unwrap())).unwrap();
        let text = store.read_ocr(&hash).unwrap();
        assert!(text.contains("Hofgut"), "{text:?}");
        assert_eq!(mode(&store.ocr_path(&hash)), 0o600);
        assert_eq!(mode(store.ocr_path(&hash).parent().unwrap()), 0o700);
        let leftovers = std::fs::read_dir(store.root().join("tmp")).unwrap().count();
        assert_eq!(leftovers, 0, "rendered pages are deleted");

        // A rebuild without OCR keeps the text.
        maintenance::reindex(&store, None).unwrap();
        let conn = crate::db::open(&store.index_path()).unwrap();
        assert_eq!(found(&conn, hofgut()), 1);
        assert_eq!(found(&conn, no_text()), 0);
        assert_eq!(count(&conn, "SELECT count(*) FROM blobs"), 3);

        // Removing the blob removes its OCR text.
        assert!(store.delete(&hash).unwrap());
        assert!(!store.ocr_path(&hash).exists());
    }

    #[test]
    fn failed_ocr_is_not_kept_and_runs_again() {
        let Some((dir, store)) = store_with_scan("ocr-fail", 1) else {
            return;
        };
        let mut conn = crate::db::open(&store.index_path()).unwrap();
        crate::ingest::ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let hash = pdf_hash(&conn);
        drop(conn);

        let broken = with_script(&dir, "exit 1");
        maintenance::reindex(&store, Some(&broken)).unwrap();
        assert!(store.read_ocr(&hash).is_none(), "a failure is not kept");

        maintenance::reindex(&store, Some(&real().unwrap())).unwrap();
        let conn = crate::db::open(&store.index_path()).unwrap();
        assert_eq!(found(&conn, hofgut()), 1, "the next run tries again");
    }

    #[test]
    fn the_same_new_scan_twice_is_ocred_once() {
        let Some((dir, store)) = store_with_scan("ocr-twice", 2) else {
            return;
        };
        let calls = dir.join("calls");
        let counting = with_script(
            &dir,
            &format!("echo x >> '{}'\nexec \"$REAL\" \"$@\"", calls.display()),
        );
        let mut conn = crate::db::open(&store.index_path()).unwrap();
        let o = crate::ingest::Options {
            ocr: Some(counting),
            ..opts()
        };
        crate::ingest::ingest(&store, &mut conn, &[dir.join("src")], &o).unwrap();
        assert_eq!(std::fs::read_to_string(&calls).unwrap().lines().count(), 1);
        assert_eq!(found(&conn, hofgut()), 1);
    }

    #[test]
    fn kept_ocr_text_is_used_without_ocr_and_empty_means_none() {
        if PDFTOTEXT.path().is_none() {
            return;
        }
        let (dir, store, _conn) = setup("ocr-kept");
        let Some(pdf) = scanned_pdf(&dir.join("work"), "x") else {
            return;
        };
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

    #[test]
    fn duplicate_scans_are_counted_once() {
        let Some((dir, store)) = store_with_scan("ocr-count", 2) else {
            return;
        };
        let mut conn = crate::db::open(&store.index_path()).unwrap();
        let s = crate::ingest::ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        assert_eq!(s.pdfs_without_text, 1);
        assert_eq!(found(&conn, no_text()), 1);
    }

    #[test]
    fn unreadable_pdfs_and_cut_output_are_handled() {
        let Some(ocr) = real() else {
            return;
        };
        let (dir, _store, _conn) = setup("ocr-limits");
        // Not a PDF pdfinfo can read: incomplete, so it is not kept.
        let bad = dir.join("bad.pdf");
        std::fs::write(&bad, "%PDF-1.4 garbage").unwrap();
        assert!(!ocr.pdf_text(&bad, 1024, None).complete);

        // A page cut at the limit inside a character is still a page read.
        let scan = dir.join("scan.pdf");
        std::fs::write(&scan, scanned_pdf(&dir.join("work"), "Hofgut").unwrap()).unwrap();
        let r = ocr.pdf_text(&scan, 3, None);
        assert!(r.complete, "cut output is not a failure");
        assert!(r.text.len() <= 3, "{:?}", r.text);
    }

    #[test]
    fn languages_are_checked_each_once() {
        let installed = ["deu", "eng"].map(String::from);
        let ok = |l: &str| check_langs(l, &installed, "--lang").unwrap();
        let err = |l: &str| format!("{:#}", check_langs(l, &installed, "--lang").unwrap_err());
        assert_eq!(ok("eng"), "eng");
        assert_eq!(ok(" deu+eng\n"), "deu+eng");
        assert_eq!(ok("eng+eng+deu+eng"), "eng+deu");
        assert!(err("").contains("must not be empty"));
        assert!(err("  ").contains("must not be empty"));
        assert!(err("eng+").contains("empty language"));
        assert!(err("eng++deu").contains("empty language"));
        assert!(err("osd").contains("no language data for osd"));
        assert!(err("fra+eng+xx").contains("for fra, xx"));
        assert!(err("eng -l x").contains("no language data"));
        let many = ["a", "b", "c", "d", "e", "f", "g", "h", "i"].join("+");
        assert!(err(&many).contains("at most 8"));
        assert_eq!(ok(&["eng"; 1000].join("+")), "eng");
    }

    #[test]
    fn large_pages_are_rendered_within_the_pixel_limit() {
        assert_eq!(dpi_for(612.0, 792.0), DPI, "letter at full resolution");
        // A 36 × 48 inch drawing: 125 DPI keeps the long side at 6000 pixels.
        let dpi = dpi_for(36.0 * 72.0, 48.0 * 72.0);
        assert_eq!(dpi, 125);
        assert!(48 * dpi <= MAX_SIDE);
        assert_eq!(dpi_for(0.0, 0.0), DPI);
        assert_eq!(dpi_for(1e9, 1.0), 1);

        let info = "Pages:          2\nPage    1 size:  612 x 792 pts (letter)\n\
                    Page    2 size:  2592 x 3456 pts\nFile size: 10 bytes\n";
        let sizes = page_sizes(info);
        assert_eq!(sizes[&1], (612.0, 792.0));
        assert_eq!(sizes[&2], (2592.0, 3456.0));
        assert_eq!(sizes.len(), 2);
    }
}
