//! EPUB (2 and 3): the text of its chapters in reading order, and the
//! Dublin Core metadata of its package document (OPF).
//!
//! `META-INF/container.xml` names the OPF; the OPF's manifest and spine
//! give the chapters, in order. Chapters listed as encrypted in
//! `META-INF/encryption.xml` (DRM) are skipped: such a book has
//! metadata but no text.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::books::{self, DocMeta};
use crate::xml::{self, Element, TextBuf};
use crate::zipread::{self, Zip};

/// Bytes read of a container, OPF or encryption document.
const MAX_XML: u64 = 4 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct Epub {
    pub meta: DocMeta,
    pub text: Option<String>,
}

/// Read the EPUB at `path`, with at most `max_text` bytes of text. None if
/// it is not an EPUB this can read (no container, no OPF).
pub fn read(path: &Path, max_text: usize) -> Option<Epub> {
    let mut zip = Zip::open(path)?;
    let container = xml::parse(&xml::decode(&zip.read("META-INF/container.xml", MAX_XML)?))?;
    let opf_path = opf_path(&container)?;
    let opf = xml::parse(&xml::decode(&zip.read(&opf_path, MAX_XML)?))?;
    let package = opf.child("package")?;

    let meta = metadata(package);
    let encrypted = encrypted(&mut zip);
    let base = match opf_path.rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/"),
        None => String::new(),
    };
    let mut buf = TextBuf::new(max_text);
    for chapter in spine(package, &base) {
        if buf.full {
            break;
        }
        if encrypted.contains(&chapter) {
            continue;
        }
        let Some(bytes) = zip.read(&chapter, zipread::MAX_ENTRY) else {
            continue;
        };
        buf.paragraph();
        xml::html_text(&xml::decode(&bytes), &mut buf);
    }
    let text = buf.into_string();
    Some(Epub {
        meta,
        text: (!text.trim().is_empty()).then_some(text),
    })
}

/// The OPF's path in the zip: the first rootfile of the package type, else
/// the first rootfile.
fn opf_path(container: &Element) -> Option<String> {
    let mut rootfiles = Vec::new();
    container.descendants("rootfile", &mut rootfiles);
    let rootfile = rootfiles
        .iter()
        .find(|r| r.attr("media-type") == Some("application/oebps-package+xml"))
        .or_else(|| rootfiles.first())?;
    let p = rootfile.attr("full-path")?.trim();
    resolve("", p)
}

