//! Audio tags and duration, from the bytes alone.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use lofty::config::{GlobalOptions, ParseOptions, apply_global_options};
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
    std::panic::catch_unwind(|| {
        // Lofty's settings are thread-local. Bound individual tag allocations
        // on each ingest/reindex worker and discard unmapped items.
        apply_global_options(
            GlobalOptions::new()
                .allocation_limit(4 * 1024 * 1024)
                .preserve_format_specific_items(false),
        );
        let reader = BufReader::new(File::open(path).ok()?);
        let file = Probe::new(reader)
            .options(ParseOptions::new().read_cover_art(false))
            .guess_file_type()
            .ok()?
            .read()
            .ok()?;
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
    /// Earlier tags win, including the whole list for a repeated field.
    fn fill(&mut self, tag: &Tag) {
        use ItemKey::*;
        let number = |key| {
            tag.get_strings(key)
                .find_map(|s| s.trim().parse::<u32>().ok())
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
        self.track = self.track.or_else(|| number(TrackNumber));
        self.track_total = self.track_total.or_else(|| number(TrackTotal));
        self.disc = self.disc.or_else(|| number(DiscNumber));
        self.disc_total = self.disc_total.or_else(|| number(DiscTotal));
        self.released = self.released.take().or_else(|| {
            [ReleaseDate, RecordingDate, Year]
                .into_iter()
                .find_map(|key| tag.get_strings(key).find_map(published))
        });
        fill_list(&mut self.genres, Genre);
        fill_list(&mut self.composers, Composer);
        self.comment = self.comment.take().or_else(|| first(Comment));
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::extract::{kind_of, sniff};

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
        assert!(body.len() < 128);
        let mut out = b"ID3".to_vec();
        out.extend([version, 0, 0, 0, 0, 0, body.len() as u8]);
        out.extend(body);
        out.extend(frames());
        out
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

    fn comments() -> Vec<u8> {
        let fields = [
            "TITLE=Light",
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
        out.extend((fields.len() as u32).to_le_bytes());
        for field in fields {
            out.extend((field.len() as u32).to_le_bytes());
            out.extend(field.as_bytes());
        }
        out
    }

    #[test]
    fn flac_and_opus() {
        let mut flac = b"fLaC\0\0\0\x22".to_vec();
        let mut info = [0u8; 34];
        info[10..18].copy_from_slice(&((44100u64 << 44) | (15 << 36) | 44100).to_be_bytes());
        flac.extend(info);
        flac.extend([0x84, 0, 0, comments().len() as u8]);
        flac.extend(comments());

        // One packet per Ogg page, then the end of the stream.
        let mut opus = Vec::new();
        let mut page = |seq: u32, flags, samples: u64, packet: &[u8]| {
            opus.extend(b"OggS");
            opus.extend([0, flags]);
            opus.extend(samples.to_le_bytes());
            opus.extend(1u32.to_le_bytes());
            opus.extend(seq.to_le_bytes());
            opus.extend([0, 0, 0, 0, 1, packet.len() as u8]);
            opus.extend(packet);
        };
        page(0, 2, 0, b"OpusHead\x01\x01\0\0\x80\xbb\0\0\0\0\0");
        page(1, 0, 0, &[&b"OpusTags"[..], &comments()].concat());
        page(2, 4, 48000, &[0xf8, 0xff, 0xfe]);
        for (name, bytes) in [("flac-tags", flac), ("opus-tags", opus)] {
            let a = parse(name, &bytes).unwrap();
            assert_eq!(a.artists, ["Ada", "Bea"]);
            assert_eq!(a.genres, ["Jazz", "Pop"]);
            assert_eq!(a.composers, ["Cal"]);
            assert_eq!(a.album_artist.as_deref(), Some("Band"));
            assert_eq!(a.comment.as_deref(), Some("Live"));
            assert_eq!(a.released.as_deref(), Some("2019-06"));
            assert_eq!(a.duration_ms, Some(1000));
        }
    }

    #[test]
    fn m4a_and_audiobooks() {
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
        let title = atom(b"\xa9nam", &atom(b"data", b"\0\0\0\x01\0\0\0\0Sunrise"));
        let meta = atom(b"meta", &[vec![0; 4], atom(b"ilst", &title)].concat());
        let moov = atom(
            b"moov",
            &[atom(b"trak", &atom(b"mdia", &mdia)), atom(b"udta", &meta)].concat(),
        );
        for brand in ["M4A ", "M4B "] {
            let bytes = [
                atom(b"ftyp", format!("{brand}\0\0\0\0isom").as_bytes()),
                moov.clone(),
            ]
            .concat();
            let a = parse(brand.trim(), &bytes).unwrap();
            assert_eq!(a.title.as_deref(), Some("Sunrise"));
            assert_eq!(a.duration_ms, Some(2300));
        }
    }
}
