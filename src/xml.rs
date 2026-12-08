//! A small XML reading layer for extraction from untrusted documents:
//! XHTML to plain text, and small XML files (an EPUB's OPF) as a tree of
//! elements. Lenient: names are matched without their namespace prefix,
//! end tags need not match, and a document that turns malformed part way
//! gives what came before.

use quick_xml::Reader;
use quick_xml::events::{BytesRef, BytesStart, Event};

/// Bytes as text: UTF-16 with a byte order mark, else the encoding the
/// XML declaration names (older books say `ISO-8859-1` or `windows-1252`),
/// else UTF-8 (the default for XML, and what EPUB 3 requires). Invalid
/// sequences are replaced.
pub fn decode(bytes: &[u8]) -> String {
    let enc = match encoding_rs::Encoding::for_bom(bytes) {
        Some((enc, _)) => enc,
        None => declared(bytes).unwrap_or(encoding_rs::UTF_8),
    };
    enc.decode(bytes).0.into_owned()
}

/// The encoding an XML declaration (`<?xml version="1.0" encoding="…"?>`)
/// names, if it is one that a declaration readable as ASCII can name (not
/// UTF-16).
fn declared(bytes: &[u8]) -> Option<&'static encoding_rs::Encoding> {
    let head = bytes.get(..bytes.len().min(1024))?;
    let head = head.strip_prefix(b"<?xml")?;
    let decl = &head[..memchr::memmem::find(head, b"?>")?];
    let at = memchr::memmem::find(decl, b"encoding")? + b"encoding".len();
    let rest = decl[at..]
        .trim_ascii_start()
        .strip_prefix(b"=")?
        .trim_ascii_start();
    let quote = *rest.first().filter(|q| matches!(q, b'"' | b'\''))?;
    let value = &rest[1..1 + memchr::memchr(quote, &rest[1..])?];
    let enc = encoding_rs::Encoding::for_label(value)?;
    (enc != encoding_rs::UTF_16LE && enc != encoding_rs::UTF_16BE).then_some(enc)
}

pub(crate) fn reader(text: &str) -> Reader<&[u8]> {
    let mut r = Reader::from_str(text);
    let c = r.config_mut();
    c.check_end_names = false;
    c.allow_unmatched_ends = true;
    c.allow_dangling_amp = true;
    c.expand_empty_elements = false;
    r
}

pub(crate) fn local(name: &[u8]) -> String {
    let name = String::from_utf8_lossy(name);
    match name.rsplit_once(':') {
        Some((_, l)) => l.to_ascii_lowercase(),
        None => name.to_ascii_lowercase(),
    }
}

/// The text a reference stands for: a character reference, one of XML's
/// five entities, or a common HTML entity (XHTML in ebooks uses them,
/// though XML does not define them); an unknown one as written.
fn entity(r: &BytesRef) -> String {
    if let Ok(Some(c)) = r.resolve_char_ref() {
        return c.to_string();
    }
    let name: &str = r;
    let c = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "shy" => '\u{ad}',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "sbquo" => '‚',
        "ldquo" => '“',
        "rdquo" => '”',
        "bdquo" => '„',
        "laquo" => '«',
        "raquo" => '»',
        "lsaquo" => '‹',
        "rsaquo" => '›',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "deg" => '°',
        "middot" => '·',
        "bull" => '•',
        "sect" => '§',
        "para" => '¶',
        "times" => '×',
        "euro" => '€',
        "pound" => '£',
        "dagger" => '†',
        "Dagger" => '‡',
        "thinsp" => '\u{2009}',
        "ensp" => '\u{2002}',
        "emsp" => '\u{2003}',
        "zwnj" => '\u{200c}',
        "zwj" => '\u{200d}',
        _ => return format!("&{name};"),
    };
    c.to_string()
}

