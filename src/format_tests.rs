//! Store format 1 (`docs/store-format.md`) against `testdata/store-v1`, a
//! small store of it with made-up content, written by hand to the spec and
//! checked in. These tests fail if castle stops reading that store exactly
//! as it did, or would write its records differently: either is a change of
//! the store format, which needs a new format version, not an edit of the
//! fixture.
//!
//! The fixture has three devices' logs: `archive-box` (ingests, one of a
//! non-UTF-8 path, tags, an untag in other case, corrections and a reset, a
//! tombstone whose history was forgotten), `laptop` (a second source of one
//! file, content removed and ingested again) and `old-desktop` (a record from
//! before sequence numbers). Five blobs, one of them a PDF with kept OCR text.

use std::fs;
use std::path::{Path, PathBuf};

use crate::db;
use crate::log::{self, Correction, Location, LogWriter, Record};
use crate::maintenance;
use crate::store::{self, Store, tests::temp_dir};

const NOTE: &str = "1988ee24a730490f34440ddeaa91d80b25c59dc23559df812f7b8a8a9922a124";
const LETTER: &str = "85f9d8def36a8677de09024f3b173248461c8e46fe88985f6dad1e8ba055ea35";
const MENU: &str = "16c02f2e5ced0cc1a7afb912f1bb8b91585deea6f47a3e2fb0a0fc0c36c9bb5c";
const SCAN: &str = "62bf38d358df87c376fa3844d48672b4b43f2538d37e374456cb39f2844a455a";
const BACK: &str = "d2a2e3054ce1d37938e27010a81fc1b904766b47d59bfd965446a9acefb83bd9";
const REMOVED: &str = "b423c4587ad79cf22aba9e3ae37534137cb5f99f506f286081c2c6b8318b847e";

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/store-v1")
}

/// Every file of the fixture with its bytes, by path relative to it.
fn files(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out: Vec<(PathBuf, Vec<u8>)> = walkdir::WalkDir::new(root)
        .into_iter()
        .map(Result::unwrap)
        .filter(|e| e.file_type().is_file())
        .map(|e| {
            let rel = e.path().strip_prefix(root).unwrap().to_path_buf();
            (rel, fs::read(e.path()).unwrap())
        })
        .collect();
    out.sort();
    out
}

/// A copy of the fixture to change, in a temporary directory.
fn copy(name: &str) -> (store::tests::TestDir, PathBuf) {
    let dir = temp_dir(name);
    let root = dir.join("store");
    for (rel, bytes) in files(&fixture()) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    (dir, root)
}

#[test]
fn records_read_and_write_byte_for_byte() {
    let root = fixture();
    assert_eq!(
        fs::read_to_string(root.join("castle-store.json")).unwrap(),
        store::marker_text(),
        "castle writes the marker it reads"
    );
    let mut records = 0;
    for (rel, bytes) in files(&root.join("log")) {
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.ends_with('\n'), "{rel:?}");
        for line in text.lines() {
            let record = log::parse_line(line.as_bytes())
                .unwrap_or_else(|e| panic!("{rel:?}: {line}: {e:#}"));
            records += 1;
            // Records from before sequence numbers are read, never written.
            if record.seq() > 0 {
                assert_eq!(serde_json::to_string(&record).unwrap(), line, "{rel:?}");
            }
        }
    }
    assert_eq!(records, 19);
}

#[test]
fn the_fixture_is_read_without_changing_it() {
    let before = files(&fixture());
    let store = Store::open(&fixture()).unwrap();
    assert_eq!(store.format().unwrap(), store::FORMAT);
    assert!(
        store.lock_shared().unwrap().is_none(),
        "it has no lock file"
    );
    let replayed = maintenance::replay(&store).unwrap();
    assert_eq!(replayed.max_seq, 18);
    assert_eq!(files(&fixture()), before);
}

