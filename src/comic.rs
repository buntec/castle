//! Comic book archives with a `ComicInfo.xml` (the Anansi Project's
//! schema, written by ComicRack, Komga, Kavita, ComicTagger, …): CBZ (a
//! zip) and CBR (a RAR).
//!
//! A comic is told from its bytes alone: a zip or RAR archive with a
//! `ComicInfo.xml` at its root (in any case). An archive of only images is
//! not taken for one: a zip of holiday photos looks just like a comic
//! without metadata.
//!
//! A CBZ is read here; a CBR's entry list too (`rar`), but its
//! `ComicInfo.xml` is unpacked by `bsdtar` (`tools::BSDTAR`): without it, a
//! CBR is still a comic, just without metadata.

use std::path::Path;

use crate::books::{self, Book, DocMeta};
use crate::xml::{self, Element};
use crate::zipread::Zip;
use crate::{rar, tools};

pub const CBZ: &str = "application/vnd.comicbook+zip";
pub const CBR: &str = "application/vnd.comicbook-rar";

/// Bytes read of a `ComicInfo.xml`.
const MAX_XML: u64 = 4 * 1024 * 1024;

/// The roles whose people are a comic's authors, in this order: not its
/// editors or translators.
const AUTHORS: [&str; 6] = [
    "writer",
    "penciller",
    "inker",
    "colorist",
    "letterer",
    "coverartist",
];

fn is_info(name: &str) -> bool {
    name.eq_ignore_ascii_case("ComicInfo.xml")
}

/// The comic type of the archive at `path`, sniffed as `mime`, if it is a
/// comic.
pub fn sniff(path: &Path, mime: &str) -> Option<&'static str> {
    checked_sniff(path, mime).flatten()
}

/// Keep an incomplete archive scan distinct from a successful non-comic
/// result so a mount can retry after an I/O failure.
pub fn checked_sniff(path: &Path, mime: &str) -> Option<Option<&'static str>> {
    Some(match mime {
        "application/zip" => Zip::open(path)?.names().any(is_info).then_some(CBZ),
        "application/vnd.rar" | "application/x-rar-compressed" => {
            rar::find(path, is_info)?.map(|_| CBR)
        }
        _ => None,
    })
}

/// The metadata of the comic at `path`, of type `mime` (`CBZ` or `CBR`), and
/// its summary as text, at most `max_text` bytes. None if its
/// `ComicInfo.xml` cannot be read.
pub fn read(path: &Path, mime: &str, max_text: usize) -> Option<Book> {
    let bytes = match mime {
        CBZ => {
            let mut zip = Zip::open(path)?;
            // The first by name, should there be two (`comicinfo.xml`).
            let name = zip.names().filter(|n| is_info(n)).min()?.to_string();
            zip.read(&name, MAX_XML)?
        }
        CBR => {
            let name = rar::find(path, is_info)??;
            tools::archive_entry(&tools::BSDTAR, path, &name, MAX_XML)?
        }
        _ => return None,
    };
    let doc = xml::parse(&xml::decode(&bytes))?;
    Some(book(doc.child("comicinfo")?, max_text))
}

fn book(info: &Element, max_text: usize) -> Book {
    let get = |name: &str| info.child(name).and_then(|e| books::field(&e.text()));
    // Comma-separated lists: `Ann Writer, Bob Writer`.
    let list = |name: &str, out: &mut Vec<String>| {
        if let Some(e) = info.child(name) {
            for v in e.text().split(',') {
                books::push_unique(out, books::field(v));
            }
        }
    };

    let mut m = DocMeta {
        title: title(get("series"), get("number"), get("title")),
        language: get("languageiso"),
        publisher: get("publisher"),
        published: published(get("year"), get("month"), get("day")),
        ..DocMeta::default()
    };
    for role in AUTHORS {
        list(role, &mut m.authors);
    }
    list("genre", &mut m.subjects);
    list("tags", &mut m.subjects);

    // `GTIN` (schema 2.1): a book's EAN-13 is its ISBN; other barcodes
    // (a magazine's UPC) are its identifier. `ISBN` is not in the schema,
    // but some tools write it.
    let gtin = get("gtin");
    m.isbn = gtin
        .as_deref()
        .and_then(books::isbn)
        .filter(|i| i.len() == 13)
        .or_else(|| books::isbn(&get("isbn")?));
    m.identifier = gtin.filter(|g| books::isbn(g).is_none_or(|i| i.len() != 13));

    let summary = info.child("summary").map(Element::text);
    m.description = summary.as_deref().and_then(books::description);
    let text = summary.and_then(|s| books::plain_text(&s, max_text));
    Book { meta: m, text }
}

