//! Content analysis of a stored blob: type sniffing, metadata and text.
//! A pure function of the bytes (and of OCR text kept in the store, which
//! depends on nothing else), so `castle reindex` reproduces it exactly.
//! Runs in parallel; must not touch the database.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

use anyhow::Result;

use crate::books::{Book, DocMeta};
use crate::store::Store;
use crate::{comic, epub, fb2, mobi, ocr, office, phash, raw, tools, video};

const EPUB: &str = "application/epub+zip";
/// MOBI, AZW, AZW3 (KF8) and PRC: Palm databases of type `BOOKMOBI`.
const MOBI: &str = "application/x-mobipocket-ebook";

/// Bytes read for type sniffing.
pub const SNIFF_LEN: u64 = 8 * 1024;
/// Text beyond this is not indexed, nor kept from OCR.
pub const MAX_TEXT: u64 = 1024 * 1024;

#[derive(Debug)]
pub struct Analysis {
    pub mime: Option<String>,
    pub kind: &'static str,
    pub media: Option<Media>,
    pub text: Option<String>,
    /// Perceptual hash of a photo (`phash`), for finding similar ones.
    pub phash: Option<u64>,
    /// What a document or book says about itself: title, authors, …
    pub doc: Option<DocMeta>,
    pub audio: Option<crate::audio::AudioMeta>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Media {
    pub taken_at: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub make: Option<String>,
    pub model: Option<String>,
    /// Where `taken_at` came from: "exif", "metadata" (a video's container,
    /// a PDF's Info dictionary, an ebook's publication date, an Office
    /// document's creation date) or "filename".
    pub taken_source: Option<&'static str>,
}

/// Analyse a stored blob. A PDF without a text layer, or a photo of a
/// type OCR reads (`ocr::source_of`), gets the OCR text kept for it, if any;
/// with `ocr`, a PDF is OCRed if it has none yet (a photo never is: only
/// when asked for, by `castle ocr` or the web UI). Dates from source
/// filenames are applied separately (`db::fill_date_from_name`), because
/// one blob can have many names.
pub fn analyze(store: &Store, hash: &str, ocr: Option<&ocr::Options>) -> Result<Analysis> {
    let path = store.blob_path(hash);
    analyze_file(&path, |mime| {
        if mime == "application/pdf" {
            scanned_text(store, hash, ocr)
        } else {
            kept(store.read_ocr(hash))
        }
    })
}

/// Analyse a copy of blob `hash` not yet in `blobs/` (an upload staged in
/// `tmp/`), as `analyze` without OCR analyses the blob: from its bytes and
/// any OCR text kept for it.
pub fn analyze_staged(store: &Store, path: &Path, hash: &str) -> Result<Analysis> {
    analyze_file(path, |_| kept(store.read_ocr(hash)))
}

/// The text the index holds for a stored blob whose kept OCR text is
/// `text` (which need not be in the store yet), as `analyze` finds it.
pub fn text_with_kept(store: &Store, hash: &str, text: &str) -> Result<Option<String>> {
    let path = store.blob_path(hash);
    let mime = sniff_file(&path)?;
    let kind = kind_of(mime.as_deref());
    text_of(&path, mime.as_deref(), kind, |_| {
        kept(Some(text.to_string()))
    })
}

/// Kept OCR text that says something: empty means OCR found nothing.
fn kept(text: Option<String>) -> Option<String> {
    text.filter(|t| !t.trim().is_empty())
}

/// A PDF that has no text although pdftotext could look for some: no text
/// layer, and no text from OCR.
pub fn is_pdf_without_text(a: &Analysis) -> bool {
    a.mime.as_deref() == Some("application/pdf")
        && a.text.is_none()
        && tools::PDFTOTEXT.path().is_some()
}

/// Text of a PDF without a text layer: kept OCR text, else (with `ocr`) the
/// result of OCR.
fn scanned_text(store: &Store, hash: &str, ocr: Option<&ocr::Options>) -> Option<String> {
    match ocr {
        Some(o) => o.text_of(store, hash, MAX_TEXT),
        None => kept(store.read_ocr(hash)),
    }
}

/// Print a note if `n` PDFs without text were indexed.
pub fn report_without_text(n: usize, ocr: bool) {
    if n == 0 {
        return;
    }
    let list = "list them with `castle find --mime application/pdf --no-text`";
    if ocr {
        say!("note: {n} PDFs have no text, even after OCR; {list}");
    } else {
        say!(
            "note: {n} PDFs have no text layer, probably scans; {list}, \
             or OCR them with `castle reindex --ocr`"
        );
    }
}

/// Analyse the file at `path`; `scanned` gives the OCR text of a PDF without
/// a text layer, or of a photo OCR reads, by its type.
fn analyze_file(path: &Path, scanned: impl FnOnce(&str) -> Option<String>) -> Result<Analysis> {
    let mime = sniff_file(path)?;
    let kind = kind_of(mime.as_deref());

    // A book's or Office document's text and metadata come from one
    // reading of it.
    let book = read_book(path, mime.as_deref());
    let doc = book
        .as_ref()
        .and_then(|b| Some(b.as_ref()?.meta.clone()))
        .filter(|m| !m.is_empty());

    let audio = if kind == "audio" {
        crate::audio::read(path)
    } else {
        None
    };
    let media = match kind {
        "image" => read_exif(path, mime.as_deref()),
        "video" => video::read(path),
        _ if mime.as_deref() == Some("application/pdf") => pdf_created(path),
        // Publication or release day, or an Office document's creation.
        _ => doc
            .as_ref()
            .and_then(|d| d.date().or(d.created.clone()))
            .or_else(|| audio.as_ref()?.released.clone().filter(|d| d.len() == 10))
            .map(|d| Media {
                taken_at: Some(d),
                taken_source: Some("metadata"),
                ..Media::default()
            }),
    };

    let phash = match (kind, mime.as_deref()) {
        ("image", Some(m)) => phash::of_file(path, m),
        _ => None,
    };

    let text = match book {
        Some(b) => b.and_then(|b| b.text),
        None => text_of(path, mime.as_deref(), kind, scanned)?,
    };

    Ok(Analysis {
        mime,
        kind,
        media,
        text,
        phash,
        doc,
        audio,
    })
}

/// The text of the file at `path`, of type `mime`; `scanned` as for
/// `analyze_file`.
fn text_of(
    path: &Path,
    mime: Option<&str>,
    kind: &str,
    scanned: impl FnOnce(&str) -> Option<String>,
) -> Result<Option<String>> {
    if let Some(book) = read_book(path, mime) {
        return Ok(book.and_then(|b| b.text));
    }
    Ok(match mime {
        _ if kind == "text" => {
            let mut buf = Vec::new();
            File::open(path)?.take(MAX_TEXT).read_to_end(&mut buf)?;
            Some(decode_text(&buf))
        }
        Some(m @ "application/pdf") => {
            tools::extract_text(&tools::PDFTOTEXT, path, MAX_TEXT).or_else(|| scanned(m))
        }
        Some("image/vnd.djvu") => tools::extract_text(&tools::DJVUTXT, path, MAX_TEXT),
        Some(m) if ocr::source_of(m) == Some(ocr::Source::Image) => scanned(m),
        _ => None,
    })
}

/// The book or Office document at `path`, if `mime` is a format read for
/// its text and metadata: None if not, Some(None) if it could not be read.
fn read_book(path: &Path, mime: Option<&str>) -> Option<Option<Book>> {
    let max = MAX_TEXT as usize;
    match mime? {
        EPUB => Some(epub::read(path, max)),
        MOBI => Some(mobi::read(path, max)),
        m @ (fb2::MIME | fb2::ZIP_MIME) => Some(fb2::read(path, m, max)),
        m @ (comic::CBZ | comic::CBR) => Some(comic::read(path, m, max)),
        m => {
            let family = office::family(m)?;
            Some(office::read(path, family, max))
        }
    }
}

/// The type of the file at `path`: from its first `SNIFF_LEN` bytes, and a
/// zip or RAR archive's list of entries: the Office document type its
/// entries say (`office::sniff`), else a comic (`comic::sniff`).
pub fn sniff_file(path: &Path) -> Result<Option<String>> {
    let mut head = Vec::new();
    File::open(path)?.take(SNIFF_LEN).read_to_end(&mut head)?;
    Ok(sniff(&head).map(|m| {
        let office = office::may_refine(&m)
            .then(|| office::sniff(path))
            .flatten();
        match office.or_else(|| comic::sniff(path, &m).map(str::to_string)) {
            Some(refined) => refined,
            None => m,
        }
    }))
}

/// The type of a file from its first `SNIFF_LEN` bytes.
pub fn sniff(head: &[u8]) -> Option<String> {
    if head.is_empty() {
        return None;
    }
    // Before `infer`, which takes them for XML or zip.
    if let Some(mime) = fb2::sniff(head) {
        return Some(mime.to_string());
    }
    // Before `infer`, which takes most RAW formats for TIFF or nothing.
    if let Some(mime) = raw::sniff(head) {
        return Some(mime.to_string());
    }
    // Before `infer` too, which takes a book whose (Palm database) name
    // starts with `MZ` or `BC` for a Windows program or LLVM bitcode.
    if head.get(60..68) == Some(b"BOOKMOBI") {
        return Some(MOBI.to_string());
    }
    // infer recognizes the M4A brand but misses M4B audiobooks.
    if head.get(4..12) == Some(b"ftypM4B ") {
        return Some("audio/m4a".to_string());
    }
    if let Some(t) = infer::get(head) {
        return Some(t.mime_type().to_string());
    }
    if let Some(mime) = iso_media_3gpp(head) {
        return Some(mime.to_string());
    }
    if is_mpeg_audio(head) {
        return Some("audio/mpeg".to_string());
    }
    looks_like_text(head).then(|| "text/plain".to_string())
}

/// 3GPP and 3GPP2 files (old phones; Android's camera and recorder still
/// write them), which `infer` does not know: an ISO media `ftyp` box whose
/// major brand is one of 3GPP's `3g*` brands (`3gp`, `3ge`, `3gg`, `3gr`,
/// `3gs`, `3gt`, …), or `3g2*` for 3GPP2.
fn iso_media_3gpp(head: &[u8]) -> Option<&'static str> {
    if head.get(4..8)? != b"ftyp" {
        return None;
    }
    match head.get(8..11)? {
        b"3g2" => Some("video/3gpp2"),
        [b'3', b'g', c] if c.is_ascii_lowercase() => Some("video/3gpp"),
        _ => None,
    }
}

