//! The names of the files in a RAR archive (RAR 4 and RAR 5), read from
//! its block headers, which are not compressed: enough to tell a comic
//! (CBR) by its `ComicInfo.xml` without unpacking anything. Unpacking is
//! left to `bsdtar` (`tools::BSDTAR`).
//!
//! Untrusted input: every header's CRC is checked, headers and the number
//! of entries are capped, and anything unexpected ends the listing. An
//! archive whose headers are encrypted lists nothing.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const RAR4: &[u8] = b"Rar!\x1a\x07\x00";
const RAR5: &[u8] = b"Rar!\x1a\x07\x01\x00";

/// Headers read, at most (directories and service headers included).
const MAX_HEADERS: usize = 100_000;
/// Bytes of one header, at most (RAR 5 allows 2 MiB; names are short).
const MAX_HEADER: u64 = 1024 * 1024;

/// The name of the first file (not directory) in the RAR archive at `path`
/// for which `pred` is true, in archive order. Some(None) means the listing
/// ended without a match. None means the listing failed or was cut short.
pub fn find(path: &Path, pred: impl Fn(&str) -> bool) -> Option<Option<String>> {
    find_in(BufReader::new(File::open(path).ok()?), pred)
}

fn find_in<R: Read + Seek>(mut r: R, pred: impl Fn(&str) -> bool) -> Option<Option<String>> {
    let mut sig = [0u8; 8];
    r.read_exact(&mut sig).ok()?;
    if sig.starts_with(RAR5) {
        walk(&mut r, 8, rar5_header, &pred)
    } else if sig.starts_with(RAR4) {
        walk(&mut r, 7, rar4_header, &pred)
    } else {
        None
    }
}

/// What a header says: the file it describes, if any, and where the next
/// header starts.
enum Header {
    File {
        name: String,
        dir: bool,
        next: u64,
    },
    Other {
        next: u64,
    },
    /// The end of the archive, or headers this cannot read (encrypted).
    End,
}

fn walk<R: Read + Seek>(
    r: &mut R,
    mut pos: u64,
    header: fn(&mut R, u64) -> Option<Header>,
    pred: &impl Fn(&str) -> bool,
) -> Option<Option<String>> {
    for _ in 0..MAX_HEADERS {
        r.seek(SeekFrom::Start(pos)).ok()?;
        pos = match header(r, pos)? {
            Header::File { name, dir, next } => {
                if !dir && pred(&name) {
                    return Some(Some(name));
                }
                next
            }
            Header::Other { next } => next,
            Header::End => return Some(None),
        };
    }
    None
}

fn read_vec<R: Read>(r: &mut R, n: u64) -> Option<Vec<u8>> {
    if n > MAX_HEADER {
        return None;
    }
    let mut buf = Vec::new();
    r.take(n).read_to_end(&mut buf).ok()?;
    (buf.len() as u64 == n).then_some(buf)
}

