//! Office documents: Office Open XML (DOCX, XLSX, PPTX and their templates
//! and macro-enabled variants) and OpenDocument (ODT, ODS, ODP, …). Both
//! are zips of XML parts: their text, and the metadata of their core
//! properties (`docProps/core.xml`) or `meta.xml`. The legacy binary
//! formats (DOC, XLS, PPT) are not read.
//!
//! Also what type such a zip is (`sniff`): `infer` looks only at the first
//! entries' names, so it takes an OOXML template for a document and an
//! OpenDocument template for its document type, and misses files whose
//! entries come in another order.

use std::collections::HashMap;
use std::path::Path;

use crate::books::{self, DocMeta};
use crate::epub::resolve;
use crate::xml::{self, Ev, TextBuf};
use crate::zipread::{self, Zip};

/// Bytes read of a small part: relationships, content types, metadata,
/// a workbook's or presentation's list of sheets or slides.
const MAX_XML: u64 = 4 * 1024 * 1024;

const ODF: &str = "application/vnd.oasis.opendocument.";

/// Which application's documents.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Family {
    Word,
    Sheet,
    Slides,
    OpenDocument,
}

/// The content types of OOXML main parts, the type of a file whose main
/// part is one, and its family (None: one this does not read).
const OOXML: &[(&str, &str, Option<Family>)] = &[
    (
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some(Family::Word),
    ),
    (
        "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.template",
        Some(Family::Word),
    ),
    (
        "application/vnd.ms-word.document.macroEnabled.main+xml",
        "application/vnd.ms-word.document.macroEnabled.12",
        Some(Family::Word),
    ),
    (
        "application/vnd.ms-word.template.macroEnabledTemplate.main+xml",
        "application/vnd.ms-word.template.macroEnabled.12",
        Some(Family::Word),
    ),
    (
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some(Family::Sheet),
    ),
    (
        "application/vnd.openxmlformats-officedocument.spreadsheetml.template.main+xml",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.template",
        Some(Family::Sheet),
    ),
    (
        "application/vnd.ms-excel.sheet.macroEnabled.main+xml",
        "application/vnd.ms-excel.sheet.macroEnabled.12",
        Some(Family::Sheet),
    ),
    (
        "application/vnd.ms-excel.template.macroEnabled.main+xml",
        "application/vnd.ms-excel.template.macroEnabled.12",
        Some(Family::Sheet),
    ),
    // XLSB: binary parts in a zip.
    (
        "application/vnd.ms-excel.sheet.binary.macroEnabled.main",
        "application/vnd.ms-excel.sheet.binary.macroEnabled.12",
        None,
    ),
    (
        "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Some(Family::Slides),
    ),
    (
        "application/vnd.openxmlformats-officedocument.presentationml.template.main+xml",
        "application/vnd.openxmlformats-officedocument.presentationml.template",
        Some(Family::Slides),
    ),
    (
        "application/vnd.openxmlformats-officedocument.presentationml.slideshow.main+xml",
        "application/vnd.openxmlformats-officedocument.presentationml.slideshow",
        Some(Family::Slides),
    ),
    (
        "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml",
        "application/vnd.ms-powerpoint.presentation.macroEnabled.12",
        Some(Family::Slides),
    ),
    (
        "application/vnd.ms-powerpoint.slideshow.macroEnabled.main+xml",
        "application/vnd.ms-powerpoint.slideshow.macroEnabled.12",
        Some(Family::Slides),
    ),
    (
        "application/vnd.ms-powerpoint.template.macroEnabled.main+xml",
        "application/vnd.ms-powerpoint.template.macroEnabled.12",
        Some(Family::Slides),
    ),
];

/// The family of documents of type `mime`, if this reads them.
pub fn family(mime: &str) -> Option<Family> {
    if mime.starts_with(ODF) {
        return Some(Family::OpenDocument);
    }
    OOXML
        .iter()
        .find(|(_, m, _)| m.eq_ignore_ascii_case(mime))
        .and_then(|(_, _, f)| *f)
}

/// Whether a file `infer` typed as `mime` may be an Office document of
/// another type than that: any zip, or one it took for an Office document.
pub fn may_refine(mime: &str) -> bool {
    mime == "application/zip"
        || mime.starts_with(ODF)
        || mime.starts_with("application/vnd.openxmlformats-officedocument.")
}

/// The type of the zip at `path` if it is an Office document: an
/// OpenDocument's `mimetype` entry, or the content type its
/// `[Content_Types].xml` gives the main part of an OOXML package.
pub fn sniff(path: &Path) -> Option<String> {
    let mut zip = Zip::open(path)?;
    if let Some(m) = zip.read("mimetype", 256) {
        let m = String::from_utf8(m).ok()?;
        let m = m.trim();
        let ok = m.len() <= 100
            && m.strip_prefix(ODF).is_some_and(|rest| {
                !rest.is_empty()
                    && rest
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-+.".contains(&b))
            });
        return ok.then(|| m.to_string());
    }
    let types = xml::parse(&xml::decode(&zip.read("[Content_Types].xml", MAX_XML)?))?;
    let mut overrides = Vec::new();
    types.descendants("override", &mut overrides);
    let main = main_part(&mut zip);
    let type_of = |o: &xml::Element| -> Option<&'static str> {
        let ct = o.attr("contenttype")?.trim();
        OOXML
            .iter()
            .find(|(c, _, _)| c.eq_ignore_ascii_case(ct))
            .map(|(_, m, _)| *m)
    };
    // The main part's type: its override, else the default for its
    // extension (as OPC has it). Without a main part to go by, the first
    // known override.
    let named = main.as_deref().and_then(|main| {
        let part = overrides.iter().find(|o| {
            o.attr("partname")
                .is_some_and(|p| p.trim().trim_start_matches('/').eq_ignore_ascii_case(main))
        });
        match part {
            Some(o) => type_of(o),
            None => {
                let ext = main.rsplit_once('.')?.1;
                let mut defaults = Vec::new();
                types.descendants("default", &mut defaults);
                defaults
                    .iter()
                    .find(|d| {
                        d.attr("extension")
                            .is_some_and(|e| e.trim().eq_ignore_ascii_case(ext))
                    })
                    .and_then(|d| type_of(d))
            }
        }
    });
    named
        .or_else(|| overrides.iter().find_map(|o| type_of(o)))
        .map(str::to_string)
}

