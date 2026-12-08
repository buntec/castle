//! FictionBook 2 (FB2): an XML document whose root is `FictionBook`, alone
//! or as the first entry of a zip (`.fb2.zip`). Its `<description>` says
//! what the book is (`title-info`, `publish-info`, `document-info`), its
//! `<body>` elements hold the text, and `<binary>` elements base64 images,
//! which are not read.
//!
//! Both kinds are told from the bytes: a zipped one by its first entry's
//! name (`*.fb2`) and the start of its content, inflated from the head.

use std::fs::File;
use std::io::Read;
use std::ops::Range;
use std::path::Path;

use quick_xml::events::{BytesStart, Event};

use crate::books::{self, Book, DocMeta};
use crate::xml::{self, Break, Element, TextBuf};
use crate::zipread::{self, Zip};

/// A FictionBook document.
pub const MIME: &str = "application/x-fictionbook+xml";
/// A zip whose first entry is a FictionBook document (as freedesktop.org's
/// shared MIME database names `.fb2.zip`).
pub const ZIP_MIME: &str = "application/x-zip-compressed-fb2";

/// FictionBook's namespaces start with this (`…/2.0`, and the rare `…/2.1`).
const NAMESPACE: &str = "http://www.gribuser.ru/xml/fictionbook/";

/// Bytes read of a book: its text and description come before its images,
/// so a longer one is read in part. A zipped one's entry that inflates to
/// more is not read at all (as for any zip entry: zip bombs).
const MAX_BOOK: u64 = zipread::MAX_TOTAL;

/// Bytes of a `<description>` read as a tree, as for an EPUB's OPF.
const MAX_DESCRIPTION: usize = 4 * 1024 * 1024;

/// Elements open outside a part that are tracked; deeper ones are ignored.
const MAX_DEPTH: usize = 64;

/// Bytes inflated of a zipped book's head, to see what it is.
const MAX_HEAD: usize = 16 * 1024;

/// The type of a FictionBook, plain or zipped, from the first bytes of a
/// file; None if it is not one.
pub fn sniff(head: &[u8]) -> Option<&'static str> {
    if is_fictionbook(head) {
        return Some(MIME);
    }
    let entry = first_entry(head)?;
    let inflated = entry.head(head)?;
    is_fictionbook(&inflated).then_some(ZIP_MIME)
}

/// The extension a file of this type has.
pub fn extension(mime: &str) -> Option<&'static str> {
    match mime {
        MIME => Some("fb2"),
        ZIP_MIME => Some("fb2.zip"),
        _ => None,
    }
}

/// Whether `head` (the start of a document) is XML whose root element is a
/// `FictionBook` in FictionBook's namespace.
fn is_fictionbook(head: &[u8]) -> bool {
    // Not XML at all: no need to decode.
    let start = head
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(head)
        .trim_ascii_start();
    let utf16 = head.starts_with(&[0xff, 0xfe]) || head.starts_with(&[0xfe, 0xff]);
    if !start.starts_with(b"<") && !utf16 {
        return false;
    }
    let text = xml::decode(head);
    let text = text.trim_start_matches('\u{feff}');
    let mut r = xml::reader(text);
    loop {
        match r.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) => return is_root(&e),
            Ok(Event::Decl(_) | Event::PI(_) | Event::Comment(_) | Event::DocType(_)) => {}
            Ok(Event::Text(t)) if t.xml10_content().trim().is_empty() => {}
            _ => return false,
        }
    }
}

/// Whether `e` is a `FictionBook` whose own prefix (or the default
/// namespace, without one) is bound to FictionBook's namespace.
fn is_root(e: &BytesStart) -> bool {
    let name = e.name();
    if name.local_name().as_ref() != "FictionBook" {
        return false;
    }
    let decl = match name.prefix() {
        Some(p) => format!("xmlns:{}", p.as_ref()),
        None => "xmlns".to_string(),
    };
    e.attributes()
        .with_checks(false)
        .flatten()
        .any(|a| a.key.as_ref() == decl && a.value.starts_with(NAMESPACE))
}

/// The first entry of a zip, from its local header at the start of the file.
struct FirstEntry {
    name: String,
    /// Stored (0) or deflated (8).
    method: u16,
    /// Where its data starts.
    data: usize,
}

