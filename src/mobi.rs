//! Kindle and Mobipocket ebooks (MOBI, AZW, AZW3/KF8, PRC): the text of
//! the book and the metadata of its EXTH header.
//!
//! The file is a Palm database (`BOOKMOBI`) of records. Record 0 holds the
//! PalmDOC header (compression, text length, number of text records,
//! encryption), the MOBI header (text encoding, full name, locale, …) and
//! the EXTH records (author, publisher, ISBN, …); records 1 to N hold the
//! book's HTML, compressed. A KF8 (AZW3) book has a second record 0 of its
//! own, after a `BOUNDARY` record when it is joined to an older (MOBI 7)
//! version: its text is the newer one, read in preference. A DRM-encrypted
//! book has metadata but no text.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use encoding_rs::Encoding;

use crate::books::{self, Book, DocMeta};
use crate::xml::{self, TextBuf};

/// Bytes read of one record (text records are 4 KiB; dictionaries 64 KiB).
const MAX_RECORD: u64 = 1024 * 1024;
/// Bytes a text record may decompress to (normally 4 KiB, plus a few
/// for a character across the end).
const MAX_RECORD_OUT: usize = 64 * 1024;
/// Bytes of HTML decompressed for a whole book (markup included).
const MAX_RAW: usize = 32 * 1024 * 1024;
/// HUFF/CDIC: dictionary records read, nesting of phrases, and bytes of
/// expanded phrases kept.
const MAX_CDICS: u32 = 64;
const MAX_DEPTH: u32 = 32;
const MAX_EXPANDED: usize = 32 * 1024 * 1024;
/// HUFF/CDIC: bytes of phrases loaded from the dictionaries, counting each
/// phrase's own overhead (offsets may point many phrases at one long one).
const MAX_DICT: usize = 16 * 1024 * 1024;

const NO_COMPRESSION: u16 = 1;
const PALMDOC: u16 = 2;
const HUFF_CDIC: u16 = 17480;

/// Read the MOBI at `path`, with at most `max_text` bytes of text. None if
/// it is not one this can read (no Palm database, no MOBI header).
pub fn read(path: &Path, max_text: usize) -> Option<Book> {
    read_from(File::open(path).ok()?, max_text)
}

fn read_from<R: Read + Seek>(r: R, max_text: usize) -> Option<Book> {
    let mut db = PalmDb::open(r)?;
    let rec0 = db.record(0)?;
    let header = Header::parse(&rec0)?;
    let meta = metadata(&rec0, &header);
    let text = text(&mut db, &rec0, &header, max_text);
    Some(Book { meta, text })
}

/// A Palm database: a header, then records at the offsets its table gives.
struct PalmDb<R> {
    r: R,
    offsets: Vec<u64>,
    len: u64,
}

impl<R: Read + Seek> PalmDb<R> {
    fn open(mut r: R) -> Option<PalmDb<R>> {
        let len = r.seek(SeekFrom::End(0)).ok()?;
        r.seek(SeekFrom::Start(0)).ok()?;
        let mut head = [0u8; 78];
        r.read_exact(&mut head).ok()?;
        if &head[60..68] != b"BOOKMOBI" {
            return None;
        }
        let n = usize::from(u16::from_be_bytes([head[76], head[77]]));
        let mut table = vec![0u8; n * 8];
        r.read_exact(&mut table).ok()?;
        let offsets = table
            .as_chunks::<8>()
            .0
            .iter()
            .map(|e| u64::from(u32::from_be_bytes([e[0], e[1], e[2], e[3]])))
            .collect();
        Some(PalmDb { r, offsets, len })
    }

    /// Record `i`: from its offset to the next one's (or the end).
    fn record(&mut self, i: usize) -> Option<Vec<u8>> {
        let start = *self.offsets.get(i)?;
        let end = self.offsets.get(i + 1).copied().unwrap_or(self.len);
        let end = end.min(self.len);
        if end < start || end - start > MAX_RECORD {
            return None;
        }
        self.r.seek(SeekFrom::Start(start)).ok()?;
        let mut buf = vec![0u8; (end - start) as usize];
        self.r.read_exact(&mut buf).ok()?;
        Some(buf)
    }
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        b.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        b.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// What a record 0 (of a MOBI 7 or a KF8 book) says.
struct Header {
    compression: u16,
    text_records: u16,
    encrypted: bool,
    encoding: &'static Encoding,
    version: u32,
    /// Which trailing entries text records carry.
    extra_flags: u16,
    /// HUFF record and number of HUFF + CDIC records.
    huff: (u32, u32),
    /// The FDST record (KF8): where the text flow ends and styles begin.
    fdst: Option<u32>,
    full_name: Option<(usize, usize)>,
    locale: u32,
    exth: Vec<(u32, (usize, usize))>,
}

impl Header {
    fn parse(rec: &[u8]) -> Option<Header> {
        if rec.get(16..20)? != b"MOBI" {
            return None;
        }
        let mobi_len = be32(rec, 20)? as usize;
        let mobi_end = mobi_len.saturating_add(16);
        // A field of the MOBI header, if the header is long enough for it.
        let field = |at: usize| be32(rec, at).filter(|_| at + 4 <= mobi_end);
        let version = field(36).unwrap_or(0);
        let encoding = match field(28) {
            Some(65001) => encoding_rs::UTF_8,
            _ => encoding_rs::WINDOWS_1252,
        };
        let full_name = match (field(84), field(88)) {
            (Some(off), Some(len)) if len > 0 => {
                let (off, len) = (off as usize, len as usize);
                off.checked_add(len)
                    .is_some_and(|end| end <= rec.len())
                    .then_some((off, len))
            }
            _ => None,
        };
        let extra_flags = match be16(rec, 0xF2) {
            Some(f) if mobi_len >= 0xE4 && version >= 5 => f,
            _ => 0,
        };
        let fdst = field(0xC0).filter(|&f| version >= 8 && f != u32::MAX && f != 0);
        let exth = match field(128) {
            Some(flags) if flags & 0x40 != 0 => exth(rec, mobi_end),
            _ => Vec::new(),
        };
        Some(Header {
            compression: be16(rec, 0)?,
            text_records: be16(rec, 8)?,
            encrypted: be16(rec, 12)? != 0,
            encoding,
            version,
            extra_flags,
            huff: (field(112).unwrap_or(0), field(116).unwrap_or(0)),
            fdst,
            full_name,
            locale: field(92).unwrap_or(0),
            exth,
        })
    }