/// An attribute's value, references resolved as `entity` does.
fn attr_value(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::new();
    let mut rest = raw;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        // A reference is a name or number: `&` alone (`Q & A`) is literal.
        let is_ref = |end: &usize| {
            *end <= 32 && !after[..*end].contains(|c: char| c == '&' || c.is_whitespace())
        };
        match after.find(';').filter(is_ref) {
            Some(end) => {
                out.push_str(&entity(&BytesRef::new(&after[..end])));
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn attrs(e: &BytesStart) -> Vec<(String, String)> {
    e.attributes()
        .with_checks(false)
        .flatten()
        .map(|a| (local(a.key.as_ref().as_bytes()), attr_value(&a.value)))
        .collect()
}

/// HTML elements whose content is not text to read.
fn html_skipped(name: &str) -> bool {
    matches!(
        name,
        "head" | "script" | "style" | "template" | "svg" | "math"
    )
}

/// Elements that start a block of their own: a paragraph break before and
/// after (a line break for `br`).
fn block(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "section"
            | "article"
            | "aside"
            | "header"
            | "footer"
            | "nav"
            | "main"
            | "body"
            | "blockquote"
            | "pre"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "ul"
            | "ol"
            | "li"
            | "dl"
            | "dt"
            | "dd"
            | "table"
            | "tr"
            | "figure"
            | "figcaption"
            | "hr"
            | "address"
            | "caption"
            | "title"
    )
}

/// Breaks between runs of text: none, a space, a line, a paragraph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Break {
    None,
    Space,
    Line,
    Paragraph,
}

/// Builds text from runs and breaks: whitespace within a run collapses to
/// one space (as in HTML), breaks collapse to the strongest one asked for,
/// and nothing is written beyond `max` bytes.
pub struct TextBuf {
    out: String,
    max: usize,
    /// Breaks asked for since the last text: 0 none, 1 space, 2 line, 3 paragraph.
    pending: u8,
    pub full: bool,
}

impl TextBuf {
    pub fn new(max: usize) -> TextBuf {
        TextBuf {
            out: String::new(),
            max,
            pending: 0,
            full: false,
        }
    }

    fn brk(&mut self, strength: u8) {
        self.pending = self.pending.max(strength);
    }

    /// Ask for a break before the next text.
    pub fn brk_of(&mut self, b: Break) {
        self.brk(b as u8);
    }

    /// A paragraph break, e.g. between chapters.
    pub fn paragraph(&mut self) {
        self.brk(3);
    }

    /// A line break.
    pub fn line(&mut self) {
        self.brk(2);
    }

    /// A space, e.g. between table cells.
    pub fn space(&mut self) {
        self.brk(1);
    }

    fn push_str(&mut self, s: &str) {
        if self.full {
            return;
        }
        let room = self.max - self.out.len();
        if s.len() <= room {
            self.out.push_str(s);
        } else {
            let mut end = room;
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            self.out.push_str(&s[..end]);
            self.full = true;
        }
    }

    /// A run of text; `pre` keeps its whitespace.
    pub fn text(&mut self, s: &str, pre: bool) {
        if pre {
            if !s.is_empty() {
                self.flush();
                self.push_str(s);
            }
            return;
        }
        let space = |c: char| c.is_whitespace() && c != '\u{a0}';
        if s.starts_with(space) {
            self.brk(1);
        }
        for (i, word) in s.split(space).filter(|w| !w.is_empty()).enumerate() {
            if i > 0 {
                self.brk(1);
            }
            self.flush();
            self.push_str(word);
        }
        if s.ends_with(space) {
            self.brk(1);
        }
    }

    /// Write the pending break before more text (none at the start).
    fn flush(&mut self) {
        if !self.out.is_empty() {
            match self.pending {
                1 => self.push_str(" "),
                2 => self.push_str("\n"),
                3 => self.push_str("\n\n"),
                _ => {}
            }
        }
        self.pending = 0;
    }

    pub fn into_string(self) -> String {
        self.out
    }
}

/// Append the text of an XHTML (or lenient HTML) document to `buf`: tags
/// dropped, the content of `head`, `script`, `style` and the like left
/// out, references resolved, blocks as paragraphs, table cells apart.
pub fn html_text(doc: &str, buf: &mut TextBuf) {
    markup_text(doc, buf, html_break, html_skipped);
}

/// Append the text of a document of markup to `buf`, as `html_text` does,
/// with the break each element's tags make given by `breaks`, and the
/// elements whose content is left out by `skipped` (both by the name
/// without prefix, in lowercase).
pub fn markup_text(
    doc: &str,
    buf: &mut TextBuf,
    breaks: fn(&str) -> Break,
    skipped: fn(&str) -> bool,
) {
    let mut r = reader(doc);
    // The skipped elements open around here (only those: a tag inside a
    // script, or a void one like `<base>` in `head`, never closes them),
    // and the depth inside `pre`.
    let mut skip: Vec<String> = Vec::new();
    let mut pre = 0usize;
    loop {
        if buf.full {
            return;
        }
        let at = r.buffer_position();
        let ev = match r.read_event() {
            Ok(Event::Eof) => return,
            // Malformed markup: go on after it, as browsers do, as long as
            // the reader gets anywhere.
            Err(_) if r.buffer_position() > at => continue,
            Err(_) => return,
            Ok(ev) => ev,
        };
        match ev {
            Event::Start(e) => {
                let name = local(e.local_name().as_ref().as_bytes());
                if skipped(&name) {
                    // Nested deeper than any real document: the outer
                    // ones still skip it all, and ends stay cheap.
                    if skip.len() < MAX_DEPTH {
                        skip.push(name);
                    }
                    continue;
                }
                if !skip.is_empty() {
                    continue;
                }
                if name == "pre" {
                    pre += 1;
                }
                buf.brk_of(breaks(&name));
            }
            Event::Empty(e) => {
                if skip.is_empty() {
                    buf.brk_of(breaks(&local(e.local_name().as_ref().as_bytes())));
                }
            }
            Event::End(e) => {
                let name = local(e.local_name().as_ref().as_bytes());
                if !skip.is_empty() {
                    if let Some(i) = skip.iter().rposition(|s| *s == name) {
                        skip.truncate(i);
                    }
                    continue;
                }
                if name == "pre" {
                    pre = pre.saturating_sub(1);
                }
                if name != "br" {
                    buf.brk_of(breaks(&name));
                }
            }
            _ if !skip.is_empty() => {}
            Event::Text(t) => buf.text(&t.xml10_content(), pre > 0),
            Event::CData(t) => buf.text(&t.xml10_content(), pre > 0),
            // A reference standing for whitespace is whitespace.
            Event::GeneralRef(g) => buf.text(&entity(&g), pre > 0),
            _ => {}
        }
    }
}

/// The break an HTML element's tag makes: a line for `br`, a paragraph
/// around a block, a space around a table cell.
fn html_break(name: &str) -> Break {
    if name == "br" {
        Break::Line
    } else if block(name) {
        Break::Paragraph
    } else if matches!(name, "td" | "th") {
        Break::Space
    } else {
        Break::None
    }
}

/// The plain text of an HTML fragment (say, a book's description), at most
/// `max` bytes.
pub fn fragment_text(html: &str, max: usize) -> String {
    let mut buf = TextBuf::new(max);
    html_text(html, &mut buf);
    buf.into_string()
}

/// An event of `walk`.
pub enum Ev<'a> {
    /// An element starts (an empty one is followed by its `End`).
    Start(Tag<'a>),
    /// An element ends: its name without prefix, in lowercase.
    End(&'a str),
    /// Text, references resolved.
    Text(&'a str),
}

/// A start tag, for `walk`.
pub struct Tag<'a> {
    /// Without its namespace prefix, in lowercase.
    pub name: &'a str,
    raw: &'a BytesStart<'a>,
}

impl Tag<'_> {
    /// The value of an attribute, by name without prefix (in lowercase).
    pub fn attr(&self, name: &str) -> Option<String> {
        attrs(self.raw)
            .into_iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
    }
}

/// Stream the events of a (large) XML document to `f`, which returns false
/// to stop. Lenient as `html_text`: malformed markup is skipped while the
/// reader gets anywhere.
pub fn walk(doc: &str, mut f: impl FnMut(Ev) -> bool) {
    let mut r = reader(doc);
    loop {
        let at = r.buffer_position();
        let ev = match r.read_event() {
            Ok(Event::Eof) => return,
            Err(_) if r.buffer_position() > at => continue,
            Err(_) => return,
            Ok(ev) => ev,
        };
        let go_on = match ev {
            Event::Start(e) => {
                let name = local(e.local_name().as_ref().as_bytes());
                f(Ev::Start(Tag {
                    name: &name,
                    raw: &e,
                }))
            }
            Event::Empty(e) => {
                let name = local(e.local_name().as_ref().as_bytes());
                f(Ev::Start(Tag {
                    name: &name,
                    raw: &e,
                })) && f(Ev::End(&name))
            }
            Event::End(e) => f(Ev::End(&local(e.local_name().as_ref().as_bytes()))),
            Event::Text(t) => f(Ev::Text(&t.xml10_content())),
            Event::CData(t) => f(Ev::Text(&t.xml10_content())),
            Event::GeneralRef(g) => f(Ev::Text(&entity(&g))),
            _ => true,
        };
        if !go_on {
            return;
        }
    }
}

/// An element of a small XML document.
#[derive(Debug, Default)]
pub struct Element {
    /// Without its namespace prefix, in lowercase.
    pub name: String,
    /// Names without their prefix (`opf:role` is `role`), in lowercase.
    pub attrs: Vec<(String, String)>,
    /// Child elements and text, in document order.
    pub nodes: Vec<Node>,
}

#[derive(Debug)]
pub enum Node {
    Element(Element),
    Text(String),
}

/// Elements deeper than this are dropped: a document nested that deep is
/// not one this reads.
const MAX_DEPTH: usize = 64;

impl Element {
    /// The value of an attribute, by name without prefix.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// The child elements.
    pub fn children(&self) -> impl Iterator<Item = &Element> {
        self.nodes.iter().filter_map(|n| match n {
            Node::Element(e) => Some(e),
            Node::Text(_) => None,
        })
    }

    /// The first child of this name.
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children().find(|c| c.name == name)
    }

    /// The children of this name.
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> {
        self.children().filter(move |c| c.name == name)
    }

    /// Every element below this one of this name, in document order.
    pub fn descendants<'a>(&'a self, name: &str, out: &mut Vec<&'a Element>) {
        for c in self.children() {
            if c.name == name {
                out.push(c);
            }
            c.descendants(name, out);
        }
    }

    /// Its own text and that of its descendants, as written.
    pub fn text(&self) -> String {
        let mut out = String::new();
        self.text_into(&mut out);
        out
    }

    fn text_into(&self, out: &mut String) {
        for n in &self.nodes {
            match n {
                Node::Element(e) => e.text_into(out),
                Node::Text(t) => out.push_str(t),
            }
        }
    }

    /// Its text, whitespace collapsed and trimmed; None if empty.
    pub fn clean_text(&self) -> Option<String> {
        let t = self.text().split_whitespace().collect::<Vec<_>>().join(" ");
        (!t.is_empty()).then_some(t)
    }
}

