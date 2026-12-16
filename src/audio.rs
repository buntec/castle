//! Audio tags and duration, from the bytes alone.

mod limits;

use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

use lofty::config::{GlobalOptions, ParseOptions, ParsingMode, apply_global_options};
use lofty::file::FileType;
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::Tag;
use serde::Serialize;

use crate::books::{field, published, push_unique};

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct AudioMeta {
    pub title: Option<String>,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track: Option<u32>,
    pub track_total: Option<u32>,
    pub disc: Option<u32>,
    pub disc_total: Option<u32>,
    pub released: Option<String>,
    pub genres: Vec<String>,
    pub composers: Vec<String>,
    pub comment: Option<String>,
    pub duration_ms: Option<i64>,
}

pub fn read(path: &Path) -> Option<AudioMeta> {
    read_from(BufReader::new(File::open(path).ok()?))
}

fn read_from(mut reader: impl Read + Seek + std::panic::UnwindSafe) -> Option<AudioMeta> {
    std::panic::catch_unwind(move || {
        // Lofty's settings are thread-local. Bound individual tag allocations
        // on each ingest/reindex worker and discard unmapped items.
        apply_global_options(
            GlobalOptions::new()
                .allocation_limit(limits::MAX_TAG)
                .preserve_format_specific_items(false),
        );
        let ty = Probe::new(&mut reader)
            .guess_file_type()
            .ok()?
            .file_type()?;
        // Keep Vorbis number pairs intact until both sides are trimmed.
        // FLAC can also start with ID3v2.3, which needs date conversion.
        let conversions = match ty {
            FileType::Flac => {
                let mut marker = [0; 3];
                reader.read_exact(&mut marker).ok()?;
                reader.rewind().ok()?;
                &marker == b"ID3"
            }
            FileType::Opus | FileType::Vorbis | FileType::Speex => false,
            _ => true,
        };
        if !limits::can_parse(&mut reader, ty).ok()? {
            return None;
        }
        let tags = limits::read_tags(&mut reader, ty).unwrap_or(false);
        let mut parse = |tags| {
            reader.rewind().ok()?;
            // Do not search junk for an ID3 tag outside the checked region.
            let options = ParseOptions::new()
                .read_cover_art(false)
                .parsing_mode(ParsingMode::Relaxed)
                .max_junk_bytes(0)
                .implicit_conversions(conversions)
                .read_tags(tags);
            Probe::with_file_type(&mut reader, ty)
                .options(options)
                .read()
                .ok()
        };
        let file = if tags {
            parse(true).or_else(|| parse(false))?
        } else {
            parse(false)?
        };
        let mut meta = AudioMeta::default();
        let primary = file.primary_tag_type();
        for tag in file
            .primary_tag()
            .into_iter()
            .chain(file.tags().iter().filter(|t| t.tag_type() != primary))
        {
            meta.fill(tag);
        }
        meta.duration_ms = i64::try_from(file.properties().duration().as_millis())
            .ok()
            .filter(|&ms| ms > 0);
        (meta != AudioMeta::default()).then_some(meta)
    })
    .ok()
    .flatten()
}

impl AudioMeta {
    /// The full-text author column includes the album artist once.
    pub fn artists_joined(&self) -> Option<String> {
        let mut names = self.artists.iter().map(String::as_str).collect::<Vec<_>>();
        if let Some(artist) = &self.album_artist
            && !self.artists.contains(artist)
        {
            names.push(artist);
        }
        (!names.is_empty()).then(|| names.join("; "))
    }