#[test]
fn opens_replays_reindexes_and_verifies() {
    let (_dir, root) = copy("format-v1");
    let store = Store::open(&root).unwrap();
    let r = maintenance::replay(&store).unwrap();

    let mut live: Vec<&str> = r.sources.keys().map(String::as_str).collect();
    live.sort();
    assert_eq!(live, [MENU, NOTE, SCAN, LETTER, BACK]);
    let mut removed: Vec<&str> = r.removed.keys().map(String::as_str).collect();
    removed.sort();
    assert_eq!(removed, [REMOVED]);
    assert!(r.history.is_empty(), "the tombstone is all that is left");

    // Sources: legacy records first, then by seq.
    let sources = |h: &str| -> Vec<(String, Vec<u8>, u64)> {
        r.sources[h]
            .iter()
            .map(|s| (s.device.clone(), s.raw.clone(), s.seq))
            .collect()
    };
    assert_eq!(
        sources(LETTER),
        [
            (String::from("old-desktop"), b"/data/letter.txt".to_vec(), 0),
            (
                String::from("archive-box"),
                b"/home/user/letters/letter.txt".to_vec(),
                2
            ),
        ]
    );
    assert_eq!(
        sources(MENU),
        [(
            String::from("archive-box"),
            b"/home/user/caf\xe9/menu.txt".to_vec(),
            3
        )]
    );
    assert_eq!(r.sources[MENU][0].path, "/home/user/caf\\xE9/menu.txt");
    assert_eq!(sources(NOTE).len(), 2);
    let laptop = &r.sources[NOTE][1];
    assert_eq!((laptop.mtime, laptop.mtime_ns), (None, None));
    let first = &r.sources[NOTE][0];
    assert_eq!(
        (first.size, first.mtime, first.mtime_ns, first.at),
        (23, Some(1699999000), Some(1699999000123456789), 1700000000)
    );
    assert_eq!(sources(BACK)[0].2, 18, "ingested again after its removal");

    // Tags and corrections.
    let note = &r.annotations[NOTE];
    assert_eq!(note.tags, ["Fixture Trip"], "untag ignores case");
    assert_eq!(note.taken_at.as_deref(), Some("2019-06-14T12:30:00+01:00"));
    assert_eq!(
        note.location,
        Some(Location {
            lat: 38.72,
            lon: -9.14
        })
    );
    let letter = &r.annotations[LETTER];
    assert_eq!(letter.tags, ["Fixture Trip"]);
    assert_eq!(letter.taken_at.as_deref(), Some("2018-03"));
    assert_eq!(letter.location, None, "reset");
    assert_eq!(r.annotations[MENU].tags, ["Straße"]);
    assert!(!r.annotations.contains_key(SCAN));
    assert_eq!(
        store.read_ocr(SCAN).as_deref(),
        Some("fixture words recognised in a scan\n")
    );

    // A rebuilt index agrees with the log and the blobs, and rebuilding it
    // leaves the log as it was: there is no history to forget.
    let logs = files(&root.join("log"));
    let summary = maintenance::reindex(&store, None).unwrap();
    assert!(summary.complete(), "{summary:?}");
    assert_eq!((summary.blobs, summary.sources), (5, 7));
    assert_eq!(files(&root.join("log")), logs);
    let conn = db::open(&store.index_path()).unwrap();
    assert_eq!(
        maintenance::verify(&store, &conn, true).unwrap().problems(),
        0
    );
    assert_eq!(db::tags_of(&conn, MENU).unwrap(), ["Straße"]);
    assert_eq!(
        db::tag_spelling(&conn, &crate::annotate::tag_key("STRASSE")).unwrap(),
        Some("Straße".into())
    );
    assert!(db::removed_set(&conn).unwrap().contains(REMOVED));
    // The kept OCR text is the scan's text, with or without pdftotext.
    let ocr_hits: Vec<String> = conn
        .prepare(
            "SELECT b.hash FROM text_fts t JOIN blobs b ON b.id = t.rowid \
             WHERE text_fts MATCH 'recognised'",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(ocr_hits, [SCAN]);
}

#[test]
fn replicates_into_a_new_store_and_back_without_duplicates() {
    let (dir, root) = copy("format-replicate");
    let source = Store::open_writable(&root).unwrap();
    maintenance::reindex(&source, None).unwrap();
    let mut source_conn = db::open(&source.index_path()).unwrap();
    let dest = Store::open_or_create(&dir.join("replica")).unwrap();
    let mut conn = db::open(&dest.index_path()).unwrap();

    let s = crate::replicate::run(&source, &dest, &mut conn).unwrap();
    assert_eq!((s.records, s.blobs, s.ocr, s.skipped), (19, 5, 1, 0));
    drop(conn);
    assert!(maintenance::reindex(&dest, None).unwrap().complete());
    let mut conn = db::open(&dest.index_path()).unwrap();
    assert_eq!(
        maintenance::verify(&dest, &conn, true).unwrap().problems(),
        0
    );
    let (a, b) = (
        maintenance::replay(&source).unwrap(),
        maintenance::replay(&dest).unwrap(),
    );
    assert_eq!(a.annotations, b.annotations);
    assert_eq!(a.removed, b.removed);

    // Every record has the same identity in both stores: nothing more to copy.
    let none = crate::replicate::Summary::default();
    assert_eq!(
        crate::replicate::run(&source, &dest, &mut conn).unwrap(),
        none
    );
    assert_eq!(
        crate::replicate::run(&dest, &source, &mut source_conn).unwrap(),
        none
    );
}

#[test]
fn appending_continues_the_sequence_and_keeps_the_format() {
    let (_dir, root) = copy("format-v1-append");
    let store = Store::open_writable(&root).unwrap();
    let mut w = LogWriter::open(&store, "laptop").unwrap();
    let seq = w
        .append(Record::Correct {
            seq: 0,
            hash: BACK.into(),
            correction: Correction::TakenAt(Some("2020".into())),
            at: 1700000050,
        })
        .unwrap();
    drop(w);
    assert_eq!(seq, 19);
    assert_eq!(
        fs::read_to_string(root.join("castle-store.json")).unwrap(),
        store::marker_text()
    );
    let r = maintenance::replay(&store).unwrap();
    assert_eq!(r.annotations[BACK].taken_at.as_deref(), Some("2020"));
}

#[test]
fn a_store_from_before_format_1_reads_the_same_and_is_upgraded_on_writing() {
    let want = maintenance::replay(&Store::open(&fixture()).unwrap()).unwrap();
    for (n, prototype) in ["{\"castle_store\": 1}\n", "{\"castle_store\": 2}\n"]
        .iter()
        .enumerate()
    {
        let (_dir, root) = copy(&format!("format-prototype-{n}"));
        let marker = root.join("castle-store.json");
        fs::write(&marker, prototype).unwrap();
        let store = Store::open_writable(&root).unwrap();
        assert_eq!(store.format().unwrap(), store::PROTOTYPE);
        let r = maintenance::replay(&store).unwrap();
        assert_eq!(
            (r.max_seq, &r.annotations, &r.removed),
            (want.max_seq, &want.annotations, &want.removed)
        );
        assert_eq!(fs::read_to_string(&marker).unwrap(), *prototype);
        let mut w = LogWriter::open(&store, "laptop").unwrap();
        w.append(Record::Remove {
            seq: 0,
            hash: BACK.into(),
            at: 1700000050,
        })
        .unwrap();
        drop(w);
        assert_eq!(fs::read_to_string(&marker).unwrap(), store::marker_text());
    }
}

#[test]
fn a_newer_format_is_refused_not_misread() {
    let (_dir, root) = copy("format-newer");
    let marker = root.join("castle-store.json");
    fs::write(&marker, "{\"castle_store_format\": 2}\n").unwrap();
    for err in [
        Store::open(&root).err().unwrap(),
        Store::open_writable(&root).err().unwrap(),
        Store::open_or_create(&root).err().unwrap(),
    ] {
        let err = err.to_string();
        assert!(
            err.contains("store format 2") && err.contains("Upgrade castle"),
            "{err}"
        );
    }
    assert!(!root.join("index.sqlite").exists() && !root.join("lock").exists());

    // In a format 1 store, a record that format 1 does not have stops replay,
    // rather than being skipped or read in part.
    fs::write(&marker, store::marker_text()).unwrap();
    let store = Store::open(&root).unwrap();
    let log = root.join("log/laptop.jsonl");
    let original = fs::read_to_string(&log).unwrap();
    for line in [
        format!(r#"{{"op":"rename","seq":19,"hash":"{NOTE}","name":"x","at":1}}"#),
        format!(r#"{{"op":"tag","seq":19,"hash":"{NOTE}","tag":"x","by":"y","at":1}}"#),
        format!(
            r#"{{"op":"correct","seq":19,"hash":"{NOTE}","field":"camera","value":"x","at":1}}"#
        ),
    ] {
        fs::write(&log, format!("{original}{line}\n")).unwrap();
        let err = format!("{:#}", log::read_all(&store).unwrap_err());
        assert!(err.contains("laptop.jsonl:4"), "{err}");
    }
}

#[test]
fn a_damaged_last_line_stops_reads_and_writes_alike_and_verify_lists_it() {
    let (_dir, root) = copy("format-damaged");
    let store = Store::open_writable(&root).unwrap();
    maintenance::reindex(&store, None).unwrap();
    let log = root.join("log/laptop.jsonl");
    let mut text = fs::read_to_string(&log).unwrap();
    text.push_str("{\"op\":\"ingest\",\"seq\":19,\"hash\":\"damaged\"}\n");
    fs::write(&log, text).unwrap();

    let log = store.root().join("log/laptop.jsonl");
    let want = format!("{}:4: damaged log record", log.display());
    // Reading (find, serve) checks whether the index is behind the log...
    let read = format!(
        "{:#}",
        maintenance::rebuild_before_reading(&store).unwrap_err()
    );
    // ...writing numbers the next record, and a rebuild replays the log.
    let write = format!("{:#}", LogWriter::open(&store, "laptop").err().unwrap());
    let rebuild = format!("{:#}", maintenance::reindex(&store, None).unwrap_err());
    assert!(read.starts_with(&want), "{read}");
    assert_eq!(read, write);
    assert_eq!(read, rebuild);
    assert!(read.contains(log::DAMAGED_FIX), "{read}");

    // verify lists it as a problem rather than failing.
    let conn = db::open_read_only(&store.index_path()).unwrap();
    let s = maintenance::verify(&store, &conn, false).unwrap();
    assert_eq!(s.problems(), 1);
    assert_eq!((s.damaged[0].path.clone(), s.damaged[0].line), (log, 4));
}
