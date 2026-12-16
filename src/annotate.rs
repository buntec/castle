//! Tags and corrections: what people say about content, kept in the log
//! (`log::Record::{Tag, Untag, Correct}`) like everything else, so that a
//! rebuilt index has them too.
//!
//! A tag is a short label, compared ignoring case. A correction replaces the
//! capture time or location that a file's metadata gives (or lacks); undoing
//! it brings back what the file says.

use std::io::{BufRead, IsTerminal};
use std::time::SystemTime;

use anyhow::{Result, bail};
use rusqlite::Connection;
use serde::Serialize;
use unicode_normalization::UnicodeNormalization;

use crate::db;
use crate::ingest::unix_secs;
use crate::log::{Correction, Location, LogWriter, Record};
use crate::store::Store;

/// Longest tag, in characters.
const MAX_TAG_CHARS: usize = 100;

/// A tag as it is stored: trimmed, inner runs of white space made one space,
/// in Unicode NFC. Not empty, at most 100 characters, without control
/// characters or commas (which separate tags in lists).
pub fn normalize_tag(raw: &str) -> Result<String> {
    let tag: String = raw
        .nfc()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if tag.is_empty() {
        bail!("a tag must not be empty");
    }
    if tag.chars().count() > MAX_TAG_CHARS {
        bail!("a tag must be at most {MAX_TAG_CHARS} characters long");
    }
    if let Some(c) = tag.chars().find(|c| c.is_control() || *c == ',') {
        bail!("a tag must not contain {c:?}");
    }
    Ok(tag)
}

/// `normalize_tag` for clap.
pub fn normalize_tag_arg(raw: &str) -> Result<String, String> {
    normalize_tag(raw).map_err(|e| e.to_string())
}

/// Tags given together (`castle ingest --tag`), normalized, each once:
/// `A` and `a` would otherwise both be given. Fails on any that cannot be one.
pub fn normalize_tags(raw: &[String]) -> Result<Vec<String>> {
    let mut keys = std::collections::HashSet::new();
    let mut tags = Vec::new();
    for r in raw {
        let tag = normalize_tag(r)?;
        if keys.insert(tag_key(&tag)) {
            tags.push(tag);
        }
    }
    Ok(tags)
}

/// What a tag read from the log must be, whatever castle wrote it: not empty
/// or padded, without commas or control characters, and of a sane length.
/// Weaker than `normalize_tag`, which a later castle may do differently.
pub fn is_plausible_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.trim() == tag
        // Bytes, with room for 4-byte characters and a later, larger limit.
        && tag.len() <= 16 * MAX_TAG_CHARS
        && !tag.chars().any(|c| c.is_control() || c == ',')
}

/// What tags are compared by: two tags are the same if their keys are.
pub fn tag_key(tag: &str) -> String {
    caseless_key(tag)
}

/// Unicode canonical caseless matching for tags and audio names. NFC of the
/// case folding of NFD equates `Straße` with `STRASSE` and composed accents
/// with their decomposed forms.
pub fn caseless_key(value: &str) -> String {
    let decomposed: String = value.nfd().collect();
    caseless::default_case_fold_str(&decomposed).nfc().collect()
}

/// The key a search for `raw` looks for. Lenient: a search for something
/// that cannot be a tag finds nothing rather than failing.
pub fn search_key(raw: &str) -> String {
    normalize_tag(raw).map_or_else(|_| tag_key(raw.trim()), |t| tag_key(&t))
}