    /// The EXTH records of type `t`, as ranges of record 0.
    fn exth_all(&self, t: u32) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.exth
            .iter()
            .filter(move |(ty, _)| *ty == t)
            .map(|(_, r)| *r)
    }
}

/// The EXTH records at `at` in record 0: (type, (start, end)) of their data.
fn exth(rec: &[u8], at: usize) -> Vec<(u32, (usize, usize))> {
    let mut out = Vec::new();
    if at.checked_add(4).and_then(|end| rec.get(at..end)) != Some(b"EXTH") {
        return out;
    }
    let Some(count) = be32(rec, at + 8) else {
        return out;
    };
    // EXTH, its length and the count are in `rec`: this does not overflow.
    let mut p = at + 12;
    for _ in 0..count {
        let (Some(ty), Some(len)) = (be32(rec, p), be32(rec, p.saturating_add(4))) else {
            break;
        };
        let len = len as usize;
        let end = p.saturating_add(len);
        if len < 8 || end > rec.len() {
            break;
        }
        out.push((ty, (p + 8, end)));
        p = end;
    }
    out
}

fn metadata(rec: &[u8], h: &Header) -> DocMeta {
    // Some writers end a string with NULs (counted in its length).
    let text = |(start, end): (usize, usize)| {
        let b = &rec[start..end];
        let b = &b[..b.len() - b.iter().rev().take_while(|&&c| c == 0).count()];
        h.encoding.decode_without_bom_handling(b).0
    };
    let first = |t: u32| h.exth_all(t).find_map(|r| books::field(&text(r)));
    let mut m = DocMeta {
        // The updated title (503) supersedes the header's full name, which
        // may be older, cut short, or made from a file name.
        title: first(503).or_else(|| {
            h.full_name
                .and_then(|(off, len)| books::field(&text((off, off + len))))
        }),
        language: first(524).or_else(|| locale(h.locale).map(str::to_string)),
        publisher: first(101),
        published: h.exth_all(106).find_map(|r| books::published(&text(r))),
        isbn: h.exth_all(104).find_map(|r| books::isbn(&text(r))),
        // The ASIN (113, or 504 in some), Amazon's identifier.
        identifier: first(113).or_else(|| first(504)),
        description: h.exth_all(103).find_map(|r| books::description(&text(r))),
        ..DocMeta::default()
    };
    for r in h.exth_all(100) {
        books::push_unique(&mut m.authors, books::field(&text(r)));
    }
    for r in h.exth_all(105) {
        books::push_unique(&mut m.subjects, books::field(&text(r)));
    }
    m
}

/// The language of a MOBI header's locale (a Windows language ID: the
/// primary language in its low byte), for books without an EXTH language.
fn locale(id: u32) -> Option<&'static str> {
    Some(match id & 0xff {
        0x01 => "ar",
        0x02 => "bg",
        0x03 => "ca",
        0x04 => "zh",
        0x05 => "cs",
        0x06 => "da",
        0x07 => "de",
        0x08 => "el",
        0x09 => "en",
        0x0a => "es",
        0x0b => "fi",
        0x0c => "fr",
        0x0d => "he",
        0x0e => "hu",
        0x0f => "is",
        0x10 => "it",
        0x11 => "ja",
        0x12 => "ko",
        0x13 => "nl",
        0x14 => "no",
        0x15 => "pl",
        0x16 => "pt",
        0x18 => "ro",
        0x19 => "ru",
        0x1a => "hr",
        0x1b => "sk",
        0x1d => "sv",
        0x1e => "th",
        0x1f => "tr",
        0x22 => "uk",
        0x24 => "sl",
        0x25 => "et",
        0x26 => "lv",
        0x27 => "lt",
        _ => return None,
    })
}