impl FirstEntry {
    /// The start of its content, as far as `head` has it.
    fn head(&self, head: &[u8]) -> Option<Vec<u8>> {
        let data = head.get(self.data..)?;
        match self.method {
            0 => Some(data[..data.len().min(MAX_HEAD)].to_vec()),
            8 => {
                // Inflate what there is: the data goes on beyond the head,
                // so the stream ends early.
                let mut out = vec![0u8; MAX_HEAD];
                let mut d = flate2::read::DeflateDecoder::new(data);
                let mut n = 0;
                while n < out.len() {
                    match d.read(&mut out[n..]) {
                        Ok(0) | Err(_) => break,
                        Ok(k) => n += k,
                    }
                }
                out.truncate(n);
                Some(out)
            }
            _ => None,
        }
    }
}

/// The first entry of the zip `head` starts, if it is a `.fb2` file that is
/// stored or deflated, and not encrypted.
fn first_entry(head: &[u8]) -> Option<FirstEntry> {
    let h = head.get(..30)?;
    if !h.starts_with(b"PK\x03\x04") {
        return None;
    }
    let u16_at = |i: usize| u16::from_le_bytes([h[i], h[i + 1]]);
    let flags = u16_at(6);
    let method = u16_at(8);
    let name_len = u16_at(26) as usize;
    let extra_len = u16_at(28) as usize;
    if flags & 1 != 0 || !matches!(method, 0 | 8) {
        return None;
    }
    let name = head.get(30..30 + name_len)?;
    if name.len() < 5 || !name[name.len() - 4..].eq_ignore_ascii_case(b".fb2") {
        return None;
    }
    Some(FirstEntry {
        name: String::from_utf8_lossy(name).into_owned(),
        method,
        data: 30 + name_len + extra_len,
    })
}

/// Read the FictionBook at `path` (of type `mime`: plain or zipped), with
/// at most `max_text` bytes of text. None if it cannot be read.
pub fn read(path: &Path, mime: &str, max_text: usize) -> Option<Book> {
    let bytes = match mime {
        MIME => {
            let mut bytes = Vec::new();
            File::open(path)
                .ok()?
                .take(MAX_BOOK)
                .read_to_end(&mut bytes)
                .ok()?;
            bytes
        }
        ZIP_MIME => {
            let mut head = Vec::new();
            File::open(path)
                .ok()?
                .take(crate::extract::SNIFF_LEN)
                .read_to_end(&mut head)
                .ok()?;
            let name = first_entry(&head)?.name;
            Zip::open(path)?.read(&name, MAX_BOOK)?
        }
        _ => return None,
    };
    Some(parse(&xml::decode(&bytes), max_text))
}

/// A book from its text.
fn parse(doc: &str, max_text: usize) -> Book {
    let parts = parts(doc);
    let meta = parts
        .description
        .and_then(|r| {
            xml::parse(&doc[r.start..floor_char(doc, r.end.min(r.start + MAX_DESCRIPTION))])
        })
        .and_then(|root| Some(metadata(root.child("description")?)))
        .unwrap_or_default();
    let mut buf = TextBuf::new(max_text);
    for body in parts.bodies {
        if buf.full {
            break;
        }
        buf.paragraph();
        xml::markup_text(&doc[body], &mut buf, fb2_break, |n| {
            matches!(n, "binary" | "stylesheet")
        });
    }
    let text = buf.into_string();
    Book {
        meta,
        text: (!text.trim().is_empty()).then_some(text),
    }
}

/// Where the root's `description` and `body` children are in a document.
#[derive(Debug, Default)]
struct Parts {
    description: Option<Range<usize>>,
    bodies: Vec<Range<usize>>,
}

