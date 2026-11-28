//! Text extraction through external command-line tools (pdftotext, djvutxt).
//!
//! Tools are optional: when one is missing, the file is still indexed, just
//! without text, and `castle ingest` / `castle reindex` report how many files
//! were affected.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use wait_timeout::ChildExt;

/// A pathological file must not stall the whole run.
const TIMEOUT: Duration = Duration::from_secs(60);

pub struct Tool {
    pub name: &'static str,
    pub package: &'static str,
    args: &'static [&'static str],
    path: OnceLock<Option<PathBuf>>,
    /// Files that needed this tool while it was missing.
    pub skipped: AtomicU64,
}

impl Tool {
    const fn new(name: &'static str, package: &'static str, args: &'static [&'static str]) -> Self {
        Tool {
            name,
            package,
            args,
            path: OnceLock::new(),
            skipped: AtomicU64::new(0),
        }
    }

    /// The executable, looked up on PATH once.
    pub fn path(&self) -> Option<&Path> {
        self.path.get_or_init(|| find_in_path(self.name)).as_deref()
    }
}

pub static PDFTOTEXT: Tool = Tool::new("pdftotext", "poppler", &["-q", "-enc", "UTF-8"]);
pub static DJVUTXT: Tool = Tool::new("djvutxt", "djvulibre", &[]);

pub const ALL: [&Tool; 2] = [&PDFTOTEXT, &DJVUTXT];

/// Run `tool <args> <file> [-]` and return at most `limit` bytes of its output
/// as text. Returns None when the tool is missing, fails without output, times
/// out without output, or produces only whitespace.
pub fn extract_text(tool: &Tool, file: &Path, limit: u64) -> Option<String> {
    let Some(exe) = tool.path() else {
        tool.skipped.fetch_add(1, Ordering::Relaxed);
        return None;
    };
    let mut cmd = Command::new(exe);
    cmd.args(tool.args).arg(file);
    if tool.name == "pdftotext" {
        cmd.arg("-"); // write to stdout
    }
    let mut child = match cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("warn: {}: running {}: {e}", file.display(), tool.name);
            return None;
        }
    };

    // Read in a thread so the timeout below applies. Dropping the pipe after
    // `limit` bytes makes the tool exit instead of blocking on a full pipe.
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.take(limit).read_to_end(&mut buf);
        buf
    });

    if let Ok(None) = child.wait_timeout(TIMEOUT) {
        eprintln!(
            "warn: {}: {} timed out after {}s; keeping partial text",
            file.display(),
            tool.name,
            TIMEOUT.as_secs()
        );
        let _ = child.kill();
        let _ = child.wait();
    }
    let mut buf = reader.join().ok()?;
    trim_partial_char(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    (!text.trim().is_empty()).then(|| text.into_owned())
}

/// Output cut at a byte limit can end inside a multi-byte character: drop that
/// fragment rather than index a replacement character.
fn trim_partial_char(buf: &mut Vec<u8>) {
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
            eprintln!(
                "note: {n} files indexed without text: `{}` not found (install {}), then {then}",
                tool.name, tool.package
            );
        }
    }
}

pub fn find_in_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(name))
            .find(|p| is_executable(p))
    })
}

fn is_executable(path: &Path) -> bool {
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
    fn missing_tool_is_counted_not_fatal() {
        static NOPE: Tool = Tool::new("castle-no-such-tool", "none", &[]);
        assert_eq!(extract_text(&NOPE, Path::new("/dev/null"), 10), None);
        assert_eq!(NOPE.skipped.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn pdf_text_when_pdftotext_is_installed() {
        if PDFTOTEXT.path().is_none() {
            eprintln!("pdftotext not installed; skipping");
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
            eprintln!("djvulibre not installed; skipping");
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
        let stream = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
                .to_string(),
            format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, obj) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n{obj}\nendobj\n", i + 1).bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for o in offsets {
            out.extend(format!("{o:010} 00000 n \n").bytes());
        }
        out.extend(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .bytes(),
        );
        out
    }
}