/// A RAR 5 variable-length integer: 7 bits per byte, low first.
fn vint(b: &[u8], at: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    for i in 0..10 {
        let byte = *b.get(*at)?;
        *at += 1;
        v |= u64::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

/// A RAR 5 variable-length integer read from `r`, and its bytes.
fn vint_from<R: Read>(r: &mut R) -> Option<(u64, Vec<u8>)> {
    let mut buf = Vec::with_capacity(10);
    for _ in 0..10 {
        let mut b = [0u8; 1];
        r.read_exact(&mut b).ok()?;
        buf.push(b[0]);
        if b[0] & 0x80 == 0 {
            return Some((vint(&buf, &mut 0)?, buf));
        }
    }
    None
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

/// A RAR 5 header: CRC32, size, then the header (type, flags, extra area
/// and data sizes, type-specific fields), then its data area.
fn rar5_header<R: Read>(r: &mut R, pos: u64) -> Option<Header> {
    let mut crc = [0u8; 4];
    r.read_exact(&mut crc).ok()?;
    let (size, size_bytes) = vint_from(r)?;
    let h = read_vec(r, size)?;
    // The CRC covers the size field too.
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&size_bytes);
    hasher.update(&h);
    if hasher.finalize() != u32::from_le_bytes(crc) {
        return None;
    }
    let mut at = 0;
    let kind = vint(&h, &mut at)?;
    let flags = vint(&h, &mut at)?;
    if flags & 1 != 0 {
        vint(&h, &mut at)?; // extra area size
    }
    let data = if flags & 2 != 0 {
        vint(&h, &mut at)?
    } else {
        0
    };
    let next = pos
        .checked_add(4 + size_bytes.len() as u64)?
        .checked_add(size)?
        .checked_add(data)?;
    match kind {
        // A file.
        2 => {
            let file_flags = vint(&h, &mut at)?;
            vint(&h, &mut at)?; // unpacked size
            vint(&h, &mut at)?; // attributes
            if file_flags & 2 != 0 {
                at += 4; // modification time
            }
            if file_flags & 4 != 0 {
                at += 4; // CRC32 of the data
            }
            vint(&h, &mut at)?; // compression
            vint(&h, &mut at)?; // host OS
            let len = usize::try_from(vint(&h, &mut at)?).ok()?;
            let name = h.get(at..at.checked_add(len)?)?;
            Some(Header::File {
                name: String::from_utf8_lossy(name).into_owned(),
                dir: file_flags & 1 != 0,
                next,
            })
        }
        // Encryption (the headers that follow are encrypted), end of archive.
        4 | 5 => Some(Header::End),
        _ => Some(Header::Other { next }),
    }
}

/// A RAR 4 block: CRC16 (the low half of a CRC32), type, flags, size, and
/// then (when flagged, and always for a file) the size of its data.
fn rar4_header<R: Read>(r: &mut R, pos: u64) -> Option<Header> {
    let mut base = [0u8; 7];
    r.read_exact(&mut base).ok()?;
    let crc = u16_at(&base, 0)?;
    let kind = base[2];
    let flags = u16_at(&base, 3)?;
    let size = u16_at(&base, 5)?;
    if size < 7 {
        return None;
    }
    let rest = read_vec(r, u64::from(size) - 7)?;
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&base[2..]);
    hasher.update(&rest);
    if hasher.finalize() as u16 != crc {
        return None;
    }
    let mut data = if kind == 0x74 || flags & 0x8000 != 0 {
        u64::from(u32_at(&rest, 0)?)
    } else {
        0
    };
    // A file, or a service block (0x7a: comment, recovery record) laid out
    // like one, whose data may be bigger than 4 GiB.
    let file_like = kind == 0x74 || kind == 0x7a;
    if file_like && flags & 0x100 != 0 {
        data |= u64::from(u32_at(&rest, 25)?) << 32;
    }
    match kind {
        // The archive header: its headers are encrypted.
        0x73 if flags & 0x80 != 0 => Some(Header::End),
        // A file.
        0x74 => {
            let len = usize::from(u16_at(&rest, 19)?);
            let at = if flags & 0x100 != 0 { 33 } else { 25 };
            let mut name = rest.get(at..at + len)?;
            // A Unicode name follows the plain one, after a NUL.
            if flags & 0x200 != 0
                && let Some(nul) = name.iter().position(|&b| b == 0)
            {
                name = &name[..nul];
            }
            let next = pos.checked_add(u64::from(size))?.checked_add(data)?;
            Some(Header::File {
                name: String::from_utf8_lossy(name).into_owned(),
                dir: flags & 0xe0 == 0xe0,
                next,
            })
        }
        0x7b => Some(Header::End),
        _ => Some(Header::Other {
            next: pos.checked_add(u64::from(size))?.checked_add(data)?,
        }),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;

    fn vint_bytes(mut v: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                return out;
            }
            out.push(b | 0x80);
        }
    }

    fn rar5_block(header: &[u8]) -> Vec<u8> {
        let mut sized = vint_bytes(header.len() as u64);
        sized.extend_from_slice(header);
        let mut out = crc32fast::hash(&sized).to_le_bytes().to_vec();
        out.extend(sized);
        out
    }

    /// A made-up RAR 5 archive of these entries, stored (not compressed);
    /// names ending in `/` are directories.
    pub(crate) fn rar5_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = RAR5.to_vec();
        // Main archive header: type 1, no flags, archive flags 0.
        out.extend(rar5_block(&[1, 0, 0]));
        for (name, data) in entries {
            let (name, dir) = match name.strip_suffix('/') {
                Some(n) => (n, true),
                None => (*name, false),
            };
            let mut h = vec![2]; // type: file
            h.push(2); // flags: has a data area
            h.extend(vint_bytes(data.len() as u64));
            h.push(if dir { 1 | 4 } else { 4 }); // file flags: dir?, CRC
            h.extend(vint_bytes(data.len() as u64)); // unpacked size
            h.push(0x20); // attributes
            h.extend(crc32fast::hash(data).to_le_bytes());
            h.push(0); // compression: version 0, stored
            h.push(0); // host OS: Windows
            h.extend(vint_bytes(name.len() as u64));
            h.extend(name.as_bytes());
            out.extend(rar5_block(&h));
            out.extend_from_slice(data);
        }
        out.extend(rar5_block(&[5, 0, 0])); // end of archive
        out
    }

    fn rar4_block(kind: u8, flags: u16, rest: &[u8]) -> Vec<u8> {
        let mut h = vec![kind];
        h.extend(flags.to_le_bytes());
        h.extend((7 + rest.len() as u16).to_le_bytes());
        h.extend_from_slice(rest);
        let mut out = (crc32fast::hash(&h) as u16).to_le_bytes().to_vec();
        out.extend(h);
        out
    }

    /// A made-up RAR 4 archive of these entries, stored; names ending in
    /// `\` are directories.
    pub(crate) fn rar4_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = RAR4.to_vec();
        out.extend(rar4_block(0x73, 0, &[0; 6]));
        for (name, data) in entries {
            let (name, dir) = match name.strip_suffix('\\') {
                Some(n) => (n, true),
                None => (*name, false),
            };
            let mut rest = Vec::new();
            rest.extend((data.len() as u32).to_le_bytes()); // packed
            rest.extend((data.len() as u32).to_le_bytes()); // unpacked
            rest.push(2); // host OS: Windows
            rest.extend(crc32fast::hash(data).to_le_bytes());
            rest.extend(0u32.to_le_bytes()); // time
            rest.push(20); // version
            rest.push(0x30); // method: stored
            rest.extend((name.len() as u16).to_le_bytes());
            rest.extend(0x20u32.to_le_bytes()); // attributes
            rest.extend(name.as_bytes());
            let flags = 0x8000 | if dir { 0xe0 } else { 0 };
            out.extend(rar4_block(0x74, flags, &rest));
            out.extend_from_slice(data);
        }
        out.extend(rar4_block(0x7b, 0, &[]));
        out
    }

    fn find_bytes(bytes: &[u8], want: &str) -> Option<String> {
        find_in(Cursor::new(bytes), |n| n.eq_ignore_ascii_case(want)).flatten()
    }

    #[test]
    fn lists_rar5_and_rar4() {
        let entries: &[(&str, &[u8])] = &[
            ("pages/", b""),
            ("pages/01.jpg", b"\xff\xd8 page"),
            ("ComicInfo.xml", b"<ComicInfo/>"),
        ];
        let rar5 = rar5_of(entries);
        assert_eq!(
            find_bytes(&rar5, "comicinfo.xml").as_deref(),
            Some("ComicInfo.xml")
        );
        assert_eq!(
            find_bytes(&rar5, "pages/01.jpg").as_deref(),
            Some("pages/01.jpg")
        );
        // Directories are not files.
        assert_eq!(find_bytes(&rar5, "pages"), None);
        assert_eq!(find_bytes(&rar5, "missing"), None);

        let rar4 = rar4_of(&[
            ("pages\\", b""),
            ("pages\\01.jpg", b"\xff\xd8 page"),
            ("ComicInfo.xml", b"<ComicInfo/>"),
        ]);
        assert_eq!(
            find_bytes(&rar4, "comicinfo.xml").as_deref(),
            Some("ComicInfo.xml")
        );
        assert_eq!(find_bytes(&rar4, "pages"), None);

        // A RAR 4 service block (a comment, with 64-bit sizes) is skipped
        // with its data.
        let mut sub = Vec::new();
        sub.extend(3u32.to_le_bytes()); // packed, low
        sub.extend(3u32.to_le_bytes()); // unpacked, low
        sub.extend([0; 13]); // host OS, CRC, time, version, method, name size
        sub.extend(0u32.to_le_bytes()); // attributes
        sub.extend(0u32.to_le_bytes()); // packed, high
        sub.extend(0u32.to_le_bytes()); // unpacked, high
        let mut with_sub = rar4_of(&[])[..7 + 13].to_vec();
        with_sub.extend(rar4_block(0x7a, 0x8000 | 0x100, &sub));
        with_sub.extend(b"abc");
        with_sub.extend(&rar4_of(&[("ComicInfo.xml", b"<ComicInfo/>")])[7 + 13..]);
        assert_eq!(
            find_bytes(&with_sub, "comicinfo.xml").as_deref(),
            Some("ComicInfo.xml")
        );
    }

    #[test]
    fn damaged_or_encrypted_lists_nothing() {
        let entries: &[(&str, &[u8])] = &[("a.jpg", b"x"), ("ComicInfo.xml", b"<ComicInfo/>")];
        for mut bytes in [rar5_of(entries), rar4_of(entries)] {
            assert!(find_bytes(&bytes, "comicinfo.xml").is_some());
            // A flipped byte in the second file's header: its CRC fails.
            let at = bytes.len() - 30;
            bytes[at] ^= 0x01;
            assert_eq!(find_bytes(&bytes, "comicinfo.xml"), None);
            // Cut short.
            assert_eq!(find_bytes(&bytes[..20], "comicinfo.xml"), None);
        }
        // RAR 5 with encrypted headers: an encryption header first.
        let mut enc = RAR5.to_vec();
        enc.extend(rar5_block(&[4, 0, 0]));
        enc.extend(&rar5_of(entries)[8..]);
        assert_eq!(find_bytes(&enc, "comicinfo.xml"), None);
        // RAR 4 with encrypted headers.
        let mut enc = RAR4.to_vec();
        enc.extend(rar4_block(0x73, 0x80, &[0; 6]));
        enc.extend(&rar4_of(entries)[7 + 13..]);
        assert_eq!(find_bytes(&enc, "comicinfo.xml"), None);
        assert_eq!(find_bytes(b"PK\x03\x04", "a"), None);
        assert_eq!(find_bytes(b"", "a"), None);
    }
}
