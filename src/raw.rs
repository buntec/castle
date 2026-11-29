//! Camera RAW files: telling their formats apart, and finding their EXIF.
//!
//! Most RAW formats are TIFF inside (CR2, NEF, ARW, PEF, DNG), which the EXIF
//! reader takes as it is. The others need help: ORF and RW2 are TIFF with a
//! different magic number, RAF keeps its EXIF in an embedded JPEG, and CR3 is
//! ISO media with IFD0, the Exif IFD and the GPS IFD each a TIFF of its own.

use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use exif::{Context, In, Tag, Value};

/// The type of a camera RAW file, from its first bytes. None for anything
/// else, including TIFF-based RAW files whose make is unknown or not in the
/// first bytes: those stay `image/tiff`.
pub fn sniff(head: &[u8]) -> Option<&'static str> {
    if head.get(4..12) == Some(b"ftypcrx ") {
        return Some("image/x-canon-cr3");
    }
    if head.starts_with(b"FUJIFILMCCD-RAW ") {
        return Some("image/x-fuji-raf");
    }
    match head.get(..4)? {
        b"IIRO" | b"IIRS" | b"MMOR" => Some("image/x-olympus-orf"),
        b"IIU\0" => Some("image/x-panasonic-rw2"),
        b"II*\0" | b"MM\0*" if head.get(8..11) == Some(b"CR\x02") => Some("image/x-canon-cr2"),
        b"II*\0" | b"MM\0*" => tiff_raw(head),
        _ => None,
    }
}

const DNG_VERSION: u16 = 0xc612;
const MAKE: u16 = 0x010f;
const SUB_IFDS: u16 = 0x014a;
const PHOTOMETRIC: u16 = 0x0106;
/// Photometric interpretations of sensor data: colour filter array, and
/// linear raw.
const CFA: u32 = 32803;
const LINEAR_RAW: u32 = 34892;

/// A TIFF-based RAW file, by IFD0: DNG says so; for the others, IFD0 holds
/// sensor data or points to it in sub-IFDs (a TIFF a camera or scanner saves
/// has neither), and the make names the format.
fn tiff_raw(head: &[u8]) -> Option<&'static str> {
    let be = head.starts_with(b"MM");
    let u16_at = |i: usize| -> Option<u16> {
        let b: [u8; 2] = head.get(i..i + 2)?.try_into().ok()?;
        Some(if be {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        })
    };
    let u32_at = |i: usize| -> Option<u32> {
        let b: [u8; 4] = head.get(i..i + 4)?.try_into().ok()?;
        Some(if be {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        })
    };
    let ifd = u32_at(4)? as usize;
    let count = u16_at(ifd)? as usize;
    let (mut raw, mut make) = (false, None);
    for i in 0..count {
        let e = ifd + 2 + 12 * i;
        let (tag, typ, n) = (u16_at(e)?, u16_at(e + 2)?, u32_at(e + 4)? as usize);
        match tag {
            DNG_VERSION => return Some("image/x-adobe-dng"),
            SUB_IFDS => raw = true,
            PHOTOMETRIC => {
                let v = if typ == 3 {
                    u16_at(e + 8).map(u32::from)
                } else {
                    u32_at(e + 8)
                };
                raw |= matches!(v, Some(CFA | LINEAR_RAW));
            }
            // ASCII, inline up to 4 bytes, else at an offset.
            MAKE if typ == 2 => {
                let at = if n <= 4 {
                    e + 8
                } else {
                    u32_at(e + 8)? as usize
                };
                make = head.get(at..at.checked_add(n)?);
            }
            _ => {}
        }
    }
    let make = String::from_utf8_lossy(make?).to_ascii_uppercase();
    if !raw {
        return None;
    }
    [
        ("NIKON", "image/x-nikon-nef"),
        ("SONY", "image/x-sony-arw"),
        ("PENTAX", "image/x-pentax-pef"),
        // Pentax cameras made since Ricoh bought the brand.
        ("RICOH", "image/x-pentax-pef"),
        ("SAMSUNG", "image/x-samsung-srw"),
    ]
    .into_iter()
    .find_map(|(prefix, mime)| make.starts_with(prefix).then_some(mime))
}

/// The EXIF of a photo, by the tags of its primary image.
pub enum Exif {
    /// One TIFF structure: IFD0, with the Exif and GPS IFDs it points to.
    Tiff(exif::Exif),
    /// CR3: IFD0, the Exif IFD and the GPS IFD, in that order, each as the
    /// first IFD of a TIFF of its own, so their tags are found by number.
    Split(Box<[Option<exif::Exif>; 3]>),
}