/// The largest char boundary in `s` at or before `i`.
fn floor_char(s: &str, mut i: usize) -> usize {
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Find the parts of a document: the first `description` child of the root
/// and its `body` children. An unclosed one runs to the end. Linear in the
/// document, however malformed: inside a part only its own name's nesting
/// is counted; outside, at most `MAX_DEPTH` open elements are tracked.
fn parts(doc: &str) -> Parts {
    let mut out = Parts::default();
    let mut r = xml::reader(doc);
    // The names of the open elements outside a part, the root first.
    let mut open: Vec<String> = Vec::new();
    // The part being read: its name, where it starts, and how many elements
    // of its name are open in it (itself included).
    let mut part: Option<(String, usize, usize)> = None;
    let done = |out: &mut Parts, name: &str, range: Range<usize>| {
        if name == "description" {
            out.description.get_or_insert(range);
        } else {
            out.bodies.push(range);
        }
    };
    loop {
        let at = r.buffer_position() as usize;
        let ev = match r.read_event() {
            Ok(Event::Eof) => break,
            Err(_) if r.buffer_position() as usize > at => continue,
            Err(_) => break,
            Ok(ev) => ev,
        };
        match ev {
            Event::Start(e) => {
                let name = xml::local(e.local_name().as_ref().as_bytes());
                if let Some((own, _, depth)) = &mut part {
                    if name == *own {
                        *depth += 1;
                    }
                } else if open.len() == 1 && matches!(name.as_str(), "description" | "body") {
                    part = Some((name, at, 1));
                } else if open.len() < MAX_DEPTH {
                    open.push(name);
                }
            }
            Event::End(e) => {
                let name = xml::local(e.local_name().as_ref().as_bytes());
                if let Some((own, start, depth)) = &mut part {
                    // The part ends with its own end tag, or the root's.
                    let root = name == "fictionbook";
                    if name == *own {
                        *depth -= 1;
                    }
                    if *depth == 0 || root {
                        let end = if root {
                            at
                        } else {
                            r.buffer_position() as usize
                        };
                        done(&mut out, own, *start..end);
                        part = None;
                        if root {
                            open.clear();
                        }
                    }
                } else if let Some(i) = open.iter().rposition(|n| *n == name) {
                    open.truncate(i);
                }
            }
            _ => {}
        }
    }
    if let Some((name, start, _)) = part {
        done(&mut out, &name, start..doc.len());
    }
    out
}

/// The break a FictionBook element's tags make: a paragraph around blocks,
/// a line around a verse line, a space around a table cell.
fn fb2_break(name: &str) -> Break {
    match name {
        "p" | "section" | "title" | "subtitle" | "epigraph" | "poem" | "stanza" | "cite"
        | "text-author" | "annotation" | "empty-line" | "table" | "tr" | "date" | "body" => {
            Break::Paragraph
        }
        "v" => Break::Line,
        "td" | "th" => Break::Space,
        _ => Break::None,
    }
}

fn metadata(description: &Element) -> DocMeta {
    let mut m = DocMeta::default();
    let title_info = description.child("title-info");
    let publish_info = description.child("publish-info");
    let text_of = |parent: Option<&Element>, name: &str| {
        parent?
            .children_named(name)
            .find_map(|e| books::field(&e.text()))
    };

    if let Some(ti) = title_info {
        m.title = text_of(Some(ti), "book-title");
        for a in ti.children_named("author") {
            books::push_unique(&mut m.authors, author(a));
        }
        for g in ti.children_named("genre") {
            books::push_unique(&mut m.subjects, books::field(&g.text()));
        }
        m.language = text_of(Some(ti), "lang");
        m.published = ti.children_named("date").find_map(date);
        m.description = ti.child("annotation").and_then(annotation);
    }
    if let Some(pi) = publish_info {
        m.publisher = text_of(Some(pi), "publisher");
        if m.published.is_none() {
            m.published = text_of(Some(pi), "year").and_then(|y| books::published(&y));
        }
        m.isbn = pi
            .children_named("isbn")
            .find_map(|e| books::isbn(&e.text()));
    }
    m.identifier = text_of(description.child("document-info"), "id");
    m
}

/// A `title-info` date: its `value` attribute (the machine-readable form
/// of the text), else its text. A value that only pads the year or month
/// the text gives with `-01` (`<date value="2006-01-01">2006</date>`, as
/// tools write it) is taken as precise as the text: it names no day.
fn date(d: &Element) -> Option<String> {
    let text = books::published(&d.text());
    let value = d.attr("value").and_then(books::published);
    match (value, text) {
        (Some(v), Some(t))
            if v.len() > t.len()
                && v.starts_with(&t)
                && v[t.len()..].split('-').skip(1).all(|p| p == "01") =>
        {
            Some(t)
        }
        (Some(v), _) => Some(v),
        (None, t) => t,
    }
}

/// An author's name: first, middle and last name, else the nickname.
fn author(a: &Element) -> Option<String> {
    let part = |name: &str| a.child(name).and_then(|e| books::field(&e.text()));
    let name: Vec<String> = ["first-name", "middle-name", "last-name"]
        .iter()
        .filter_map(|n| part(n))
        .collect();
    if name.is_empty() {
        part("nickname")
    } else {
        books::field(&name.join(" "))
    }
}

/// An annotation as plain text, paragraphs apart.
fn annotation(a: &Element) -> Option<String> {
    let mut buf = TextBuf::new(books::MAX_DESCRIPTION);
    tree_text(a, &mut buf);
    let text = buf.into_string();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn tree_text(e: &Element, buf: &mut TextBuf) {
    for n in &e.nodes {
        match n {
            xml::Node::Text(t) => buf.text(t, false),
            xml::Node::Element(c) => {
                let b = fb2_break(&c.name);
                buf.brk_of(b);
                tree_text(c, buf);
                buf.brk_of(b);
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::zipread::tests::zip_of;

    /// A made-up FictionBook.
    pub(crate) const BOOK: &str = r##"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink">
 <stylesheet type="text/css">p { margin: 0 }</stylesheet>
 <description>
  <title-info>
   <genre>sf_fantasy</genre>
   <genre>adventure</genre>
   <author><first-name>Ada</first-name><middle-name>B.</middle-name><last-name>Quill</last-name></author>
   <author><nickname>Inkpot</nickname></author>
   <author><first-name>Ada</first-name><middle-name>B.</middle-name><last-name>Quill</last-name></author>
   <book-title>The Lighthouse   Keeper</book-title>
   <annotation><p>A keeper &amp; his <emphasis>light</emphasis>.</p><p>Second.</p></annotation>
   <date value="2014-03-09">March 2014</date>
   <lang>en</lang>
  </title-info>
  <document-info>
   <author><nickname>maker</nickname></author>
   <id>0F1E2D3C-4B5A-6978-8796-A5B4C3D2E1F0</id>
  </document-info>
  <publish-info>
   <book-name>The Lighthouse Keeper</book-name>
   <publisher>Harbour Press</publisher>
   <year>2015</year>
   <isbn>978-3-16-148410-0</isbn>
  </publish-info>
 </description>
 <body>
  <title><p>The Lighthouse Keeper</p></title>
  <section>
   <title><p>Chapter One</p></title>
   <p>The lamp was lit at <emphasis>dusk</emphasis>.</p>
   <empty-line/>
   <poem><stanza><v>Gulls cry,</v><v>waves fall.</v></stanza></poem>
   <image l:href="#cover.png"/>
  </section>
 </body>
 <body name="notes">
  <section id="n1"><p>A note.</p></section>
 </body>
 <binary id="cover.png" content-type="image/png">iVBORw0KGgoAAAANSUhEUg==</binary>
</FictionBook>"##;

    const TEXT: &str = "The Lighthouse Keeper\n\nChapter One\n\nThe lamp was lit at dusk.\n\n\
                        Gulls cry,\nwaves fall.\n\nA note.";

    fn read_bytes(name: &str, bytes: &[u8], max: usize) -> Option<Book> {
        let dir = crate::store::tests::temp_dir(name);
        let p = dir.join("book");
        std::fs::write(&p, bytes).unwrap();
        let mime = sniff(&bytes[..bytes.len().min(crate::extract::SNIFF_LEN as usize)])?;
        read(&p, mime, max)
    }

    #[test]
    fn text_and_metadata() {
        let b = read_bytes("fb2-1", BOOK.as_bytes(), 1 << 20).unwrap();
        assert_eq!(b.text.as_deref(), Some(TEXT));
        assert_eq!(
            b.meta,
            DocMeta {
                title: Some("The Lighthouse Keeper".into()),
                authors: vec!["Ada B. Quill".into(), "Inkpot".into()],
                language: Some("en".into()),
                publisher: Some("Harbour Press".into()),
                published: Some("2014-03-09".into()),
                isbn: Some("9783161484100".into()),
                identifier: Some("0F1E2D3C-4B5A-6978-8796-A5B4C3D2E1F0".into()),
                subjects: vec!["sf_fantasy".into(), "adventure".into()],
                description: Some("A keeper & his light.\n\nSecond.".into()),
                created: None,
                modified: None,
            }
        );
        // Text is capped.
        let b = read_bytes("fb2-cap", BOOK.as_bytes(), 30).unwrap();
        assert_eq!(b.text.as_deref(), Some("The Lighthouse Keeper\n\nChapter"));
    }

    #[test]
    fn zipped() {
        let zip = zip_of(&[("Book.FB2", BOOK.as_bytes()), ("readme.txt", b"hi")]);
        assert_eq!(sniff(&zip), Some(ZIP_MIME));
        let b = read_bytes("fb2-zip", &zip, 1 << 20).unwrap();
        assert_eq!(b.text.as_deref(), Some(TEXT));
        assert_eq!(b.meta.title.as_deref(), Some("The Lighthouse Keeper"));
        // Stored, not deflated.
        let stored = zip_of(&[("mimetype.fb2", BOOK.as_bytes())]);
        assert_eq!(sniff(&stored), Some(ZIP_MIME));
        // Not when the first entry is something else, or not a FictionBook.
        let other = zip_of(&[("readme.txt", b"hi"), ("book.fb2", BOOK.as_bytes())]);
        assert_eq!(sniff(&other), None);
        let fake = zip_of(&[("book.fb2", b"<html><body>no</body></html>")]);
        assert_eq!(sniff(&fake), None);
    }

    #[test]
    fn declared_encoding() {
        let doc = "<?xml version=\"1.0\" encoding=\"windows-1251\"?>\n\
                   <FictionBook xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\">\
                   <description><title-info><book-title>Маяк</book-title>\
                   <author><first-name>Ада</first-name><last-name>Перо</last-name></author>\
                   <date>2001</date></title-info>\
                   <publish-info><year>2003</year></publish-info></description>\
                   <body><section><p>Свет горел.</p></section></body></FictionBook>";
        let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(doc);
        assert!(!bad);
        let b = read_bytes("fb2-1251", &bytes, 1 << 20).unwrap();
        assert_eq!(b.text.as_deref(), Some("Свет горел."));
        assert_eq!(b.meta.title.as_deref(), Some("Маяк"));
        assert_eq!(b.meta.authors, ["Ада Перо"]);
        // A year alone is kept, but is no date.
        assert_eq!(b.meta.published.as_deref(), Some("2001"));
        assert_eq!(b.meta.date(), None);
    }

    #[test]
    fn a_padded_date_value_names_no_day() {
        let meta = |date: &str| {
            let doc = format!(
                r#"<FictionBook><description><title-info>{date}</title-info></description></FictionBook>"#
            );
            parse(&doc, 100).meta.published
        };
        let m = |date| meta(date).unwrap_or_default();
        assert_eq!(m(r#"<date value="2006-01-01">2006</date>"#), "2006");
        assert_eq!(m(r#"<date value="2006-05-01">2006-05</date>"#), "2006-05");
        // A real day in the value, or text that says no date: the value.
        assert_eq!(m(r#"<date value="2006-05-04">2006</date>"#), "2006-05-04");
        assert_eq!(
            m(r#"<date value="2006-01-01">New Year 2006</date>"#),
            "2006-01-01"
        );
        assert_eq!(
            m(r#"<date value="2006-01-01">2006-01-01</date>"#),
            "2006-01-01"
        );
        assert_eq!(m(r#"<date>2006-07-08</date>"#), "2006-07-08");
        assert_eq!(meta(r#"<date value="soon">later</date>"#), None);
    }

    #[test]
    fn publish_year_when_no_date() {
        let doc = r#"<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.1">
            <description><title-info><date>a long time ago</date></title-info>
            <publish-info><year>1998</year><isbn>not one</isbn></publish-info></description>
            </FictionBook>"#;
        let b = read_bytes("fb2-year", doc.as_bytes(), 100).unwrap();
        assert_eq!(b.meta.published.as_deref(), Some("1998"));
        assert_eq!(b.meta.isbn, None);
        assert_eq!(b.text, None);
    }

    #[test]
    fn only_fictionbooks() {
        assert_eq!(sniff(b"<?xml version=\"1.0\"?><html/>"), None);
        // The root, not just any element.
        assert_eq!(
            sniff(br#"<root><FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"/></root>"#),
            None
        );
        // In its namespace.
        assert_eq!(sniff(b"<FictionBook><body/></FictionBook>"), None);
        assert_eq!(
            sniff(b"\xef\xbb\xbf<!-- c -->\n<fb:FictionBook xmlns:fb=\"http://www.gribuser.ru/xml/fictionbook/2.0\">"),
            Some(MIME)
        );
        assert_eq!(sniff(b"plain text"), None);
        assert_eq!(sniff(b""), None);
        assert_eq!(sniff(b"PK\x03\x04"), None);
    }

    #[test]
    fn inline_styles_are_text() {
        let b = parse(
            r#"<FictionBook><body><section><p>Hello <style name="smallcaps">secret</style> world.</p>
            <v>A <style name="x">verse</style></v></section></body></FictionBook>"#,
            100,
        );
        assert_eq!(b.text.as_deref(), Some("Hello secret world.\n\nA verse"));
    }

    #[test]
    fn binaries_anywhere_are_passed_over() {
        let b = parse(
            r#"<FictionBook><binary id="c">AAAA</binary><body><p>One</p></body>
            <binary id="d">BBBB</binary><body name="notes"><p>Two</p></body>
            <description><title-info><book-title>Late</book-title></title-info></description>
            </FictionBook>"#,
            100,
        );
        assert_eq!(b.text.as_deref(), Some("One\n\nTwo"));
        assert_eq!(b.meta.title.as_deref(), Some("Late"));
    }

    #[test]
    fn the_root_prefix_must_be_fictionbooks() {
        assert_eq!(
            sniff(br#"<other:FictionBook xmlns:other="http://example.com/" xmlns:fb="http://www.gribuser.ru/xml/fictionbook/2.0">"#),
            None
        );
        assert_eq!(
            sniff(br#"<FictionBook xmlns="http://example.com/" xmlns:fb="http://www.gribuser.ru/xml/fictionbook/2.0">"#),
            None
        );
    }

    #[test]
    fn deep_or_unmatched_markup_takes_linear_time() {
        // Quadratic, this would take minutes.
        let n = 200_000;
        for wrap in ["", "<body>"] {
            let doc = format!(
                "<FictionBook>{wrap}{}{}<p>end</p>",
                "<a>".repeat(n),
                "</z>".repeat(n)
            );
            let b = parse(&doc, 100);
            assert_eq!(b.text.is_some(), !wrap.is_empty());
        }
        // A huge description is read in part.
        let doc = format!(
            "<FictionBook><description><title-info><book-title>Big</book-title>{}",
            "<x/>é".repeat(MAX_DESCRIPTION / 3)
        );
        assert_eq!(parse(&doc, 100).meta.title.as_deref(), Some("Big"));
    }

    #[test]
    fn malformed_books_never_panic() {
        // Cut anywhere: what was read before.
        for cut in [0, 10, 100, 700, 900, 1200, BOOK.len() - 5] {
            let b = parse(&BOOK[..cut], 1 << 20);
            if cut > 1200 {
                assert_eq!(b.meta.title.as_deref(), Some("The Lighthouse Keeper"));
            }
        }
        let b = parse(
            "<FictionBook><description><title-info><book-title>Half",
            100,
        );
        assert_eq!(b.meta.title.as_deref(), Some("Half"));
        let b = parse("<FictionBook><body><p>One</p></section></x><p>Two", 100);
        assert_eq!(b.text.as_deref(), Some("One\n\nTwo"));
        // A zip that sniffs as one but whose entry is broken.
        let mut zip = zip_of(&[("book.fb2", BOOK.as_bytes())]);
        let n = zip.len();
        zip.truncate(n - 30);
        assert!(read_bytes("fb2-bad-zip", &zip, 100).is_none());
    }
}
