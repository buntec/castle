//! Source paths as the log and the index keep them. On Unix a path is any
//! sequence of bytes, not necessarily UTF-8, so each source path is kept twice:
//!
//! - as text for people (`text`): valid UTF-8 as it is, every other byte as
//!   `\xNN`, so that different paths stay told apart;
//! - exactly (`raw`), its bytes. The log writes them (`path_hex`) only for a
//!   path that is not valid UTF-8; otherwise they are the text's own bytes.
//!
//! Records from before `path_hex` existed have only a lossy text (`U+FFFD`
//! for each invalid byte): the original bytes are gone, so that text is taken
//! as the path.

use std::ffi::OsString;
use std::fmt::Write;
use std::path::Path;

/// The bytes of `path`. Elsewhere than on Unix, paths are text, and one that is
/// not valid Unicode is taken lossily.
pub fn raw(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().into_owned().into_bytes()
    }
}

/// The path (or file name) with these bytes.
pub fn os_string(raw: &[u8]) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(raw).to_os_string()
    }
    #[cfg(not(unix))]
    {
        String::from_utf8_lossy(raw).into_owned().into()
    }
}

/// Bytes as text: valid UTF-8 as it is, every other byte as `\xNN`.
pub fn text(raw: &[u8]) -> String {
    let mut out = String::with_capacity(raw.len());
    for chunk in raw.utf8_chunks() {
        out.push_str(chunk.valid());
        for b in chunk.invalid() {
            let _ = write!(out, "\\x{b:02X}");
        }
    }
    out
}

/// The `path_hex` to log for a path with this text and these bytes: none when
/// the text says it exactly.
pub fn hex_if_needed(text: &str, raw: &[u8]) -> Option<String> {
    (text.as_bytes() != raw).then(|| to_hex(raw))
}

/// The exact bytes of a logged path: `path_hex` if there is one, else the text.
pub fn logged(text: &str, hex: Option<&str>) -> Vec<u8> {
    hex.and_then(from_hex)
        .unwrap_or_else(|| text.as_bytes().to_vec())
}

/// A path for JSON: its text, and its bytes in hex only when the text does
/// not say them exactly (`path` / `path_hex`).
pub fn text_and_hex(path: &Path) -> (String, Option<String>) {
    let raw = raw(path);
    let text = text(&raw);
    let hex = hex_if_needed(&text, &raw);
    (text, hex)
}

pub fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Lowercase hex digits, an even number of them; `None` for anything else.
pub fn from_hex(hex: &str) -> Option<Vec<u8>> {
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let bytes = hex.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    bytes
        .chunks(2)
        .map(|p| Some(digit(p[0])? << 4 | digit(p[1])?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_escapes_only_invalid_bytes() {
        assert_eq!(text("/a/Grüße.txt".as_bytes()), "/a/Grüße.txt");
        assert_eq!(text(b"/a/caf\xe9.txt"), "/a/caf\\xE9.txt");
        // A cut-off sequence is two invalid bytes, not one character.
        assert_eq!(text(b"/\xc3\xff"), "/\\xC3\\xFF");
        assert_ne!(text(b"/\xfe"), text(b"/\xff"));
    }

    #[test]
    fn hex_round_trips_and_rejects_junk() {
        let raw = b"/a/\x00\x7f\x80\xff".to_vec();
        assert_eq!(to_hex(&raw), "2f612f007f80ff");
        assert_eq!(from_hex(&to_hex(&raw)), Some(raw));
        assert_eq!(from_hex(""), Some(Vec::new()));
        for bad in ["f", "fg", "FF", "0x", " 00"] {
            assert_eq!(from_hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn hex_is_logged_only_when_needed() {
        assert_eq!(hex_if_needed("/a.txt", b"/a.txt"), None);
        let raw = b"/caf\xe9";
        let t = text(raw);
        let hex = hex_if_needed(&t, raw);
        assert_eq!(hex.as_deref(), Some("2f636166e9"));
        assert_eq!(logged(&t, hex.as_deref()), raw);
        assert_eq!(logged("/a.txt", None), b"/a.txt");
    }

    #[cfg(unix)]
    #[test]
    fn text_and_hex_only_hexes_what_text_does_not_say() {
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(
            text_and_hex(Path::new("/a/b.txt")),
            ("/a/b.txt".into(), None)
        );
        let odd = Path::new(std::ffi::OsStr::from_bytes(b"caf\xe9.txt"));
        assert_eq!(
            text_and_hex(odd),
            ("caf\\xE9.txt".into(), Some("636166e92e747874".into()))
        );
    }

    #[cfg(unix)]
    #[test]
    fn paths_round_trip_through_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new(std::ffi::OsStr::from_bytes(b"/x/\xff\xfe.jpg"));
        assert_eq!(raw(path), b"/x/\xff\xfe.jpg");
        assert_eq!(Path::new(&os_string(&raw(path))), path);
    }
}
