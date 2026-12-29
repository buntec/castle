//! External command-line tools: pdftotext and djvutxt for text, pdfinfo for
//! PDF dates (and with pdftoppm and tesseract, OCR), ffprobe for video metadata, ffmpeg for
//! previews of videos and HEIC photos in the web UI and for perceptual hashes
//! of HEIC and AVIF photos, bsdtar for the ComicInfo.xml of RAR comics (CBR).
//! restic for `castle backup` and `castle restore`.
//!
//! Tools are optional: when one is missing, the file is still indexed, just
//! without what the tool would have found, and `castle ingest` / `castle reindex` report how many files
//! were affected.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use wait_timeout::ChildExt;

/// A pathological file must not stall the whole run.
pub const TIMEOUT: Duration = Duration::from_secs(60);

pub struct Tool {
    pub name: &'static str,
    pub package: &'static str,
    /// What files that needed the tool are indexed without when it is missing.
    pub without: &'static str,
    args: &'static [&'static str],
    path: OnceLock<Option<PathBuf>>,
    /// Files that needed this tool while it was missing.
    pub skipped: AtomicU64,
}

impl Tool {
    const fn new(
        name: &'static str,
        package: &'static str,
        without: &'static str,
        args: &'static [&'static str],
    ) -> Self {
        Tool {
            name,
            package,
            without,
            args,
            path: OnceLock::new(),
            skipped: AtomicU64::new(0),
        }
    }

    /// The executable: the path the config file gives (`set_path`), else
    /// looked up on PATH once.
    pub fn path(&self) -> Option<&Path> {
        self.path.get_or_init(|| find_in_path(self.name)).as_deref()
    }

    /// Use the executable at `path`, an absolute path, instead of looking it
    /// up on PATH. Call before the tool is first used.
    pub fn set_path(&self, path: PathBuf) {
        debug_assert!(path.is_absolute());
        if self.path.set(Some(path)).is_err() {
            panic!("{} was used before its configured path was set", self.name);
        }
    }
}

const TEXT: &str = "text";
pub static PDFTOTEXT: Tool = Tool::new("pdftotext", "poppler", TEXT, &["-q", "-enc", "UTF-8"]);
pub static DJVUTXT: Tool = Tool::new("djvutxt", "djvulibre", TEXT, &[]);
pub static FFPROBE: Tool = Tool::new("ffprobe", "ffmpeg", "capture time or location", &[]);
// Counted only by perceptual hashes of HEIC and AVIF photos (`phash`);
// previews in `castle serve` say "no preview" instead.
pub static FFMPEG: Tool = Tool::new(
    "ffmpeg",
    "ffmpeg",
    "perceptual hashes (for `dups --similar`)",
    &[],
);
// Counted only by PDF dates; OCR (`--ocr`) checks for it up front.
pub static PDFINFO: Tool = Tool::new("pdfinfo", "poppler", "PDF dates", &[]);
// For OCR (`--ocr`), which checks for them up front instead of counting.
const OCR_TEXT: &str = "OCR text of scans";
pub static PDFTOPPM: Tool = Tool::new("pdftoppm", "poppler", OCR_TEXT, &[]);
pub static TESSERACT: Tool = Tool::new("tesseract", "tesseract", OCR_TEXT, &[]);
// Unpacks a RAR comic's (CBR's) ComicInfo.xml: libarchive reads RAR 4 and 5.
pub static BSDTAR: Tool = Tool::new("bsdtar", "libarchive", "comic metadata", &[]);
// For `castle backup` and `castle restore`, which fail without it.
pub static RESTIC: Tool = Tool::new("restic", "restic", "backups", &[]);

pub const ALL: [&Tool; 6] = [&PDFTOTEXT, &PDFINFO, &DJVUTXT, &FFPROBE, &FFMPEG, &BSDTAR];