/// The book's text: the KF8 section's if there is one and it can be read,
/// else the MOBI 7 text. None if either part is encrypted, or the text is
/// compressed in a way not known, or says nothing.
fn text<R: Read + Seek>(
    db: &mut PalmDb<R>,
    rec0: &[u8],
    h: &Header,
    max_text: usize,
) -> Option<String> {
    let kf8 = kf8(db, rec0, h);
    if h.encrypted || kf8.as_ref().is_some_and(|(_, k)| k.encrypted) {
        return None;
    }
    if let Some((base, k)) = &kf8
        && let Some(text) = part_text(db, *base, k, max_text)
    {
        return Some(text);
    }
    part_text(db, 0, h, max_text)
}

/// The text of the part (MOBI 7 or KF8) whose record 0 is `base`.
fn part_text<R: Read + Seek>(
    db: &mut PalmDb<R>,
    base: usize,
    h: &Header,
    max_text: usize,
) -> Option<String> {
    let mut raw = raw_text(db, base, h)?;
    if let Some(fdst) = h.fdst
        && let Some(end) = base
            .checked_add(fdst as usize)
            .and_then(|i| db.record(i))
            .and_then(|r| text_flow_end(&r))
    {
        raw.truncate(end);
    }
    let html = h.encoding.decode_without_bom_handling(&raw).0;
    let mut buf = TextBuf::new(max_text);
    xml::html_text(&html, &mut buf);
    let text = buf.into_string();
    (!text.trim().is_empty()).then_some(text)
}

/// The KF8 record 0 and its index: record 0 itself in a KF8-only book,
/// else the one the EXTH boundary (121) names.
fn kf8<R: Read + Seek>(db: &mut PalmDb<R>, rec0: &[u8], h: &Header) -> Option<(usize, Header)> {
    if h.version >= 8 {
        return None;
    }
    let (start, end) = h.exth_all(121).next()?;
    // `u32::MAX`: no KF8 part.
    let at = be32(&rec0[start..end], 0).filter(|&at| at != u32::MAX)? as usize;
    // The boundary names KF8's record 0; some writers name the BOUNDARY
    // record before it.
    for i in [Some(at), at.checked_add(1)].into_iter().flatten() {
        if let Some(h) = db.record(i).and_then(|r| Header::parse(&r))
            && h.version >= 8
        {
            return Some((i, h));
        }
    }
    None
}

/// Where the first flow (the HTML) of a KF8 book's text ends, from its
/// FDST record; styles and images' SVG follow it.
fn text_flow_end(fdst: &[u8]) -> Option<usize> {
    if fdst.get(..4)? != b"FDST" {
        return None;
    }
    let table = be32(fdst, 4)? as usize;
    if be32(fdst, 8)? == 0 {
        return None;
    }
    Some(be32(fdst, table.checked_add(4)?)? as usize)
}

/// The decompressed text records of the book whose record 0 is `base`.
fn raw_text<R: Read + Seek>(db: &mut PalmDb<R>, base: usize, h: &Header) -> Option<Vec<u8>> {
    let mut huff = match h.compression {
        NO_COMPRESSION | PALMDOC => None,
        HUFF_CDIC => Some(Huff::load(db, base, h.huff)?),
        _ => return None,
    };
    let mut out = Vec::new();
    for i in 1..=usize::from(h.text_records) {
        let Some(rec) = db.record(base + i) else {
            break;
        };
        let rec = &rec[..rec.len() - trailing_len(&rec, h.extra_flags)];
        let ok = match &mut huff {
            Some(huff) => {
                let mut o = Vec::new();
                let ok = huff.unpack(rec, &mut o, 0).is_some();
                out.extend(o);
                ok
            }
            None if h.compression == PALMDOC => palmdoc(rec, &mut out).is_some(),
            None => {
                out.extend_from_slice(rec);
                true
            }
        };
        if !ok || out.len() >= MAX_RAW {
            break;
        }
    }
    out.truncate(MAX_RAW);
    Some(out)
}

/// Bytes at the end of a text record that are not text: the entries
/// `flags` says it carries (each bit above the lowest: an entry whose size
/// is a backwards varint at its end), then the bytes of a multibyte
/// character repeated from the next record (the lowest bit).
fn trailing_len(rec: &[u8], flags: u16) -> usize {
    let mut num = 0usize;
    let mut f = flags >> 1;
    while f != 0 {
        if f & 1 != 0 {
            num = num.saturating_add(entry_size(&rec[..rec.len().saturating_sub(num)]));
        }
        f >>= 1;
    }
    if flags & 1 != 0
        && let Some(&b) = rec.len().checked_sub(num + 1).and_then(|i| rec.get(i))
    {
        num += usize::from(b & 3) + 1;
    }
    num.min(rec.len())
}

/// The size of the trailing entry ending `rec`, read backwards: 7 bits a
/// byte, the first byte (with the high bit) last.
fn entry_size(rec: &[u8]) -> usize {
    let mut result = 0usize;
    let mut bits = 0;
    for &v in rec.iter().rev() {
        result |= usize::from(v & 0x7f) << bits;
        bits += 7;
        if v & 0x80 != 0 || bits >= 28 {
            break;
        }
    }
    result
}