/// A capture time given by hand, in the form the index uses for capture times
/// (ISO 8601, local time, optional offset), so that it sorts and compares with
/// them: `2019`, `2019-06`, `2019-06-14`, `2019-06-14T12:30:00`, optionally
/// followed by `Z` or an offset such as `+02:00`. Input may separate date and
/// time with a space and leave out the seconds.
pub fn parse_taken(raw: &str) -> Result<String> {
    let s = raw.trim();
    let bad = || anyhow::anyhow!("{raw:?}: expected a date like 2019-06-14 or 2019-06-14 12:30");
    let num = |t: &str, len: usize| -> Option<u32> {
        (t.len() == len && t.bytes().all(|b| b.is_ascii_digit()))
            .then(|| t.parse().ok())
            .flatten()
    };
    let (date, time) = match s.find(['T', ' ']) {
        Some(i) => (&s[..i], Some(s[i + 1..].trim_start())),
        None => (s, None),
    };
    let parts: Vec<&str> = date.split('-').collect();
    let year = parts.first().and_then(|y| num(y, 4)).ok_or_else(bad)?;
    let month = match parts.get(1) {
        Some(m) => Some(num(m, 2).filter(|m| (1..=12).contains(m)).ok_or_else(bad)?),
        None => None,
    };
    let day = match parts.get(2) {
        Some(d) => {
            let max = days_in_month(year, month.ok_or_else(bad)?);
            Some(
                num(d, 2)
                    .filter(|d| (1..=max).contains(d))
                    .ok_or_else(bad)?,
            )
        }
        None => None,
    };
    if parts.len() > 3 {
        return Err(bad());
    }
    let mut out = format!("{year:04}");
    if let Some(m) = month {
        out.push_str(&format!("-{m:02}"));
    }
    if let Some(d) = day {
        out.push_str(&format!("-{d:02}"));
    }
    let Some(time) = time else {
        return Ok(out);
    };
    if day.is_none() {
        bail!("{raw:?}: a time needs a full date");
    }
    // The offset: `Z`, or a sign after the time (`12:30+02:00`).
    let (clock, offset) = match time.find(['Z', '+', '-']) {
        Some(i) => (&time[..i], Some(&time[i..])),
        None => (time, None),
    };
    let fields: Vec<&str> = clock.split(':').collect();
    let limits = [23, 59, 59];
    if !(2..=3).contains(&fields.len()) {
        return Err(bad());
    }
    let mut hms = [0u32; 3];
    for (i, f) in fields.iter().enumerate() {
        hms[i] = num(f, 2).filter(|v| *v <= limits[i]).ok_or_else(bad)?;
    }
    out.push_str(&format!("T{:02}:{:02}:{:02}", hms[0], hms[1], hms[2]));
    match offset {
        None => {}
        Some("Z") => out.push('Z'),
        Some(o) if o.starts_with(['+', '-']) => {
            let (sign, rest) = o.split_at(1);
            let (h, m) = rest.split_once(':').ok_or_else(bad)?;
            let h = num(h, 2).filter(|h| *h <= 14).ok_or_else(bad)?;
            let m = num(m, 2).filter(|m| *m <= 59).ok_or_else(bad)?;
            out.push_str(&format!("{sign}{h:02}:{m:02}"));
        }
        Some(_) => return Err(bad()),
    }
    Ok(out)
}

/// `parse_taken` for clap.
pub fn parse_taken_arg(raw: &str) -> Result<String, String> {
    parse_taken(raw).map_err(|e| e.to_string())
}

/// A field that can be corrected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Field {
    /// The capture time
    Taken,
    /// The location
    Location,
}

impl Field {
    pub fn name(self) -> &'static str {
        match self {
            Field::Taken => "taken",
            Field::Location => "location",
        }
    }

    /// The correction that undoes a correction of this field.
    pub fn reset(self) -> Correction {
        match self {
            Field::Taken => Correction::TakenAt(None),
            Field::Location => Correction::Location(None),
        }
    }
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        _ => 31,
    }
}

/// The tags and corrections of one blob.
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Annotations {
    /// In the order they were given, one per key.
    pub tags: Vec<String>,
    pub taken_at: Option<String>,
    pub location: Option<Location>,
}

impl Annotations {
    /// Apply a tag, untag or correct record.
    pub fn apply(&mut self, record: &Record) {
        match record {
            Record::Tag { tag, .. } => {
                let key = tag_key(tag);
                if !self.tags.iter().any(|t| tag_key(t) == key) {
                    self.tags.push(tag.clone());
                }
            }
            Record::Untag { tag, .. } => {
                let key = tag_key(tag);
                self.tags.retain(|t| tag_key(t) != key);
            }
            Record::Correct { correction, .. } => match correction {
                Correction::TakenAt(t) => self.taken_at = t.clone(),
                Correction::Location(l) => self.location = *l,
            },
            Record::Ingest { .. } | Record::Remove { .. } => {}
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tags.is_empty() && self.taken_at.is_none() && self.location.is_none()
    }
}

fn now() -> i64 {
    unix_secs(SystemTime::now()).unwrap_or(0)
}

/// Log `records` (tag, untag and correct records of indexed blobs), then put
/// them into the index. Call under the exclusive lock.
pub fn record(
    store: &Store,
    conn: &mut Connection,
    device: &str,
    records: &[Record],
) -> Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    let mut log = LogWriter::open(store, device)?;
    for r in records {
        log.append(r.clone())?;
    }
    log.sync()?;
    let tx = conn.transaction()?;
    for r in records {
        db::apply_annotation(&tx, r)?;
    }
    db::set_applied(&tx, log.last_seq())?;
    tx.commit()?;
    Ok(())
}