    /// Earlier tags win, including the whole list for a repeated field.
    fn fill(&mut self, tag: &Tag) {
        use ItemKey::*;
        let number = |s: &str| s.trim().parse::<u32>().ok();
        let fill_pair = |current: &mut Option<u32>, total: &mut Option<u32>, key, total_key| {
            *total = total.or_else(|| tag.get_strings(total_key).find_map(number));
            for value in tag.get_strings(key) {
                let (n, count) = value.split_once('/').unwrap_or((value, ""));
                *current = current.or_else(|| number(n));
                *total = total.or_else(|| number(count));
            }
        };
        let first = |key| tag.get_strings(key).find_map(field);
        let fill_list = |list: &mut Vec<String>, key| {
            if list.is_empty() {
                for value in tag.get_strings(key) {
                    push_unique(list, field(value));
                }
            }
        };
        self.title = self.title.take().or_else(|| first(TrackTitle));
        fill_list(&mut self.artists, TrackArtists);
        fill_list(&mut self.artists, TrackArtist);
        self.album = self.album.take().or_else(|| first(AlbumTitle));
        self.album_artist = self
            .album_artist
            .take()
            .or_else(|| first(AlbumArtist).or_else(|| first(AlbumArtists)));
        fill_pair(
            &mut self.track,
            &mut self.track_total,
            TrackNumber,
            TrackTotal,
        );
        fill_pair(&mut self.disc, &mut self.disc_total, DiscNumber, DiscTotal);
        self.released = self.released.take().or_else(|| {
            [ReleaseDate, RecordingDate, Year]
                .into_iter()
                .find_map(|key| tag.get_strings(key).find_map(published))
        });
        fill_list(&mut self.genres, Genre);
        fill_list(&mut self.composers, Composer);
        // Named COMM frames include iTunes normalization and gapless data.
        self.comment = self.comment.take().or_else(|| {
            tag.get_items(Comment)
                .filter(|i| i.description().is_empty())
                .find_map(|i| field(i.value().text()?))
        });
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::extract::{kind_of, sniff};
    use lofty::id3::v2::util::synchsafe::SynchsafeInteger;
    use std::io::Cursor;

    fn parse(name: &str, data: &[u8]) -> Option<AudioMeta> {
        assert_eq!(kind_of(sniff(data).as_deref()), "audio");
        let dir = crate::store::tests::temp_dir(name);
        let path = dir.join("blob");
        std::fs::write(&path, data).unwrap();
        read(&path)
    }

    #[test]
    fn fields_are_bounded_and_empty_values_skipped() {
        use lofty::tag::{ItemValue, TagItem, TagType};
        let mut tag = Tag::new(TagType::VorbisComments);
        tag.insert_text(ItemKey::TrackTitle, "é".repeat(1200));
        tag.insert_text(ItemKey::TrackNumber, " 7 ".into());
        tag.insert_text(ItemKey::Comment, "  ".into());
        for n in 0..110 {
            tag.push(TagItem::new(
                ItemKey::TrackArtist,
                ItemValue::Text(format!("Artist {n}")),
            ));
        }
        let mut a = AudioMeta::default();
        a.fill(&tag);
        assert_eq!(a.title.unwrap().chars().count(), 1000);
        assert_eq!(a.track, Some(7));
        assert_eq!(a.comment, None);
        assert_eq!(a.artists.len(), 100);
    }

    fn frames() -> Vec<u8> {
        // MPEG-1 Layer III, 128 kb/s at 44.1 kHz.
        let mut frame = vec![0; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x64]);
        frame.repeat(8)
    }

    fn frame(id: &[u8; 4], flags: u16, data: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(flags.to_be_bytes());
        out.extend(data);
        out
    }

    fn id3_tag(version: u8, body: &[u8]) -> Vec<u8> {
        let mut out = b"ID3".to_vec();
        out.extend([version, 0, 0]);
        out.extend((body.len() as u32).synch().unwrap().to_be_bytes());
        out.extend(body);
        out
    }

    fn tagged(body: &[u8]) -> AudioMeta {
        read_from(Cursor::new([id3_tag(3, body), frames()].concat())).unwrap()
    }

    #[test]
    fn technical_comments_are_not_displayed() {
        let mut body = frame(b"COMM", 0, b"\0engiTunNORM\x0000000A2C 00000B1F");
        assert_eq!(tagged(&body).comment, None);
        body.extend(frame(b"COMM", 0, b"\0eng\0Live"));
        assert_eq!(tagged(&body).comment.as_deref(), Some("Live"));
    }