/// Coarse category used for filtering and statistics.
pub fn kind_of(mime: Option<&str>) -> &'static str {
    let Some(m) = mime else { return "other" };
    match m {
        // Scanned documents, despite the image/ prefix.
        "image/vnd.djvu" => "document",
        "application/pdf"
        | "application/epub+zip"
        | "application/x-mobipocket-ebook"
        | fb2::MIME
        | fb2::ZIP_MIME
        | comic::CBZ
        | comic::CBR
        | "application/rtf"
        | "application/msword"
        | "application/vnd.ms-excel"
        | "application/vnd.ms-powerpoint" => "document",
        _ if m.starts_with("application/vnd.openxmlformats-officedocument.")
            || m.starts_with("application/vnd.oasis.opendocument.")
            || m.starts_with("application/vnd.ms-word.")
            || m.starts_with("application/vnd.ms-excel.")
            || m.starts_with("application/vnd.ms-powerpoint.") =>
        {
            "document"
        }
        "application/json" | "application/xml" => "text",
        "application/zip"
        | "application/gzip"
        | "application/x-tar"
        | "application/x-bzip2"
        | "application/x-xz"
        | "application/x-7z-compressed"
        | "application/vnd.rar"
        | "application/x-rar-compressed"
        | "application/zstd" => "archive",
        _ => match m.split('/').next() {
            Some("image") => "image",
            Some("video") => "video",
            Some("audio") => "audio",
            Some("text") => "text",
            _ => "other",
        },
    }
}

/// Text is UTF-8 or a legacy 8-bit encoding (Latin-1 / Windows-1252) with no
/// control bytes other than common whitespace (and DOS end-of-file).
fn looks_like_text(head: &[u8]) -> bool {
    // UTF-16 byte order marks: not handled yet.
    if head.starts_with(&[0xff, 0xfe]) || head.starts_with(&[0xfe, 0xff]) {
        return false;
    }
    head.iter()
        .all(|&b| (b >= 0x20 && b != 0x7f) || matches!(b, b'\t' | b'\n' | b'\r' | 0x0c | 0x1a))
}

/// Valid UTF-8, tolerating a code point cut off at the end of the buffer.
fn is_utf8(buf: &[u8]) -> bool {
    match std::str::from_utf8(buf) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none() && buf.len() - e.valid_up_to() < 4,
    }
}

fn decode_text(buf: &[u8]) -> String {
    if is_utf8(buf) {
        String::from_utf8_lossy(buf).into_owned()
    } else {
        // Windows-1252 is a superset of the printable range of Latin-1.
        encoding_rs::WINDOWS_1252.decode(buf).0.into_owned()
    }
}

/// MPEG audio (MP3) without an ID3 tag: two consecutive valid frame headers,
/// possibly after zero padding (some encoders write a block of NULs first).
fn is_mpeg_audio(head: &[u8]) -> bool {
    let Some(start) = head.iter().position(|&b| b != 0) else {
        return false;
    };
    let head = &head[start..];
    match mpeg_frame_len(head) {
        Some(len) => head.get(len..).and_then(mpeg_frame_len).is_some(),
        None => false,
    }
}

