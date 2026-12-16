//! Bound tag work before lofty inserts frames (quadratic for many
//! distinct frames) or expands NUL-separated text into individual items.

use std::io::{self, Read, Seek, SeekFrom};

use lofty::file::FileType;
use lofty::id3::v2::util::synchsafe::{SynchsafeInteger, UnsynchronizedStream};

pub const MAX_TAG: usize = 32 * 1024 * 1024;
pub const MAX_TEXT: usize = 256 * 1024;
pub const MAX_FRAMES: usize = 2048;

#[derive(Default)]
struct Budget {
    frames: usize,
    bytes: usize,
    total: usize,
}

fn bytes<const N: usize>(reader: &mut impl Read) -> io::Result<[u8; N]> {
    let mut b = [0; N];
    reader.read_exact(&mut b)?;
    Ok(b)
}

/// Some containers buffer header packets even with read_tags(false).
/// Lofty also processes APE footers in this mode and can subtract the
/// tag length twice when computing duration.
pub fn can_parse(reader: &mut (impl Read + Seek), ty: FileType) -> io::Result<bool> {
    match ty {
        FileType::Mpeg | FileType::Ape | FileType::WavPack | FileType::Mpc => {
            ape_footer(reader, ty)
        }
        FileType::Opus => ogg_headers(reader, 2, 8),
        FileType::Vorbis => ogg_headers(reader, 3, 7),
        FileType::Speex => ogg_headers(reader, 2, 0),
        _ => Ok(true),
    }
}

pub fn read_tags(reader: &mut (impl Read + Seek), ty: FileType) -> io::Result<bool> {
    reader.rewind()?;
    let mut budget = Budget::default();
    match ty {
        FileType::Wav | FileType::Aiff => {
            // RIFF and AIFF chunks have opposite byte orders. Seek past
            // sample data, and count all ID3 chunks against one budget.
            let end = reader.seek(SeekFrom::End(0))?;
            let mut pos = 12;
            while pos + 8 <= end {
                reader.seek(SeekFrom::Start(pos))?;
                let id = bytes::<4>(reader)?;
                let size = if ty == FileType::Wav {
                    u32::from_le_bytes(bytes(reader)?)
                } else {
                    u32::from_be_bytes(bytes(reader)?)
                };
                pos += 8 + u64::from(size);
                if matches!(&id, b"id3 " | b"ID3 ")
                    && (size as usize > MAX_TAG || !budget.tag(reader, size as usize)?)
                {
                    return Ok(false);
                }
                if size % 2 == 1 && pos < end {
                    reader.seek(SeekFrom::Start(pos))?;
                    // Ambiguous chunk alignment. Don't risk checking a
                    // different set of chunks than lofty will read.
                    if bytes::<1>(reader)? != [0] {
                        return Ok(false);
                    }
                    pos += 1;
                }
            }
            Ok(true)
        }
        FileType::Dsf => {
            reader.seek(SeekFrom::Start(20))?;
            let offset = u64::from_le_bytes(bytes(reader)?);
            if offset == 0 {
                return Ok(true);
            }
            reader.seek(SeekFrom::Start(offset))?;
            budget.tag(reader, MAX_TAG)
        }
        FileType::Mpeg | FileType::Aac | FileType::Flac | FileType::Ape | FileType::Mpc => {
            let mut start = 0;
            // MPEG and AAC readers skip leading zero padding.
            if matches!(ty, FileType::Mpeg | FileType::Aac) {
                while bytes::<1>(reader)? == [0] {
                    start += 1;
                }
            }
            reader.seek(SeekFrom::Start(start))?;
            let id = bytes::<4>(reader)?;
            if &id == b"fLaC" {
                return flac_comments(reader);
            }
            if &id[..3] != b"ID3" {
                // A leading APE tag could hide another ID3 header.
                return Ok(&id != b"APET");
            }
            reader.seek(SeekFrom::Start(start))?;
            if ty == FileType::Flac {
                // Lofty's FLAC reader consumes extended ID3 headers
                // separately, so the next block boundary is ambiguous.
                let header = bytes::<6>(reader)?;
                if header[5] & 0x40 != 0 {
                    return Ok(false);
                }
                reader.rewind()?;
            }
            if !budget.tag(reader, MAX_TAG)? {
                return Ok(false);
            }
            // Lofty merges consecutive tags. Only allow the one we checked.
            reader.seek(SeekFrom::Start(start + budget.total as u64))?;
            let next = bytes::<4>(reader)?;
            if ty == FileType::Flac {
                return Ok(&next == b"fLaC" && flac_comments(reader)?);
            }
            Ok(&next[..3] != b"ID3" && &next != b"APET")
        }
        FileType::Dff => Ok(false),
        _ => Ok(true),
    }
}