/// A relationship of a package part: its type (the last segment of the
/// type URI, e.g. `officeDocument`) and target part.
struct Rel {
    id: String,
    kind: String,
    target: String,
}

/// The relationships of part `part` (`""` for the package's own), targets
/// resolved to entry names. External targets are left out.
fn rels(zip: &mut Zip, part: &str) -> Vec<Rel> {
    let (dir, name) = match part.rsplit_once('/') {
        Some((d, n)) => (format!("{d}/"), n),
        None => (String::new(), part),
    };
    let path = format!("{dir}_rels/{name}.rels");
    let Some(doc) = zip
        .read(&path, MAX_XML)
        .and_then(|b| xml::parse(&xml::decode(&b)))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    doc.descendants("relationship", &mut out);
    out.iter()
        .filter(|r| {
            !r.attr("targetmode")
                .is_some_and(|m| m.trim().eq_ignore_ascii_case("external"))
        })
        .filter_map(|r| {
            let target = r.attr("target")?.trim();
            let target = match target.strip_prefix('/') {
                Some(abs) => resolve("", abs)?,
                None => resolve(&dir, target)?,
            };
            Some(Rel {
                id: r.attr("id").unwrap_or_default().trim().to_string(),
                kind: r
                    .attr("type")?
                    .trim()
                    .rsplit('/')
                    .next()?
                    .to_ascii_lowercase(),
                target,
            })
        })
        .collect()
}

/// The main part of an OOXML package, as its relationships name it.
fn main_part(zip: &mut Zip) -> Option<String> {
    rels(zip, "")
        .into_iter()
        .find(|r| r.kind == "officedocument")
        .map(|r| r.target)
}

#[derive(Debug, Default)]
pub struct Office {
    pub meta: DocMeta,
    pub text: Option<String>,
}

/// Read the Office document at `path`, of `family`, with at most `max_text`
/// bytes of text. None if it is no zip.
pub fn read(path: &Path, family: Family, max_text: usize) -> Option<Office> {
    let mut zip = Zip::open(path)?;
    let mut buf = TextBuf::new(max_text);
    // Metadata first: the small parts are read before the body parts can
    // use up the archive's inflate budget.
    let meta = if family == Family::OpenDocument {
        let encrypted = odf_encrypted(&mut zip);
        let meta = if encrypted.iter().any(|e| e == "meta.xml") {
            DocMeta::default()
        } else {
            zip.read("meta.xml", MAX_XML)
                .map(|b| odf_meta(&xml::decode(&b)))
                .unwrap_or_default()
        };
        if !encrypted.iter().any(|e| e == "content.xml")
            && let Some(b) = zip.read("content.xml", zipread::MAX_ENTRY)
        {
            xml_text(&xml::decode(&b), &ODF_TEXT, &mut buf);
        }
        meta
    } else {
        let rels = rels(&mut zip, "");
        let target = |kind: &str| {
            rels.iter()
                .find(|r| r.kind == kind)
                .map(|r| r.target.clone())
        };
        let main = target("officedocument");
        let core = target("core-properties").unwrap_or_else(|| "docProps/core.xml".to_string());
        let meta = zip
            .read(&core, MAX_XML)
            .map(|b| ooxml_meta(&xml::decode(&b)))
            .unwrap_or_default();
        match family {
            Family::Word => word_text(&mut zip, main, &mut buf),
            Family::Sheet => sheet_text(&mut zip, main, &mut buf),
            _ => slides_text(&mut zip, main, &mut buf),
        }
        meta
    };
    let text = buf.into_string();
    Some(Office {
        meta,
        text: (!text.trim().is_empty()).then_some(text),
    })
}

/// The entries an OpenDocument's manifest lists as encrypted (a password
/// protected document): ciphertext, not XML.
fn odf_encrypted(zip: &mut Zip) -> Vec<String> {
    let Some(doc) = zip
        .read("META-INF/manifest.xml", MAX_XML)
        .and_then(|b| xml::parse(&xml::decode(&b)))
    else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    doc.descendants("file-entry", &mut entries);
    entries
        .iter()
        .filter(|e| e.child("encryption-data").is_some())
        .filter_map(|e| {
            Some(
                e.attr("full-path")?
                    .trim()
                    .trim_start_matches('/')
                    .to_string(),
            )
        })
        .collect()
}

/// How to read the text of a part.
struct Rules {
    /// Only text in elements of this name is read (OOXML's `w:t`, `a:t`,
    /// OpenDocument's `office:body`); None: all text.
    only_in: Option<&'static str>,
    /// Elements whose content is left out.
    skip: &'static [&'static str],
}

/// WordprocessingML and DrawingML: text runs are `t` elements. Left out:
/// the fallback of alternate content (a text box's copy for older
/// readers), phonetic guides, fields (slide numbers, dates), and text a
/// tracked move took away (it is read where it went, `w:moveTo`; deleted
/// text is `w:delText`, never read).
const OOXML_TEXT: Rules = Rules {
    only_in: Some("t"),
    skip: &["fallback", "rph", "fld", "movefrom"],
};

/// OpenDocument's `content.xml`: the text of its body, but not tracked
/// deletions, comments or embedded binary data (base64).
const ODF_TEXT: Rules = Rules {
    only_in: Some("body"),
    skip: &[
        "binary-data",
        "tracked-changes",
        "annotation",
        "forms",
        "scripts",
        "font-face-decls",
        "automatic-styles",
        "sequence-decls",
        "variable-decls",
        "user-field-decls",
    ],
};

