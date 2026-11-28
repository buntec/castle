//! Per-file work: hashing, type sniffing, metadata and text extraction.
//! Runs in parallel; must not touch the database.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use anyhow::{Context, Result};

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
    pub media: Option<Media>,
    pub text: Option<String>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Media {
    pub taken_at: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub make: Option<String>,
    pub model: Option<String>,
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

    let media = match mime.as_deref() {
        Some(m) if m.starts_with("image/") => read_exif(path),
        _ => None,
    };

    let text = if mime.as_deref().is_some_and(is_text_mime) {
        let mut buf = Vec::new();
        File::open(path)?.take(MAX_TEXT).read_to_end(&mut buf)?;
        Some(String::from_utf8_lossy(&buf).into_owned())
    } else {
        None
    };

    Ok(Extracted {
        hash,
        mime,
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
    looks_like_text(head).then(|| "text/plain".to_string())
}

fn is_text_mime(m: &str) -> bool {
    m.starts_with("text/") || matches!(m, "application/json" | "application/xml")
}

/// No NUL bytes and valid UTF-8 (tolerating a code point cut off at the end).
fn looks_like_text(head: &[u8]) -> bool {
    if head.contains(&0) {
        return false;
    }
    match std::str::from_utf8(head) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none() && head.len() - e.valid_up_to() < 4,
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

    let taken_at = ascii(Tag::DateTimeOriginal)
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
        taken_at,
        lat,
        lon,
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
}
