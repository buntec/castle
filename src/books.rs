//! Bibliographic metadata of documents and books (`DocMeta`), whatever the
//! format: EPUB, MOBI, FB2, comics (ComicInfo.xml) and Office documents
//! fill it now. The helpers here (ISBNs, dates, caps) are shared by them.

use serde::Serialize;

use crate::xml::{self, TextBuf};

/// What reading a book gives: its metadata and its text.
#[derive(Debug, Default)]
pub struct Book {
    pub meta: DocMeta,
    pub text: Option<String>,
}

/// What a document says about itself. Every field is optional; lists may
/// be empty.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct DocMeta {
    pub title: Option<String>,
    /// Authors (creators), in the order given.
    pub authors: Vec<String>,
    /// A language tag as given, e.g. `en`, `de-AT`.
    pub language: Option<String>,
    pub publisher: Option<String>,
    /// When it was published, as precisely as it says: `2019`, `2019-06`
    /// or `2019-06-14`.
    pub published: Option<String>,
    /// An ISBN-13 or ISBN-10 whose check digit is right, digits only (and
    /// `X`).
    pub isbn: Option<String>,
    /// Its own identifier when that is not an ISBN (a UUID, a URL, …).
    pub identifier: Option<String>,
    pub subjects: Vec<String>,
    /// Plain text, markup removed.
    pub description: Option<String>,
    /// When the document was created and last modified, as its metadata
    /// says (Office documents): `2019-06-14T12:30:45` with `Z` or an
    /// offset if it gives one, or a day, `2019-06-14`.
    pub created: Option<String>,
    pub modified: Option<String>,
}

/// Characters kept of a short field (a title, a name).
const MAX_FIELD: usize = 1000;
/// Bytes kept of a description.
pub const MAX_DESCRIPTION: usize = 10_000;
/// Entries kept of a list (authors, subjects).
const MAX_LIST: usize = 100;

impl DocMeta {
    pub fn is_empty(&self) -> bool {
        *self == DocMeta::default()
    }

    /// The capture-time stand-in this metadata gives: the publication date
    /// when it names a day (a year or month alone is not made a day).
    pub fn date(&self) -> Option<String> {
        self.published.clone().filter(|d| d.len() == 10)
    }

    /// Authors joined for display and search: `Ann Author; Bob Writer`.
    pub fn authors_joined(&self) -> Option<String> {
        (!self.authors.is_empty()).then(|| self.authors.join("; "))
    }
}

/// A field's text, whitespace collapsed, cut to `MAX_FIELD` characters;
/// None if empty.
pub fn field(s: &str) -> Option<String> {
    // Stop at the cap even for a tag with millions of short words.
    let t: String = s
        .split_whitespace()
        .flat_map(|word| std::iter::once(' ').chain(word.chars()))
        .skip(1)
        .take(MAX_FIELD)
        .collect();
    (!t.is_empty()).then_some(t)
}