impl Exif {
    pub fn field(&self, tag: Tag) -> Option<&Value> {
        match self {
            Exif::Tiff(e) => e.get_field(tag, In::PRIMARY).map(|f| &f.value),
            Exif::Split(parts) => {
                let part = match tag.context() {
                    Context::Tiff => 0,
                    Context::Exif => 1,
                    Context::Gps => 2,
                    _ => return None,
                };
                parts[part]
                    .as_ref()?
                    .fields()
                    .find(|f| f.ifd_num == In::PRIMARY && f.tag.number() == tag.number())
                    .map(|f| &f.value)
            }
        }
    }
}

/// The EXIF of the image at `path` of type `mime`: any format the EXIF reader
/// knows (JPEG, TIFF and the RAW formats based on it, HEIF, PNG, WebP), and
/// the RAW formats above.
pub fn read_exif(path: &Path, mime: Option<&str>) -> Option<Exif> {
    let mut file = File::open(path).ok()?;
    match mime {
        Some("image/x-canon-cr3") => cr3(&mut BufReader::new(file)),
        Some("image/x-fuji-raf") => raf(&mut file).map(Exif::Tiff),
        Some("image/x-olympus-orf" | "image/x-panasonic-rw2") => {
            let mut buf = Vec::new();
            file.read_to_end(&mut buf).ok()?;
            // Their IFDs are plain TIFF; only the magic number differs.
            let forty_two: &[u8] = if buf.starts_with(b"MM") {
                b"\0*"
            } else {
                b"*\0"
            };
            buf.get_mut(2..4)?.copy_from_slice(forty_two);
            tiff(buf).map(Exif::Tiff)
        }
        _ => lenient(reader().read_from_container(&mut BufReader::new(file))).map(Exif::Tiff),
    }
}

/// Keeps what could be read of damaged EXIF: RAW files in particular carry
/// maker notes and pointers that the reader does not accept.
fn reader() -> exif::Reader {
    let mut r = exif::Reader::new();
    r.continue_on_error(true);
    r
}

fn lenient(r: Result<exif::Exif, exif::Error>) -> Option<exif::Exif> {
    r.or_else(|e| e.distill_partial_result(|_| {})).ok()
}

fn tiff(buf: Vec<u8>) -> Option<exif::Exif> {
    lenient(reader().read_raw(buf))
}

/// Room for the EXIF segment at the start of RAF's embedded JPEG: at most
/// 64 KiB, after a few small segments.
const RAF_JPEG_HEAD: u64 = 256 << 10;

/// RAF: a header, whose big-endian offset and length at byte 84 locate a
/// JPEG preview with the EXIF.
fn raf(file: &mut File) -> Option<exif::Exif> {
    let mut header = [0u8; 92];
    file.read_exact(&mut header).ok()?;
    let offset = u32::from_be_bytes(header[84..88].try_into().ok()?);
    let len = u32::from_be_bytes(header[88..92].try_into().ok()?);
    file.seek(SeekFrom::Start(offset.into())).ok()?;
    let mut jpeg = Vec::new();
    file.take(u64::from(len).min(RAF_JPEG_HEAD))
        .read_to_end(&mut jpeg)
        .ok()?;
    lenient(reader().read_from_container(&mut Cursor::new(jpeg)))
}

/// Canon's box in CR3's `moov`, holding the metadata boxes `CMT1` to `CMT4`.
const CANON_UUID: [u8; 16] = [
    0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48,
];
/// `moov` holds metadata and small previews: a few hundred KiB.
const MAX_MOOV: u64 = 16 << 20;

/// CR3: ISO media, whose `moov` holds Canon's box with IFD0 in `CMT1`, the
/// Exif IFD in `CMT2` and the GPS IFD in `CMT4`.
fn cr3(r: &mut (impl Read + Seek)) -> Option<Exif> {
    let moov = loop {
        let (kind, len) = box_header(r)?;
        if &kind == b"moov" {
            if len > MAX_MOOV {
                return None;
            }
            let mut buf = Vec::new();
            r.take(len).read_to_end(&mut buf).ok()?;
            break buf;
        }
        r.seek(SeekFrom::Current(i64::try_from(len).ok()?)).ok()?;
    };
    let canon = boxes(&moov)
        .find(|(kind, body)| kind == b"uuid" && body.starts_with(&CANON_UUID))
        .map(|(_, body)| &body[16..])?;
    let part = |name: &[u8; 4]| {
        boxes(canon)
            .find(|(kind, _)| kind == name)
            .and_then(|(_, body)| tiff(body.to_vec()))
    };
    let parts = [part(b"CMT1"), part(b"CMT2"), part(b"CMT4")];
    parts
        .iter()
        .any(Option::is_some)
        .then(|| Exif::Split(Box::new(parts)))
}