    #[test]
    fn recover_bad_frames_or_at_least_duration() {
        for bad in [frame(b"TDRC", 0, b"\0invalid"), frame(b"COMM", 0, b"\0")] {
            let body = [
                frame(b"TIT2", 0, b"\0Night"),
                bad,
                frame(b"TPE1", 0, b"\0Ada"),
            ]
            .concat();
            let a = read_from(Cursor::new([id3_tag(4, &body), frames()].concat())).unwrap();
            assert_eq!(a.title.as_deref(), Some("Night"));
            assert_eq!(a.artists, ["Ada"]);
            assert_eq!(a.released, None);
        }
        for bad in [
            frame(b"TPE1", 0, b"\xffAda"),
            frame(b"TPE1", 0x80, b"\0\0\0\x04data"),
        ] {
            let a = tagged(&[frame(b"TIT2", 0, b"\0Night"), bad].concat());
            assert!(a.duration_ms.is_some());
        }
    }

    #[test]
    fn ape_text_is_bounded_before_splitting_values() {
        fn with_ape(text: &[u8], id3v1: bool) -> Option<AudioMeta> {
            let mut data = frames();
            let start = data.len();
            data.extend((text.len() as u32).to_le_bytes());
            data.extend(b"\0\0\0\0Artist\0");
            data.extend(text);
            let size = (data.len() - start + 32) as u32;
            data.extend(b"APETAGEX");
            data.extend(2000u32.to_le_bytes());
            data.extend(size.to_le_bytes());
            data.extend(1u32.to_le_bytes());
            data.extend([0; 12]);
            if id3v1 {
                data.extend(b"TAG");
                data.extend([0; 125]);
            }
            read_from(Cursor::new(data))
        }

        for id3v1 in [false, true] {
            assert_eq!(
                with_ape(b"Ada\0Bea", id3v1).unwrap().artists,
                ["Ada", "Bea"]
            );
            let large = with_ape(&b"a\0".repeat(limits::MAX_TEXT), id3v1);
            assert!(large.is_none());
        }
    }

    #[test]
    fn bound_id3_before_parsing() {
        let mut many = Vec::new();
        for i in 0..limits::MAX_FRAMES {
            many.extend(frame(b"TXXX", 0, format!("\0{i}\0x").as_bytes()));
        }
        let mut text = vec![0];
        text.extend(b"a\0".repeat(limits::MAX_TEXT / 2));
        let large = frame(b"TIT2", 0, &text);
        let chapter = frame(b"CHAP", 0, &[&[0; 17][..], &many].concat());
        for extra in [large, many, chapter] {
            let body = [frame(b"TPE1", 0, b"\0Ada"), extra].concat();
            let a = tagged(&body);
            assert!(a.artists.is_empty() && a.title.is_none());
            assert!(a.duration_ms.is_some());
            let tag = id3_tag(3, &body);
            let len = tag.len() as u32;
            for (ty, size) in [
                (FileType::Wav, len.to_le_bytes()),
                (FileType::Aiff, len.to_be_bytes()),
            ] {
                let data = [&[0; 12][..], b"id3 ", &size, &tag].concat();
                assert!(!limits::read_tags(&mut Cursor::new(data), ty).unwrap());
            }
        }
        let body = [
            frame(b"TIT2", 0, b"\0Night"),
            frame(b"APIC", 0, &vec![0; 5 << 20]),
        ]
        .concat();
        assert_eq!(tagged(&body).title.as_deref(), Some("Night"));
    }

    pub fn mp3(version: u8, date: &str) -> Vec<u8> {
        let mut body = Vec::new();
        for (id, value) in [
            ("TIT2", "  Night Sky  "),
            ("TPE1", if version == 4 { "Ada\0Bea" } else { "Ada" }),
            ("TALB", "  "),
            ("TRCK", "3/10"),
            ("TPOS", "1/2"),
            (if version == 4 { "TDRC" } else { "TYER" }, date),
        ] {
            body.extend(id.as_bytes());
            body.extend((value.len() as u32 + 1).to_be_bytes());
            body.extend([0, 0, 0]);
            body.extend(value.as_bytes());
        }
        [id3_tag(version, &body), frames()].concat()
    }