/// Append the text of an XML part to `buf` by `rules`: paragraphs (`p`,
/// `h`) as paragraphs, a table's cells apart and its rows as lines.
fn xml_text(doc: &str, rules: &Rules, buf: &mut TextBuf) {
    // Depth inside a skipped element, inside text elements, and inside
    // table cells.
    let (mut skip, mut text, mut cells) = (0usize, 0usize, 0usize);
    let brk = |name: &str, cells: usize, buf: &mut TextBuf| match name {
        "p" | "h" if cells > 0 => buf.space(),
        "p" | "h" | "tbl" | "table" => buf.paragraph(),
        "tr" | "table-row" => buf.line(),
        "tc" | "table-cell" | "covered-table-cell" => buf.space(),
        _ => {}
    };
    xml::walk(doc, |ev| {
        match ev {
            Ev::Start(tag) => {
                if skip > 0 || rules.skip.contains(&tag.name) {
                    skip += 1;
                    return true;
                }
                match tag.name {
                    "br" | "cr" | "line-break" => buf.line(),
                    "tab" | "ptab" | "s" => buf.space(),
                    "tc" | "table-cell" | "covered-table-cell" => cells += 1,
                    n if Some(n) == rules.only_in => text += 1,
                    _ => {}
                }
                brk(tag.name, cells, buf);
            }
            Ev::End(name) => {
                if skip > 0 {
                    skip -= 1;
                    return true;
                }
                match name {
                    "tc" | "table-cell" | "covered-table-cell" => cells = cells.saturating_sub(1),
                    n if Some(n) == rules.only_in => text = text.saturating_sub(1),
                    _ => {}
                }
                brk(name, cells, buf);
            }
            Ev::Text(t) => {
                if skip == 0 && (rules.only_in.is_none() || text > 0) {
                    buf.text(t, false);
                }
            }
        }
        !buf.full
    });
}

/// A part's text by `rules`, as a paragraph of its own.
fn part_text(zip: &mut Zip, part: &str, rules: &Rules, buf: &mut TextBuf) {
    if buf.full {
        return;
    }
    if let Some(b) = zip.read(part, zipread::MAX_ENTRY) {
        buf.paragraph();
        xml_text(&xml::decode(&b), rules, buf);
    }
}

/// A Word document's body, then its footnotes, endnotes, headers and
/// footers.
fn word_text(zip: &mut Zip, main: Option<String>, buf: &mut TextBuf) {
    let main = main.unwrap_or_else(|| "word/document.xml".to_string());
    let rels = rels(zip, &main);
    part_text(zip, &main, &OOXML_TEXT, buf);
    for kind in ["footnotes", "endnotes", "header", "footer"] {
        let mut parts: Vec<&str> = rels
            .iter()
            .filter(|r| r.kind == kind)
            .map(|r| r.target.as_str())
            .collect();
        parts.sort_by_key(|p| numbered(p));
        parts.dedup();
        for p in parts {
            part_text(zip, p, &OOXML_TEXT, buf);
        }
    }
}

/// A part name's number, for ordering `slide2.xml` before `slide10.xml`.
fn numbered(name: &str) -> (String, u64) {
    let stem = name.strip_suffix(".xml").unwrap_or(name);
    let digits = stem.len() - stem.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (head, n) = stem.split_at(stem.len() - digits);
    (head.to_string(), n.parse().unwrap_or(0))
}

/// The parts that a part's list (`sldIdLst`, `sheets`) names by
/// relationship id, in its order: elements `item` of `part`, with their
/// `name` attribute (if any).
fn listed(zip: &mut Zip, part: &str, item: &str) -> Vec<(String, Option<String>)> {
    let rels: HashMap<String, String> = rels(zip, part)
        .into_iter()
        .map(|r| (r.id, r.target))
        .collect();
    let Some(doc) = zip
        .read(part, MAX_XML)
        .and_then(|b| xml::parse(&xml::decode(&b)))
    else {
        return Vec::new();
    };
    let mut items = Vec::new();
    doc.descendants(item, &mut items);
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    for i in items {
        // `r:id`; a slide's own `id` has the same name without its prefix.
        let target = i
            .attrs
            .iter()
            .filter(|(k, _)| k == "id")
            .find_map(|(_, v)| rels.get(v.trim()));
        if let Some(t) = target
            && !out.iter().any(|(p, _)| p == t)
        {
            out.push((t.clone(), i.attr("name").and_then(books::field)));
        }
    }
    out
}

