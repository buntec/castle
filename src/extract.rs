//! Per-file work: hashing, type sniffing, metadata and text extraction.
//! Runs in parallel; must not touch the database.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::LazyLock;

use anyhow::{Context, Result};

use crate::tools;

/// Bytes read for type sniffing.
const SNIFF_LEN: u64 = 8 * 1024;
/// Text beyond this is not indexed (the file is still hashed in full).
const MAX_TEXT: u64 = 1024 * 1024;
/// Files above this are hashed with multiple threads.
const PARALLEL_HASH_MIN: u64 = 16 * 1024 * 1024;

#[derive(Debug)]
pub struct Extracted {
    pub hash: String,
    pub mime: Option<String>,
    pub kind: &'static str,
    pub media: Option<Media>,
    pub text: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Media {
    pub taken_at: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub make: Option<String>,
    pub model: Option<String>,
    /// Where `taken_at` came from: "exif" or "filename".
    pub taken_source: Option<&'static str>,
}

pub fn extract(path: &Path, size: u64) -> Result<Extracted> {
    let mut hasher = blake3::Hasher::new();
    if size >= PARALLEL_HASH_MIN {
        hasher.update_mmap_rayon(path)
    } else {
        hasher.update_mmap(path)
    }
    .with_context(|| format!("hashing {}", path.display()))?;
    let hash = hasher.finalize().to_hex().to_string();

    let mut head = Vec::new();
    File::open(path)?.take(SNIFF_LEN).read_to_end(&mut head)?;
    let mime = sniff(&head);
    let kind = kind_of(mime.as_deref());

    let media = match kind {
        "image" => {
            let mut media = read_exif(path).unwrap_or_default();
            if media.taken_at.is_none()
                && let Some(date) = path
                    .file_name()
                    .and_then(|n| date_from_filename(&n.to_string_lossy()))
            {
                media.taken_at = Some(date);
                media.taken_source = Some("filename");
            }
            (media != Media::default()).then_some(media)
        }
        _ => None,
    };

    let text = match mime.as_deref() {
        _ if kind == "text" => {
            let mut buf = Vec::new();
            File::open(path)?.take(MAX_TEXT).read_to_end(&mut buf)?;
            Some(decode_text(&buf))
        }
        Some("application/pdf") => tools::extract_text(&tools::PDFTOTEXT, path, MAX_TEXT),
        Some("image/vnd.djvu") => tools::extract_text(&tools::DJVUTXT, path, MAX_TEXT),
        _ => None,
    };

    Ok(Extracted {
        hash,
        mime,
        kind,
        media,
        text,
    })
}

fn sniff(head: &[u8]) -> Option<String> {
    if head.is_empty() {
        return None;
    }
    if let Some(t) = infer::get(head) {
        return Some(t.mime_type().to_string());
    }
    if is_mpeg_audio(head) {
        return Some("audio/mpeg".to_string());
    }
    looks_like_text(head).then(|| "text/plain".to_string())
}

/// Coarse category used for filtering and statistics.
pub fn kind_of(mime: Option<&str>) -> &'static str {
    let Some(m) = mime else { return "other" };
    match m {
        // Scanned documents, despite the image/ prefix.
        "image/vnd.djvu" => "document",
        "application/pdf"
        | "application/epub+zip"
        | "application/rtf"
        | "application/msword"
        | "application/vnd.ms-excel"
        | "application/vnd.ms-powerpoint" => "document",
        _ if m.starts_with("application/vnd.openxmlformats-officedocument.")
            || m.starts_with("application/vnd.oasis.opendocument.") =>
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

/// Capture date from names like `2005-06-14 12.30.45.jpg`, `20050614123045_001.jpg`,
/// `IMG_20150614_123045.jpg` or `IMG-20150614-WA0001.jpg` (date only).
fn date_from_filename(name: &str) -> Option<String> {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?:^|[^0-9])((?:19|20)\d{2})[-_.]?(\d{2})[-_.]?(\d{2})(?:[ T_-]?(\d{2})[.:_-]?(\d{2})[.:_-]?(\d{2}))?(?:[^0-9]|$)",
        )
        .unwrap()
    });
    for c in RE.captures_iter(name) {
        let num = |i| c.get(i).map(|m| m.as_str().parse::<u32>().unwrap());
        let (y, mo, d) = (num(1)?, num(2)?, num(3)?);
        if !(1990..=2100).contains(&y)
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

fn days_in_month(y: u32, m: u32) -> u32 {
    match m {
        2 if (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn read_exif(path: &Path) -> Option<Media> {
    use exif::{In, Tag, Value};

    let file = File::open(path).ok()?;
    let exif = exif::Reader::new()
        .read_from_container(&mut BufReader::new(file))
        .ok()?;
    let field = |tag| exif.get_field(tag, In::PRIMARY).map(|f| &f.value);
    let ascii = |tag| match field(tag) {
        Some(Value::Ascii(v)) => v.first().map(|s| {
            String::from_utf8_lossy(s)
                .trim_matches(|c: char| c == '\0' || c.is_whitespace())
                .to_string()
        }),
        _ => None,
    };

    let taken_at: Option<String> = ascii(Tag::DateTimeOriginal)
        .or_else(|| ascii(Tag::DateTime))
        .and_then(|s| exif::DateTime::from_ascii(s.as_bytes()).ok())
        .map(|dt| {
            let mut s = format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
                dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
            );
            if let Some(off) = ascii(Tag::OffsetTimeOriginal) {
                s.push_str(&off);
            }
            s
        });

    let coord = |value_tag, ref_tag, negative: &str| -> Option<f64> {
        let Some(Value::Rational(r)) = field(value_tag) else {
            return None;
        };
        let parts: Vec<f64> = r.iter().map(|x| x.to_f64()).collect();
        let v = dms_to_decimal(&parts)?;
        Some(if ascii(ref_tag).as_deref() == Some(negative) {
            -v
        } else {
            v
        })
    };
    let lat = coord(Tag::GPSLatitude, Tag::GPSLatitudeRef, "S");
    let lon = coord(Tag::GPSLongitude, Tag::GPSLongitudeRef, "W");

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

fn dms_to_decimal(parts: &[f64]) -> Option<f64> {
    let v = match parts {
        [d] => *d,
        [d, m] => d + m / 60.0,
        [d, m, s, ..] => d + m / 60.0 + s / 3600.0,
        [] => return None,
    };
    v.is_finite().then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dms() {
        let v = dms_to_decimal(&[38.0, 42.0, 36.0]).unwrap();
        assert!((v - 38.71).abs() < 1e-9);
        assert_eq!(dms_to_decimal(&[]), None);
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
        let x = extract(&pdf, std::fs::metadata(&pdf).unwrap().len()).unwrap();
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
        let x = extract(&djvu, std::fs::metadata(&djvu).unwrap().len()).unwrap();
        assert_eq!(
            (x.mime.as_deref(), x.kind),
            (Some("image/vnd.djvu"), "document")
        );
        assert!(x.text.unwrap().contains("Pachtvertrag"));
        assert!(x.media.is_none(), "no EXIF or filename date for documents");
        std::fs::remove_dir_all(&dir).unwrap();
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
    }
}