    #[test]
    fn mp3_versions_and_fallback() {
        let mut v1 = [0u8; 128];
        v1[..6].copy_from_slice(b"TAGOld");
        v1[33..36].copy_from_slice(b"Eve");
        v1[63..68].copy_from_slice(b"Dawns");
        v1[93..97].copy_from_slice(b"1999");
        let mut data = frames();
        data.extend(v1);
        let old = parse("id3v1", &data).unwrap();
        assert_eq!(old.title.as_deref(), Some("Old"));
        assert_eq!(old.released.as_deref(), Some("1999"));
        let mut data = mp3(3, "2001");
        data.extend(v1);
        let a = parse("id3v23", &data).unwrap();
        assert_eq!(a.title.as_deref(), Some("Night Sky"));
        assert_eq!(a.album.as_deref(), Some("Dawns"));
        assert_eq!(a.artists, ["Ada"]);
        assert_eq!(a.released.as_deref(), Some("2001"));
        let a = parse("id3v24", &mp3(4, "2019-06-14")).unwrap();
        assert_eq!(a.artists, ["Ada", "Bea"]);
        assert_eq!(
            (a.track, a.track_total, a.disc, a.disc_total),
            (Some(3), Some(10), Some(1), Some(2))
        );
        assert_eq!(a.released.as_deref(), Some("2019-06-14"));
    }

    #[test]
    fn untagged_and_damaged() {
        let a = parse("no-tags", &frames()).unwrap();
        assert!(a.duration_ms.is_some());
        assert_eq!(
            a,
            AudioMeta {
                duration_ms: a.duration_ms,
                ..Default::default()
            }
        );
        assert!(parse("short-flac", b"fLaC\0\0").is_none());
        assert!(parse("bad-id3", b"ID3\x04\0\0\x7f\x7f\x7f\x7fgarbage").is_none());
    }

    fn comments(cover: bool) -> Vec<u8> {
        let fields = [
            "TITLE=Light",
            "ALBUM=Harbour",
            "TRACKNUMBER= 3 / 10 ",
            "DISCNUMBER=2/ 5",
            "ARTIST=Ada",
            "ARTIST= Bea ",
            "GENRE=Jazz",
            "GENRE=Pop",
            "ALBUMARTIST=Band",
            "COMPOSER=Cal",
            "COMMENT= Live ",
            "DATE=2019-06",
        ];
        let mut out = 0u32.to_le_bytes().to_vec();
        out.extend((fields.len() as u32 + u32::from(cover)).to_le_bytes());
        for field in fields {
            out.extend((field.len() as u32).to_le_bytes());
            out.extend(field.as_bytes());
        }
        if cover {
            let key = b"METADATA_BLOCK_PICTURE=";
            let len = 7 << 20;
            out.extend(((key.len() + len) as u32).to_le_bytes());
            out.extend(key);
            out.resize(out.len() + len, b'A');
        }
        out
    }

    pub fn flac() -> Vec<u8> {
        flac_with_comments(comments(false))
    }

    fn flac_with_comments(fields: Vec<u8>) -> Vec<u8> {
        let mut flac = b"fLaC\0\0\0\x22".to_vec();
        let mut info = [0u8; 34];
        info[10..18].copy_from_slice(&((44100u64 << 44) | (15 << 36) | 44100).to_be_bytes());
        flac.extend(info);
        flac.push(0x84);
        flac.extend(&(fields.len() as u32).to_be_bytes()[1..]);
        flac.extend(fields);

        flac
    }

    fn opus(cover: bool) -> Vec<u8> {
        opus_with_comments(comments(cover))
    }

    fn opus_with_comments(fields: Vec<u8>) -> Vec<u8> {
        let mut opus = Vec::new();
        let mut seq = 0u32;
        let mut packet = |mut flags, samples: u64, mut data: &[u8]| {
            // A page holds up to 255 segments of 255 bytes each.
            loop {
                let full = (data.len() / 255).min(255);
                let last = full < 255;
                let n = if last { data.len() } else { full * 255 };
                opus.extend(b"OggS");
                opus.extend([0, flags]);
                opus.extend(if last { samples } else { u64::MAX }.to_le_bytes());
                opus.extend(1u32.to_le_bytes());
                opus.extend(seq.to_le_bytes());
                seq += 1;
                opus.extend([0, 0, 0, 0, full as u8 + u8::from(last)]);
                opus.extend(std::iter::repeat_n(255, full));
                if last {
                    opus.push((n % 255) as u8);
                }
                opus.extend(&data[..n]);
                if last {
                    break;
                }
                data = &data[n..];
                flags = 1;
            }
        };
        packet(2, 0, b"OpusHead\x01\x01\0\0\x80\xbb\0\0\0\0\0");
        packet(0, 0, &[&b"OpusTags"[..], &fields].concat());
        packet(4, 48000, &[0xf8, 0xff, 0xfe]);
        opus
    }