/// Type and body length of the next box, leaving `r` at its body. A box
/// running to the end of the file has no length to skip, so ends the search.
fn box_header(r: &mut impl Read) -> Option<([u8; 4], u64)> {
    let mut h = [0u8; 8];
    r.read_exact(&mut h).ok()?;
    let kind: [u8; 4] = h[4..8].try_into().ok()?;
    match u32::from_be_bytes(h[..4].try_into().ok()?) {
        1 => {
            let mut large = [0u8; 8];
            r.read_exact(&mut large).ok()?;
            Some((kind, u64::from_be_bytes(large).checked_sub(16)?))
        }
        n => Some((kind, u64::from(n).checked_sub(8)?)),
    }
}

/// The boxes in `buf`, as type and body, up to the first malformed one.
fn boxes(mut buf: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        let size = u32::from_be_bytes(buf.get(..4)?.try_into().ok()?);
        let kind: [u8; 4] = buf.get(4..8)?.try_into().ok()?;
        let (start, end) = match size {
            0 => (8, buf.len()),
            1 => {
                let large = u64::from_be_bytes(buf.get(8..16)?.try_into().ok()?);
                (16, usize::try_from(large).ok()?)
            }
            n => (8, n as usize),
        };
        let body = buf.get(start..end)?;
        buf = &buf[end..];
        Some((kind, body))
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A TIFF field value, for building test files.
    pub enum V {
        Ascii(&'static str),
        Byte(Vec<u8>),
        Short(u16),
        Long(u32),
        Rational(Vec<(u32, u32)>),
    }

    pub type Ifd = Vec<(u16, V)>;

    /// A TIFF with `ifd0`, and the Exif and GPS IFDs if not empty. `magic`
    /// is 42 for TIFF; `extra` goes between the header and IFD0.
    pub fn tiff(be: bool, magic: u16, extra: &[u8], ifd0: Ifd, exif: Ifd, gps: Ifd) -> Vec<u8> {
        let u16b = |v: u16| if be { v.to_be_bytes() } else { v.to_le_bytes() };
        let u32b = |v: u32| if be { v.to_be_bytes() } else { v.to_le_bytes() };
        let size = |n: usize| 2 + 12 * n + 4;
        let mut ifds = vec![ifd0];
        for (pointer, sub) in [(0x8769, exif), (0x8825, gps)] {
            if !sub.is_empty() {
                ifds[0].push((pointer, V::Long(0)));
                ifds.push(sub);
            }
        }
        let mut offsets = vec![8 + extra.len()];
        for ifd in &ifds {
            offsets.push(offsets.last().unwrap() + size(ifd.len()));
        }
        let mut sub_offsets = offsets[1..].iter();
        let mut data = Vec::new();
        let data_at = *offsets.last().unwrap();

        let mut out = Vec::new();
        out.extend(if be { *b"MM" } else { *b"II" });
        out.extend(u16b(magic));
        out.extend(u32b(offsets[0] as u32));
        out.extend(extra);
        for ifd in &ifds {
            out.extend(u16b(ifd.len() as u16));
            for (tag, v) in ifd {
                let (typ, bytes) = match v {
                    V::Ascii(s) => (2, [s.as_bytes(), b"\0"].concat()),
                    V::Byte(b) => (1, b.clone()),
                    V::Short(x) => (3, u16b(*x).to_vec()),
                    V::Long(_) if matches!(tag, 0x8769 | 0x8825) => {
                        (4, u32b(*sub_offsets.next().unwrap() as u32).to_vec())
                    }
                    V::Long(x) => (4, u32b(*x).to_vec()),
                    V::Rational(r) => (
                        5,
                        r.iter()
                            .flat_map(|(n, d)| [u32b(*n), u32b(*d)])
                            .flatten()
                            .collect(),
                    ),
                };
                let count = match v {
                    V::Rational(r) => r.len(),
                    V::Short(_) | V::Long(_) => 1,
                    _ => bytes.len(),
                };
                out.extend(u16b(*tag));
                out.extend(u16b(typ));
                out.extend(u32b(count as u32));
                if bytes.len() <= 4 {
                    let mut inline = bytes.clone();
                    inline.resize(4, 0);
                    out.extend(inline);
                } else {
                    out.extend(u32b((data_at + data.len()) as u32));
                    data.extend(bytes);
                }
            }
            out.extend(u32b(0));
        }
        out.extend(data);
        out
    }

    /// A JPEG with an EXIF segment holding `tiff`.
    pub fn jpeg_with_exif(tiff: &[u8]) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8, 0xff, 0xe1];
        out.extend(((tiff.len() + 8) as u16).to_be_bytes());
        out.extend(b"Exif\0\0");
        out.extend(tiff);
        out.extend([0xff, 0xd9]);
        out
    }

    /// An ISO media box.
    pub fn iso_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        [&((body.len() + 8) as u32).to_be_bytes()[..], kind, body].concat()
    }

    /// A RAF file whose preview JPEG has the EXIF `tiff`.
    pub fn raf(tiff: &[u8]) -> Vec<u8> {
        let jpeg = jpeg_with_exif(tiff);
        let mut out = b"FUJIFILMCCD-RAW 0201FF000000".to_vec();
        out.resize(84, 0);
        // A gap before the JPEG, as in real files.
        let at = 160u32;
        out.extend(at.to_be_bytes());
        out.extend((jpeg.len() as u32).to_be_bytes());
        out.resize(at as usize, 0);
        out.extend(jpeg);
        out.extend([0u8; 64]);
        out
    }

    /// A CR3 file with these TIFFs in `CMT1`, `CMT2` and `CMT4`.
    pub fn cr3(ifd0: &[u8], exif: &[u8], gps: &[u8]) -> Vec<u8> {
        let canon = [
            &CANON_UUID[..],
            &iso_box(b"CNCV", b"CanonCR3_001/00.09.00/00.00.00"),
            &iso_box(b"CMT1", ifd0),
            &iso_box(b"CMT2", exif),
            &iso_box(b"CMT3", b"II*\0\x08\0\0\0\0\0\0\0\0\0"),
            &iso_box(b"CMT4", gps),
        ]
        .concat();
        let moov = [iso_box(b"uuid", &canon), iso_box(b"mvhd", &[0; 100])].concat();
        [
            iso_box(b"ftyp", b"crx \0\0\0\x01crx isom"),
            iso_box(b"moov", &moov),
            iso_box(b"mdat", &[0; 256]),
        ]
        .concat()
    }

    fn le(ifd0: Ifd) -> Vec<u8> {
        tiff(false, 42, &[], ifd0, vec![], vec![])
    }

    #[test]
    fn sniffs_raw_formats() {
        let nikon = || (MAKE, V::Ascii("NIKON CORPORATION"));
        let cases: Vec<(Vec<u8>, Option<&str>)> = vec![
            (
                le(vec![nikon(), (SUB_IFDS, V::Long(0))]),
                Some("image/x-nikon-nef"),
            ),
            (
                le(vec![(MAKE, V::Ascii("SONY")), (SUB_IFDS, V::Long(0))]),
                Some("image/x-sony-arw"),
            ),
            (
                tiff(
                    true,
                    42,
                    &[],
                    vec![(MAKE, V::Ascii("PENTAX")), (PHOTOMETRIC, V::Short(32803))],
                    vec![],
                    vec![],
                ),
                Some("image/x-pentax-pef"),
            ),
            (
                le(vec![(MAKE, V::Ascii("SAMSUNG")), (SUB_IFDS, V::Long(0))]),
                Some("image/x-samsung-srw"),
            ),
            (
                le(vec![nikon(), (DNG_VERSION, V::Byte(vec![1, 4, 0, 0]))]),
                Some("image/x-adobe-dng"),
            ),
            (
                le(vec![(DNG_VERSION, V::Byte(vec![1, 4, 0, 0]))]),
                Some("image/x-adobe-dng"),
            ),
            // A TIFF a Nikon camera or scanner saves: RGB, no sub-IFDs.
            (le(vec![nikon(), (PHOTOMETRIC, V::Short(2))]), None),
            // Sensor data from a maker without a format of its own.
            (
                le(vec![(MAKE, V::Ascii("ACME")), (SUB_IFDS, V::Long(0))]),
                None,
            ),
            (le(vec![]), None),
            (
                tiff(false, 42, b"CR\x02\0\0\0\0\0", vec![], vec![], vec![]),
                Some("image/x-canon-cr2"),
            ),
            (
                tiff(false, 0x4f52, &[], vec![], vec![], vec![]),
                Some("image/x-olympus-orf"),
            ),
            (
                tiff(false, 0x0055, &[], vec![], vec![], vec![]),
                Some("image/x-panasonic-rw2"),
            ),
            (raf(&le(vec![])), Some("image/x-fuji-raf")),
            (
                cr3(&le(vec![]), &le(vec![]), &le(vec![])),
                Some("image/x-canon-cr3"),
            ),
            (b"\xff\xd8\xff\xe0".to_vec(), None),
            (b"II*\0\xff\xff\xff\xff".to_vec(), None),
        ];
        for (bytes, want) in cases {
            assert_eq!(sniff(&bytes), want, "{:?}", &bytes[..bytes.len().min(16)]);
        }
    }

    #[test]
    fn malformed_boxes_end_the_list() {
        let ok = iso_box(b"abcd", b"xy");
        let bad = [&ok[..], &100u32.to_be_bytes(), b"efgh"].concat();
        let kinds: Vec<_> = boxes(&bad).map(|(k, _)| k).collect();
        assert_eq!(kinds, vec![*b"abcd"]);
        let mut short = Cursor::new(b"\0\0\0\x04moov".to_vec());
        assert!(super::cr3(&mut short).is_none());
    }
}