/// The entries `dir/prefixN.xml`, by number: the parts of a package whose
/// list could not be read.
fn by_number(zip: &Zip, dir: &str, prefix: &str) -> Vec<String> {
    let mut parts: Vec<String> = zip
        .names()
        .filter(|n| {
            n.strip_prefix(dir)
                .and_then(|n| n.strip_prefix(prefix))
                .and_then(|n| n.strip_suffix(".xml"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(str::to_string)
        .collect();
    parts.sort_by_key(|p| numbered(p));
    parts
}

/// A presentation's slides in order, each followed by its notes.
fn slides_text(zip: &mut Zip, main: Option<String>, buf: &mut TextBuf) {
    let main = main.unwrap_or_else(|| "ppt/presentation.xml".to_string());
    let mut slides: Vec<String> = listed(zip, &main, "sldid")
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    if slides.is_empty() {
        slides = by_number(zip, "ppt/slides/", "slide");
    }
    for slide in slides {
        if buf.full {
            return;
        }
        part_text(zip, &slide, &OOXML_TEXT, buf);
        let notes = rels(zip, &slide)
            .into_iter()
            .find(|r| r.kind == "notesslide");
        if let Some(n) = notes {
            part_text(zip, &n.target, &OOXML_TEXT, buf);
        }
    }
}

/// A workbook's sheets in order, each its name and then the strings of its
/// cells: rows as lines, cells apart. Numbers are left out.
fn sheet_text(zip: &mut Zip, main: Option<String>, buf: &mut TextBuf) {
    let main = main.unwrap_or_else(|| "xl/workbook.xml".to_string());
    let shared = rels(zip, &main)
        .into_iter()
        .find(|r| r.kind == "sharedstrings")
        .map(|r| r.target)
        .unwrap_or_else(|| "xl/sharedStrings.xml".to_string());
    let shared = zip
        .read(&shared, zipread::MAX_ENTRY)
        .map(|b| shared_strings(&xml::decode(&b)))
        .unwrap_or_default();
    let mut sheets = listed(zip, &main, "sheet");
    if sheets.is_empty() {
        sheets = by_number(zip, "xl/worksheets/", "sheet")
            .into_iter()
            .map(|p| (p, None))
            .collect();
    }
    for (sheet, name) in sheets {
        if buf.full {
            return;
        }
        let Some(b) = zip.read(&sheet, zipread::MAX_ENTRY) else {
            continue;
        };
        buf.paragraph();
        if let Some(n) = name {
            buf.text(&n, false);
            buf.paragraph();
        }
        cells_text(&xml::decode(&b), &shared, buf);
    }
}

/// The strings of a workbook's shared string table, in order.
fn shared_strings(doc: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    let (mut text, mut skip) = (0usize, 0usize);
    xml::walk(doc, |ev| {
        match ev {
            Ev::Start(tag) => match tag.name {
                _ if skip > 0 => skip += 1,
                "rph" | "phoneticpr" => skip += 1,
                "si" => cur = Some(String::new()),
                "t" => text += 1,
                _ => {}
            },
            Ev::End(name) => match name {
                _ if skip > 0 => skip -= 1,
                "si" => out.push(cur.take().unwrap_or_default()),
                "t" => text = text.saturating_sub(1),
                _ => {}
            },
            Ev::Text(t) => {
                if let Some(c) = cur.as_mut()
                    && text > 0
                    && skip == 0
                {
                    c.push_str(t);
                }
            }
        }
        true
    });
    out
}

/// Append the strings of a worksheet's cells to `buf`: shared, inline and
/// formula results.
fn cells_text(doc: &str, shared: &[String], buf: &mut TextBuf) {
    /// A cell that holds a string: shared (its index in `v`), inline (in
    /// `is`'s `t`), or a formula's result (in `v`).
    #[derive(Clone, Copy, PartialEq)]
    enum Cell {
        Shared,
        Inline,
        Str,
    }
    // The open cell's type (None: not a string) and value.
    let mut kind: Option<Cell> = None;
    let mut value = String::new();
    let (mut in_v, mut in_t, mut skip) = (0usize, 0usize, 0usize);
    xml::walk(doc, |ev| {
        match ev {
            Ev::Start(tag) => match tag.name {
                _ if skip > 0 => skip += 1,
                "rph" => skip += 1,
                "row" => buf.line(),
                "c" => {
                    kind = match tag.attr("t").as_deref().map(str::trim) {
                        Some("s") => Some(Cell::Shared),
                        Some("inlineStr") => Some(Cell::Inline),
                        Some("str") => Some(Cell::Str),
                        _ => None,
                    };
                    value.clear();
                }
                "v" => in_v += 1,
                "t" => in_t += 1,
                _ => {}
            },
            Ev::End(name) => match name {
                _ if skip > 0 => skip -= 1,
                "v" => in_v = in_v.saturating_sub(1),
                "t" => in_t = in_t.saturating_sub(1),
                "c" => {
                    let s = match kind.take() {
                        Some(Cell::Shared) => value
                            .trim()
                            .parse::<usize>()
                            .ok()
                            .and_then(|i| shared.get(i))
                            .map(String::as_str),
                        Some(Cell::Inline | Cell::Str) => Some(value.as_str()),
                        None => None,
                    };
                    if let Some(s) = s.filter(|s| !s.trim().is_empty()) {
                        buf.space();
                        buf.text(s, false);
                    }
                }
                _ => {}
            },
            Ev::Text(t) => {
                let wanted = match kind {
                    Some(Cell::Shared | Cell::Str) => in_v > 0,
                    Some(Cell::Inline) => in_t > 0,
                    None => false,
                };
                if wanted && skip == 0 {
                    value.push_str(t);
                }
            }
        }
        !buf.full
    });
}

/// The core properties of an OOXML package (`docProps/core.xml`).
fn ooxml_meta(doc: &str) -> DocMeta {
    let Some(root) = xml::parse(doc) else {
        return DocMeta::default();
    };
    let Some(props) = root.children().next() else {
        return DocMeta::default();
    };
    let text = |name: &str| props.child(name).map(|e| e.text());
    let mut m = DocMeta {
        title: text("title").and_then(|t| books::field(&t)),
        language: text("language").and_then(|t| books::field(&t)),
        description: text("description").and_then(|t| description(&t)),
        created: text("created").and_then(|t| date(&t)),
        modified: text("modified").and_then(|t| date(&t)),
        ..DocMeta::default()
    };
    // Several authors are written `A; B`.
    for e in props.children_named("creator") {
        for a in e.text().split(';') {
            books::push_unique(&mut m.authors, books::field(a));
        }
    }
    for e in props.children_named("subject") {
        books::push_unique(&mut m.subjects, books::field(&e.text()));
    }
    for e in props.children_named("keywords") {
        keywords(&mut m.subjects, &e.text());
    }
    m
}

/// A description (plain text in both formats), whitespace collapsed, at
/// most `books::MAX_DESCRIPTION` bytes as for books.
fn description(s: &str) -> Option<String> {
    let mut buf = TextBuf::new(books::MAX_DESCRIPTION);
    buf.text(s, false);
    let t = buf.into_string();
    (!t.is_empty()).then_some(t)
}

/// Keywords as subjects: separated by commas or semicolons.
fn keywords(list: &mut Vec<String>, s: &str) {
    for k in s.split([',', ';']) {
        books::push_unique(list, books::field(k));
    }
}

/// The metadata of an OpenDocument (`meta.xml`).
fn odf_meta(doc: &str) -> DocMeta {
    let Some(root) = xml::parse(doc) else {
        return DocMeta::default();
    };
    let mut metas = Vec::new();
    root.descendants("meta", &mut metas);
    // `office:meta`, not a `meta:` element of the same local name.
    let Some(meta) = metas.into_iter().find(|e| e.children().next().is_some()) else {
        return DocMeta::default();
    };
    let text = |name: &str| meta.child(name).map(|e| e.text());
    let mut m = DocMeta {
        title: text("title").and_then(|t| books::field(&t)),
        language: text("language").and_then(|t| books::field(&t)),
        description: text("description").and_then(|t| description(&t)),
        created: text("creation-date").and_then(|t| date(&t)),
        // `dc:date`: when it was last saved.
        modified: text("date").and_then(|t| date(&t)),
        ..DocMeta::default()
    };
    // Who created it; `dc:creator` is who last saved it, which says
    // something when nothing else does.
    let author = text("initial-creator")
        .and_then(|t| books::field(&t))
        .or_else(|| text("creator").and_then(|t| books::field(&t)));
    books::push_unique(&mut m.authors, author);
    books::push_unique(
        &mut m.subjects,
        text("subject").and_then(|t| books::field(&t)),
    );
    for e in meta.children_named("keyword") {
        keywords(&mut m.subjects, &e.text());
    }
    m
}

/// A creation or modification date (`2019-06-14T12:30:45Z`,
/// `2019-06-14T12:30:45.123`, `2019-06-14`) in castle's form. None for
/// malformed dates and for years before 1984: no Office document is older,
/// so those are zero dates of one system or another (Windows' 1601,
/// OLE's 1899 and 1900, the Mac's 1904, Unix's 1970, DOS's 1980).
fn date(s: &str) -> Option<String> {
    // XML Schema allows `t` and `z` in lowercase.
    let mut s = s.trim().to_ascii_uppercase();
    // W3CDTF (OOXML's dates) may leave out the seconds: `2019-06-14T12:30Z`.
    let b = s.as_bytes();
    if b.len() >= 16
        && b[10] == b'T'
        && b[13] == b':'
        && b[14..16].iter().all(u8::is_ascii_digit)
        && b.get(16) != Some(&b':')
    {
        s.insert_str(16, ":00");
    }
    // A day alone, exactly; else a whole date-time, never just its day.
    let d = match s.len() {
        10 => books::published(&s).filter(|d| *d == s)?,
        _ => crate::video::iso_date(&s)?,
    };
    let year: u32 = d.get(..4)?.parse().ok()?;
    (year >= 1984).then_some(d)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::zipread::tests::zip_of;

    const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

    fn pkg_rels(main: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="{main}"/>
</Relationships>"#
        )
    }

    fn content_types(part: &str, ct: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
<Override PartName="/{part}" ContentType="{ct}"/>
</Types>"#
        )
    }

    const CORE: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"
  xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/"
  xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<dc:title>Quarterly  Garden Report</dc:title>
<dc:subject>Vegetables</dc:subject>
<dc:creator>Ada Quill; Tom Ink</dc:creator>
<cp:keywords>beans, carrots;  beans</cp:keywords>
<dc:description>How the beds did.</dc:description>
<dc:language>en-GB</dc:language>
<cp:lastModifiedBy>Someone Else</cp:lastModifiedBy>
<dcterms:created xsi:type="dcterms:W3CDTF">2021-03-04T09:15:00Z</dcterms:created>
<dcterms:modified xsi:type="dcterms:W3CDTF">2021-03-05T10:00:00Z</dcterms:modified>
</cp:coreProperties>"#;

    /// A made-up DOCX, with a footnote, a header, a table and a text box.
    pub(crate) fn docx() -> Vec<u8> {
        docx_typed(
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
        )
    }

    pub(crate) fn docx_typed(ct: &str) -> Vec<u8> {
        let doc = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {W} xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">
<w:body>
<w:p><w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr>
<w:r><w:t>Hel</w:t></w:r><w:r><w:t xml:space="preserve">lo </w:t></w:r><w:r><w:t>world</w:t></w:r><w:r><w:tab/><w:t>tabbed</w:t></w:r></w:p>
<w:p><w:r><w:t>Line</w:t><w:br/><w:t>break &amp; more</w:t></w:r>
<w:r><w:instrText> PAGE </w:instrText></w:r><w:del><w:r><w:delText>gone</w:delText></w:r></w:del></w:p>
<w:tbl><w:tr><w:tc><w:p><w:r><w:t>a1</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>b1</w:t></w:r></w:p></w:tc></w:tr>
<w:tr><w:tc><w:p><w:r><w:t>a2</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>b2</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
<w:p><w:r><mc:AlternateContent><mc:Choice Requires="wps"><w:drawing><w:txbxContent><w:p><w:r><w:t>In a box</w:t></w:r></w:p></w:txbxContent></w:drawing></mc:Choice>
<mc:Fallback><w:pict><w:txbxContent><w:p><w:r><w:t>In a box</w:t></w:r></w:p></w:txbxContent></w:pict></mc:Fallback></mc:AlternateContent></w:r></w:p>
</w:body></w:document>"#
        );
        let doc_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
<Relationship Id="rId8" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="/word/footnotes.xml"/>
<Relationship Id="rId7" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.org/" TargetMode="External"/>
</Relationships>"#;
        let footnotes = format!(
            r#"<w:footnotes {W}><w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote>
<w:footnote w:id="1"><w:p><w:r><w:t>A footnote.</w:t></w:r></w:p></w:footnote></w:footnotes>"#
        );
        let header = format!(r#"<w:hdr {W}><w:p><w:r><w:t>Draft</w:t></w:r></w:p></w:hdr>"#);
        zip_of(&[
            (
                "[Content_Types].xml",
                content_types("word/document.xml", ct).as_bytes(),
            ),
            ("_rels/.rels", pkg_rels("word/document.xml").as_bytes()),
            ("docProps/core.xml", CORE.as_bytes()),
            ("word/document.xml", doc.as_bytes()),
            ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
            ("word/footnotes.xml", footnotes.as_bytes()),
            ("word/header1.xml", header.as_bytes()),
        ])
    }

    /// A made-up XLSX: two sheets, listed in the other order than their
    /// part names, with shared, inline and formula strings and numbers.
    pub(crate) fn xlsx() -> Vec<u8> {
        let workbook = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<sheets><sheet name="Plants" sheetId="2" r:id="rId2"/><sheet name="Costs" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
        let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>
</Relationships>"#;
        let shared = r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="3">
<si><t>Name</t></si><si><r><t>Run</t></r><r><t xml:space="preserve">ner bean</t></r><rPh><t>x</t></rPh></si><si><t>Total</t></si></sst>"#;
        let sheet1 = r#"<worksheet><sheetData>
<row r="1"><c r="A1" t="s"><v>2</v></c><c r="B1"><v>12.5</v></c></row>
<row r="2"><c r="A2" t="str"><f>A1</f><v>Sum</v></c><c r="B2" t="b"><v>1</v></c></row></sheetData></worksheet>"#;
        let sheet2 = r#"<worksheet><sheetData>
<row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="inlineStr"><is><t>Height</t></is></c></row>
<row r="2"><c r="A2" t="s"><v>1</v></c><c r="B2" t="s"><v>99</v></c><c r="C2"><v>3</v></c></row></sheetData></worksheet>"#;
        zip_of(&[
            (
                "[Content_Types].xml",
                content_types(
                    "xl/workbook.xml",
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
                )
                .as_bytes(),
            ),
            ("_rels/.rels", pkg_rels("xl/workbook.xml").as_bytes()),
            ("xl/workbook.xml", workbook.as_bytes()),
            ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
            ("xl/sharedStrings.xml", shared.as_bytes()),
            ("xl/worksheets/sheet1.xml", sheet1.as_bytes()),
            ("xl/worksheets/sheet2.xml", sheet2.as_bytes()),
        ])
    }

    const A: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;

    fn slide(text: &str) -> String {
        format!(
            r#"<p:sld {A}><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{text}</a:t></a:r><a:br/><a:r><a:t>more</a:t></a:r></a:p>
<a:p><a:fld type="slidenum"><a:t>‹#›</a:t></a:fld></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
        )
    }

    /// A made-up PPTX: slides 10 and 2, in that order, the first with notes.
    pub(crate) fn pptx(with_list: bool) -> Vec<u8> {
        let pres = if with_list {
            format!(
                r#"<p:presentation {A} xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<p:sldIdLst><p:sldId id="256" r:id="rId5"/><p:sldId id="257" r:id="rId4"/></p:sldIdLst></p:presentation>"#
            )
        } else {
            "<p:presentation/>".to_string()
        };
        let rels = r#"<Relationships>
<Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/>
<Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide10.xml"/>
</Relationships>"#;
        let slide_rels = r#"<Relationships>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide1.xml"/>
</Relationships>"#;
        let s10 = slide("Tenth");
        let s2 = slide("Second");
        let notes = format!(
            r#"<p:notes {A}><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Say hello.</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:notes>"#
        );
        zip_of(&[
            (
                "[Content_Types].xml",
                content_types(
                    "ppt/presentation.xml",
                    "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
                )
                .as_bytes(),
            ),
            ("_rels/.rels", pkg_rels("ppt/presentation.xml").as_bytes()),
            ("ppt/presentation.xml", pres.as_bytes()),
            ("ppt/_rels/presentation.xml.rels", rels.as_bytes()),
            ("ppt/slides/slide10.xml", s10.as_bytes()),
            ("ppt/slides/slide2.xml", s2.as_bytes()),
            ("ppt/slides/_rels/slide10.xml.rels", slide_rels.as_bytes()),
            ("ppt/notesSlides/notesSlide1.xml", notes.as_bytes()),
        ])
    }

    /// A made-up OpenDocument of type `mime`.
    pub(crate) fn odf(mime: &str) -> Vec<u8> {
        let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"><office:automatic-styles><style:style/></office:automatic-styles><office:body><office:text><text:tracked-changes><text:changed-region><text:deletion><text:p>deleted</text:p></text:deletion></text:changed-region></text:tracked-changes><text:h text:outline-level="1">The  Pond</text:h><text:p>Frogs<text:s text:c="3"/>sing<text:tab/>at<text:line-break/>night.<office:annotation><dc:creator>X</dc:creator><text:p>a comment</text:p></office:annotation></text:p><table:table table:name="T"><table:table-row><table:table-cell><text:p>c1</text:p></table:table-cell><table:table-cell office:value-type="float" office:value="2"><text:p>2</text:p></table:table-cell></table:table-row><table:table-row><table:table-cell><text:p>c3</text:p></table:table-cell></table:table-row></table:table><text:p>After <text:span>the</text:span> table.</text:p></office:text></office:body></office:document-content>"#;
        let meta = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/">
<office:meta><meta:generator>Some Office/1.0</meta:generator><dc:title>Pond Notes</dc:title>
<meta:initial-creator>Mara Penn</meta:initial-creator><dc:creator>Last Saver</dc:creator>
<meta:creation-date>2018-07-01T20:15:30.123456789</meta:creation-date><dc:date>2019-01-02T03:04:05</dc:date>
<dc:language>de-AT</dc:language><meta:keyword>frogs</meta:keyword><meta:keyword>ponds, night</meta:keyword>
<meta:document-statistic meta:page-count="1"/></office:meta></office:document-meta>"#;
        zip_of(&[
            ("mimetype", mime.as_bytes()),
            ("content.xml", content.as_bytes()),
            ("meta.xml", meta.as_bytes()),
            ("META-INF/manifest.xml", b"<manifest:manifest/>"),
        ])
    }

    /// `bytes` in a file `doc` of a test directory (removed when dropped).
    fn write(name: &str, bytes: &[u8]) -> crate::store::tests::TestDir {
        let dir = crate::store::tests::temp_dir(name);
        std::fs::write(dir.join("doc"), bytes).unwrap();
        dir
    }

    fn read_bytes(name: &str, bytes: &[u8], family: Family, max: usize) -> Option<Office> {
        read(&write(name, bytes).join("doc"), family, max)
    }

    #[test]
    fn docx_text_and_core_properties() {
        let o = read_bytes("office-docx", &docx(), Family::Word, 1 << 20).unwrap();
        assert_eq!(
            o.text.as_deref(),
            Some(
                "Hello world tabbed\n\nLine\nbreak & more\n\na1 b1\na2 b2\n\nIn a box\n\n\
                 A footnote.\n\nDraft"
            )
        );
        assert_eq!(
            o.meta,
            DocMeta {
                title: Some("Quarterly Garden Report".into()),
                authors: vec!["Ada Quill".into(), "Tom Ink".into()],
                language: Some("en-GB".into()),
                subjects: vec!["Vegetables".into(), "beans".into(), "carrots".into()],
                description: Some("How the beds did.".into()),
                created: Some("2021-03-04T09:15:00Z".into()),
                modified: Some("2021-03-05T10:00:00Z".into()),
                ..DocMeta::default()
            }
        );
        let o = read_bytes("office-docx-cap", &docx(), Family::Word, 8).unwrap();
        assert_eq!(o.text.as_deref(), Some("Hello wo"));
    }

    #[test]
    fn xlsx_strings_sheet_by_sheet() {
        let o = read_bytes("office-xlsx", &xlsx(), Family::Sheet, 1 << 20).unwrap();
        assert_eq!(
            o.text.as_deref(),
            Some("Plants\n\nName Height\nRunner bean\n\nCosts\n\nTotal\nSum")
        );
        assert!(o.meta.is_empty());
    }

    #[test]
    fn pptx_slides_in_order_with_notes() {
        let want = "Tenth\nmore\n\nSay hello.\n\nSecond\nmore";
        let o = read_bytes("office-pptx", &pptx(true), Family::Slides, 1 << 20).unwrap();
        assert_eq!(o.text.as_deref(), Some(want));
        // Without a list of slides: by their numbers.
        let o = read_bytes("office-pptx-2", &pptx(false), Family::Slides, 1 << 20).unwrap();
        assert_eq!(
            o.text.as_deref(),
            Some("Second\nmore\n\nTenth\nmore\n\nSay hello.")
        );
    }

    #[test]
    fn opendocument_text_and_metadata() {
        let p = write(
            "office-odt",
            &odf("application/vnd.oasis.opendocument.text"),
        );
        let o = read(&p.join("doc"), Family::OpenDocument, 1 << 20).unwrap();
        assert_eq!(
            o.text.as_deref(),
            Some("The Pond\n\nFrogs sing at\nnight.\n\nc1 2\nc3\n\nAfter the table.")
        );
        assert_eq!(
            o.meta,
            DocMeta {
                title: Some("Pond Notes".into()),
                authors: vec!["Mara Penn".into()],
                language: Some("de-AT".into()),
                subjects: vec!["frogs".into(), "ponds".into(), "night".into()],
                created: Some("2018-07-01T20:15:30".into()),
                modified: Some("2019-01-02T03:04:05".into()),
                ..DocMeta::default()
            }
        );
    }

    #[test]
    fn encrypted_opendocuments_and_binary_data_give_no_text() {
        let manifest = r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">
<manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/>
<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml" manifest:size="2048">
<manifest:encryption-data manifest:checksum-type="SHA1/1K" manifest:checksum="AAAA">
<manifest:algorithm manifest:algorithm-name="Blowfish CFB" manifest:initialisation-vector="AAAA"/>
</manifest:encryption-data></manifest:file-entry>
<manifest:file-entry manifest:full-path="meta.xml" manifest:media-type="text/xml"/>
</manifest:manifest>"#;
        let cipher: Vec<u8> = (0..2048u32).map(|i| (i * 7919 % 251) as u8).collect();
        let meta = r#"<office:document-meta><office:meta><dc:title>Locked</dc:title></office:meta></office:document-meta>"#;
        let bytes = zip_of(&[
            ("mimetype", b"application/vnd.oasis.opendocument.text"),
            ("content.xml", &cipher),
            ("meta.xml", meta.as_bytes()),
            ("META-INF/manifest.xml", manifest.as_bytes()),
        ]);
        let o = read_bytes(
            "office-odf-encrypted",
            &bytes,
            Family::OpenDocument,
            1 << 20,
        )
        .unwrap();
        assert_eq!(o.text, None);
        assert_eq!(o.meta.title.as_deref(), Some("Locked"));

        // Embedded base64 and anything outside the body are not text.
        let content = r#"junk before<office:document-content><office:settings>s</office:settings>
<office:body><office:text><text:p>Kept<draw:frame><draw:image><office:binary-data>iVBORw0KGgo=</office:binary-data></draw:image></draw:frame></text:p></office:text></office:body>
</office:document-content>junk after"#;
        let bytes = zip_of(&[
            ("mimetype", b"application/vnd.oasis.opendocument.text"),
            ("content.xml", content.as_bytes()),
        ]);
        let o = read_bytes("office-odf-binary", &bytes, Family::OpenDocument, 1 << 20).unwrap();
        assert_eq!(o.text.as_deref(), Some("Kept"));

        // A cell's type with spaces around it.
        let mut buf = TextBuf::new(100);
        cells_text(
            r#"<row><c t=" inlineStr "><is><t>Padded</t></is></c><c><v>5</v></c></row>"#,
            &[],
            &mut buf,
        );
        assert_eq!(buf.into_string(), "Padded");
    }

    #[test]
    fn sniffs_templates_and_variants_from_the_package() {
        let ott = write(
            "office-sniff-1",
            &odf("application/vnd.oasis.opendocument.text-template"),
        );
        assert_eq!(
            sniff(&ott.join("doc")).as_deref(),
            Some("application/vnd.oasis.opendocument.text-template")
        );
        let dotx = write(
            "office-sniff-2",
            &docx_typed(
                "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml",
            ),
        );
        assert_eq!(
            sniff(&dotx.join("doc")).as_deref(),
            Some("application/vnd.openxmlformats-officedocument.wordprocessingml.template")
        );
        let docm = write(
            "office-sniff-3",
            &docx_typed("application/vnd.ms-word.document.macroEnabled.main+xml"),
        );
        assert_eq!(
            sniff(&docm.join("doc")).as_deref(),
            Some("application/vnd.ms-word.document.macroEnabled.12")
        );
        let pptx = write("office-sniff-4", &pptx(true));
        assert_eq!(
            sniff(&pptx.join("doc")).as_deref(),
            Some("application/vnd.openxmlformats-officedocument.presentationml.presentation")
        );
        // The main part's type by its extension's default.
        let by_default = zip_of(&[
            (
                "[Content_Types].xml",
                br#"<Types><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="XML" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>"#,
            ),
            ("_rels/.rels", pkg_rels("xl/workbook.xml").as_bytes()),
        ]);
        let dir = write("office-sniff-5", &by_default);
        assert_eq!(
            sniff(&dir.join("doc")).as_deref(),
            Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet")
        );
        // Not an Office document: a plain zip, an EPUB, an odd `mimetype`.
        for (i, bytes) in [
            zip_of(&[("a.txt", b"hi")]),
            crate::epub::tests::epub3(),
            zip_of(&[("mimetype", b"application/vnd.oasis.opendocument.<x>")]),
        ]
        .iter()
        .enumerate()
        {
            let dir = write(&format!("office-sniff-no-{i}"), bytes);
            assert_eq!(sniff(&dir.join("doc")), None);
        }
        assert_eq!(
            family("application/vnd.ms-excel.sheet.macroEnabled.12"),
            Some(Family::Sheet)
        );
        assert_eq!(
            family("application/vnd.ms-excel.sheet.binary.macroEnabled.12"),
            None
        );
        assert_eq!(family("application/vnd.ms-excel"), None);
    }

    #[test]
    fn moved_text_is_read_once_where_it_went() {
        let doc = r#"<w:body><w:p><w:moveFromRangeStart w:id="1"/><w:moveFrom><w:r><w:t>Moved</w:t></w:r></w:moveFrom><w:moveFromRangeEnd w:id="1"/><w:r><w:t>stays</w:t></w:r></w:p>
<w:p><w:moveTo><w:r><w:t>Moved</w:t></w:r></w:moveTo></w:p></w:body>"#;
        let mut buf = TextBuf::new(100);
        xml_text(doc, &OOXML_TEXT, &mut buf);
        assert_eq!(buf.into_string(), "stays\n\nMoved");
    }

    #[test]
    fn descriptions_are_kept_as_long_as_books_are() {
        let long = "word ".repeat(1000);
        let core = format!(
            "<cp:coreProperties><dc:description>{long}</dc:description></cp:coreProperties>"
        );
        let d = ooxml_meta(&core).description.unwrap();
        assert_eq!(d.len(), long.trim_end().len());
        let core = format!(
            "<cp:coreProperties><dc:description>{}</dc:description></cp:coreProperties>",
            "x".repeat(20_000)
        );
        assert_eq!(
            ooxml_meta(&core).description.map(|d| d.len()),
            Some(books::MAX_DESCRIPTION)
        );
        assert_eq!(
            ooxml_meta("<cp:coreProperties><dc:description> </dc:description></cp:coreProperties>")
                .description,
            None
        );
    }

    #[test]
    fn dates_and_zero_dates() {
        assert_eq!(
            date("2021-03-04T09:15:00Z").as_deref(),
            Some("2021-03-04T09:15:00Z")
        );
        assert_eq!(
            date(" 2021-03-04T09:15:00+01:00 ").as_deref(),
            Some("2021-03-04T09:15:00+01:00")
        );
        assert_eq!(date("2021-03-04").as_deref(), Some("2021-03-04"));
        assert_eq!(
            date("2021-03-04T09:15Z").as_deref(),
            Some("2021-03-04T09:15:00Z")
        );
        assert_eq!(
            date("2021-03-04T09:15+01:00").as_deref(),
            Some("2021-03-04T09:15:00+01:00")
        );
        assert_eq!(
            date("2021-03-04t09:15:00z").as_deref(),
            Some("2021-03-04T09:15:00Z")
        );
        for zero in [
            "1601-01-01T00:00:00Z",
            "1899-12-30T00:00:00",
            "1900-01-01T00:00:00Z",
            "1970-01-01T00:00:00Z",
            "1980-01-01T00:00:00",
            "2021",
            "2021-03",
            "20210304xx",
            "2021-03-04T25:00:00Z",
            "2021-03-04T09:1Z",
            "2021-03-04T09:15:0Z",
            "2021-03-04T09:1é",
            "2021-03-04T09:15:00+25:00",
            "2021-03-04T09:15:00 junk",
            "2021-03-04 junk",
            "yesterday",
            "",
        ] {
            assert_eq!(date(zero), None, "{zero}");
        }
    }

    #[test]
    fn malformed_documents_give_nothing_and_never_panic() {
        assert!(read_bytes("office-bad-1", b"PK\x03\x04garbage", Family::Word, 100).is_none());
        let empty = zip_of(&[("a", b"x")]);
        for (i, f) in [
            Family::Word,
            Family::Sheet,
            Family::Slides,
            Family::OpenDocument,
        ]
        .into_iter()
        .enumerate()
        {
            let o = read_bytes(&format!("office-bad-2-{i}"), &empty, f, 100).unwrap();
            assert!(o.text.is_none() && o.meta.is_empty());
        }
        // Half a document, unclosed elements, a bad shared string index.
        let bad = zip_of(&[
            (
                "word/document.xml",
                b"<w:document><w:body><w:p><w:r><w:t>Half",
            ),
            (
                "docProps/core.xml",
                b"<cp:coreProperties><dc:title>T</dc:titl",
            ),
        ]);
        let o = read_bytes("office-bad-3", &bad, Family::Word, 100).unwrap();
        assert_eq!(o.text.as_deref(), Some("Half"));
        assert_eq!(o.meta.title.as_deref(), Some("T"));
        let mut buf = TextBuf::new(100);
        cells_text(
            r#"<c t="s"><v>x</v></c><c t="s"><v>7</v></c>"#,
            &[],
            &mut buf,
        );
        assert_eq!(buf.into_string(), "");
        // A relationship that leaves the package is ignored.
        let escaping = zip_of(&[("_rels/.rels", pkg_rels("../../etc/passwd").as_bytes())]);
        let dir = write("office-bad-4", &escaping);
        let mut z = Zip::open(&dir.join("doc")).unwrap();
        assert_eq!(main_part(&mut z), None);
    }
}