/// The records that give `tag` to (`add`) or take it from each of `hashes`
/// (full hashes of indexed blobs), leaving out blobs that already have or
/// lack it. A new tag takes the spelling the store already has for it, so
/// that one tag is written one way.
pub fn tag_records(
    conn: &Connection,
    tag: &str,
    hashes: &[String],
    add: bool,
) -> Result<Vec<Record>> {
    let tag = normalize_tag(tag)?;
    let key = tag_key(&tag);
    let spelling = db::tag_spelling(conn, &key)?.unwrap_or(tag);
    let at = now();
    let mut records = Vec::new();
    for hash in hashes {
        let has = db::tags_of(conn, hash)?
            .into_iter()
            .find(|t| tag_key(t) == key);
        match (add, has) {
            (true, None) => records.push(Record::Tag {
                seq: 0,
                hash: hash.clone(),
                tag: spelling.clone(),
                at,
            }),
            (false, Some(current)) => records.push(Record::Untag {
                seq: 0,
                hash: hash.clone(),
                tag: current,
                at,
            }),
            _ => {}
        }
    }
    Ok(records)
}

/// The records that give `hash` (an indexed blob) exactly the tags `wanted`:
/// it loses those it has that are not among them and gains the others. Tags
/// in `wanted` that differ only in case count once.
pub fn set_tags_records(conn: &Connection, hash: &str, wanted: &[String]) -> Result<Vec<Record>> {
    let tags = normalize_tags(wanted)?;
    let keys: std::collections::HashSet<String> = tags.iter().map(|t| tag_key(t)).collect();
    let hash = [hash.to_string()];
    let mut records = Vec::new();
    for current in db::tags_of(conn, &hash[0])? {
        if !keys.contains(&tag_key(&current)) {
            records.extend(tag_records(conn, &current, &hash, false)?);
        }
    }
    for tag in &tags {
        records.extend(tag_records(conn, tag, &hash, true)?);
    }
    Ok(records)
}

/// The records that make `corrections` of `hash` (an indexed blob), leaving
/// out those that change nothing.
pub fn correct_records(
    conn: &Connection,
    hash: &str,
    corrections: &[Correction],
) -> Result<Vec<Record>> {
    let mut current = db::annotations_of(conn, hash)?;
    let at = now();
    let mut records = Vec::new();
    for c in corrections {
        let record = Record::Correct {
            seq: 0,
            hash: hash.to_string(),
            correction: c.clone(),
            at,
        };
        let before = current.clone();
        current.apply(&record);
        if current != before {
            records.push(record);
        }
    }
    Ok(records)
}

/// One change to many blobs at once, checked: each tag normalized, once,
/// and either added or removed.
#[derive(Debug, Default)]
pub struct BatchChange {
    /// Tags with whether they are added (or else removed).
    tags: Vec<(String, bool)>,
    corrections: Vec<Correction>,
}

impl BatchChange {
    /// Fails on a tag that cannot be one or that is both added and removed.
    pub fn new(add: &[String], remove: &[String], corrections: Vec<Correction>) -> Result<Self> {
        // Each tag once: `A` and `a` would otherwise both be added.
        let mut keys = std::collections::HashMap::new();
        let mut tags = Vec::new();
        for (list, add) in [(add, true), (remove, false)] {
            for raw in list {
                let tag = normalize_tag(raw)?;
                match keys.insert(tag_key(&tag), add) {
                    None => tags.push((tag, add)),
                    Some(was) if was != add => bail!("{tag:?} is both added and removed"),
                    Some(_) => {}
                }
            }
        }
        Ok(BatchChange { tags, corrections })
    }

    pub fn is_empty(&self) -> bool {
        self.tags.is_empty() && self.corrections.is_empty()
    }
}