/// PalmDOC (LZ77) decompression of one record, appended to `out`.
fn palmdoc(src: &[u8], out: &mut Vec<u8>) -> Option<()> {
    let mut o: Vec<u8> = Vec::with_capacity(4096);
    let mut i = 0;
    while i < src.len() {
        if o.len() > MAX_RECORD_OUT {
            return None;
        }
        let c = src[i];
        i += 1;
        match c {
            1..=8 => {
                let end = (i + usize::from(c)).min(src.len());
                o.extend_from_slice(&src[i..end]);
                i = end;
            }
            0 | 9..=0x7f => o.push(c),
            0xc0..=0xff => o.extend_from_slice(&[b' ', c ^ 0x80]),
            0x80..=0xbf => {
                let m = u16::from_be_bytes([c, *src.get(i)?]);
                i += 1;
                let dist = usize::from((m >> 3) & 0x7ff);
                let len = usize::from(m & 7) + 3;
                if dist == 0 || dist > o.len() {
                    return None;
                }
                for _ in 0..len {
                    o.push(o[o.len() - dist]);
                }
            }
        }
    }
    out.extend(o);
    Some(())
}

/// A phrase of a CDIC dictionary.
enum Phrase {
    /// Still compressed.
    Packed(Vec<u8>),
    /// Being expanded (a phrase that contains itself is malformed).
    Busy,
    Plain(Vec<u8>),
}

/// HUFF/CDIC decompression: a Huffman code over a dictionary of phrases,
/// which may themselves be compressed.
struct Huff {
    /// By a code's first byte: its length, whether that is all of it, and
    /// the largest code of that length.
    dict1: Vec<(u32, bool, u64)>,
    mincode: [u64; 33],
    maxcode: [u64; 33],
    phrases: Vec<Phrase>,
    expanded: usize,
}

impl Huff {
    fn load<R: Read + Seek>(db: &mut PalmDb<R>, base: usize, (at, n): (u32, u32)) -> Option<Huff> {
        let at = base.checked_add(at as usize)?;
        let huff = db.record(at)?;
        if huff.get(..8)? != b"HUFF\0\0\0\x18" {
            return None;
        }
        let (off1, off2) = (be32(&huff, 8)? as usize, be32(&huff, 12)? as usize);
        let mut dict1 = Vec::with_capacity(256);
        for i in 0..256 {
            let v = be32(&huff, off1.checked_add(4 * i)?)?;
            let (len, term, max) = (v & 0x1f, v & 0x80 != 0, u64::from(v >> 8));
            if len == 0 || (len <= 8 && !term) {
                return None;
            }
            dict1.push((len, term, ((max + 1) << (32 - len)) - 1));
        }
        let mut mincode = [0u64; 33];
        let mut maxcode = [u32::MAX as u64; 33];
        for len in 1..33 {
            let at = off2.checked_add(8 * (len - 1))?;
            let min = u64::from(be32(&huff, at)?);
            let max = u64::from(be32(&huff, at.checked_add(4)?)?);
            mincode[len] = min << (32 - len);
            maxcode[len] = ((max + 1) << (32 - len)) - 1;
        }
        let mut phrases = Vec::new();
        let mut loaded = 0usize;
        for i in 1..n.min(MAX_CDICS + 1) {
            let cdic = db.record(at.checked_add(i as usize)?)?;
            if cdic.get(..8)? != b"CDIC\0\0\0\x10" {
                return None;
            }
            let (total, bits) = (be32(&cdic, 8)? as usize, be32(&cdic, 12)?);
            let n = (1usize << bits.min(16)).min(total.saturating_sub(phrases.len()));
            for j in 0..n {
                let off = 16 + usize::from(be16(&cdic, 16 + 2 * j)?);
                let len = be16(&cdic, off)?;
                let data = cdic
                    .get(off + 2..off + 2 + usize::from(len & 0x7fff))?
                    .to_vec();
                loaded += data.len() + size_of::<Phrase>();
                if loaded > MAX_DICT {
                    return None;
                }
                phrases.push(if len & 0x8000 != 0 {
                    Phrase::Plain(data)
                } else {
                    Phrase::Packed(data)
                });
            }
        }
        Some(Huff {
            dict1,
            mincode,
            maxcode,
            phrases,
            expanded: 0,
        })
    }