/// Run `tool <args> <file> [-]` and return at most `limit` bytes of its output
/// as text. Returns None when the tool is missing, fails without output, times
/// out without output, or produces only whitespace.
pub fn extract_text(tool: &Tool, file: &Path, limit: u64) -> Option<String> {
    let Some(cmd) = text_command(tool, file) else {
        tool.skipped.fetch_add(1, Ordering::Relaxed);
        return None;
    };
    let text = capture(cmd, tool.name, file, limit, TIMEOUT)?.stdout;
    (!text.trim().is_empty()).then_some(text)
}

/// Use the same extraction settings for ingest and in-memory scan previews.
pub fn text_command(tool: &Tool, file: &Path) -> Option<Command> {
    let mut cmd = Command::new(tool.path()?);
    cmd.args(tool.args).arg(file);
    if tool.name == "pdftotext" {
        cmd.arg("-"); // write to stdout
    }
    Some(cmd)
}

/// The content of entry `name` of the archive `file`, unpacked by `tool`
/// (bsdtar), if it is at most `limit` bytes. None when the tool is missing
/// or fails, or the entry is bigger.
pub fn archive_entry(tool: &Tool, file: &Path, name: &str, limit: u64) -> Option<Vec<u8>> {
    let Some(exe) = tool.path() else {
        tool.skipped.fetch_add(1, Ordering::Relaxed);
        return None;
    };
    let mut cmd = Command::new(exe);
    // Extract to stdout, only the first entry of that name; `--` ends the
    // options, so a name is never taken for one.
    cmd.args(["-x", "-O", "-q", "-f"])
        .arg(file)
        .arg("--")
        .arg(name);
    let out = capture_bytes(cmd, tool.name, file, limit + 1, TIMEOUT)?;
    (out.success && !out.truncated).then_some(out.stdout)
}

/// What a command printed, and whether it finished successfully.
pub struct Output<T = String> {
    pub stdout: T,
    pub success: bool,
    /// Output reached `limit` and was cut there; a tool that then fails on
    /// the closed pipe did not really fail.
    pub truncated: bool,
    /// It was killed after the timeout (and so did not succeed).
    pub timed_out: bool,
}

/// Run `cmd`, killing it after `timeout`, and return at most `limit` bytes of
/// its standard output, cut at a character boundary. `name` and `file` are
/// for warnings. None if it could not be started.
pub fn capture(
    cmd: Command,
    name: &str,
    file: &Path,
    limit: u64,
    timeout: Duration,
) -> Option<Output> {
    let Output {
        mut stdout,
        success,
        truncated,
        timed_out,
    } = capture_bytes(cmd, name, file, limit, timeout)?;
    trim_partial_char(&mut stdout);
    Some(Output {
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        success,
        truncated,
        timed_out,
    })
}

/// `capture`, for output that is not text.
pub fn capture_bytes(
    cmd: Command,
    name: &str,
    file: &Path,
    limit: u64,
    timeout: Duration,
) -> Option<Output<Vec<u8>>> {
    capture_with(cmd, name, file, limit, timeout, &[], None)
}