impl Budget {
    fn tag(&mut self, reader: &mut impl Read, available: usize) -> io::Result<bool> {
        let h = bytes::<10>(reader)?;
        let version = h[3];
        let flags = h[5];
        let size = u32::from_be_bytes(h[6..].try_into().unwrap()).unsynch() as usize;
        // Lofty 0.26 consumes the v2.3 extended size word separately
        // from the declared body. Its unsynchronized extended header can
        // buffer ahead by an unknown amount, so don't guess the boundary.
        let ext3 = version == 3 && flags & 0x40 != 0;
        if ext3 && flags & 0x80 != 0 {
            return Ok(false);
        }
        let body_size = size + if ext3 { 4 } else { 0 };
        let footer = version >= 3 && flags & 0x10 != 0;
        let total = body_size + 10 + if footer { 10 } else { 0 };
        self.total += total;
        if &h[..3] != b"ID3"
            || !(2..=4).contains(&version)
            || total > available
            || self.total > MAX_TAG
        {
            return Ok(false);
        }
        let mut body = reader.take(body_size as u64);
        if version < 4 && flags & 0x80 != 0 {
            // Older versions escape the entire body, including frame headers.
            self.frames(&mut UnsynchronizedStream::new(body), version, flags, false)
        } else {
            self.frames(&mut body, version, flags, false)
        }
    }

    fn frames(
        &mut self,
        mut reader: &mut dyn Read,
        version: u8,
        flags: u8,
        nested: bool,
    ) -> io::Result<bool> {
        if flags & 0x40 != 0 {
            let len = u32::from_be_bytes(bytes(&mut reader)?);
            let extra = match version {
                3 if matches!(len, 6 | 10) => len,
                4 if (6..=15).contains(&len.unsynch()) => len.unsynch() - 4,
                _ => return Ok(false),
            };
            io::copy(&mut reader.take(u64::from(extra)), &mut io::sink())?;
        }
        let mut h = [0; 10];
        let header = if version == 2 { 6 } else { 10 };
        while reader.read_exact(&mut h[..header]).is_ok() && h[0] != 0 {
            let (picture, size) = if version == 2 {
                (&h[..3] == b"PIC", u32::from_be_bytes([0, h[3], h[4], h[5]]))
            } else {
                let n = u32::from_be_bytes(h[4..8].try_into().unwrap());
                (
                    &h[..4] == b"APIC",
                    if version == 4 { n.unsynch() } else { n },
                )
            };
            self.frames += 1;
            if !picture && !nested {
                self.bytes += size as usize;
            }
            if self.frames > MAX_FRAMES || self.bytes > MAX_TEXT {
                return Ok(false);
            }
            let mut payload = reader.take(u64::from(size));
            if version >= 3 && matches!(&h[..4], b"CHAP" | b"CTOC") {
                // Chapter payloads can themselves contain frames. Count
                // these too, allowing one level with plain frame headers.
                if nested || h[9] != 0 || (version == 4 && flags & 0x80 != 0) {
                    return Ok(false);
                }
                skip_id(&mut payload)?;
                if &h[..4] == b"CHAP" {
                    bytes::<16>(&mut payload)?; // start/end times and offsets
                } else {
                    let [_, entries] = bytes(&mut payload)?;
                    for _ in 0..entries {
                        skip_id(&mut payload)?;
                    }
                }
                if !self.frames(&mut payload, version, 0, true)? {
                    return Ok(false);
                }
            }
            io::copy(&mut payload, &mut io::sink())?;
        }
        Ok(true)
    }
}

fn skip_id(reader: &mut impl Read) -> io::Result<()> {
    while bytes::<1>(reader)? != [0] {}
    Ok(())
}