    fn unpack(&mut self, data: &[u8], out: &mut Vec<u8>, depth: u32) -> Option<()> {
        if depth > MAX_DEPTH {
            return None;
        }
        let mut bits_left = data.len() as i64 * 8;
        let word = |pos: usize| -> u64 {
            let mut b = [0u8; 8];
            for (k, v) in b.iter_mut().enumerate() {
                *v = data.get(pos + k).copied().unwrap_or(0);
            }
            u64::from_be_bytes(b)
        };
        let mut pos = 0;
        let mut x = word(pos);
        let mut n: i32 = 32;
        loop {
            if n <= 0 {
                pos += 4;
                x = word(pos);
                n += 32;
            }
            let code = (x >> n) & 0xffff_ffff;
            let (mut len, term, mut max) = self.dict1[(code >> 24) as usize];
            if !term {
                while code < self.mincode[len as usize] {
                    len += 1;
                    if len > 32 {
                        return None;
                    }
                }
                max = self.maxcode[len as usize];
            }
            n -= len as i32;
            bits_left -= i64::from(len);
            if bits_left < 0 {
                return Some(());
            }
            let r = (max.checked_sub(code)? >> (32 - len)) as usize;
            let phrase = std::mem::replace(self.phrases.get_mut(r)?, Phrase::Busy);
            let plain = match phrase {
                Phrase::Plain(p) => p,
                Phrase::Busy => return None,
                Phrase::Packed(p) => {
                    let mut e = Vec::new();
                    self.unpack(&p, &mut e, depth + 1)?;
                    self.expanded += e.len();
                    if self.expanded > MAX_EXPANDED {
                        return None;
                    }
                    e
                }
            };
            out.extend_from_slice(&plain);
            self.phrases[r] = Phrase::Plain(plain);
            if out.len() > MAX_RECORD_OUT {
                return None;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;

    fn put16(b: &mut Vec<u8>, v: u16) {
        b.extend_from_slice(&v.to_be_bytes());
    }

    fn put32(b: &mut Vec<u8>, v: u32) {
        b.extend_from_slice(&v.to_be_bytes());
    }

    /// A Palm database of `records`.
    fn palmdb(records: &[Vec<u8>]) -> Vec<u8> {
        let mut b = b"Made_Up_Book".to_vec();
        b.resize(60, 0);
        b.extend_from_slice(b"BOOKMOBI");
        b.resize(76, 0);
        put16(&mut b, records.len() as u16);
        let mut off = 78 + 8 * records.len() as u32 + 2;
        for (i, r) in records.iter().enumerate() {
            put32(&mut b, off);
            put32(&mut b, i as u32);
            off += r.len() as u32;
        }
        b.extend_from_slice(&[0, 0]);
        for r in records {
            b.extend_from_slice(r);
        }
        b
    }

    /// The settings of a record 0.
    struct Rec0<'a> {
        compression: u16,
        text_len: u32,
        text_records: u16,
        encoding: u32,
        version: u32,
        extra_flags: u16,
        huff: (u32, u32),
        fdst: u32,
        full_name: &'a str,
        locale: u32,
        exth: Vec<(u32, Vec<u8>)>,
    }

    impl Default for Rec0<'_> {
        fn default() -> Self {
            Rec0 {
                compression: PALMDOC,
                text_len: 0,
                text_records: 0,
                encoding: 65001,
                version: 6,
                extra_flags: 0,
                huff: (0, 0),
                fdst: u32::MAX,
                full_name: "",
                locale: 0,
                exth: Vec::new(),
            }
        }
    }

    fn rec0(r: &Rec0) -> Vec<u8> {
        const MOBI_LEN: u32 = 0xE8;
        let mut b = Vec::new();
        put16(&mut b, r.compression);
        put16(&mut b, 0);
        put32(&mut b, r.text_len);
        put16(&mut b, r.text_records);
        put16(&mut b, 4096);
        put16(&mut b, 0); // encryption
        put16(&mut b, 0);
        // MOBI header: 16 .. 16 + MOBI_LEN.
        b.extend_from_slice(b"MOBI");
        put32(&mut b, MOBI_LEN);
        put32(&mut b, 2);
        put32(&mut b, r.encoding);
        b.resize(16 + MOBI_LEN as usize, 0);
        let set =
            |b: &mut Vec<u8>, at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_be_bytes());
        set(&mut b, 36, r.version);
        set(&mut b, 92, r.locale);
        set(&mut b, 112, r.huff.0);
        set(&mut b, 116, r.huff.1);
        set(&mut b, 128, if r.exth.is_empty() { 0 } else { 0x40 });
        set(&mut b, 0xC0, r.fdst);
        b[0xF2..0xF4].copy_from_slice(&r.extra_flags.to_be_bytes());
        if !r.exth.is_empty() {
            let body: usize = r.exth.iter().map(|(_, d)| d.len() + 8).sum();
            b.extend_from_slice(b"EXTH");
            put32(&mut b, 12 + body as u32);
            put32(&mut b, r.exth.len() as u32);
            for (t, d) in &r.exth {
                put32(&mut b, *t);
                put32(&mut b, d.len() as u32 + 8);
                b.extend_from_slice(d);
            }
        }
        let at = b.len();
        set(&mut b, 84, at as u32);
        set(&mut b, 88, r.full_name.len() as u32);
        b.extend_from_slice(r.full_name.as_bytes());
        b.extend_from_slice(&[0, 0]);
        b
    }

    /// PalmDOC compression, simply: back references where they help.
    fn compress(src: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < src.len() {
            let mut best = (0, 0);
            for dist in 1..=i.min(2047) {
                let mut len = 0;
                while len < 10 && i + len < src.len() && src[i + len - dist] == src[i + len] {
                    len += 1;
                }
                if len > best.1 {
                    best = (dist, len);
                }
            }
            if best.1 >= 3 {
                let m = 0x8000 | ((best.0 as u16) << 3) | (best.1 as u16 - 3);
                out.extend_from_slice(&m.to_be_bytes());
                i += best.1;
            } else {
                let c = src[i];
                if (1..=8).contains(&c) || c >= 0x80 {
                    out.push(1);
                }
                out.push(c);
                i += 1;
            }
        }
        out
    }