/// `capture_bytes`, with `input` written to the command's standard input,
/// and killing it early once `cancel` is set (then it did not succeed).
pub fn capture_with(
    mut cmd: Command,
    name: &str,
    file: &Path,
    limit: u64,
    timeout: Duration,
    input: &[&[u8]],
    cancel: Option<&AtomicBool>,
) -> Option<Output<Vec<u8>>> {
    let stdin = if !input.is_empty() {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    let mut child = match cmd
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            say!("warn: {}: running {name}: {e}", file.display());
            return None;
        }
    };
    // Written in a thread: the tool may write output before it has read
    // all of its input. A tool that exits early closes the pipe, which
    // ends the write with an error that does not matter.
    // Borrow chunks so even a large PDF can be piped repeatedly without copies.
    std::thread::scope(|scope| {
        if let Some(mut pipe) = child.stdin.take() {
            scope.spawn(move || {
                use std::io::Write;
                for part in input {
                    if pipe.write_all(part).is_err() {
                        break;
                    }
                }
            });
        }

        // Read in a thread so the timeout below applies. Dropping the pipe after
        // `limit` bytes makes the tool exit instead of blocking on a full pipe.
        let stdout = child.stdout.take()?;
        let reader = scope.spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.take(limit).read_to_end(&mut buf);
            buf
        });

        let mut timed_out = false;
        let success = match wait(&mut child, timeout, cancel) {
            Waited::Exited(status) => status.success(),
            Waited::TimedOut => {
                timed_out = true;
                say!(
                    "warn: {}: {name} timed out after {}s; keeping partial output",
                    file.display(),
                    timeout.as_secs()
                );
                let _ = child.kill();
                let _ = child.wait();
                false
            }
            Waited::Cancelled => {
                let _ = child.kill();
                let _ = child.wait();
                false
            }
            Waited::Failed => false,
        };
        let buf = reader.join().ok()?;
        let truncated = limit > 0 && buf.len() as u64 >= limit;
        Some(Output {
            stdout: buf,
            success,
            truncated,
            timed_out,
        })
    })
}

/// Output `ask` reads at most; more counts as a failure.
const ASK_LIMIT: u64 = 1 << 20;

/// Ask a program something quick, as `castle info` does: its standard output
/// if it succeeds within `timeout`, else None, without a warning (the answer
/// is only left out). On a timeout the whole process group is killed, and
/// nothing waits for the pipe: a wrapper script's child that keeps it open
/// cannot hold the caller past `timeout`.
pub fn ask(mut cmd: Command, timeout: Duration) -> Option<String> {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.take(ASK_LIMIT).read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    let start = std::time::Instant::now();
    let success = match wait(&mut child, timeout, None) {
        Waited::Exited(status) => status.success(),
        _ => false,
    };
    // Also after a success: whatever it started is of no further use.
    #[cfg(unix)]
    // SAFETY: kill touches no memory; the group is the child's own.
    unsafe {
        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
    if !success {
        return None;
    }
    let left = timeout.saturating_sub(start.elapsed());
    let buf = rx.recv_timeout(left).ok()?;
    ((buf.len() as u64) < ASK_LIMIT).then(|| String::from_utf8_lossy(&buf).into_owned())
}

enum Waited {
    Exited(std::process::ExitStatus),
    TimedOut,
    Cancelled,
    Failed,
}

/// Wait for `child` to exit, at most `timeout`; with `cancel`, looking at it
/// every so often and giving up once it is set.
fn wait(child: &mut std::process::Child, timeout: Duration, cancel: Option<&AtomicBool>) -> Waited {
    let Some(cancel) = cancel else {
        return match child.wait_timeout(timeout) {
            Ok(Some(status)) => Waited::Exited(status),
            Ok(None) => Waited::TimedOut,
            Err(_) => Waited::Failed,
        };
    };
    let start = std::time::Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Waited::Cancelled;
        }
        let left = timeout.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Waited::TimedOut;
        }
        match child.wait_timeout(left.min(CANCEL_POLL)) {
            Ok(Some(status)) => return Waited::Exited(status),
            Ok(None) => {}
            Err(_) => return Waited::Failed,
        }
    }
}

/// How soon a cancelled tool is killed.
const CANCEL_POLL: Duration = Duration::from_millis(100);

/// Output cut at a byte limit can end inside a multi-byte character: drop that
/// fragment rather than index a replacement character.
pub fn trim_partial_char(buf: &mut Vec<u8>) {
    if let Err(e) = std::str::from_utf8(buf)
        && e.error_len().is_none()
    {
        buf.truncate(e.valid_up_to());
    }
}