/// Length in bytes of the MPEG Layer III frame starting at `h`, if `h` starts with
/// a valid header.
fn mpeg_frame_len(h: &[u8]) -> Option<usize> {
    const BITRATE_V1: [u32; 15] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const BITRATE_V2: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

    let &[b0, b1, b2, ..] = h else { return None };
    if b0 != 0xff || b1 & 0xe0 != 0xe0 {
        return None;
    }
    let version = (b1 >> 3) & 0b11; // 3 = MPEG-1, 2 = MPEG-2, 0 = MPEG-2.5, 1 = reserved
    let layer = (b1 >> 1) & 0b11; // 1 = Layer III
    let bitrate_idx = (b2 >> 4) as usize;
    let rate_idx = ((b2 >> 2) & 0b11) as usize;
    if version == 1 || layer != 1 || bitrate_idx == 0 || bitrate_idx == 15 || rate_idx == 3 {
        return None;
    }
    let padding = ((b2 >> 1) & 1) as u32;
    let base_rate = [44_100, 48_000, 32_000][rate_idx];
    let (bitrate, rate, coeff) = match version {
        3 => (BITRATE_V1[bitrate_idx], base_rate, 144),
        2 => (BITRATE_V2[bitrate_idx], base_rate / 2, 72),
        _ => (BITRATE_V2[bitrate_idx], base_rate / 4, 72),
    };
    Some((coeff * bitrate * 1000 / rate + padding) as usize)
}

/// The date a PDF was created, from the `CreationDate` of its Info
/// dictionary as `pdfinfo -rawdates` prints it (`-isodates` would print a
/// date without a time zone as UTC). None without `pdfinfo`, or for a date
/// `pdf_date` does not take.
fn pdf_created(path: &Path) -> Option<Media> {
    let Some(exe) = tools::PDFINFO.path() else {
        tools::PDFINFO
            .skipped
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return None;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("-rawdates").arg(path);
    let out = tools::capture(cmd, "pdfinfo", path, 64 * 1024, tools::TIMEOUT)?;
    if out.timed_out {
        return None;
    }
    // If output hit the byte cap, the last line may be cut mid-date: drop it.
    let stdout = if out.truncated {
        out.stdout.rsplit_once('\n')?.0
    } else {
        out.stdout.as_str()
    };
    // Line breaks in Info strings are printed as `?`: one line per entry.
    let raw = stdout
        .lines()
        .find_map(|l| l.strip_prefix("CreationDate:"))?;
    let taken_at = pdf_date(raw)?;
    Some(Media {
        taken_at: Some(taken_at),
        taken_source: Some("metadata"),
        ..Media::default()
    })
}

/// A PDF date (`D:YYYYMMDDHHmmSSOHH'mm'`, everything after the day optional,
/// `D:` too) as ISO-8601: `2019-06-14`, `2019-06-14T12:30:45`, with `Z` or
/// `+02:00` if it says its offset from UTC (a malformed offset is left out).
/// None for anything else, a year or month without a day included, and for
/// years before PDF existed (1993: often a zero timestamp, 1970 or 1904) or
/// after 2100.
pub fn pdf_date(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let s = raw.strip_prefix("D:").unwrap_or(raw).as_bytes();
    let digits = |at: usize, n: usize| -> Option<u32> {
        let d = s.get(at..at + n)?;
        d.iter()
            .all(u8::is_ascii_digit)
            .then(|| std::str::from_utf8(d).ok()?.parse().ok())?
    };
    let (y, mo, d) = (digits(0, 4)?, digits(4, 2)?, digits(6, 2)?);
    if !(1993..=2100).contains(&y) || !(1..=12).contains(&mo) || d == 0 || d > days_in_month(y, mo)
    {
        return None;
    }
    let date = format!("{y:04}-{mo:02}-{d:02}");
    // Hour, minute and second, each optional once the one before is there.
    let mut time = [0u32; 3];
    let mut at = 8;
    for t in &mut time {
        match digits(at, 2) {
            Some(v) => {
                *t = v;
                at += 2;
            }
            None => break,
        }
    }
    let rest = &s[at..];
    if at == 8 {
        // A date alone; anything after it is not a PDF date.
        return rest.is_empty().then_some(date);
    }
    let [h, mi, sec] = time;
    if h > 23 || mi > 59 || sec > 59 {
        return None;
    }
    let mut out = format!("{date}T{h:02}:{mi:02}:{sec:02}");
    match rest.first() {
        None => {}
        // `Z`, sometimes followed by `00'00'`; any other trailer is malformed.
        Some(b'Z') => {
            if rest.len() == 1 || pdf_offset(b'+', &rest[1..]).as_deref() == Some("+00:00") {
                out.push('Z');
            }
        }
        Some(&sign @ (b'+' | b'-')) => {
            if let Some(offset) = pdf_offset(sign, &rest[1..]) {
                out.push_str(&offset);
            }
        }
        Some(_) => return None,
    }
    Some(out)
}

/// The offset after the sign of a PDF date (`HH'mm'`, `HH'mm`, `HH'`,
/// `HH:mm`, `HHmm` or `HH`) as `+HH:MM`, if well-formed.
fn pdf_offset(sign: u8, rest: &[u8]) -> Option<String> {
    let rest = std::str::from_utf8(rest).ok()?;
    let hh = rest.get(..2)?;
    let tail = &rest[2..];
    let mm = if tail.is_empty() || tail == "'" {
        "00"
    } else if let Some(m) = tail.strip_prefix('\'') {
        m.strip_suffix('\'').unwrap_or(m)
    } else if let Some(m) = tail.strip_prefix(':') {
        m
    } else {
        tail
    };
    let offset = format!("{}{hh}:{mm}", sign as char);
    is_utc_offset(&offset).then_some(offset)
}

/// Capture date from names like `2005-06-14 12.30.45.jpg`, `20050614123045_001.jpg`,
/// `IMG_20150614_123045.jpg` or `IMG-20150614-WA0001.jpg` (date only).
pub fn date_from_filename(name: &str) -> Option<String> {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            // ASCII digits only: `\d` would also match other scripts' digits.
            r"(?:^|[^0-9])((?:19|20)[0-9]{2})[-_.]?([0-9]{2})[-_.]?([0-9]{2})(?:[ T_-]?([0-9]{2})[.:_-]?([0-9]{2})[.:_-]?([0-9]{2}))?(?:[^0-9]|$)",
        )
        .unwrap()
    });
    for c in RE.captures_iter(name) {
        let num = |i| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok());
        let (y, mo, d) = (num(1)?, num(2)?, num(3)?);
        if !(1900..=2099).contains(&y)
            || !(1..=12).contains(&mo)
            || d == 0
            || d > days_in_month(y, mo)
        {
            continue;
        }
        match (num(4), num(5), num(6)) {
            (Some(h), Some(mi), Some(s)) if h < 24 && mi < 60 && s < 60 => {
                return Some(format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}"));
            }
            (Some(_), _, _) => continue,
            _ => return Some(format!("{y:04}-{mo:02}-{d:02}")),
        }
    }
    None
}