    /// Text records of `html`, 4 KiB each before compression; with
    /// `trailing`, each ends in a multibyte byte and a TBS entry.
    fn text_records(html: &[u8], trailing: bool) -> Vec<Vec<u8>> {
        html.chunks(4096)
            .map(|c| {
                let mut r = compress(c);
                if trailing {
                    // No multibyte character: its count byte says one byte.
                    r.push(0x00);
                    // A 3-byte TBS entry: its size last, backwards.
                    r.extend_from_slice(&[0x81, 0x05, 0x83]);
                }
                r
            })
            .collect()
    }

    fn exth_str(t: u32, s: &str) -> (u32, Vec<u8>) {
        (t, s.as_bytes().to_vec())
    }

    /// A MOBI 7 book with PalmDOC text, trailing entries and full metadata.
    pub(crate) fn mobi7() -> Vec<u8> {
        // MOBI 7's HTML: not XHTML; long enough for two records.
        let html = format!(
            "<html><head><guide><reference type=\"toc\" filepos=0000123 /></guide></head>\
             <body><h1>Chapter One</h1><p>The lamp was lit at dusk.{}<mbp:pagebreak/>\
             <p>Fog rolled&nbsp;in, and the keeper\u{2019}s log said so.</body></html>",
            "<p>Waves.</p>".repeat(400)
        )
        .into_bytes();
        let records = text_records(&html, true);
        let mut all = vec![rec0(&Rec0 {
            text_len: html.len() as u32,
            text_records: records.len() as u16,
            extra_flags: 0b11,
            // Superseded by the updated title (503).
            full_name: "Lighthouse_Keep",
            locale: 0x09,
            exth: vec![
                exth_str(100, "Ann Quill"),
                exth_str(100, "Bob Writer"),
                exth_str(101, "Harbour Press"),
                exth_str(103, "<p>A <b>quiet</b> story.</p>"),
                // Some writers end strings with NULs.
                exth_str(104, "978-3-16-148410-0\0"),
                exth_str(105, "Fiction"),
                exth_str(105, "Sea"),
                exth_str(106, "2014-03-09T00:00:00+00:00\0"),
                exth_str(113, "B00MADEUP1"),
                exth_str(503, "The Lighthouse Keeper\0\0"),
                exth_str(524, "en-GB"),
            ],
            ..Rec0::default()
        })];
        all.extend(records);
        palmdb(&all)
    }

    fn read_bytes(b: Vec<u8>) -> Option<Book> {
        read_from(Cursor::new(b), 1024 * 1024)
    }

    #[test]
    fn mobi7_text_and_metadata() {
        let book = read_bytes(mobi7()).unwrap();
        assert_eq!(
            book.meta,
            DocMeta {
                title: Some("The Lighthouse Keeper".into()),
                authors: vec!["Ann Quill".into(), "Bob Writer".into()],
                language: Some("en-GB".into()),
                publisher: Some("Harbour Press".into()),
                published: Some("2014-03-09".into()),
                isbn: Some("9783161484100".into()),
                identifier: Some("B00MADEUP1".into()),
                subjects: vec!["Fiction".into(), "Sea".into()],
                description: Some("A quiet story.".into()),
                created: None,
                modified: None,
            }
        );
        let text = book.text.unwrap();
        assert!(
            text.starts_with("Chapter One\n\nThe lamp was lit at dusk.\n\nWaves."),
            "{text:?}"
        );
        assert!(
            text.ends_with("Waves.\n\nFog rolled\u{a0}in, and the keeper\u{2019}s log said so.")
        );
        assert!(!text.contains("Waves.W") && !text.contains('\u{fffd}'));
        assert_eq!(text.matches("Waves.").count(), 400);
    }

    #[test]
    fn cp1252_without_exth_and_uncompressed() {
        let html = b"<p>Gr\xfc\xdfe aus M\xfcnchen</p>".to_vec();
        let b = palmdb(&[
            rec0(&Rec0 {
                compression: NO_COMPRESSION,
                encoding: 1252,
                text_len: html.len() as u32,
                text_records: 1,
                full_name: "Briefe",
                locale: 0x0407,
                ..Rec0::default()
            }),
            html,
        ]);
        let book = read_bytes(b).unwrap();
        assert_eq!(book.text.as_deref(), Some("Grüße aus München"));
        assert_eq!(book.meta.title.as_deref(), Some("Briefe"));
        assert_eq!(book.meta.language.as_deref(), Some("de"));
    }

    #[test]
    fn encrypted_has_metadata_but_no_text() {
        let mut b = mobi7();
        // The PalmDOC header's encryption type, in record 0.
        let r0 = be32(&b, 78).unwrap() as usize;
        b[r0 + 12..r0 + 14].copy_from_slice(&2u16.to_be_bytes());
        let book = read_bytes(b).unwrap();
        assert_eq!(book.meta.title.as_deref(), Some("The Lighthouse Keeper"));
        assert!(book.text.is_none());
    }

    /// A MOBI 7 + KF8 book: different text in each part; KF8's has a style
    /// flow after the HTML.
    pub(crate) fn joint() -> Vec<u8> {
        joint_at(3)
    }