    #[test]
    fn flac_and_opus() {
        for (name, bytes) in [("flac-tags", flac()), ("opus-tags", opus(false))] {
            let a = parse(name, &bytes).unwrap();
            assert_eq!(a.artists, ["Ada", "Bea"]);
            assert_eq!((a.track, a.track_total), (Some(3), Some(10)));
            assert_eq!((a.disc, a.disc_total), (Some(2), Some(5)));
            assert_eq!(a.genres, ["Jazz", "Pop"]);
            assert_eq!(a.composers, ["Cal"]);
            assert_eq!(a.album_artist.as_deref(), Some("Band"));
            assert_eq!(a.comment.as_deref(), Some("Live"));
            assert_eq!(a.released.as_deref(), Some("2019-06"));
            assert_eq!(a.duration_ms, Some(1000));
        }
    }

    fn m4a(brand: &str, cover: bool) -> Vec<u8> {
        fn atom(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
            let mut out = (data.len() as u32 + 8).to_be_bytes().to_vec();
            out.extend(id);
            out.extend(data);
            out
        }
        let mut mdhd = vec![0; 12];
        mdhd.extend(1000u32.to_be_bytes());
        mdhd.extend(2300u32.to_be_bytes());
        mdhd.extend([0; 4]);
        let mdia = [
            atom(b"mdhd", &mdhd),
            atom(b"hdlr", b"\0\0\0\0\0\0\0\0soun\0\0\0\0\0\0\0\0\0\0\0\0"),
        ]
        .concat();
        let mut title = atom(b"\xa9nam", &atom(b"data", b"\0\0\0\x01\0\0\0\0Sunrise"));
        if cover {
            let mut image = b"\0\0\0\x0d\0\0\0\0".to_vec();
            image.resize(5 << 20, 0);
            title.extend(atom(b"covr", &atom(b"data", &image)));
        }
        let meta = atom(b"meta", &[vec![0; 4], atom(b"ilst", &title)].concat());
        let moov = atom(
            b"moov",
            &[atom(b"trak", &atom(b"mdia", &mdia)), atom(b"udta", &meta)].concat(),
        );
        [
            atom(b"ftyp", format!("{brand}\0\0\0\0isom").as_bytes()),
            moov,
        ]
        .concat()
    }

    #[test]
    fn m4a_and_audiobooks() {
        for brand in ["M4A ", "M4B "] {
            let a = parse(brand.trim(), &m4a(brand, false)).unwrap();
            assert_eq!(a.title.as_deref(), Some("Sunrise"));
            assert_eq!(a.duration_ms, Some(2300));
        }
    }

    #[test]
    fn large_covers_leave_tags_and_duration() {
        let a = read_from(Cursor::new(m4a("M4A ", true))).unwrap();
        assert_eq!(a.title.as_deref(), Some("Sunrise"));
        assert_eq!(a.duration_ms, Some(2300));
        let a = read_from(Cursor::new(opus(true))).unwrap();
        assert_eq!(a.title.as_deref(), Some("Light"));
        assert_eq!(a.duration_ms, Some(1000));
    }

    #[test]
    fn bound_vorbis_comments_before_allocation() {
        let mut comments = vec![0; 4];
        let count = limits::MAX_FRAMES + 1;
        comments.extend((count as u32).to_le_bytes());
        comments.extend(b"\x07\0\0\0TITLE=Z".repeat(count));
        let flac = read_from(Cursor::new(flac_with_comments(comments.clone()))).unwrap();
        assert!(flac.title.is_none());
        assert_eq!(flac.duration_ms, Some(1000));
        assert!(read_from(Cursor::new(opus_with_comments(comments))).is_none());
    }

    #[test]
    fn truncated_at_every_byte() {
        for file in [mp3(4, "2019"), flac(), opus(false), m4a("M4A ", false)] {
            for end in 0..file.len() {
                let _ = read_from(Cursor::new(&file[..end]));
            }
        }
    }
}