/// Print a note for each tool that was missing while files needed it, and
/// reset the counts.
pub fn report_skipped(then: &str) {
    for tool in ALL {
        let n = tool.skipped.swap(0, Ordering::Relaxed);
        if n > 0 {
            say!(
                "note: {n} files indexed without {}: `{}` not found (install {}), then {then}",
                tool.without,
                tool.name,
                tool.package
            );
        }
    }
}

/// A file for ffmpeg or ffprobe to read: a `file:` URL, so a path that
/// starts like one (`dir:1/…`) is not taken for another protocol.
pub fn ffmpeg_input(path: &Path) -> std::ffi::OsString {
    let mut input = std::ffi::OsString::from("file:");
    input.push(path);
    input
}

pub fn find_in_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(name))
            .find(|p| is_executable(p))
    })
}

pub fn is_executable(path: &Path) -> bool {
    let Ok(md) = std::fs::metadata(path) else {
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

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn truncation_never_splits_a_character() {
        let mut cut = "Grüße".as_bytes()[..3].to_vec();
        trim_partial_char(&mut cut);
        assert_eq!(cut, b"Gr");
        // Invalid bytes inside are left for the lossy conversion.
        let mut bad = vec![b'a', 0xff, b'b'];
        trim_partial_char(&mut bad);
        assert_eq!(bad.len(), 3);
    }

    #[test]
    fn output_cut_inside_a_character_is_reported_as_cut() {
        let mut cmd = Command::new("printf");
        cmd.arg("Gr\u{fc}\u{df}e");
        let out = capture(cmd, "printf", Path::new("-"), 3, TIMEOUT).unwrap();
        assert_eq!(out.stdout, "Gr", "the partial ü is dropped");
        assert!(out.truncated);
        let mut cmd = Command::new("printf");
        cmd.arg("ok");
        let out = capture(cmd, "printf", Path::new("-"), 3, TIMEOUT).unwrap();
        assert!(!out.truncated && out.success);
    }

    #[test]
    fn binary_output_is_kept_as_it_is() {
        let mut cmd = Command::new("printf");
        cmd.arg("\\377\\000\\303(\\342");
        let out = capture_bytes(cmd, "printf", Path::new("-"), 1024, TIMEOUT).unwrap();
        assert_eq!(out.stdout, [0xff, 0x00, 0xc3, b'(', 0xe2]);
        assert!(out.success && !out.truncated && !out.timed_out);
    }

    #[test]
    fn slow_tools_are_reported_as_timed_out() {
        let mut cmd = Command::new("sleep");
        cmd.arg("5");
        let out = capture_bytes(cmd, "sleep", Path::new("-"), 10, Duration::from_millis(100));
        let out = out.unwrap();
        assert!(out.timed_out && !out.success);
    }

    #[test]
    fn input_is_piped_and_cancelled_tools_are_killed() {
        let out = capture_with(
            Command::new("cat"),
            "cat",
            Path::new("-"),
            1024,
            TIMEOUT,
            &[b"pi", b"ped"],
            None,
        )
        .unwrap();
        assert_eq!(out.stdout, b"piped");
        assert!(out.success);

        let cancel = AtomicBool::new(true);
        let mut cmd = Command::new("sleep");
        cmd.arg("5");
        let start = std::time::Instant::now();
        let out = capture_with(
            cmd,
            "sleep",
            Path::new("-"),
            10,
            TIMEOUT,
            &[],
            Some(&cancel),
        );
        let out = out.unwrap();
        assert!(!out.success && !out.timed_out);
        assert!(start.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn asking_is_bounded_also_by_a_child_that_keeps_the_pipe() {
        let dir = std::env::temp_dir().join(format!("castle-ask-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("slow");
        // `sleep` is a child of the shell and holds stdout open.
        crate::test_script::write_script(&script, "#!/bin/sh\nsleep 20\necho late\n");
        let start = std::time::Instant::now();
        assert_eq!(ask(Command::new(&script), Duration::from_millis(300)), None);
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{:?}",
            start.elapsed()
        );

        let mut cmd = Command::new("printf");
        cmd.arg("eng\\n");
        assert_eq!(ask(cmd, TIMEOUT).as_deref(), Some("eng\n"));
        assert_eq!(ask(Command::new("false"), TIMEOUT), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ffmpeg_inputs_are_file_urls() {
        assert_eq!(ffmpeg_input(Path::new("dir:1/x")), "file:dir:1/x");
        assert_eq!(ffmpeg_input(Path::new("/s/blobs/ab")), "file:/s/blobs/ab");
    }

    #[test]
    fn missing_tool_is_counted_not_fatal() {
        static NOPE: Tool = Tool::new("castle-no-such-tool", "none", TEXT, &[]);
        assert_eq!(extract_text(&NOPE, Path::new("/dev/null"), 10), None);
        assert_eq!(NOPE.skipped.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn pdf_text_when_pdftotext_is_installed() {
        if PDFTOTEXT.path().is_none() {
            say!("pdftotext not installed; skipping");
            return;
        }
        let dir = std::env::temp_dir().join(format!("castle-pdf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("t.pdf");
        std::fs::write(&pdf, minimal_pdf("Mietvertrag 2019")).unwrap();
        let text = extract_text(&PDFTOTEXT, &pdf, 1024).unwrap();
        assert!(text.contains("Mietvertrag 2019"), "{text:?}");
        // Output is capped at the limit.
        let short = extract_text(&PDFTOTEXT, &pdf, 4).unwrap();
        assert_eq!(short.len(), 4);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn djvu_text_when_djvulibre_is_installed() {
        let dir = std::env::temp_dir().join(format!("castle-djvu-{}", std::process::id()));
        let Some(djvu) = minimal_djvu(&dir, "Pachtvertrag Hofgut") else {
            say!("djvulibre not installed; skipping");
            return;
        };
        let text = extract_text(&DJVUTXT, &djvu, 1024).unwrap();
        assert!(text.contains("Pachtvertrag Hofgut"), "{text:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A one-page bitonal DjVu with a hidden text layer, built with djvulibre's
    /// cjb2 and djvused. None when those tools are missing.
    pub fn minimal_djvu(dir: &Path, text: &str) -> Option<PathBuf> {
        let cjb2 = find_in_path("cjb2")?;
        let djvused = find_in_path("djvused")?;
        DJVUTXT.path()?;
        std::fs::create_dir_all(dir).unwrap();
        let (pbm, djvu, txt) = (dir.join("p.pbm"), dir.join("doc.djvu"), dir.join("p.txt"));
        let mut image = "P1\n8 8\n".to_string();
        image.push_str(&"1 0 1 0 1 0 1 0\n".repeat(8));
        std::fs::write(&pbm, image).unwrap();
        std::fs::write(&txt, format!("(page 0 0 8 8 (word 0 0 8 8 \"{text}\"))\n")).unwrap();
        let ok = |c: &mut Command| c.status().is_ok_and(|s| s.success());
        assert!(ok(Command::new(cjb2).arg(&pbm).arg(&djvu)));
        let script = format!("select 1; set-txt {}", txt.display());
        assert!(ok(Command::new(djvused)
            .arg(&djvu)
            .args(["-e", &script, "-s"])));
        Some(djvu)
    }

    /// A one-page PDF showing `text` in Helvetica, with a correct xref table.
    pub fn minimal_pdf(text: &str) -> Vec<u8> {
        text_pdf(text, 12)
    }

    /// `minimal_pdf`, with `created` as the `CreationDate` of its Info
    /// dictionary (written as is, so it can be any PDF date or none).
    pub fn dated_pdf(text: &str, created: &str) -> Vec<u8> {
        text_pdf_with(text, 12, Some(created))
    }

    fn text_pdf(text: &str, size: u32) -> Vec<u8> {
        text_pdf_with(text, size, None)
    }

    fn text_pdf_with(text: &str, size: u32, created: Option<&str>) -> Vec<u8> {
        let stream = format!("BT /F1 {size} Tf 72 720 Td ({text}) Tj ET");
        let mut objects = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
                .to_vec(),
            format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            )
            .into_bytes(),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        ];
        let Some(created) = created else {
            return pdf_of(objects);
        };
        objects
            .push(format!("<< /Producer (castle tests) /CreationDate ({created}) >>").into_bytes());
        pdf_with(objects, " /Info 6 0 R")
    }

    /// A PNG of `text` typed on a page, as a photo of a document is: None if
    /// pdftoppm is not installed.
    pub fn scanned_png(dir: &Path, text: &str) -> Option<Vec<u8>> {
        let pdftoppm = PDFTOPPM.path()?;
        std::fs::create_dir_all(dir).unwrap();
        let (src, page) = (dir.join("typed-png.pdf"), dir.join("page-png"));
        std::fs::write(&src, text_pdf(text, 36)).unwrap();
        let ok = Command::new(pdftoppm)
            .args(["-r", "150", "-gray", "-png", "-singlefile"])
            .arg(&src)
            .arg(&page)
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "pdftoppm failed");
        Some(std::fs::read(page.with_extension("png")).unwrap())
    }

    /// A one-page PDF with `text` only in an image, like a scan: a large-type
    /// PDF rendered by pdftoppm. None when pdftoppm is missing.
    pub fn scanned_pdf(dir: &Path, text: &str) -> Option<Vec<u8>> {
        let pdftoppm = PDFTOPPM.path()?;
        std::fs::create_dir_all(dir).unwrap();
        let (src, page) = (dir.join("typed.pdf"), dir.join("page"));
        std::fs::write(&src, text_pdf(text, 36)).unwrap();
        let ok = Command::new(pdftoppm)
            .args(["-r", "150", "-gray", "-singlefile"])
            .arg(&src)
            .arg(&page)
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "pdftoppm failed");
        // Binary PGM: `P5 <width> <height> 255`, one whitespace byte, pixels.
        let pgm = std::fs::read(page.with_extension("pgm")).unwrap();
        let mut fields = Vec::new();
        let mut at = 0;
        while fields.len() < 4 {
            let start = at
                + pgm[at..]
                    .iter()
                    .position(|b| !b.is_ascii_whitespace())
                    .unwrap();
            let len = pgm[start..]
                .iter()
                .position(|b| b.is_ascii_whitespace())
                .unwrap();
            fields.push(String::from_utf8(pgm[start..start + len].to_vec()).unwrap());
            at = start + len;
        }
        let (w, h) = (&fields[1], &fields[2]);
        let pixels = &pgm[at + 1..];
        let draw = "q 612 0 0 792 0 0 cm /Im1 Do Q";
        let mut image = format!(
            "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray \
             /BitsPerComponent 8 /Length {} >>\nstream\n",
            pixels.len()
        )
        .into_bytes();
        image.extend_from_slice(pixels);
        image.extend_from_slice(b"\nendstream");
        Some(pdf_of(vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /XObject << /Im1 5 0 R >> >> /Contents 4 0 R >>"
                .to_vec(),
            format!("<< /Length {} >>\nstream\n{draw}\nendstream", draw.len()).into_bytes(),
            image,
        ]))
    }

    /// A PDF of numbered objects (1 is the catalog), with a correct xref table.
    fn pdf_of(objects: Vec<Vec<u8>>) -> Vec<u8> {
        pdf_with(objects, "")
    }

    /// `pdf_of`, with `trailer` added to the trailer dictionary.
    fn pdf_with(objects: Vec<Vec<u8>>, trailer: &str) -> Vec<u8> {
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, obj) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n", i + 1).bytes());
            out.extend(obj);
            out.extend(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for o in offsets {
            out.extend(format!("{o:010} 00000 n \n").bytes());
        }
        out.extend(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R{trailer} >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .bytes(),
        );
        out
    }
}