    /// `joint()` with EXTH 121 (the KF8 boundary) set to `boundary`.
    fn joint_at(boundary: u32) -> Vec<u8> {
        let old = b"<p>Old format text.</p>".to_vec();
        let html = b"<?xml version=\"1.0\"?><html><head><title>x</title></head><body aid=\"0\"></body></html>\
            <p aid=\"1\">New format text.</p>";
        let css = b"p { margin: 0 }";
        let mut raw = html.to_vec();
        raw.extend_from_slice(css);
        let mut fdst = b"FDST".to_vec();
        put32(&mut fdst, 12);
        put32(&mut fdst, 2);
        for v in [0, html.len(), html.len(), raw.len()] {
            put32(&mut fdst, v as u32);
        }
        let mut records = vec![
            rec0(&Rec0 {
                text_len: old.len() as u32,
                text_records: 1,
                full_name: "Joint",
                // KF8's record 0 is record 3, after BOUNDARY.
                exth: vec![(121, boundary.to_be_bytes().to_vec())],
                ..Rec0::default()
            }),
            compress(&old),
            b"BOUNDARY".to_vec(),
            rec0(&Rec0 {
                text_len: raw.len() as u32,
                text_records: 1,
                version: 8,
                // Relative to KF8's record 0.
                fdst: 2,
                full_name: "Joint",
                ..Rec0::default()
            }),
        ];
        records.push(compress(&raw));
        records.push(fdst);
        palmdb(&records)
    }

    #[test]
    fn kf8_text_wins_and_stops_at_the_styles() {
        let book = read_bytes(joint()).unwrap();
        assert_eq!(book.text.as_deref(), Some("New format text."));
        // A boundary naming the BOUNDARY record.
        let book = read_bytes(joint_at(2)).unwrap();
        assert_eq!(book.text.as_deref(), Some("New format text."));
        // No KF8 part (`u32::MAX`), or one that is not there: MOBI 7's text.
        for b in [u32::MAX, u32::MAX - 1, 1] {
            let book = read_bytes(joint_at(b)).unwrap();
            assert_eq!(book.text.as_deref(), Some("Old format text."), "{b}");
        }
        // KF8's record 0 (record 3) and its PalmDOC header.
        let kf8_rec0 = |b: &[u8]| be32(b, 78 + 3 * 8).unwrap() as usize;
        // A KF8 part compressed in a way not known: MOBI 7's text.
        let mut b = joint();
        let at = kf8_rec0(&b);
        b[at..at + 2].copy_from_slice(&99u16.to_be_bytes());
        let book = read_bytes(b).unwrap();
        assert_eq!(book.text.as_deref(), Some("Old format text."));
        // Either part encrypted: no text.
        let mut b = joint();
        let at = kf8_rec0(&b);
        b[at + 12..at + 14].copy_from_slice(&2u16.to_be_bytes());
        assert!(read_bytes(b).unwrap().text.is_none());
        let mut b = joint();
        let at = be32(&b, 78).unwrap() as usize;
        b[at + 12..at + 14].copy_from_slice(&2u16.to_be_bytes());
        assert!(read_bytes(b).unwrap().text.is_none());
    }

    #[test]
    fn kf8_only() {
        let html = b"<html><body><p>Only KF8.</p></body></html>";
        let mut raw = html.to_vec();
        raw.extend_from_slice(b"p { margin: 0 }");
        let mut fdst = b"FDST".to_vec();
        put32(&mut fdst, 12);
        put32(&mut fdst, 2);
        for v in [0, html.len(), html.len(), raw.len()] {
            put32(&mut fdst, v as u32);
        }
        let b = palmdb(&[
            rec0(&Rec0 {
                text_len: raw.len() as u32,
                text_records: 1,
                version: 8,
                fdst: 2,
                full_name: "Only",
                ..Rec0::default()
            }),
            compress(&raw),
            fdst,
        ]);
        let book = read_bytes(b).unwrap();
        assert_eq!(book.text.as_deref(), Some("Only KF8."));
        assert_eq!(book.meta.title.as_deref(), Some("Only"));
    }

    /// A HUFF record of `dict1` (256 entries) and `dict2` (min and max code
    /// of each length 1 to 32), and a CDIC record of `phrases` (literal or
    /// themselves compressed) at `offsets` (by default, one each).
    fn huff_cdic_records(
        dict1: &[u32],
        dict2: &[u32],
        phrases: &[(bool, Vec<u8>)],
        bits: u32,
        offsets: Option<Vec<u16>>,
    ) -> (Vec<u8>, Vec<u8>) {
        let mut huff = b"HUFF\0\0\0\x18".to_vec();
        put32(&mut huff, 24);
        put32(&mut huff, 24 + 1024);
        huff.resize(24, 0);
        for v in dict1 {
            put32(&mut huff, *v);
        }
        for v in dict2 {
            put32(&mut huff, *v);
        }
        let n = offsets.as_ref().map_or(phrases.len(), Vec::len);
        let mut cdic = b"CDIC\0\0\0\x10".to_vec();
        put32(&mut cdic, n as u32);
        put32(&mut cdic, bits);
        let mut data = Vec::new();
        let mut at = Vec::new();
        for (literal, body) in phrases {
            at.push((2 * n + data.len()) as u16);
            put16(
                &mut data,
                if *literal { 0x8000 } else { 0 } | body.len() as u16,
            );
            data.extend(body);
        }
        for off in offsets.unwrap_or(at) {
            put16(&mut cdic, off);
        }
        cdic.extend(data);
        (huff, cdic)
    }