/// A description as plain text, at most `max` bytes: often HTML (escaped in
/// an EPUB's OPF or a MOBI's EXTH record, or in a comic's summary), else
/// whitespace collapsed. None if empty.
pub fn plain_text(s: &str, max: usize) -> Option<String> {
    let has_tags = s
        .match_indices('<')
        .any(|(i, _)| s[i + 1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/'));
    let text = if has_tags {
        xml::fragment_text(s, max)
    } else {
        let mut buf = TextBuf::new(max);
        buf.text(s, false);
        buf.into_string()
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// `plain_text`, capped at `MAX_DESCRIPTION`.
pub fn description(s: &str) -> Option<String> {
    plain_text(s, MAX_DESCRIPTION)
}

/// Add `value` to a list, unless it is there already or the list is full.
pub fn push_unique(list: &mut Vec<String>, value: Option<String>) {
    if let Some(v) = value
        && list.len() < MAX_LIST
        && !list.contains(&v)
    {
        list.push(v);
    }
}

/// An ISBN in `s` (`978-3-16-148410-0`, `urn:isbn:316148410X`,
/// `ISBN 0 306 40615 2`), as digits, if its check digit is right.
pub fn isbn(s: &str) -> Option<String> {
    let s = s.trim();
    let lower = s.to_ascii_lowercase();
    let s = [
        "urn:isbn:",
        "isbn-13:",
        "isbn-10:",
        "isbn-13",
        "isbn-10",
        "isbn:",
        "isbn",
    ]
    .iter()
    .find_map(|p| lower.strip_prefix(p).map(|_| &s[p.len()..]))
    .unwrap_or(s);
    let mut digits = String::new();
    for c in s.trim().chars() {
        match c {
            '0'..='9' => digits.push(c),
            'x' | 'X' => digits.push('X'),
            '-' | ' ' => {}
            _ => return None,
        }
    }
    let d: Vec<u32> = digits
        .chars()
        .map(|c| c.to_digit(10).unwrap_or(10))
        .collect();
    // `X` (10) only as an ISBN-10's check digit.
    if d[..d.len().saturating_sub(1)].contains(&10) {
        return None;
    }
    let ok = match d.len() {
        10 => {
            d.iter()
                .enumerate()
                .map(|(i, v)| (10 - i as u32) * v)
                .sum::<u32>()
                % 11
                == 0
        }
        13 => {
            d[12] != 10
                && (digits.starts_with("978") || digits.starts_with("979"))
                && d.iter()
                    .enumerate()
                    .map(|(i, v)| if i % 2 == 0 { *v } else { 3 * v })
                    .sum::<u32>()
                    % 10
                    == 0
        }
        _ => false,
    };
    ok.then_some(digits)
}

/// A publication date as precisely as `s` gives it: `2019`, `2019-06` or
/// `2019-06-14` from an ISO-8601 date, maybe with an offset (`2019-06-14Z`),
/// or date-time (`2019-06-14T00:00:00Z`:
/// the time of a publication date is an artefact of the tool that wrote it,
/// and its offset would shift the day), or a compact `20190614`. None for
/// anything else, and for years before printing (1450; `0101-01-01` is a
/// common "unknown") or after 2100.
pub fn published(s: &str) -> Option<String> {
    let s = s.trim();
    // The date part: before a time, a `Z` or a positive offset. (A
    // negative offset is left: `-` also separates the date's parts.)
    let date = s.split(['T', 't', ' ', 'Z', 'z', '+']).next()?;
    let date = match date.len() {
        // `2019-06-14-05:00` (xs:date with an offset).
        16 if date.as_bytes()[10] == b'-' => &date[..10],
        _ => date,
    };
    let b = date.as_bytes();
    let num = |r: std::ops::Range<usize>| -> Option<u32> {
        let d = b.get(r)?;
        d.iter()
            .all(u8::is_ascii_digit)
            .then(|| std::str::from_utf8(d).ok()?.parse().ok())?
    };
    let (y, m, d) = match b.len() {
        4 => (num(0..4)?, None, None),
        7 if b[4] == b'-' => (num(0..4)?, Some(num(5..7)?), None),
        8 => (num(0..4)?, Some(num(4..6)?), Some(num(6..8)?)),
        10 if b[4] == b'-' && b[7] == b'-' => (num(0..4)?, Some(num(5..7)?), Some(num(8..10)?)),
        _ => return None,
    };
    if !(1450..=2100).contains(&y) {
        return None;
    }
    match (m, d) {
        (None, _) => Some(format!("{y:04}")),
        (Some(m), _) if !(1..=12).contains(&m) => None,
        (Some(m), None) => Some(format!("{y:04}-{m:02}")),
        (Some(m), Some(d)) if d == 0 || d > crate::extract::days_in_month(y, m) => None,
        (Some(m), Some(d)) => Some(format!("{y:04}-{m:02}-{d:02}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isbns() {
        assert_eq!(isbn("978-3-16-148410-0").as_deref(), Some("9783161484100"));
        assert_eq!(
            isbn("urn:isbn:9783161484100").as_deref(),
            Some("9783161484100")
        );
        assert_eq!(isbn("ISBN 0-306-40615-2").as_deref(), Some("0306406152"));
        assert_eq!(isbn("isbn:080442957X").as_deref(), Some("080442957X"));
        assert_eq!(
            isbn("ISBN-13 978-3-16-148410-0").as_deref(),
            Some("9783161484100")
        );
        assert_eq!(
            isbn("ISBN-10: 0-306-40615-2").as_deref(),
            Some("0306406152")
        );
        assert_eq!(isbn("978-3-16-148410-1"), None);
        assert_eq!(isbn("0306406153"), None);
        assert_eq!(isbn("urn:uuid:12345678-1234"), None);
        assert_eq!(isbn("X306406152"), None);
        assert_eq!(isbn("1234567890123"), None);
        assert_eq!(isbn(""), None);
    }

    #[test]
    fn publication_dates_keep_their_precision() {
        assert_eq!(published("2019").as_deref(), Some("2019"));
        assert_eq!(published("2019-06").as_deref(), Some("2019-06"));
        assert_eq!(published(" 2019-06-14 ").as_deref(), Some("2019-06-14"));
        assert_eq!(
            published("2019-06-14T22:00:00+00:00").as_deref(),
            Some("2019-06-14")
        );
        assert_eq!(published("20190614").as_deref(), Some("2019-06-14"));
        for s in [
            "2019-06-14Z",
            "2019-06-14t00:00:00z",
            "2019-06-14+02:00",
            "2019-06-14-05:00",
        ] {
            assert_eq!(published(s).as_deref(), Some("2019-06-14"), "{s}");
        }
        assert_eq!(published("0101-01-01T00:00:00+00:00"), None);
        assert_eq!(published("2019-02-30"), None);
        assert_eq!(published("2019-13"), None);
        assert_eq!(published("June 2019"), None);
        assert_eq!(published("2200"), None);
    }

    #[test]
    fn only_a_day_is_a_date() {
        let mut m = DocMeta {
            published: Some("2019-06".into()),
            ..DocMeta::default()
        };
        assert_eq!(m.date(), None);
        m.published = Some("2019-06-14".into());
        assert_eq!(m.date().as_deref(), Some("2019-06-14"));
    }

    #[test]
    fn fields_and_lists() {
        assert_eq!(field("  a \n b ").as_deref(), Some("a b"));
        assert_eq!(field(" \n "), None);
        assert_eq!(field(&"x".repeat(5000)).map(|s| s.len()), Some(MAX_FIELD));
        let mut l = Vec::new();
        push_unique(&mut l, field("a"));
        push_unique(&mut l, field("a"));
        push_unique(&mut l, None);
        assert_eq!(l, ["a"]);
    }
}