/// The title of an issue: its series and number, then its own title (a
/// story's), as in `Harbour Tales #3: The Fog`.
fn title(series: Option<String>, number: Option<String>, title: Option<String>) -> Option<String> {
    let number = number.map(|n| n.trim_start_matches('#').trim().to_string());
    let issue = match (&series, number.filter(|n| !n.is_empty())) {
        (Some(s), Some(n)) => Some(format!("{s} #{n}")),
        (Some(s), None) => Some(s.clone()),
        (None, _) => None,
    };
    let t = match (issue, title) {
        (Some(i), Some(t)) if t != i && Some(&t) != series.as_ref() => format!("{i}: {t}"),
        (Some(i), _) => i,
        (None, t) => t?,
    };
    books::field(&t)
}

/// The publication date from `Year`, `Month` and `Day`, as precise as they
/// are given and valid (the schema's default for each is -1).
fn published(year: Option<String>, month: Option<String>, day: Option<String>) -> Option<String> {
    let num = |s: Option<String>| s?.parse::<u32>().ok();
    let (y, m, d) = (num(year)?, num(month), num(day));
    let day = m
        .zip(d)
        .and_then(|(m, d)| books::published(&format!("{y:04}-{m:02}-{d:02}")));
    let month = || m.and_then(|m| books::published(&format!("{y:04}-{m:02}")));
    day.or_else(month)
        .or_else(|| books::published(&format!("{y:04}")))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::zipread::tests::zip_of;

    /// A made-up ComicInfo.xml.
    pub(crate) const INFO: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<ComicInfo xmlns:xsd="http://www.w3.org/2001/XMLSchema"
  xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <Title>The Fog</Title>
  <Series>Harbour Tales</Series>
  <Number>3</Number>
  <Count>12</Count>
  <Summary>Gulls &amp; a &lt;i&gt;lighthouse&lt;/i&gt; at night.</Summary>
  <Year>2016</Year>
  <Month>4</Month>
  <Day>27</Day>
  <Writer>Ada Quill, Tom Ink</Writer>
  <Penciller>Ivo Brush</Penciller>
  <Inker>Ivo Brush</Inker>
  <Editor>Some Editor</Editor>
  <Publisher>Harbour Press</Publisher>
  <Genre>Adventure, Mystery</Genre>
  <LanguageISO>en</LanguageISO>
  <GTIN>978-3-16-148410-0</GTIN>
  <Pages><Page Image="0" Type="FrontCover"/></Pages>
</ComicInfo>"#;

    /// A made-up CBZ: two pages and `INFO`.
    pub(crate) fn cbz() -> Vec<u8> {
        zip_of(&[
            ("pages/01.jpg", b"\xff\xd8\xff page one"),
            ("pages/02.jpg", b"\xff\xd8\xff page two"),
            ("ComicInfo.xml", INFO.as_bytes()),
        ])
    }

    /// A file of these bytes, in a directory removed when it is dropped.
    struct Written {
        _dir: crate::store::tests::TestDir,
        path: std::path::PathBuf,
    }

    impl std::ops::Deref for Written {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.path
        }
    }

    fn write(name: &str, bytes: &[u8]) -> Written {
        let dir = crate::store::tests::temp_dir(name);
        let p = dir.join("comic");
        std::fs::write(&p, bytes).unwrap();
        Written { _dir: dir, path: p }
    }

    fn info(xml: &str) -> Book {
        book(
            xml::parse(xml).unwrap().child("comicinfo").unwrap(),
            1 << 20,
        )
    }

    #[test]
    fn cbz_metadata_and_summary() {
        let p = write("comic-cbz", &cbz());
        assert_eq!(sniff(&p, "application/zip"), Some(CBZ));
        let b = read(&p, CBZ, 1 << 20).unwrap();
        assert_eq!(
            b.meta,
            DocMeta {
                title: Some("Harbour Tales #3: The Fog".into()),
                authors: vec!["Ada Quill".into(), "Tom Ink".into(), "Ivo Brush".into()],
                language: Some("en".into()),
                publisher: Some("Harbour Press".into()),
                published: Some("2016-04-27".into()),
                isbn: Some("9783161484100".into()),
                identifier: None,
                subjects: vec!["Adventure".into(), "Mystery".into()],
                description: Some("Gulls & a lighthouse at night.".into()),
                created: None,
                modified: None,
            }
        );
        assert_eq!(b.text.as_deref(), Some("Gulls & a lighthouse at night."));
        // Text is capped.
        assert_eq!(read(&p, CBZ, 5).unwrap().text.as_deref(), Some("Gulls"));
    }

    #[test]
    fn only_an_archive_with_comic_info_is_a_comic() {
        // Images alone: maybe photos.
        let photos = zip_of(&[("a.jpg", b"\xff\xd8\xff"), ("b.jpg", b"\xff\xd8\xff")]);
        assert_eq!(
            sniff(&write("comic-photos", &photos), "application/zip"),
            None
        );
        // Not at the root.
        let nested = zip_of(&[("x/ComicInfo.xml", INFO.as_bytes())]);
        assert_eq!(
            sniff(&write("comic-nested", &nested), "application/zip"),
            None
        );
        // Any case.
        let lower = zip_of(&[("comicinfo.xml", INFO.as_bytes())]);
        let p = write("comic-lower", &lower);
        assert_eq!(sniff(&p, "application/zip"), Some(CBZ));
        assert!(read(&p, CBZ, 100).unwrap().meta.title.is_some());
        // Garbage.
        assert_eq!(
            sniff(&write("comic-junk", b"PK\x03\x04 junk"), "application/zip"),
            None
        );
        assert_eq!(sniff(&p, "application/pdf"), None);
    }

    #[test]
    fn titles() {
        let s = |v: &str| Some(v.to_string());
        assert_eq!(title(s("S"), s("#2"), s("T")).as_deref(), Some("S #2: T"));
        assert_eq!(title(s("S"), s("2"), None).as_deref(), Some("S #2"));
        assert_eq!(title(s("S"), None, s("T")).as_deref(), Some("S: T"));
        assert_eq!(title(s("S"), s("1"), s("S")).as_deref(), Some("S #1"));
        assert_eq!(title(s("S"), s("1"), s("S #1")).as_deref(), Some("S #1"));
        assert_eq!(title(None, s("2"), s("T")).as_deref(), Some("T"));
        assert_eq!(title(None, s("2"), None), None);
    }

    #[test]
    fn dates_as_precise_as_given() {
        let s = |v: &str| Some(v.to_string());
        assert_eq!(
            published(s("2016"), s("4"), s("27")).as_deref(),
            Some("2016-04-27")
        );
        assert_eq!(
            published(s("2016"), s("4"), s("-1")).as_deref(),
            Some("2016-04")
        );
        assert_eq!(
            published(s("2016"), s("2"), s("30")).as_deref(),
            Some("2016-02")
        );
        assert_eq!(
            published(s("2016"), s("-1"), s("3")).as_deref(),
            Some("2016")
        );
        assert_eq!(published(s("2016"), None, None).as_deref(), Some("2016"));
        assert_eq!(published(s("-1"), s("4"), s("27")), None);
        assert_eq!(published(s("16"), None, None), None);
        assert_eq!(published(None, s("4"), s("27")), None);
    }

    #[test]
    fn identifiers() {
        let b = info("<ComicInfo><GTIN>0 12345 67890 5</GTIN></ComicInfo>");
        assert_eq!(b.meta.isbn, None);
        assert_eq!(b.meta.identifier.as_deref(), Some("0 12345 67890 5"));
        let b = info("<ComicInfo><ISBN>0-306-40615-2</ISBN></ComicInfo>");
        assert_eq!(b.meta.isbn.as_deref(), Some("0306406152"));
        let b = info("<ComicInfo><Tags>noir,  , Noir</Tags></ComicInfo>");
        assert_eq!(b.meta.subjects, ["noir", "Noir"]);
        assert!(info("<ComicInfo/>").meta.is_empty());
    }

    #[test]
    fn malformed_comics_give_nothing_and_never_panic() {
        let no_root = zip_of(&[("ComicInfo.xml", b"<Other><Title>x</Title></Other>")]);
        assert!(read(&write("comic-bad-1", &no_root), CBZ, 100).is_none());
        let half = zip_of(&[("ComicInfo.xml", b"<ComicInfo><Series>Half")]);
        let b = read(&write("comic-bad-2", &half), CBZ, 100).unwrap();
        assert_eq!(b.meta.title.as_deref(), Some("Half"));
        assert!(read(&write("comic-bad-3", b"junk"), CBZ, 100).is_none());
        assert!(read(&write("comic-bad-4", b"junk"), CBR, 100).is_none());
    }

    #[test]
    fn cbr_is_a_comic_and_bsdtar_reads_it() {
        let rar = crate::rar::tests::rar5_of(&[
            ("01.jpg", b"\xff\xd8\xff page"),
            ("ComicInfo.xml", INFO.as_bytes()),
        ]);
        let p = write("comic-cbr", &rar);
        assert_eq!(sniff(&p, "application/vnd.rar"), Some(CBR));
        if tools::BSDTAR.path().is_none() {
            // CI installs it on Linux: there it must run.
            if std::env::var_os("CI").is_some() && cfg!(target_os = "linux") {
                panic!("bsdtar must be installed in CI");
            }
            say!("bsdtar not installed; skipping");
            return;
        }
        let b = read(&p, CBR, 1 << 20).unwrap();
        assert_eq!(b.meta.title.as_deref(), Some("Harbour Tales #3: The Fog"));
        assert_eq!(b.text.as_deref(), Some("Gulls & a lighthouse at night."));
        let rar4 = crate::rar::tests::rar4_of(&[("ComicInfo.xml", INFO.as_bytes())]);
        let b = read(&write("comic-cbr4", &rar4), CBR, 1 << 20).unwrap();
        assert_eq!(b.meta.publisher.as_deref(), Some("Harbour Press"));
    }
}