    fn huff_book(text: Vec<u8>, (huff, cdic): (Vec<u8>, Vec<u8>)) -> Vec<u8> {
        palmdb(&[
            rec0(&Rec0 {
                compression: HUFF_CDIC,
                text_len: 12,
                text_records: 1,
                huff: (2, 2),
                ..Rec0::default()
            }),
            text,
            huff,
            cdic,
        ])
    }

    /// A HUFF/CDIC book: every byte is an 8-bit code (terminal: its first
    /// byte says it all) for phrase 255 - byte; phrases are literal bytes,
    /// but phrase 254 (code 0x01) is itself compressed: "ab".
    fn huff_example() -> Vec<u8> {
        let dict1 = [(255 << 8) | 0x80 | 8; 256];
        let phrases: Vec<(bool, Vec<u8>)> = (0..256usize)
            .map(|r| match r {
                254 => (false, b"ab".to_vec()),
                _ => (true, vec![255 - r as u8]),
            })
            .collect();
        let records = huff_cdic_records(&dict1, &[0; 64], &phrases, 8, None);
        huff_book(b"<p>xx\x01yy</p>".to_vec(), records)
    }

    #[test]
    fn huff_cdic() {
        let book = read_bytes(huff_example()).unwrap();
        assert_eq!(book.text.as_deref(), Some("xxabyy"));
    }

    #[test]
    fn huff_cdic_longer_codes() {
        // Codes whose first byte is 1 to 255 are 8 bits, for phrases 2 to
        // 256 (byte 257 - phrase); those starting with byte 0 are not
        // terminal: 9 bits, `000000000` for phrase 1, `000000001` for 0.
        let mut dict1 = [(257 << 8) | 0x80 | 8; 256];
        dict1[0] = 9;
        let mut dict2 = [0u32; 64];
        // Length 9: min code 0, max code 1.
        dict2[2 * 8 + 1] = 1;
        let mut phrases = vec![(true, b"Z".to_vec()), (true, b"Y".to_vec())];
        phrases.extend((2..257usize).map(|r| (true, vec![(257 - r) as u8])));
        let records = huff_cdic_records(&dict1, &dict2, &phrases, 9, None);
        // `<p>`, Y, Z, `</p>`, as bits.
        let mut bits = String::new();
        for c in b"<p>" {
            bits += &format!("{c:08b}");
        }
        bits += "000000000000000001";
        for c in b"</p>" {
            bits += &format!("{c:08b}");
        }
        while !bits.len().is_multiple_of(8) {
            bits.push('0');
        }
        let text: Vec<u8> = (0..bits.len() / 8)
            .map(|i| u8::from_str_radix(&bits[8 * i..8 * i + 8], 2).unwrap())
            .collect();
        let book = read_bytes(huff_book(text, records)).unwrap();
        assert_eq!(book.text.as_deref(), Some("YZ"));
    }

    #[test]
    fn huff_cdic_phrases_sharing_bytes_are_capped() {
        // Every one of 65536 offsets is 0xffff, which points into the
        // offset table, at bytes `ff ff`: a literal phrase of 32 KiB. 2 GiB
        // if each were loaded. The book keeps its metadata, without text.
        let dict1 = [(255 << 8) | 0x80 | 8; 256];
        let offsets = Some(vec![0xffff; 65536]);
        let records = huff_cdic_records(&dict1, &[0; 64], &[], 16, offsets);
        let book = read_bytes(huff_book(b"xx".to_vec(), records)).unwrap();
        assert!(book.text.is_none());
    }

    #[test]
    fn palmdoc_codes() {
        let mut out = Vec::new();
        // A literal, a space + letter, a run of literals, a back reference.
        palmdoc(b"a\xe2\x02\x80\x81\x80\x18", &mut out).unwrap();
        assert_eq!(out, b"a b\x80\x81b\x80\x81");
        // A back reference before the start is malformed.
        assert!(palmdoc(b"\x80\x18", &mut Vec::new()).is_none());
    }

    #[test]
    fn trailing_entries() {
        // 2 multibyte bytes (flag 0b1), then two entries (0b110): the
        // last for the lowest flag; their sizes are backwards varints.
        let rec = [b'x', b'y', 0xaa, 0x01, 0x00, 0x82, 0x81];
        assert_eq!(trailing_len(&rec, 0b111), 5);
        let long = [&[b'z'; 130][..], &[0x81, 0x02]].concat();
        assert_eq!(entry_size(&long), 130);
        assert_eq!(trailing_len(&rec, 0), 0);
        // Never more than the record.
        assert_eq!(trailing_len(&[0x00, 0xff], 0b11), 2);
    }

    #[test]
    fn malformed_books_never_panic() {
        assert!(read_bytes(b"not a book".to_vec()).is_none());
        for book in [mobi7(), joint(), huff_example()] {
            for cut in (0..book.len()).step_by(7) {
                let _ = read_bytes(book[..cut].to_vec());
            }
            let mut b = book.clone();
            for i in (78..b.len()).step_by(13) {
                b[i] ^= 0x5a;
                let _ = read_bytes(b.clone());
            }
        }
    }
}