/// Resolve `href` (a relative URL: percent-encoded, maybe with a fragment)
/// against the directory `base` (empty or ending in `/`) to a zip entry
/// name. None if it leaves the archive's root or is absolute.
pub(crate) fn resolve(base: &str, href: &str) -> Option<String> {
    let href = href.split(['#', '?']).next()?;
    if href.is_empty() || href.starts_with('/') || href.contains("://") {
        return None;
    }
    let href = percent_decode(href);
    let mut parts: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
    for seg in href.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = b
                .get(i + 1..i + 3)
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The entries `META-INF/encryption.xml` lists as encrypted (DRM, or
/// obfuscated fonts).
fn encrypted(zip: &mut Zip) -> HashSet<String> {
    let mut out = HashSet::new();
    let Some(bytes) = zip.read("META-INF/encryption.xml", MAX_XML) else {
        return out;
    };
    let Some(doc) = xml::parse(&xml::decode(&bytes)) else {
        return out;
    };
    let mut refs = Vec::new();
    doc.descendants("cipherreference", &mut refs);
    out.extend(
        refs.iter()
            .filter_map(|r| resolve("", r.attr("uri")?.trim())),
    );
    out
}

/// The chapters of the spine, in reading order, as zip entry names:
/// the XHTML (or HTML) documents it lists.
fn spine(package: &Element, base: &str) -> Vec<String> {
    let mut items: HashMap<&str, (&str, Option<&str>)> = HashMap::new();
    if let Some(manifest) = package.child("manifest") {
        for item in manifest.children_named("item") {
            if let (Some(id), Some(href)) = (item.attr("id"), item.attr("href")) {
                items.entry(id).or_insert((href, item.attr("media-type")));
            }
        }
    }
    let Some(spine) = package.child("spine") else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    spine
        .children_named("itemref")
        .filter_map(|r| {
            let (href, media) = items.get(r.attr("idref")?)?;
            let html = match media {
                Some(m) => {
                    let m = m.split(';').next().unwrap_or("").trim();
                    m.eq_ignore_ascii_case("application/xhtml+xml")
                        || m.eq_ignore_ascii_case("text/html")
                }
                None => {
                    let h = href.to_ascii_lowercase();
                    h.ends_with(".xhtml") || h.ends_with(".html") || h.ends_with(".htm")
                }
            };
            if !html {
                return None;
            }
            resolve(base, href)
        })
        .filter(|p| seen.insert(p.clone()))
        .collect()
}

/// The Dublin Core elements of the OPF's metadata, including those of an
/// OPF 1-style `dc-metadata` group.
fn dc_elements(package: &Element) -> Vec<&Element> {
    let Some(md) = package.child("metadata") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for c in md.children() {
        if c.name == "dc-metadata" || c.name == "x-metadata" {
            out.extend(c.children());
        } else {
            out.push(c);
        }
    }
    out
}

/// EPUB 3 refinements: `<meta refines="#id" property="p">value</meta>`,
/// by id, then property.
fn refinements<'a>(elements: &[&'a Element]) -> HashMap<&'a str, Vec<(&'a str, String)>> {
    let mut out: HashMap<&str, Vec<(&str, String)>> = HashMap::new();
    for m in elements.iter().filter(|e| e.name == "meta") {
        if let (Some(id), Some(prop), Some(v)) =
            (m.attr("refines"), m.attr("property"), m.clean_text())
        {
            out.entry(id.trim().trim_start_matches('#'))
                .or_default()
                .push((prop.trim(), v));
        }
    }
    out
}