/// The records that make `change` to each of `hashes` (full hashes of
/// indexed blobs), leaving out what changes nothing.
pub fn batch_records(
    conn: &Connection,
    hashes: &[String],
    change: &BatchChange,
) -> Result<Vec<Record>> {
    let mut records = Vec::new();
    for (tag, add) in &change.tags {
        records.extend(tag_records(conn, tag, hashes, *add)?);
    }
    if !change.corrections.is_empty() {
        for hash in hashes {
            records.extend(correct_records(conn, hash, &change.corrections)?);
        }
    }
    Ok(records)
}

/// Hash prefixes from the command line, with `-` replaced by those read from
/// standard input, one per line (as `castle find --hashes` prints them).
/// Call before taking the store lock: in `castle find --hashes | castle tag
/// X -`, the find holds a shared lock until it has written everything, so a
/// tag that took the exclusive lock first and then waited for input would
/// never get it.
pub fn read_stdin_hashes(prefixes: Vec<String>) -> Result<Vec<String>> {
    if !prefixes.iter().any(|p| p == "-") {
        return Ok(prefixes);
    }
    if std::io::stdin().is_terminal() {
        bail!("`-` reads hashes from standard input; pipe them in");
    }
    let mut given = Vec::new();
    for p in prefixes {
        if p != "-" {
            given.push(p);
            continue;
        }
        for line in std::io::stdin().lock().lines() {
            let line = line?;
            let line = line.trim();
            if !line.is_empty() {
                given.push(line.to_string());
            }
        }
    }
    Ok(given)
}

/// Full hashes for `prefixes`, each once, in the order given.
fn resolve_all(conn: &Connection, prefixes: &[String]) -> Result<Vec<String>> {
    let mut seen = std::collections::HashSet::new();
    let mut hashes = Vec::new();
    for p in prefixes {
        let h = db::resolve(conn, p)?;
        if seen.insert(h.clone()) {
            hashes.push(h);
        }
    }
    Ok(hashes)
}

/// `castle tag` and `castle untag`.
pub fn tag_cmd(
    store: &Store,
    conn: &mut Connection,
    device: &str,
    tag: &str,
    prefixes: &[String],
    add: bool,
) -> Result<()> {
    let hashes = resolve_all(conn, prefixes)?;
    if hashes.is_empty() {
        bail!("no hashes given");
    }
    let records = tag_records(conn, tag, &hashes, add)?;
    record(store, conn, device, &records)?;
    let name = match records.first() {
        Some(Record::Tag { tag, .. } | Record::Untag { tag, .. }) => tag.clone(),
        _ => normalize_tag(tag)?,
    };
    let unchanged = hashes.len() - records.len();
    let (verb, already) = if add {
        ("tagged", "already had it")
    } else {
        ("untagged", "did not have it")
    };
    let mut msg = format!("{verb} {} blob(s) {name:?}", records.len());
    if unchanged > 0 {
        msg.push_str(&format!("; {unchanged} {already}"));
    }
    say!("{msg}");
    Ok(())
}

/// `castle tags`: every tag with the number of blobs that have it.
pub fn tags_cmd(conn: &Connection, json: bool) -> Result<()> {
    let tags = db::tag_counts(conn)?;
    if tags.is_empty() {
        say!("no tags yet (`castle tag NAME HASH...` adds one)");
    }
    if json {
        return crate::query::print_json(&tags);
    }
    for t in tags {
        println!("{:>8}  {}", t.count, t.tag);
    }
    Ok(())
}