/// Close the innermost open element: it becomes its parent's child.
fn close(stack: &mut Vec<Element>) {
    if stack.len() > 1
        && let Some(done) = stack.pop()
        && let Some(parent) = stack.last_mut()
    {
        parent.nodes.push(Node::Element(done));
    }
}

/// A document as a tree under an unnamed root; None if it has no elements.
/// An end tag closes the innermost open element of its name, and what is
/// open inside it; one that closes nothing open is ignored.
pub fn parse(doc: &str) -> Option<Element> {
    let mut r = reader(doc);
    let mut stack = vec![Element::default()];
    let push_text = |stack: &mut Vec<Element>, s: &str| {
        if stack.len() > 1
            && let Some(e) = stack.last_mut()
        {
            match e.nodes.last_mut() {
                Some(Node::Text(t)) => t.push_str(s),
                _ => e.nodes.push(Node::Text(s.to_string())),
            }
        }
    };
    loop {
        match r.read_event() {
            Ok(Event::Eof) | Err(_) => break,
            Ok(Event::Start(e)) => {
                stack.push(Element {
                    name: local(e.local_name().as_ref().as_bytes()),
                    attrs: attrs(&e),
                    ..Element::default()
                });
                if stack.len() > MAX_DEPTH {
                    return None;
                }
            }
            Ok(Event::Empty(e)) => {
                let el = Element {
                    name: local(e.local_name().as_ref().as_bytes()),
                    attrs: attrs(&e),
                    ..Element::default()
                };
                stack.last_mut()?.nodes.push(Node::Element(el));
            }
            Ok(Event::End(e)) => {
                let name = local(e.local_name().as_ref().as_bytes());
                if let Some(i) = stack.iter().skip(1).rposition(|el| el.name == name) {
                    // `i` counts from `stack[1]`.
                    while stack.len() > i + 1 {
                        close(&mut stack);
                    }
                }
            }
            Ok(Event::Text(t)) => push_text(&mut stack, &t.xml10_content()),
            Ok(Event::CData(t)) => push_text(&mut stack, &t.xml10_content()),
            Ok(Event::GeneralRef(g)) => push_text(&mut stack, &entity(&g)),
            Ok(_) => {}
        }
    }
    // Close what was left open.
    while stack.len() > 1 {
        close(&mut stack);
    }
    let root = stack.pop()?;
    let has_elements = root.children().next().is_some();
    has_elements.then_some(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(doc: &str) -> String {
        fragment_text(doc, 1 << 20)
    }

    #[test]
    fn xhtml_to_text() {
        let doc = r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head><title>Chapter</title><style>p { color: red }</style></head>
<body>
  <h1 class="c">One</h1>
  <p>It   was a <em>dark</em>
     and stormy&nbsp;night &amp; so&#8212;on.</p>
  <script>var x = "<p>no</p>";</script>
  <p>Line<br/>break, caf&#xe9;, &unknown;</p>
  <pre>  keep
  this</pre>
</body></html>"#;
        assert_eq!(
            text(doc),
            "One\n\nIt was a dark and stormy\u{a0}night & so—on.\n\n\
             Line\nbreak, café, &unknown;\n\n  keep\n  this"
        );
    }

    #[test]
    fn skipped_elements_end_where_they_end() {
        let head = r#"<html><head><base href="x/"><meta charset="utf-8"><title>T</title></head>
            <body><p>kept</p></body></html>"#;
        assert_eq!(text(head), "kept");
        assert_eq!(
            text(r#"<script>var s = "<p>x";</script><p>after</p>"#),
            "after"
        );
        assert_eq!(text("<style>/* <foo> */</style><p>after</p>"), "after");
        assert_eq!(
            text("<p>a</p><svg><g><svg><text>no</text></svg></g></svg><p>b</p>"),
            "a\n\nb"
        );
        assert_eq!(
            text("<script>if (a<b && c>d) {}</script><p>still here</p>"),
            "still here"
        );
    }

    #[test]
    fn table_cells_are_apart() {
        assert_eq!(
            text(
                "<table><tr><th>Name</th><th>Year</th></tr><tr><td>Alice</td><td>1998</td></tr></table>"
            ),
            "Name Year\n\nAlice 1998"
        );
    }

    #[test]
    fn attribute_references() {
        assert_eq!(attr_value("Q & A &amp; B"), "Q & A & B");
        assert_eq!(attr_value("a?x=1&y=2&amp;z=3"), "a?x=1&y=2&z=3");
        assert_eq!(attr_value("&#233;t&mdash;&unknown;&;"), "ét—&unknown;&;");
    }

    #[test]
    fn lenient_html_and_caps() {
        assert_eq!(text("<p>a<br>b</p><p>c"), "a\nb\n\nc");
        assert_eq!(text("<p>one</div> two</p>"), "one\n\ntwo");
        assert_eq!(text("no tags at all"), "no tags at all");
        assert_eq!(fragment_text("<p>héllo world</p>", 2), "h");
        assert_eq!(text(""), "");
    }

    #[test]
    fn tree_of_a_small_document() {
        let doc = r##"<package xmlns:dc="x"><metadata>
            <dc:title id="t">A &amp; B</dc:title>
            <dc:creator opf:role="aut">  Ann   Author </dc:creator>
            <meta refines="#t" property="title-type">main</meta>
            <meta name="cover" content="c&amp;1"/>
        </metadata></package>"##;
        let root = parse(doc).unwrap();
        let md = root.child("package").unwrap().child("metadata").unwrap();
        let title = md.child("title").unwrap();
        assert_eq!(title.clean_text().as_deref(), Some("A & B"));
        assert_eq!(title.attr("id"), Some("t"));
        let creator = md.child("creator").unwrap();
        assert_eq!(creator.attr("role"), Some("aut"));
        assert_eq!(creator.clean_text().as_deref(), Some("Ann Author"));
        let metas: Vec<_> = md.children_named("meta").collect();
        assert_eq!(metas[1].attr("content"), Some("c&1"));
        assert!(parse("not xml").is_none());
        // A stray end tag closes nothing; one that skips open elements
        // closes them too.
        let root = parse("<a><m></bogus><t>1</t></m><n><o>2</n><p/></a>").unwrap();
        let a = root.child("a").unwrap();
        assert_eq!(a.child("m").unwrap().child("t").unwrap().text(), "1");
        assert_eq!(a.child("n").unwrap().child("o").unwrap().text(), "2");
        assert!(a.child("p").is_some());
        assert_eq!(a.text(), "12");
        assert!(parse(&"<a>".repeat(1000)).is_none());
    }

    #[test]
    fn decodes_utf16_with_a_bom_and_declared_encodings() {
        let bytes: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain("<p>hé</p>".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(decode(&bytes), "<p>hé</p>");
        // The encoding the declaration names; UTF-8 without one.
        let latin1 = b"<?xml version='1.0' encoding = 'ISO-8859-1'?><p>h\xe9</p>";
        assert_eq!(
            decode(latin1),
            "<?xml version='1.0' encoding = 'ISO-8859-1'?><p>hé</p>"
        );
        assert_eq!(decode("<p>hé</p>".as_bytes()), "<p>hé</p>");
        let utf8 = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><p>hé</p>";
        assert_eq!(decode(utf8.as_bytes()), utf8);
        // A declaration claiming UTF-16 in ASCII bytes is wrong: UTF-8.
        let wrong = "<?xml version=\"1.0\" encoding=\"UTF-16\"?><p>hé</p>";
        assert_eq!(decode(wrong.as_bytes()), wrong);
    }
}