pub(crate) fn days_in_month(y: u32, m: u32) -> u32 {
    match m {
        2 if (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn read_exif(path: &Path, mime: Option<&str>) -> Option<Media> {
    use exif::{Tag, Value};

    let exif = raw::read_exif(path, mime)?;
    let field = |tag| exif.field(tag);
    let ascii = |tag| match field(tag) {
        Some(Value::Ascii(v)) => v.first().map(|s| {
            String::from_utf8_lossy(s)
                .trim_matches(|c: char| c == '\0' || c.is_whitespace())
                .to_string()
        }),
        _ => None,
    };

    // Each date tag with its own offset tag; the first valid date wins, so a
    // malformed or placeholder DateTimeOriginal falls back to the others.
    let taken_at = [
        (Tag::DateTimeOriginal, Tag::OffsetTimeOriginal),
        (Tag::DateTimeDigitized, Tag::OffsetTimeDigitized),
        (Tag::DateTime, Tag::OffsetTime),
    ]
    .into_iter()
    .find_map(|(date, offset)| exif_date(&ascii(date)?, ascii(offset).as_deref()));

    let coord = |value_tag, ref_tag, negative: &str, max: f64| -> Option<f64> {
        let Some(Value::Rational(r)) = field(value_tag) else {
            return None;
        };
        let parts: Vec<f64> = r.iter().map(|x| x.to_f64()).collect();
        let v = dms_to_decimal(&parts)?;
        let v = if ascii(ref_tag).as_deref() == Some(negative) {
            -v
        } else {
            v
        };
        (v.abs() <= max).then_some(v)
    };
    // Both or neither: half a position is not a position.
    let (lat, lon) = match (
        coord(Tag::GPSLatitude, Tag::GPSLatitudeRef, "S", 90.0),
        coord(Tag::GPSLongitude, Tag::GPSLongitudeRef, "W", 180.0),
    ) {
        (Some(lat), Some(lon)) => (Some(lat), Some(lon)),
        _ => (None, None),
    };

    let media = Media {
        lat,
        lon,
        taken_source: taken_at.is_some().then_some("exif"),
        taken_at,
        make: ascii(Tag::Make).filter(|s| !s.is_empty()),
        model: ascii(Tag::Model).filter(|s| !s.is_empty()),
    };
    (media != Media::default()).then_some(media)
}

/// An EXIF date (`2019:06:14 12:30:45`) as ISO-8601, with its offset
/// (`+02:00`) if that is well-formed. None for malformed or placeholder dates
/// such as `0000:00:00 00:00:00`.
fn exif_date(raw: &str, offset: Option<&str>) -> Option<String> {
    let dt = exif::DateTime::from_ascii(raw.as_bytes()).ok()?;
    let valid = exif_date_valid(
        dt.year.into(),
        dt.month.into(),
        dt.day.into(),
        dt.hour.into(),
        dt.minute.into(),
        dt.second.into(),
    );
    if !valid {
        return None;
    }
    let mut s = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
    );
    if let Some(off) = offset.filter(|o| is_utc_offset(o)) {
        s.push_str(off);
    }
    Some(s)
}

/// A plausible capture date and time (a leap second allowed).
pub fn exif_date_valid(y: u32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> bool {
    (1800..=2100).contains(&y)
        && (1..=12).contains(&mo)
        && d >= 1
        && d <= days_in_month(y, mo)
        && h < 24
        && mi < 60
        && s <= 60
}

/// `+HH:MM` or `-HH:MM` within ±14:00.
fn is_utc_offset(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 6 || !matches!(b[0], b'+' | b'-') || b[3] != b':' {
        return false;
    }
    let digits = |i: usize, j: usize| {
        s[i..j]
            .parse::<u32>()
            .ok()
            .filter(|_| s[i..j].bytes().all(|c| c.is_ascii_digit()))
    };
    matches!((digits(1, 3), digits(4, 6)), (Some(h), Some(m)) if m < 60 && h * 60 + m <= 14 * 60)
}

/// Degrees, minutes, seconds to decimal degrees. Signs come from the N/S/E/W
/// reference tag only, so stray negative values are not applied twice.
fn dms_to_decimal(parts: &[f64]) -> Option<f64> {
    let v = match parts {
        [d] => d.abs(),
        [d, m] => d.abs() + m.abs() / 60.0,
        [d, m, s, ..] => d.abs() + m.abs() / 60.0 + s.abs() / 3600.0,
        [] => return None,
    };
    v.is_finite().then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_3gpp_by_brand() {
        let head = |brand: &[u8]| [&[0, 0, 0, 0x1c][..], b"ftyp", brand, &[0; 20]].concat();
        assert_eq!(sniff(&head(b"3gp4")).as_deref(), Some("video/3gpp"));
        assert_eq!(sniff(&head(b"3gp6")).as_deref(), Some("video/3gpp"));
        assert_eq!(sniff(&head(b"3g2a")).as_deref(), Some("video/3gpp2"));
        assert_eq!(sniff(&head(b"3gr6")).as_deref(), Some("video/3gpp"));
        assert_eq!(sniff(&head(b"3ge7")).as_deref(), Some("video/3gpp"));
        assert_eq!(kind_of(Some("video/3gpp")), "video");
        assert_eq!(iso_media_3gpp(b"\0\0\0\x1cftyp3g"), None, "cut short");
        assert_eq!(iso_media_3gpp(b"\0\0\0\x1cmoov3gp4"), None);
    }

    /// Every RAW container, made up, with the same EXIF: capture time and
    /// offset, GPS position and camera.
    #[test]
    fn raw_photos_have_exif() {
        use raw::tests::{V, cr3, jpeg_with_exif, raf, tiff};
        let camera = |make: &'static str| {
            vec![
                (0x010f, V::Ascii(make)),
                (0x0110, V::Ascii("Model 7")),
                // Sub-IFDs: sensor data elsewhere.
                (0x014a, V::Long(0)),
            ]
        };
        let exif = || {
            vec![
                (0x9003, V::Ascii("2019:06:14 12:30:45")),
                (0x9011, V::Ascii("+01:00")),
            ]
        };
        let gps = || {
            vec![
                (0x0001, V::Ascii("N")),
                (0x0002, V::Rational(vec![(38, 1), (43, 1), (12, 1)])),
                (0x0003, V::Ascii("W")),
                (0x0004, V::Rational(vec![(9, 1), (8, 1), (24, 1)])),
            ]
        };
        let full =
            |be, magic, extra: &[u8], make| tiff(be, magic, extra, camera(make), exif(), gps());
        let alone = |ifd| tiff(false, 42, &[], ifd, vec![], vec![]);
        let cases = [
            (
                "image/x-canon-cr2",
                full(false, 42, b"CR\x02\0\0\0\0\0", "Canon"),
            ),
            (
                "image/x-nikon-nef",
                full(false, 42, &[], "NIKON CORPORATION"),
            ),
            ("image/x-sony-arw", full(false, 42, &[], "SONY")),
            ("image/x-pentax-pef", full(true, 42, &[], "PENTAX")),
            ("image/x-olympus-orf", full(false, 0x4f52, &[], "OLYMPUS")),
            ("image/x-olympus-orf", full(true, 0x4f52, &[], "OLYMPUS")),
            // "IIRS": ORF from some Olympus cameras.
            ("image/x-olympus-orf", full(false, 0x5352, &[], "OLYMPUS")),
            ("image/x-samsung-srw", full(false, 42, &[], "SAMSUNG")),
            (
                "image/x-panasonic-rw2",
                full(false, 0x0055, &[], "Panasonic"),
            ),
            ("image/x-fuji-raf", raf(&full(true, 42, &[], "FUJIFILM"))),
            (
                "image/x-canon-cr3",
                cr3(&alone(camera("Canon")), &alone(exif()), &alone(gps())),
            ),
            ("image/jpeg", jpeg_with_exif(&full(false, 42, &[], "Canon"))),
            ("image/tiff", full(false, 42, &[], "ACME")),
        ];
        let mut dng = camera("Canon");
        dng.push((0xc612, V::Byte(vec![1, 4, 0, 0])));
        let cases = cases.into_iter().chain([(
            "image/x-adobe-dng",
            tiff(false, 42, &[], dng, exif(), gps()),
        )]);

        let dir = std::env::temp_dir().join(format!("castle-extract-raw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (i, (mime, bytes)) in cases.enumerate() {
            let path = dir.join(i.to_string());
            std::fs::write(&path, bytes).unwrap();
            let x = analyze_file(&path, |_| None).unwrap();
            assert_eq!((x.mime.as_deref(), x.kind), (Some(mime), "image"));
            let m = x.media.unwrap_or_else(|| panic!("no EXIF in {mime}"));
            assert_eq!(
                m.taken_at.as_deref(),
                Some("2019-06-14T12:30:45+01:00"),
                "{mime}"
            );
            assert_eq!(m.taken_source, Some("exif"));
            assert!((m.lat.unwrap() - 38.72).abs() < 1e-9, "{mime}");
            assert!((m.lon.unwrap() + 9.14).abs() < 1e-9, "{mime}");
            assert_eq!(m.model.as_deref(), Some("Model 7"), "{mime}");
            assert!(m.make.is_some());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// RAW files often break the EXIF rules somewhere; what is readable counts.
    #[test]
    fn damaged_exif_keeps_what_is_readable() {
        use raw::tests::{V, tiff};
        let mut bytes = tiff(
            false,
            42,
            &[],
            vec![
                (0x010f, V::Ascii("NIKON CORPORATION")),
                (0x014a, V::Long(0)),
            ],
            vec![(0x9003, V::Ascii("2019:06:14 12:30:45"))],
            vec![],
        );
        // IFD0 points on to an IFD with an entry whose value lies past the
        // end of the file, which the strict reader rejects outright.
        let at = bytes.len() as u32;
        let ifd0_count = u16::from_le_bytes([bytes[8], bytes[9]]) as usize;
        let next = 8 + 2 + 12 * ifd0_count;
        bytes[next..next + 4].copy_from_slice(&at.to_le_bytes());
        bytes.extend([
            1, 0, 0x10, 0x01, 2, 0, 100, 0, 0, 0, 0xff, 0xff, 0, 0, 0, 0, 0, 0,
        ]);
        assert!(exif::Reader::new().read_raw(bytes.clone()).is_err());
        let dir = std::env::temp_dir().join(format!("castle-extract-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x");
        std::fs::write(&path, bytes).unwrap();
        let m = analyze_file(&path, |_| None).unwrap().media.unwrap();
        assert_eq!(m.taken_at.as_deref(), Some("2019-06-14T12:30:45"));
        assert_eq!(m.make.as_deref(), Some("NIKON CORPORATION"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sniffs_camera_raw() {
        let pad = |start: &[u8]| [start, &[0; 32]].concat();
        let cases: [(&[u8], &str); 5] = [
            (b"FUJIFILMCCD-RAW 0201", "image/x-fuji-raf"),
            (b"\0\0\0\x18ftypcrx \0\0\0\x01", "image/x-canon-cr3"),
            (b"IIRO\x08\0\0\0", "image/x-olympus-orf"),
            (b"IIU\0\x18\0\0\0", "image/x-panasonic-rw2"),
            (b"II*\0\x10\0\0\0CR\x02\0", "image/x-canon-cr2"),
        ];
        for (start, mime) in cases {
            assert_eq!(sniff(&pad(start)).as_deref(), Some(mime));
            assert_eq!(kind_of(Some(mime)), "image");
        }
        // Signatures alone, too short for the CR3 check before them.
        assert_eq!(raw::sniff(b"IIRO"), Some("image/x-olympus-orf"));
        assert_eq!(raw::sniff(b"IIU\0"), Some("image/x-panasonic-rw2"));
        assert_eq!(raw::sniff(b"II"), None);
        // NEF, ARW, DNG: TIFF files.
        assert_eq!(
            sniff(&pad(b"II*\0\x08\0\0\0")).as_deref(),
            Some("image/tiff")
        );
    }

    #[test]
    fn exif_dates() {
        assert_eq!(
            exif_date("2019:06:14 12:30:45", None).as_deref(),
            Some("2019-06-14T12:30:45")
        );
        assert_eq!(
            exif_date("2019:06:14 12:30:45", Some("+02:00")).as_deref(),
            Some("2019-06-14T12:30:45+02:00")
        );
        // Malformed offsets are dropped, the date is kept.
        assert_eq!(
            exif_date("2019:06:14 12:30:45", Some("2h")).as_deref(),
            Some("2019-06-14T12:30:45")
        );
        assert_eq!(
            exif_date("2019:06:14 12:30:45", Some("+25:00")).as_deref(),
            Some("2019-06-14T12:30:45")
        );
        // Placeholders and garbage are not dates.
        assert_eq!(exif_date("0000:00:00 00:00:00", None), None);
        assert_eq!(exif_date("    :  :     :  :  ", None), None);
        assert_eq!(exif_date("2019:02:30 00:00:00", None), None);
        assert!(is_utc_offset("-05:30"));
        assert!(!is_utc_offset("+5:30"));
        assert!(!is_utc_offset("Z"));
    }

    #[test]
    fn dms() {
        let v = dms_to_decimal(&[38.0, 42.0, 36.0]).unwrap();
        assert!((v - 38.71).abs() < 1e-9);
        assert_eq!(dms_to_decimal(&[]), None);
        // A negative value with an S/W reference must not cancel out.
        assert_eq!(dms_to_decimal(&[-38.0, 42.0, 36.0]), Some(v));
    }

    #[test]
    fn text_detection() {
        assert!(looks_like_text(b"hello world\n"));
        assert!(looks_like_text("grüße".as_bytes()));
        // UTF-8 sequence truncated at the sniff boundary still counts as text.
        assert!(looks_like_text(&"ü".as_bytes()[..1]));
        assert!(!looks_like_text(b"bin\0ary"));
        assert!(!looks_like_text(&[0xff, 0xfe, 0x41, 0x42]));
        assert_eq!(sniff(b"plain notes").as_deref(), Some("text/plain"));
        assert_eq!(sniff(b"%PDF-1.7\n").as_deref(), Some("application/pdf"));
        assert_eq!(sniff(b""), None);
    }

    #[test]
    fn kinds() {
        assert_eq!(kind_of(Some("image/jpeg")), "image");
        assert_eq!(kind_of(Some("image/vnd.djvu")), "document");
        assert_eq!(kind_of(Some("application/pdf")), "document");
        assert_eq!(
            kind_of(Some(
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            )),
            "document"
        );
        assert_eq!(kind_of(Some("application/gzip")), "archive");
        assert_eq!(kind_of(Some(comic::CBZ)), "document");
        assert_eq!(kind_of(Some(comic::CBR)), "document");
        assert_eq!(kind_of(Some("text/plain")), "text");
        assert_eq!(kind_of(Some("audio/x-aiff")), "audio");
        assert_eq!(kind_of(Some("application/x-executable")), "other");
        assert_eq!(kind_of(None), "other");
    }

    #[test]
    fn pdf_is_a_document_with_text() {
        if tools::PDFTOTEXT.path().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("castle-extract-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("lease.pdf");
        std::fs::write(&pdf, tools::tests::minimal_pdf("Mietvertrag")).unwrap();
        let x = analyze_file(&pdf, |_| None).unwrap();
        assert_eq!(
            (x.mime.as_deref(), x.kind),
            (Some("application/pdf"), "document")
        );
        assert!(x.text.unwrap().contains("Mietvertrag"));
        assert!(x.media.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn djvu_is_a_document_with_text() {
        let dir = std::env::temp_dir().join(format!("castle-extract-djvu-{}", std::process::id()));
        let Some(djvu) = tools::tests::minimal_djvu(&dir, "Pachtvertrag") else {
            return;
        };
        let x = analyze_file(&djvu, |_| None).unwrap();
        assert_eq!(
            (x.mime.as_deref(), x.kind),
            (Some("image/vnd.djvu"), "document")
        );
        assert!(x.text.unwrap().contains("Pachtvertrag"));
        assert!(x.media.is_none(), "DjVu has no metadata date");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn epub_is_a_document_with_text_metadata_and_a_date() {
        let dir = crate::store::tests::temp_dir("extract-epub");
        let path = dir.join("book.epub");
        std::fs::write(&path, crate::epub::tests::epub3()).unwrap();
        let x = analyze_file(&path, |_| None).unwrap();
        assert_eq!(
            (x.mime.as_deref(), x.kind),
            (Some("application/epub+zip"), "document")
        );
        assert!(x.text.unwrap().starts_with("Chapter One\n\nThe lamp"));
        let doc = x.doc.unwrap();
        assert_eq!(doc.title.as_deref(), Some("The Lighthouse Keeper"));
        let m = x.media.unwrap();
        assert_eq!(
            (m.taken_at.as_deref(), m.taken_source),
            (Some("2014-03-09"), Some("metadata"))
        );
        // The same text when it is looked for on its own (`text_with_kept`).
        let text = text_of(&path, x.mime.as_deref(), x.kind, |_| None).unwrap();
        assert!(text.unwrap().ends_with("Fog rolled\u{a0}in."));

        // A broken one is a document without text or metadata.
        let mut bytes = crate::epub::tests::epub3();
        bytes.truncate(bytes.len() - 30);
        std::fs::write(&path, bytes).unwrap();
        let x = analyze_file(&path, |_| None).unwrap();
        assert_eq!(x.mime.as_deref(), Some("application/epub+zip"));
        assert!(x.text.is_none() && x.doc.is_none() && x.media.is_none());
    }

    #[test]
    fn office_documents_have_text_metadata_and_a_creation_date() {
        let dir = crate::store::tests::temp_dir("extract-office");
        let path = dir.join("doc");
        let docx = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
        std::fs::write(&path, crate::office::tests::docx()).unwrap();
        let head = std::fs::read(&path).unwrap();
        // `infer` sees no `word/` entry among the first: just a zip.
        assert_eq!(sniff(&head).as_deref(), Some("application/zip"));
        let x = analyze_file(&path, |_| None).unwrap();
        assert_eq!((x.mime.as_deref(), x.kind), (Some(docx), "document"));
        assert!(x.text.unwrap().starts_with("Hello world"));
        assert_eq!(
            x.doc.unwrap().title.as_deref(),
            Some("Quarterly Garden Report")
        );
        let m = x.media.unwrap();
        assert_eq!(
            (m.taken_at.as_deref(), m.taken_source),
            (Some("2021-03-04T09:15:00Z"), Some("metadata"))
        );
        let text = text_of(&path, x.mime.as_deref(), x.kind, |_| None).unwrap();
        assert!(text.unwrap().ends_with("Draft"));

        // Templates and macro-enabled variants are documents too.
        for (bytes, mime) in [
            (
                crate::office::tests::odf(
                    "application/vnd.oasis.opendocument.spreadsheet-template",
                ),
                "application/vnd.oasis.opendocument.spreadsheet-template",
            ),
            (
                crate::office::tests::docx_typed(
                    "application/vnd.ms-word.template.macroEnabledTemplate.main+xml",
                ),
                "application/vnd.ms-word.template.macroEnabled.12",
            ),
        ] {
            std::fs::write(&path, bytes).unwrap();
            let x = analyze_file(&path, |_| None).unwrap();
            assert_eq!((x.mime.as_deref(), x.kind), (Some(mime), "document"));
            assert!(x.text.is_some() && x.doc.is_some());
        }

        // A broken one is a document without text or metadata.
        let mut bytes = crate::office::tests::xlsx();
        bytes.truncate(bytes.len() - 30);
        std::fs::write(&path, bytes).unwrap();
        let x = analyze_file(&path, |_| None).unwrap();
        assert!(x.text.is_none() && x.doc.is_none() && x.media.is_none());
    }

    #[test]
    fn mobi_is_a_document_with_text_metadata_and_a_date() {
        let dir = crate::store::tests::temp_dir("extract-mobi");
        let path = dir.join("book.azw3");
        std::fs::write(&path, crate::mobi::tests::mobi7()).unwrap();
        let x = analyze_file(&path, |_| None).unwrap();
        assert_eq!(
            (x.mime.as_deref(), x.kind),
            (Some("application/x-mobipocket-ebook"), "document")
        );
        assert!(x.text.unwrap().starts_with("Chapter One\n\nThe lamp"));
        let doc = x.doc.unwrap();
        assert_eq!(doc.title.as_deref(), Some("The Lighthouse Keeper"));
        let m = x.media.unwrap();
        assert_eq!(
            (m.taken_at.as_deref(), m.taken_source),
            (Some("2014-03-09"), Some("metadata"))
        );
        let text = text_of(&path, x.mime.as_deref(), x.kind, |_| None).unwrap();
        assert!(text.unwrap().ends_with("log said so."));

        // Its Palm database name comes first: one starting with `MZ` or
        // `BC` must not make it a Windows program or LLVM bitcode.
        for name in [b"MZ", b"BC"] {
            let mut bytes = crate::mobi::tests::mobi7();
            bytes[..2].copy_from_slice(name);
            assert_eq!(
                sniff(&bytes).as_deref(),
                Some("application/x-mobipocket-ebook")
            );
        }

        // A joint MOBI 7 + KF8 book: KF8's text.
        std::fs::write(&path, crate::mobi::tests::joint()).unwrap();
        let x = analyze_file(&path, |_| None).unwrap();
        assert_eq!(x.kind, "document");
        assert_eq!(x.text.as_deref(), Some("New format text."));

        // A broken one is a document without text or metadata.
        let mut bytes = crate::mobi::tests::mobi7();
        bytes.truncate(100);
        std::fs::write(&path, bytes).unwrap();
        let x = analyze_file(&path, |_| None).unwrap();
        assert_eq!(x.kind, "document");
        assert!(x.text.is_none() && x.doc.is_none() && x.media.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fb2_is_a_document_with_text_metadata_and_a_date() {
        let dir = crate::store::tests::temp_dir("extract-fb2");
        let plain = dir.join("a");
        std::fs::write(&plain, crate::fb2::tests::BOOK).unwrap();
        let zipped = dir.join("b");
        let zip =
            crate::zipread::tests::zip_of(&[("book.fb2", crate::fb2::tests::BOOK.as_bytes())]);
        std::fs::write(&zipped, zip).unwrap();
        for (path, mime) in [(&plain, crate::fb2::MIME), (&zipped, crate::fb2::ZIP_MIME)] {
            let x = analyze_file(path, |_| None).unwrap();
            assert_eq!((x.mime.as_deref(), x.kind), (Some(mime), "document"));
            assert!(
                x.text
                    .unwrap()
                    .starts_with("The Lighthouse Keeper\n\nChapter One")
            );
            assert_eq!(x.doc.unwrap().authors, ["Ada B. Quill", "Inkpot"]);
            let m = x.media.unwrap();
            assert_eq!(
                (m.taken_at.as_deref(), m.taken_source),
                (Some("2014-03-09"), Some("metadata"))
            );
            let text = text_of(path, x.mime.as_deref(), x.kind, |_| None).unwrap();
            assert!(text.unwrap().ends_with("A note."));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn comic_is_a_document_with_metadata_and_a_date() {
        let dir = crate::store::tests::temp_dir("extract-comic");
        let path = dir.join("issue");
        std::fs::write(&path, crate::comic::tests::cbz()).unwrap();
        let x = analyze_file(&path, |_| None).unwrap();
        assert_eq!((x.mime.as_deref(), x.kind), (Some(comic::CBZ), "document"));
        assert_eq!(x.text.as_deref(), Some("Gulls & a lighthouse at night."));
        let doc = x.doc.unwrap();
        assert_eq!(doc.title.as_deref(), Some("Harbour Tales #3: The Fog"));
        let m = x.media.unwrap();
        assert_eq!(
            (m.taken_at.as_deref(), m.taken_source),
            (Some("2016-04-27"), Some("metadata"))
        );
        let text = text_of(&path, x.mime.as_deref(), x.kind, |_| None).unwrap();
        assert_eq!(text.as_deref(), Some("Gulls & a lighthouse at night."));

        // A zip of pages (or photos) without ComicInfo.xml stays an archive.
        let pages = crate::zipread::tests::zip_of(&[("01.jpg", b"\xff\xd8\xff")]);
        std::fs::write(&path, pages).unwrap();
        let x = analyze_file(&path, |_| None).unwrap();
        assert_eq!(
            (x.mime.as_deref(), x.kind),
            (Some("application/zip"), "archive")
        );
        assert!(x.doc.is_none());

        // A RAR with one: a comic (its metadata needs bsdtar).
        let rar = crate::rar::tests::rar5_of(&[("ComicInfo.xml", comic::tests::INFO.as_bytes())]);
        std::fs::write(&path, rar).unwrap();
        let x = analyze_file(&path, |_| None).unwrap();
        assert_eq!((x.mime.as_deref(), x.kind), (Some(comic::CBR), "document"));
    }

    #[test]
    fn legacy_8bit_text() {
        let latin1 = b"\\section{Gr\xfc\xdfe aus M\xfcnchen}\r\n";
        assert!(looks_like_text(latin1));
        assert_eq!(sniff(latin1).as_deref(), Some("text/plain"));
        assert_eq!(decode_text(latin1), "\\section{Grüße aus München}\r\n");
        // Control bytes mean binary, even without NUL.
        assert!(!looks_like_text(&[0x01, 0x02, 0x41, 0xe4, 0x9b]));
        // UTF-8 truncated at the read limit is still decoded as UTF-8.
        let utf8 = "Grüße".as_bytes();
        assert_eq!(decode_text(&utf8[..3]), "Gr\u{fffd}");
    }

    #[test]
    fn mpeg_audio_without_id3() {
        // MPEG-1 Layer III, 128 kbit/s, 44.1 kHz, no padding: 417-byte frames.
        let header = [0xff, 0xfb, 0x90, 0x64];
        let mut buf = vec![0u8; 417 * 2];
        buf[..4].copy_from_slice(&header);
        buf[417..421].copy_from_slice(&header);
        assert_eq!(mpeg_frame_len(&header), Some(417));
        assert_eq!(sniff(&buf).as_deref(), Some("audio/mpeg"));
        // Leading zero padding is skipped.
        let padded = [vec![0u8; 626], buf.clone()].concat();
        assert!(is_mpeg_audio(&padded));
        // A lone header is not enough.
        buf[417..421].fill(0);
        assert!(!is_mpeg_audio(&buf));
        assert!(!is_mpeg_audio(&[0u8; 64]));
        assert!(!is_mpeg_audio(&[0xff, 0xfb, 0xf0, 0x64]));
    }

    #[test]
    fn filename_dates() {
        let d = date_from_filename;
        assert_eq!(
            d("2005-06-14 12.30.45.jpg").as_deref(),
            Some("2005-06-14T12:30:45")
        );
        assert_eq!(
            d("2005-06-14 12.30.45-1.jpg").as_deref(),
            Some("2005-06-14T12:30:45")
        );
        assert_eq!(
            d("20050614123045_001.jpg").as_deref(),
            Some("2005-06-14T12:30:45")
        );
        assert_eq!(
            d("IMG_20150614_123045.jpg").as_deref(),
            Some("2015-06-14T12:30:45")
        );
        assert_eq!(d("IMG-20150614-WA0001.jpg").as_deref(), Some("2015-06-14"));
        assert_eq!(d("scan 2012-02-29.png").as_deref(), Some("2012-02-29"));
        // Invalid dates, times and digit runs that merely contain a date.
        assert_eq!(d("2013-02-29.jpg"), None);
        assert_eq!(d("20050614996045.jpg"), None);
        assert_eq!(d("120050614.jpg"), None);
        assert_eq!(d("DSC01234.jpg"), None);
        assert_eq!(d("holiday.jpg"), None);
        // Scans of old photos are often named by their date.
        assert_eq!(d("1975-07-04 scan.jpg").as_deref(), Some("1975-07-04"));
        // Non-ASCII digits are not dates, and must not crash ingest.
        assert_eq!(d("IMG_20٢٤0101.jpg"), None);
        assert_eq!(d("２０１５-06-14.jpg"), None);
    }

    #[test]
    fn pdf_dates() {
        let d = pdf_date;
        assert_eq!(
            d("D:20190614123045+02'00'").as_deref(),
            Some("2019-06-14T12:30:45+02:00")
        );
        assert_eq!(
            d("D:20190614123045-05'30").as_deref(),
            Some("2019-06-14T12:30:45-05:30")
        );
        assert_eq!(
            d("D:20190614123045+0200").as_deref(),
            Some("2019-06-14T12:30:45+02:00")
        );
        assert_eq!(
            d("D:20190614123045+02").as_deref(),
            Some("2019-06-14T12:30:45+02:00")
        );
        assert_eq!(
            d("D:20190614123045+02'").as_deref(),
            Some("2019-06-14T12:30:45+02:00")
        );
        assert_eq!(
            d("D:20190614123045+02:00").as_deref(),
            Some("2019-06-14T12:30:45+02:00")
        );
        assert_eq!(
            d("D:20190614123045Z").as_deref(),
            Some("2019-06-14T12:30:45Z")
        );
        assert_eq!(
            d("D:20190614123045Z00'00'").as_deref(),
            Some("2019-06-14T12:30:45Z")
        );
        assert_eq!(
            d("  D:20190614123045+02'00'  ").as_deref(),
            Some("2019-06-14T12:30:45+02:00")
        );
        // No offset: local time, as EXIF without one.
        assert_eq!(
            d("D:20190614123045").as_deref(),
            Some("2019-06-14T12:30:45")
        );
        assert_eq!(d("20190614123045").as_deref(), Some("2019-06-14T12:30:45"));
        // Parts left out after the day count as zero.
        assert_eq!(d("D:201906141230").as_deref(), Some("2019-06-14T12:30:00"));
        assert_eq!(d("D:2019061412").as_deref(), Some("2019-06-14T12:00:00"));
        assert_eq!(d("D:20190614").as_deref(), Some("2019-06-14"));
        // A malformed offset is left out, the time kept.
        assert_eq!(
            d("D:20190614123045+25'00'").as_deref(),
            Some("2019-06-14T12:30:45")
        );
        assert_eq!(
            d("D:20190614123045+x").as_deref(),
            Some("2019-06-14T12:30:45")
        );
        assert_eq!(
            d("D:20190614123045+02''00'").as_deref(),
            Some("2019-06-14T12:30:45")
        );
        assert_eq!(
            d("D:20190614123045Z02'00'").as_deref(),
            Some("2019-06-14T12:30:45")
        );
        assert_eq!(
            d("D:20190614123045Zjunk").as_deref(),
            Some("2019-06-14T12:30:45")
        );
        assert_eq!(d("D:20000229").as_deref(), Some("2000-02-29"));

        // Too little to go by.
        assert_eq!(d("D:2019"), None);
        assert_eq!(d("D:201906"), None);
        assert_eq!(d(""), None);
        // Not dates.
        assert_eq!(d("garbage"), None);
        assert_eq!(d("Fri Jun 14 12:30:45 2019"), None);
        assert_eq!(d("D:20190614 lease"), None);
        assert_eq!(d("D:20190614123045 x"), None);
        assert_eq!(d("D:2019-06-14"), None);
        assert_eq!(d("D:20190230"), None);
        assert_eq!(d("D:20190014"), None);
        assert_eq!(d("D:20190614250000"), None);
        assert_eq!(d("D:20190614126000"), None);
        assert_eq!(d("D:٢٠١٩0614"), None);
        // Implausible: before PDF existed (zero timestamps), far ahead, and
        // the two-digit year bug (`19` + 100 for 2000).
        assert_eq!(d("D:19700101000000Z"), None);
        assert_eq!(d("D:19040101000000"), None);
        assert_eq!(d("D:19921231"), None);
        assert_eq!(d("D:19930101").as_deref(), Some("1993-01-01"));
        assert_eq!(d("D:21000101").as_deref(), Some("2100-01-01"));
        assert_eq!(d("D:21010101"), None);
        assert_eq!(d("D:191000614123045"), None);
    }

    #[test]
    fn pdfs_are_dated_by_their_creation_date() {
        if tools::PDFINFO.path().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("castle-extract-date-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("p.pdf");
        let date_of = |created: Option<&str>| {
            let bytes = match created {
                Some(c) => tools::tests::dated_pdf("Mietvertrag", c),
                None => tools::tests::minimal_pdf("Mietvertrag"),
            };
            std::fs::write(&pdf, bytes).unwrap();
            analyze_file(&pdf, |_| None).unwrap().media
        };
        let m = date_of(Some("D:20190614123045+02'00'")).unwrap();
        assert_eq!(m.taken_at.as_deref(), Some("2019-06-14T12:30:45+02:00"));
        assert_eq!(m.taken_source, Some("metadata"));
        assert_eq!((m.lat, m.make), (None, None));
        let m = date_of(Some("D:20190614")).unwrap();
        assert_eq!(m.taken_at.as_deref(), Some("2019-06-14"));
        // No Info dictionary, an unreadable or implausible date: no date.
        assert_eq!(date_of(None), None);
        assert_eq!(date_of(Some("yesterday")), None);
        assert_eq!(date_of(Some("D:19700101000000Z")), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