/// `castle correct`.
pub fn correct_cmd(
    store: &Store,
    conn: &mut Connection,
    device: &str,
    prefix: &str,
    corrections: &[Correction],
) -> Result<()> {
    if corrections.is_empty() {
        bail!("nothing to correct: give --taken, --location or --reset");
    }
    let hash = db::resolve(conn, prefix)?;
    let records = correct_records(conn, &hash, corrections)?;
    record(store, conn, device, &records)?;
    if records.is_empty() {
        say!("{}: nothing changed", &hash[..12]);
    } else {
        say!("{}: {} correction(s) recorded", &hash[..12], records.len());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_normalized_and_checked() {
        assert_eq!(normalize_tag("  Lisbon \t 2019 ").unwrap(), "Lisbon 2019");
        // NFD input becomes NFC.
        assert_eq!(normalize_tag("Cafe\u{301}").unwrap(), "Caf\u{e9}");
        assert!(normalize_tag("   ").is_err());
        assert!(normalize_tag("a,b").is_err());
        assert!(normalize_tag("a\u{7}b").is_err());
        assert!(normalize_tag(&"x".repeat(101)).is_err());
        assert!(normalize_tag(&"ü".repeat(100)).is_ok());
        assert_eq!(tag_key("Ärger"), tag_key("äRGER"));
        assert_eq!(tag_key("Straße"), tag_key("STRASSE"));
        assert_eq!(tag_key("A\u{30a}"), tag_key("\u{e5}"), "decomposed or not");
        assert_eq!(tag_key("ΣΊΣΥΦΟΣ"), tag_key("σίσυφος"));
        assert_eq!(search_key(" LISBON  2019"), "lisbon 2019");
        assert!(is_plausible_tag("Lisbon 2019") && is_plausible_tag("Caf\u{301}"));
        for bad in ["", " x", "x ", "a,b", "a\nb", &"x".repeat(1601)] {
            assert!(!is_plausible_tag(bad), "{bad:?}");
        }
    }

    #[test]
    fn batch_changes_are_checked() {
        let tags = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let c =
            BatchChange::new(&tags(&["Beach", " beach ", "Sea"]), &tags(&["old"]), vec![]).unwrap();
        assert_eq!(
            c.tags,
            [
                ("Beach".to_string(), true),
                ("Sea".to_string(), true),
                ("old".to_string(), false)
            ]
        );
        assert!(BatchChange::new(&tags(&["Straße"]), &tags(&["STRASSE"]), vec![]).is_err());
        assert!(BatchChange::new(&tags(&["a,b"]), &[], vec![]).is_err());
        assert!(BatchChange::new(&[], &[], vec![]).unwrap().is_empty());
    }

    #[test]
    fn capture_times_are_parsed_into_index_form() {
        for (input, want) in [
            ("2019", "2019"),
            ("2019-06", "2019-06"),
            ("2019-06-14", "2019-06-14"),
            ("2019-06-14 12:30", "2019-06-14T12:30:00"),
            ("2019-06-14T12:30:45", "2019-06-14T12:30:45"),
            ("2019-06-14 12:30:45Z", "2019-06-14T12:30:45Z"),
            ("2019-06-14T12:30+02:00", "2019-06-14T12:30:00+02:00"),
            ("2019-06-14T12:30:45-05:30", "2019-06-14T12:30:45-05:30"),
            ("2020-02-29", "2020-02-29"),
            (" 1987-03-01 ", "1987-03-01"),
        ] {
            let got = parse_taken(input).unwrap();
            assert_eq!(got, want, "{input}");
            assert_eq!(parse_taken(&got).unwrap(), got, "idempotent: {input}");
        }
        for bad in [
            "",
            "19",
            "2019-13",
            "2019-02-30",
            "2019-02-29",
            "2019-06-14 25:00",
            "2019-06-14 12",
            "2019-06 12:00",
            "2019-06-14 12:30:61",
            "2019-06-14 12:30+2",
            "2019-06-14T12:30:00Z01:00",
            "2019-06-14T12:30:00Zulu",
            "2019/06/14",
            "2019-06-14-01",
            "yesterday",
        ] {
            assert!(parse_taken(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn annotations_replay_in_order() {
        let h = "a".repeat(64);
        let tag = |tag: &str, add: bool| {
            if add {
                Record::Tag {
                    seq: 0,
                    hash: h.clone(),
                    tag: tag.into(),
                    at: 0,
                }
            } else {
                Record::Untag {
                    seq: 0,
                    hash: h.clone(),
                    tag: tag.into(),
                    at: 0,
                }
            }
        };
        let mut a = Annotations::default();
        a.apply(&tag("Lisbon", true));
        a.apply(&tag("lisbon", true));
        a.apply(&tag("Beach", true));
        assert_eq!(a.tags, ["Lisbon", "Beach"]);
        a.apply(&tag("LISBON", false));
        assert_eq!(a.tags, ["Beach"]);
        let correct = |c| Record::Correct {
            seq: 0,
            hash: h.clone(),
            correction: c,
            at: 0,
        };
        a.apply(&correct(Correction::TakenAt(Some("2019".into()))));
        a.apply(&correct(Correction::Location(Some(Location {
            lat: 1.0,
            lon: 2.0,
        }))));
        a.apply(&correct(Correction::TakenAt(None)));
        assert_eq!(a.taken_at, None);
        assert_eq!(a.location, Some(Location { lat: 1.0, lon: 2.0 }));
        assert!(!a.is_empty());
    }

    use crate::db;
    use crate::ingest::tests::{count, opts, setup};
    use crate::ingest::{self, ingest};
    use crate::log::LogWriter;
    use crate::maintenance::tests::{hash_of, snapshot};
    use crate::maintenance::{self, reindex};
    use crate::query::{self, FilterArgs, FindArgs};

    fn found(conn: &Connection, a: FindArgs) -> Vec<String> {
        let mut paths: Vec<String> = query::search(conn, &a)
            .unwrap()
            .0
            .into_iter()
            .map(|h| h.paths[0].rsplit('/').next().unwrap().to_string())
            .collect();
        paths.sort();
        paths
    }

    fn tag(store: &Store, conn: &mut Connection, t: &str, hashes: &[&String], add: bool) {
        let hashes: Vec<String> = hashes.iter().map(|h| (*h).clone()).collect();
        let records = tag_records(conn, t, &hashes, add).unwrap();
        record(store, conn, "test", &records).unwrap();
    }

    fn correct(store: &Store, conn: &mut Connection, hash: &str, c: &[Correction]) -> usize {
        let records = correct_records(conn, hash, c).unwrap();
        record(store, conn, "test", &records).unwrap();
        records.len()
    }

    #[test]
    fn tags_and_corrections_are_searched_survive_reindex_and_go_with_removal() {
        let (dir, store, mut conn) = setup("annotate");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let other = hash_of(&conn, "other.txt");

        tag(&store, &mut conn, "Lisbon 2019", &[&fox, &other], true);
        // The existing spelling wins; already tagged blobs get no record.
        let again = tag_records(&conn, "LISBON  2019", std::slice::from_ref(&fox), true).unwrap();
        assert!(again.is_empty());
        tag(&store, &mut conn, "beach", &[&fox], true);
        tag(&store, &mut conn, "BEACH", &[&other], true);
        assert_eq!(
            db::tags_of(&conn, &other).unwrap(),
            ["beach", "Lisbon 2019"]
        );
        tag(&store, &mut conn, "lisbon 2019", &[&other], false);
        assert_eq!(
            db::tag_counts(&conn).unwrap(),
            [
                db::TagCount {
                    tag: "beach".into(),
                    count: 2
                },
                db::TagCount {
                    tag: "Lisbon 2019".into(),
                    count: 1
                },
            ]
        );

        let by_tags = |tags: &[&str]| {
            FindArgs::from(FilterArgs {
                tags: tags.iter().map(|t| t.to_string()).collect(),
                ..Default::default()
            })
        };
        assert_eq!(found(&conn, by_tags(&["Beach"])), ["note.txt", "other.txt"]);
        assert_eq!(
            found(&conn, by_tags(&["beach", "lisbon 2019"])),
            ["note.txt"]
        );
        assert!(found(&conn, by_tags(&["nope"])).is_empty());

        // A text file gets a capture date and a place by hand.
        let taken = Correction::TakenAt(Some("1987-03-01".into()));
        let lisbon = Location {
            lat: 38.72,
            lon: -9.14,
        };
        assert_eq!(
            correct(
                &store,
                &mut conn,
                &other,
                &[taken.clone(), Correction::Location(Some(lisbon))]
            ),
            2
        );
        assert_eq!(
            correct(&store, &mut conn, &other, &[taken]),
            0,
            "no change, no record"
        );
        let when = |after: Option<&str>, before: Option<&str>| {
            FindArgs::from(FilterArgs {
                after: after.map(Into::into),
                before: before.map(Into::into),
                ..Default::default()
            })
        };
        assert_eq!(
            found(&conn, when(Some("1987"), Some("1988"))),
            ["other.txt"]
        );
        // A time known only to the month or year is that whole period, found
        // by any search it overlaps.
        correct(
            &store,
            &mut conn,
            &other,
            &[Correction::TakenAt(Some("1987".into()))],
        );
        for (after, before) in [
            (Some("1987-03"), Some("1987-12")),
            (Some("1987-01"), Some("1988")),
            (None, Some("1987-06")),
            (Some("1987-12-31"), None),
            (Some("1986"), Some("1987-01-02")),
        ] {
            assert_eq!(
                found(&conn, when(after, before)),
                ["other.txt"],
                "{after:?} {before:?}"
            );
        }
        for (after, before) in [
            (Some("1988"), None),
            (None, Some("1987")),
            (Some("1986"), Some("1986-12")),
        ] {
            assert!(
                found(&conn, when(after, before)).is_empty(),
                "{after:?} {before:?}"
            );
        }
        correct(
            &store,
            &mut conn,
            &other,
            &[Correction::TakenAt(Some("1987-03-01".into()))],
        );
        let near = FindArgs::from(FilterArgs {
            near: Some(query::parse_near("38.7,-9.1").unwrap()),
            radius: 10.0,
            ..Default::default()
        });
        assert_eq!(found(&conn, near), ["other.txt"]);
        // The map's box and its "has a location" go by the correction too.
        let within = |area: &str| {
            FindArgs::from(FilterArgs {
                within: Some(query::parse_area(area).unwrap()),
                ..Default::default()
            })
        };
        let located = || {
            FindArgs::from(FilterArgs {
                located: true,
                ..Default::default()
            })
        };
        assert_eq!(found(&conn, within("38,-10,39,-9")), ["other.txt"]);
        assert!(found(&conn, located()).contains(&"other.txt".to_string()));
        let paris = Location {
            lat: 48.85,
            lon: 2.35,
        };
        correct(
            &store,
            &mut conn,
            &other,
            &[Correction::Location(Some(paris))],
        );
        assert!(found(&conn, within("38,-10,39,-9")).is_empty());
        assert_eq!(found(&conn, within("48,2,49,3")), ["other.txt"]);
        correct(
            &store,
            &mut conn,
            &other,
            &[Correction::Location(Some(lisbon))],
        );
        let info = query::blob_info(&conn, &other, 0).unwrap();
        assert_eq!(info.taken_source.as_deref(), Some("corrected"));
        assert!(info.location_corrected);
        assert!(info.found.as_ref().is_some_and(|f| f.taken_at.is_none()));

        // The index holds nothing the log does not: a rebuild is the same.
        let before = snapshot(&conn);
        assert!(
            maintenance::verify(&store, &conn, false)
                .unwrap()
                .index_mismatch
                .is_empty()
        );
        drop(conn);
        let s = reindex(&store, None).unwrap();
        assert!(s.complete());
        let mut conn = db::open(&store.index_path()).unwrap();
        assert_eq!(snapshot(&conn), before);

        // Undoing a correction brings back what the file says (here: nothing).
        correct(&store, &mut conn, &other, &[Correction::TakenAt(None)]);
        let info = query::blob_info(&conn, &other, 0).unwrap();
        assert_eq!(info.taken_at, None);
        assert_eq!(info.lat, Some(38.72));

        // An index that disagrees with the log is reported.
        conn.execute("DELETE FROM tags WHERE tag_key = 'beach'", [])
            .unwrap();
        conn.execute("UPDATE corrections SET lat = 0", []).unwrap();
        let v = maintenance::verify(&store, &conn, false).unwrap();
        assert_eq!(v.index_mismatch.len(), 3, "{:?}", v.index_mismatch);
        drop(conn);
        reindex(&store, None).unwrap();
        let mut conn = db::open(&store.index_path()).unwrap();

        // Removal takes tags and corrections along, also on replay, and
        // content ingested again starts without them.
        maintenance::remove(
            &store,
            &mut conn,
            std::slice::from_ref(&other),
            "test",
            true,
        )
        .unwrap();
        assert_eq!(count(&conn, "SELECT count(*) FROM corrections"), 0);
        assert_eq!(db::tags_of(&conn, &other).unwrap(), Vec::<String>::new());
        let o = ingest::Options {
            allow_removed: true,
            rehash: true,
            ..opts()
        };
        ingest(&store, &mut conn, &[dir.join("src")], &o).unwrap();
        let before = snapshot(&conn);
        assert!(db::tags_of(&conn, &other).unwrap().is_empty());
        drop(conn);
        reindex(&store, None).unwrap();
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(snapshot(&conn), before);
        assert_eq!(db::tags_of(&conn, &fox).unwrap(), ["beach", "Lisbon 2019"]);
    }

    #[test]
    fn a_logged_change_the_index_missed_is_recovered_before_use() {
        let (dir, store, mut conn) = setup("annotate-behind");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        assert!(!maintenance::needs_rebuild(&store).unwrap());

        // The tag is logged, but its index update fails (here: never runs).
        let records = tag_records(&conn, "Lisbon", std::slice::from_ref(&fox), true).unwrap();
        {
            let mut log = LogWriter::open(&store, "test").unwrap();
            log.append(records[0].clone()).unwrap();
            log.sync().unwrap();
        }
        drop(conn);
        // The index is behind the log, so it is rebuilt before it is trusted,
        // and untagging then finds the tag.
        assert!(maintenance::needs_rebuild(&store).unwrap());
        crate::rebuild_if_needed(&store).unwrap();
        assert!(!maintenance::needs_rebuild(&store).unwrap());
        let mut conn = db::open(&store.index_path()).unwrap();
        assert_eq!(db::tags_of(&conn, &fox).unwrap(), ["Lisbon"]);
        tag(&store, &mut conn, "lisbon", &[&fox], false);
        assert!(db::tags_of(&conn, &fox).unwrap().is_empty());
        assert!(
            !maintenance::needs_rebuild(&store).unwrap(),
            "writes keep it current"
        );
    }

    #[test]
    fn corrected_coordinates_replay_exactly() {
        let (dir, store, mut conn) = setup("annotate-float");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let at = Location {
            lat: -40.04478133029677,
            lon: -99.09055574272145,
        };
        correct(&store, &mut conn, &fox, &[Correction::Location(Some(at))]);
        assert_eq!(db::annotations_of(&conn, &fox).unwrap().location, Some(at));
        assert!(
            maintenance::verify(&store, &conn, false)
                .unwrap()
                .index_mismatch
                .is_empty()
        );
        drop(conn);
        reindex(&store, None).unwrap();
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(db::annotations_of(&conn, &fox).unwrap().location, Some(at));
    }

    #[test]
    fn tags_are_one_tag_under_unicode_case_folding_and_verify_checks_keys() {
        let (dir, store, mut conn) = setup("annotate-fold");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let other = hash_of(&conn, "other.txt");
        tag(&store, &mut conn, "Straße", &[&fox], true);
        tag(&store, &mut conn, "STRASSE", &[&fox, &other], true);
        assert_eq!(
            db::tag_counts(&conn).unwrap(),
            [db::TagCount {
                tag: "Straße".into(),
                count: 2
            }]
        );
        let by = |t: &str| {
            FindArgs::from(FilterArgs {
                tags: vec![t.into()],
                ..Default::default()
            })
        };
        assert_eq!(found(&conn, by("strasse")).len(), 2);

        // An index whose stored key is wrong finds nothing; verify says so.
        assert!(
            maintenance::verify(&store, &conn, false)
                .unwrap()
                .index_mismatch
                .is_empty()
        );
        conn.execute("UPDATE tags SET tag_key = 'x' WHERE hash = ?1", [&fox])
            .unwrap();
        let v = maintenance::verify(&store, &conn, false).unwrap();
        assert_eq!(v.index_mismatch.len(), 2, "{:?}", v.index_mismatch);
    }

    #[test]
    fn setting_all_tags_at_once() {
        let (dir, store, mut conn) = setup("annotate-set");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let fox = hash_of(&conn, "note.txt");
        let set = |conn: &mut Connection, tags: &[&str]| {
            let tags: Vec<String> = tags.iter().map(|t| t.to_string()).collect();
            let records = set_tags_records(conn, &fox, &tags).unwrap();
            record(&store, conn, "test", &records).unwrap();
            records.len()
        };
        assert_eq!(set(&mut conn, &["a", "b", "B"]), 2);
        assert_eq!(set(&mut conn, &["A", "c", "d"]), 3, "untag b, tag c and d");
        assert_eq!(db::tags_of(&conn, &fox).unwrap(), ["a", "c", "d"]);
        assert_eq!(set(&mut conn, &[]), 3);
        let bad = set_tags_records(&conn, &fox, &["ok".into(), "a,b".into()]);
        assert!(bad.is_err());
    }
}