fn metadata(package: &Element) -> DocMeta {
    let elements = dc_elements(package);
    let refined = refinements(&elements);
    // What an element's refinements say about it, by property: all values.
    let refine_all = |e: &Element, prop: &str| -> Vec<String> {
        e.attr("id")
            .and_then(|id| refined.get(id.trim()))
            .into_iter()
            .flatten()
            .filter(|(p, _)| *p == prop)
            .map(|(_, v)| v.clone())
            .collect()
    };
    let refine = |e: &Element, prop: &str| refine_all(e, prop).into_iter().next();
    let named = |name: &'static str| elements.iter().copied().filter(move |e| e.name == name);

    let mut m = DocMeta::default();

    let titles: Vec<&Element> = named("title").collect();
    let title = titles
        .iter()
        .find(|t| refine(t, "title-type").as_deref() == Some("main"))
        .or_else(|| titles.first());
    m.title = title.and_then(|t| books::field(&t.text()));

    // Authors: creators without a role, or with the role `aut`.
    for c in named("creator") {
        // EPUB 2's role, and any EPUB 3 refines: one may have several.
        let mut roles = refine_all(c, "role");
        roles.extend(c.attr("role").map(str::to_string));
        if roles.is_empty() || roles.iter().any(|r| r.trim().eq_ignore_ascii_case("aut")) {
            books::push_unique(&mut m.authors, books::field(&c.text()));
        }
    }

    m.language = named("language").find_map(|e| books::field(&e.text()));
    m.publisher = named("publisher").find_map(|e| books::field(&e.text()));

    // Publication date: EPUB 2 says what a date is (`opf:event`); EPUB 3's
    // `dc:date` is the publication date. Creation and modification dates
    // are not when a book was published.
    let rank = |e: &Element| match e.attr("event").map(|v| v.trim().to_ascii_lowercase()) {
        Some(ev) if ev == "publication" => Some(0),
        None => Some(1),
        Some(ev) if ev == "original-publication" => Some(2),
        Some(_) => None,
    };
    let mut dates: Vec<(u8, &Element)> =
        named("date").filter_map(|e| Some((rank(e)?, e))).collect();
    dates.sort_by_key(|(r, _)| *r);
    m.published = dates.iter().find_map(|(_, e)| books::published(&e.text()));

    // Identifiers: the first that is an ISBN, and the package's own
    // (`unique-identifier`) if that is not one. Without a unique identifier
    // to go by, the first that is not an ISBN is its own.
    let unique = package.attr("unique-identifier").map(str::trim);
    // The unique identifier, if found: None inside when it is an ISBN.
    let mut own: Option<Option<String>> = None;
    let mut first_other = None;
    for e in named("identifier") {
        let Some(value) = books::field(&e.text()) else {
            continue;
        };
        let scheme = e
            .attr("scheme")
            .map(str::to_string)
            .or_else(|| refine(e, "identifier-type"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        // A bare ten-digit number may pass the check by chance: only as an
        // ISBN when said to be one (ONIX codes 02 and 15 are ISBNs).
        let labelled = scheme.contains("isbn")
            || scheme == "02"
            || scheme == "15"
            || value.to_ascii_lowercase().contains("isbn");
        let isbn = books::isbn(&value).filter(|i| labelled || i.len() == 13);
        let is_unique = unique.is_some() && e.attr("id").map(str::trim) == unique;
        if is_unique && own.is_none() {
            own = Some(isbn.is_none().then(|| value.clone()));
        }
        match isbn {
            Some(i) => {
                if m.isbn.is_none() {
                    m.isbn = Some(i);
                }
            }
            None => {
                if first_other.is_none() {
                    first_other = Some(value);
                }
            }
        }
    }
    m.identifier = own.unwrap_or(first_other);

    for s in named("subject") {
        books::push_unique(&mut m.subjects, books::field(&s.text()));
    }

    m.description = named("description").find_map(|e| description(&e.text()));
    m
}

/// A description as plain text: often HTML, escaped in the OPF.
fn description(s: &str) -> Option<String> {
    let has_tags = s
        .match_indices('<')
        .any(|(i, _)| s[i + 1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/'));
    let text = if has_tags {
        xml::fragment_text(s, books::MAX_DESCRIPTION)
    } else {
        let mut buf = TextBuf::new(books::MAX_DESCRIPTION);
        buf.text(s, false);
        buf.into_string()
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::zipread::tests::zip_of;

    pub(crate) const CONTAINER: &str = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

    /// A made-up EPUB 3 book.
    pub(crate) fn epub3() -> Vec<u8> {
        epub3_with(&[])
    }

    /// `epub3` with its chapters encrypted (DRM): metadata, no text.
    pub(crate) fn epub3_drm() -> Vec<u8> {
        epub3_with(&[("META-INF/encryption.xml", ENCRYPTION.as_bytes())])
    }

    const ENCRYPTION: &str = r#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container"
  xmlns:enc="http://www.w3.org/2001/04/xmlenc#">
 <enc:EncryptedData><enc:CipherData>
  <enc:CipherReference URI="OEBPS/text/ch1.xhtml"/>
 </enc:CipherData></enc:EncryptedData>
 <enc:EncryptedData><enc:CipherData>
  <enc:CipherReference URI="OEBPS/text/chapter%202.xhtml"/>
 </enc:CipherData></enc:EncryptedData>
</encryption>"#;

    /// `epub3` with more entries.
    fn epub3_with(more: &[(&str, &[u8])]) -> Vec<u8> {
        let opf = r##"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:uuid:0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0</dc:identifier>
    <dc:identifier id="isbn">urn:isbn:978-3-16-148410-0</dc:identifier>
    <dc:title id="sub">A Subtitle</dc:title>
    <dc:title id="main">The Lighthouse Keeper</dc:title>
    <meta refines="#main" property="title-type">main</meta>
    <meta refines="#sub" property="title-type">subtitle</meta>
    <dc:creator id="c1">Ada Quill</dc:creator>
    <meta refines="#c1" property="role" scheme="marc:relators">aut</meta>
    <dc:creator id="c2">Ivo Brush</dc:creator>
    <meta refines="#c2" property="role" scheme="marc:relators">ill</meta>
    <dc:creator id="c3">Lu Both</dc:creator>
    <meta refines="#c3" property="role" scheme="marc:relators">ill</meta>
    <meta refines="#c3" property="role" scheme="marc:relators">AUT</meta>
    <dc:language>en</dc:language>
    <dc:publisher>Harbour Press</dc:publisher>
    <dc:date>2014-03-09T00:00:00Z</dc:date>
    <meta property="dcterms:modified">2020-01-01T10:00:00Z</meta>
    <dc:subject>Fiction</dc:subject>
    <dc:subject>Sea stories</dc:subject>
    <dc:description>&lt;p&gt;A keeper &amp;amp; his &lt;em&gt;light&lt;/em&gt;.&lt;/p&gt;</dc:description>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="c2" href="text/chapter%202.xhtml" media-type="Application/XHTML+XML; charset=utf-8"/>
    <item id="c1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="img" href="images/cover.jpg" media-type="image/jpeg"/>
    <item id="css" href="../style.css" media-type="text/css"/>
  </manifest>
  <spine>
    <itemref idref="c1"/>
    <itemref idref="img"/>
    <itemref idref="c2"/>
    <itemref idref="missing"/>
  </spine>
</package>"##;
        let ch1 = r#"<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>One</title></head>
<body><h1>Chapter One</h1><p>The lamp was lit at dusk.</p></body></html>"#;
        let ch2 = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
<h1>Chapter Two</h1><p>Fog rolled&#160;in.</p></body></html>"#;
        let mut entries: Vec<(&str, &[u8])> = vec![
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/text/ch1.xhtml", ch1.as_bytes()),
            ("OEBPS/text/chapter 2.xhtml", ch2.as_bytes()),
            (
                "OEBPS/nav.xhtml",
                b"<html><body><nav>Contents</nav></body></html>",
            ),
        ];
        entries.extend_from_slice(more);
        zip_of(&entries)
    }

    fn read_bytes(name: &str, bytes: &[u8], max: usize) -> Option<Epub> {
        let dir = crate::store::tests::temp_dir(name);
        let p = dir.join("book.epub");
        std::fs::write(&p, bytes).unwrap();
        read(&p, max)
    }

    #[test]
    fn epub3_text_in_spine_order_and_metadata() {
        let e = read_bytes("epub-3", &epub3(), 1 << 20).unwrap();
        assert_eq!(
            e.text.as_deref(),
            Some("Chapter One\n\nThe lamp was lit at dusk.\n\nChapter Two\n\nFog rolled\u{a0}in.")
        );
        assert_eq!(
            e.meta,
            DocMeta {
                title: Some("The Lighthouse Keeper".into()),
                authors: vec!["Ada Quill".into(), "Lu Both".into()],
                language: Some("en".into()),
                publisher: Some("Harbour Press".into()),
                published: Some("2014-03-09".into()),
                isbn: Some("9783161484100".into()),
                identifier: Some("urn:uuid:0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0".into()),
                subjects: vec!["Fiction".into(), "Sea stories".into()],
                description: Some("A keeper & his light.".into()),
                created: None,
                modified: None,
            }
        );
        // Text is capped.
        let e = read_bytes("epub-3-cap", &epub3(), 20).unwrap();
        assert_eq!(e.text.as_deref(), Some("Chapter One\n\nThe lam"));
    }

    #[test]
    fn epub2_metadata() {
        let opf = r#"<?xml version="1.0"?>
<package version="2.0" xmlns="http://www.idpf.org/2007/opf" unique-identifier="BookId">
 <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
  <dc:title>Old Roads</dc:title>
  <dc:creator opf:role="aut" opf:file-as="Penn, Mara">Mara Penn</dc:creator>
  <dc:creator opf:role="edt">Some Editor</dc:creator>
  <dc:creator>Tom Ink</dc:creator>
  <dc:date opf:event="modification">2011-05-01</dc:date>
  <dc:date opf:event="publication">1998</dc:date>
  <dc:identifier id="BookId" opf:scheme="ISBN">0-306-40615-2</dc:identifier>
  <dc:identifier opf:scheme="calibre">1234567890</dc:identifier>
  <dc:description>Plain   text, 1 &lt; 2.</dc:description>
 </metadata>
 <manifest><item id="a" href="a.html" media-type="text/html"/></manifest>
 <spine toc="ncx"><itemref idref="a"/></spine>
</package>"#;
        let container = CONTAINER.replace("OEBPS/content.opf", "content.opf");
        let bytes = zip_of(&[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container.as_bytes()),
            ("content.opf", opf.as_bytes()),
            (
                "a.html",
                b"<html><body><p>Dust and milestones.</p></body></html>",
            ),
        ]);
        let e = read_bytes("epub-2", &bytes, 1 << 20).unwrap();
        assert_eq!(e.text.as_deref(), Some("Dust and milestones."));
        let m = e.meta;
        assert_eq!(m.title.as_deref(), Some("Old Roads"));
        assert_eq!(m.authors, ["Mara Penn", "Tom Ink"]);
        assert_eq!(m.published.as_deref(), Some("1998"));
        assert_eq!(m.date(), None);
        assert_eq!(m.isbn.as_deref(), Some("0306406152"));
        // Its own identifier is the ISBN: the tool's number (not an ISBN,
        // though its check digit happens to fit) is not its own.
        assert_eq!(m.identifier, None);
        assert_eq!(m.description.as_deref(), Some("Plain text, 1 < 2."));
    }

    #[test]
    fn encrypted_chapters_give_no_text() {
        let bytes = epub3_drm();
        let e = read_bytes("epub-drm", &bytes, 1 << 20).unwrap();
        assert_eq!(e.text, None);
        assert_eq!(e.meta.title.as_deref(), Some("The Lighthouse Keeper"));
    }

    #[test]
    fn the_own_identifier_and_isbn_in_any_order() {
        let opf = |unique: &str| {
            format!(
                r#"<package unique-identifier="{unique}"><metadata>
                <dc:identifier id="tool" opf:scheme="calibre">1234567890</dc:identifier>
                <dc:identifier id="uuid">urn:uuid:a1b2</dc:identifier>
                <dc:identifier id="isbn">9783161484100</dc:identifier>
                </metadata></package>"#
            )
        };
        let meta =
            |unique: &str| metadata(xml::parse(&opf(unique)).unwrap().child("package").unwrap());
        let m = meta("uuid");
        assert_eq!(
            (m.identifier.as_deref(), m.isbn.as_deref()),
            (Some("urn:uuid:a1b2"), Some("9783161484100"))
        );
        // Its unique identifier is the ISBN: it has none besides.
        assert_eq!(meta("isbn").identifier, None);
        // Without a unique identifier to go by: the first other one.
        assert_eq!(meta("none").identifier.as_deref(), Some("1234567890"));
    }

    #[test]
    fn malformed_books_give_nothing_and_never_panic() {
        assert!(read_bytes("epub-bad-1", b"PK\x03\x04garbage", 100).is_none());
        let no_container = zip_of(&[("mimetype", b"application/epub+zip")]);
        assert!(read_bytes("epub-bad-2", &no_container, 100).is_none());
        let bad_opf = zip_of(&[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OEBPS/content.opf", b"<package><metadata><dc:title>Half"),
        ]);
        let e = read_bytes("epub-bad-3", &bad_opf, 100).unwrap();
        assert_eq!(e.meta.title.as_deref(), Some("Half"));
        assert_eq!(e.text, None);
        // A spine entry that escapes the archive is ignored.
        assert_eq!(resolve("OEBPS/", "../../etc/passwd"), None);
        assert_eq!(resolve("OEBPS/", "/abs.xhtml"), None);
        assert_eq!(
            resolve("OEBPS/", "a/../b%20c.xhtml#x").as_deref(),
            Some("OEBPS/b c.xhtml")
        );
    }
}