/// APEv2 can follow MPEG frames as well as Monkey's Audio. Like ID3,
/// each NUL-separated text value becomes a separate allocation in lofty.
fn ape_footer(reader: &mut (impl Read + Seek), ty: FileType) -> io::Result<bool> {
    let mut end = reader.seek(SeekFrom::End(0))?;
    // The footer precedes ID3v1. "APETAGEX" itself also contains "TAG".
    if end >= 131 {
        reader.seek(SeekFrom::End(-131))?;
        let marker = bytes::<8>(reader)?;
        if &marker != b"APETAGEX" && &marker[3..6] == b"TAG" {
            end -= 128;
        }
    }
    if end < 32 {
        return Ok(true);
    }
    reader.seek(SeekFrom::Start(end - 32))?;
    let mut footer = bytes::<32>(reader)?;
    // MPEG may also have Lyrics3 between APE and ID3v1.
    if ty == FileType::Mpeg && matches!(&footer[23..], b"LYRICSEND" | b"LYRICS200") {
        let start = end.saturating_sub(1_000_014);
        reader.seek(SeekFrom::Start(start))?;
        let mut tail = vec![0; (end - start) as usize];
        reader.read_exact(&mut tail)?;
        let Some(pos) = memchr::memmem::rfind(&tail, b"LYRICSBEGIN") else {
            return Ok(false);
        };
        end = start + pos as u64;
        if end < 32 {
            return Ok(true);
        }
        reader.seek(SeekFrom::Start(end - 32))?;
        footer = bytes(reader)?;
    }
    if &footer[..8] != b"APETAGEX" {
        return Ok(true);
    }
    let size = u32::from_le_bytes(footer[12..16].try_into().unwrap()) as usize;
    let count = u32::from_le_bytes(footer[16..20].try_into().unwrap()) as usize;
    if !(32..=MAX_TAG).contains(&size) || size as u64 > end || count > MAX_FRAMES {
        return Ok(false);
    }
    reader.seek(SeekFrom::Start(end - size as u64))?;
    let mut items = reader.take((size - 32) as u64);
    let mut text = 0;
    for _ in 0..count {
        let len = u32::from_le_bytes(bytes(&mut items)?);
        let flags = u32::from_le_bytes(bytes(&mut items)?);
        // The key is NUL terminated and at most 255 bytes.
        let mut key = (&mut items).take(256);
        skip_id(&mut key)?;
        if (flags >> 1) & 3 == 0 {
            text += u64::from(len);
        }
        if text > MAX_TEXT as u64 || u64::from(len) > items.limit() {
            return Ok(false);
        }
        io::copy(&mut (&mut items).take(u64::from(len)), &mut io::sink())?;
    }
    Ok(true)
}

// Lofty reserves space for all declared comments before reading them.
// The count follows a length-prefixed vendor name. Only keep a bounded
// prefix, even if a comment contains a large base64-encoded picture.
const COMMENT_PREFIX: usize = 64 * 1024;

fn comments_fit(prefix: &[u8]) -> bool {
    let mut r = prefix;
    let Ok(len) = bytes(&mut r) else { return false };
    let vendor = u32::from_le_bytes(len) as usize;
    r.get(vendor..)
        .and_then(|mut tail| bytes(&mut tail).ok())
        .is_some_and(|n| u32::from_le_bytes(n) as usize <= MAX_FRAMES)
}

fn flac_comments(reader: &mut (impl Read + Seek)) -> io::Result<bool> {
    loop {
        let [kind, a, b, c] = bytes(reader)?;
        let len = u32::from_be_bytes([0, a, b, c]) as usize;
        if kind & 0x7f == 4 {
            let mut prefix = vec![0; len.min(COMMENT_PREFIX)];
            reader.read_exact(&mut prefix)?;
            if !comments_fit(&prefix) {
                return Ok(false);
            }
            reader.seek_relative((len - prefix.len()) as i64)?;
        } else {
            reader.seek_relative(len as i64)?;
        }
        if kind & 0x80 != 0 {
            return Ok(true);
        }
    }
}

/// Bound the packets ogg_pager buffers, including packets spanning pages.
/// The second packet contains Vorbis comments after a codec signature.
fn ogg_headers(
    reader: &mut (impl Read + Seek),
    packets: usize,
    signature: usize,
) -> io::Result<bool> {
    let mut packet = 0;
    let mut total = 0;
    let mut prefix = Vec::new();
    let mut segments = [0; 255];
    loop {
        let page = bytes::<27>(reader)?;
        let count = page[26] as usize;
        if &page[..4] != b"OggS" || count == 0 {
            return Ok(false);
        }
        reader.read_exact(&mut segments[..count])?;
        total += 27 + count;
        let mut skip = 0;
        for &len in &segments[..count] {
            total += len as usize;
            if total > MAX_TAG {
                return Ok(false);
            }
            let take = if packet == 1 {
                (COMMENT_PREFIX + signature - prefix.len()).min(len as usize)
            } else {
                0
            };
            if take > 0 {
                if skip > 0 {
                    reader.seek_relative(skip)?;
                    skip = 0;
                }
                let start = prefix.len();
                prefix.resize(start + take, 0);
                reader.read_exact(&mut prefix[start..])?;
            }
            skip += len as i64 - take as i64;
            if len != 255 {
                packet += 1;
                if packet == packets {
                    return Ok(prefix.get(signature..).is_some_and(comments_fit));
                }
            }
        }
        reader.seek_relative(skip)?;
    }
}
