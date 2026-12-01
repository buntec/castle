//! The web UI's Folders view: the paths content was ingested from, as a tree
//! of devices, folders and files, one folder at a time.
//!
//! A path's versions are its `provenance` rows (one per content it has had);
//! its current content is the latest ingest (`last_seq`). Folders are listed
//! by a range scan of the paths under them, in the order of the primary key
//! (`device, raw`), so a listing reads only that folder's subtree.
//!
//! Folders are addressed by their exact bytes (`raw`, ending in `/`), never by
//! their text, which is lossy for paths that are not UTF-8.

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::db;
use crate::source_path;

/// Files listed per request, at most.
pub const PAGE: usize = 500;

/// Which paths a listing counts: those whose current content matches.
#[derive(Default)]
pub struct Filter {
    /// The blobs the search's filters match; `None`: every blob.
    pub blobs: Option<HashSet<String>>,
    /// Lowercase text the path itself must contain.
    pub path: Option<String>,
}

impl Filter {
    /// The filters of a search: `path` on the path itself, the others on
    /// its content (see [`Filter`]). Errors are nearly always the query's,
    /// such as FTS5 syntax.
    pub fn of(conn: &Connection, mut args: crate::query::FilterArgs) -> Result<Filter> {
        Ok(Filter {
            // Not the search's `path`, which matches any path of the content.
            path: args.path.take().map(|p| p.to_lowercase()),
            blobs: if args.filters_content() {
                Some(crate::query::matching_hashes(conn, &args)?)
            } else {
                None
            },
        })
    }

    fn matches(&self, current: &PathRow) -> bool {
        self.accepts(&current.hash, &current.path)
    }

    /// Whether a path (as text) whose current content is `hash` matches.
    pub fn accepts(&self, hash: &str, path: &str) -> bool {
        self.blobs.as_ref().is_none_or(|b| b.contains(hash))
            && self
                .path
                .as_ref()
                .is_none_or(|p| path.to_lowercase().contains(p.as_str()))
    }
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Device {
    pub name: String,
    /// Paths whose current content matches, and the sum of its sizes.
    pub files: u64,
    pub bytes: u64,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Folder {
    /// Relative to the folder listed; several levels at once where they
    /// hold nothing else (`sam/Pictures`). Under a device: the absolute path.
    /// As text: bytes that are not UTF-8 as `\xNN`.
    pub name: String,
    /// The exact bytes of `name` in lowercase hex, only when `name` does not
    /// say them (the `X` / `X_hex` rule of castle's JSON).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_hex: Option<String>,
    /// The folder's exact bytes, ending in `/`, in hex, always: how to list it.
    pub dir: String,
    /// As text, ending in `/`.
    pub path: String,
    /// The exact bytes of `path` in hex, only when `path` does not say them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_hex: Option<String>,
    pub files: u64,
    pub bytes: u64,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Version {
    pub hash: String,
    pub size: i64,
    /// Unix seconds, of the source file.
    pub mtime: Option<i64>,
    /// The first and latest ingest of this content at this path.
    pub first_at: i64,
    pub last_at: i64,
    pub kind: String,
    pub mime: Option<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct File {
    /// As text: bytes that are not UTF-8 as `\xNN`.
    pub name: String,
    /// The exact bytes of `name` in hex, only when `name` does not say them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_hex: Option<String>,
    /// The whole path, as text.
    pub path: String,
    /// The exact bytes of `path` in hex, only when `path` does not say them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_hex: Option<String>,
    /// Every content the path has had, latest ingest first: the first is
    /// its current content.
    pub versions: Vec<Version>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Listing {
    /// By name, ignoring case and accents.
    pub folders: Vec<Folder>,
    /// A page of the files directly in the folder, by name.
    pub files: Vec<File>,
    /// Files after this page.
    pub more_files: usize,
}

/// The current content of a path: what a listing needs of it.
struct PathRow {
    device: String,
    raw: Vec<u8>,
    path: String,
    hash: String,
    size: i64,
    last_seq: i64,
    last_at: i64,
}

/// Call `f` with each path's current row, path by path in the order of
/// `raw` (device by device without one), under `prefix` on `device`.
///
/// The current row is the latest ingest by `last_seq`, then `last_at` (log
/// records from before sequence numbers all have 0), then hash: the order of
/// `versions`. (`db::last_ingest` orders by the first two only, so on a full
/// tie it may pick another.)
fn for_each_path(
    conn: &Connection,
    device: Option<&str>,
    prefix: &[u8],
    mut f: impl FnMut(PathRow) -> Result<()>,
) -> Result<()> {
    let cols = "SELECT device, raw, path, hash, size, last_seq, last_at FROM provenance";
    let mut stmt;
    let mut rows = match (device, prefix.split_last()) {
        (None, _) => {
            stmt = conn.prepare(&format!("{cols} ORDER BY device, raw, hash"))?;
            stmt.query([])?
        }
        (Some(d), None) => {
            stmt = conn.prepare(&format!("{cols} WHERE device = ?1 ORDER BY raw, hash"))?;
            stmt.query([d])?
        }
        (Some(d), Some((last, head))) => {
            // Every path that starts with `prefix` sorts between it and the
            // prefix with its last byte (`/`) one higher.
            let mut end = head.to_vec();
            end.push(last + 1);
            stmt = conn.prepare(&format!(
                "{cols} WHERE device = ?1 AND raw >= ?2 AND raw < ?3 ORDER BY raw, hash"
            ))?;
            stmt.query(params![d, prefix, end])?
        }
    };
    let mut current: Option<PathRow> = None;
    while let Some(r) = rows.next()? {
        let (device, raw) = (r.get_ref(0)?.as_str()?, r.get_ref(1)?.as_bytes()?);
        let (last_seq, last_at): (i64, i64) = (r.get(5)?, r.get(6)?);
        match &mut current {
            Some(c) if c.raw == raw && c.device == device => {
                // Rows come by hash: on a tie, the later hash wins.
                if (last_seq, last_at) >= (c.last_seq, c.last_at) {
                    c.hash = r.get(3)?;
                    c.size = r.get(4)?;
                    (c.last_seq, c.last_at) = (last_seq, last_at);
                }
                continue;
            }
            _ => {}
        }
        let next = PathRow {
            device: device.to_string(),
            raw: raw.to_vec(),
            path: r.get(2)?,
            hash: r.get(3)?,
            size: r.get(4)?,
            last_seq,
            last_at,
        };
        if let Some(done) = current.replace(next) {
            f(done)?;
        }
    }
    if let Some(done) = current {
        f(done)?;
    }
    Ok(())
}

/// The devices with paths that match, by name.
pub fn devices(conn: &Connection, filter: &Filter) -> Result<Vec<Device>> {
    let mut out: Vec<Device> = Vec::new();
    for_each_path(conn, None, b"", |p| {
        if !filter.matches(&p) {
            return Ok(());
        }
        match out.last_mut() {
            Some(d) if d.name == p.device => {}
            _ => out.push(Device {
                name: p.device,
                files: 0,
                bytes: 0,
            }),
        }
        let d = out.last_mut().expect("pushed");
        d.files += 1;
        d.bytes += p.size.max(0) as u64;
        Ok(())
    })?;
    Ok(out)
}

/// The longest start `a` and `b` share that ends in `/`.
fn common_dir(a: &[u8], b: &[u8]) -> usize {
    let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    a[..same]
        .iter()
        .rposition(|&c| c == b'/')
        .map_or(0, |i| i + 1)
}

/// A subfolder being counted: `key` is its first level (with its `/`),
/// `common` the folders all its matching paths share below `prefix`.
struct Pending {
    key: Vec<u8>,
    common: Vec<u8>,
    files: u64,
    bytes: u64,
}

/// What is in folder `dir` (its bytes, ending in `/`; empty for the device's
/// top) on `device`, of the paths that match: its subfolders, with chains of
/// folders that hold nothing but one subfolder taken as one, and the page of
/// its files that starts at `offset`.
pub fn list(
    conn: &Connection,
    device: &str,
    dir: &[u8],
    filter: &Filter,
    offset: usize,
) -> Result<Listing> {
    let mut folders = Vec::new();
    // Files directly in `dir`: (sort key, name, raw).
    let mut files: Vec<(String, String, Vec<u8>)> = Vec::new();
    let mut pending: Option<Pending> = None;
    let flush = |p: Pending, folders: &mut Vec<Folder>| {
        let mut bytes = dir.to_vec();
        bytes.extend_from_slice(&p.common);
        // The device's root folder, when its paths share nothing more.
        let name_raw = match &p.common[..p.common.len() - 1] {
            b"" => &b"/"[..],
            n => n,
        };
        let name = source_path::text(name_raw);
        let path = source_path::text(&bytes);
        folders.push(Folder {
            name_hex: source_path::hex_if_needed(&name, name_raw),
            path_hex: source_path::hex_if_needed(&path, &bytes),
            name,
            dir: source_path::to_hex(&bytes),
            path,
            files: p.files,
            bytes: p.bytes,
        });
    };
    for_each_path(conn, Some(device), dir, |p| {
        if !filter.matches(&p) {
            return Ok(());
        }
        let rest = &p.raw[dir.len()..];
        let Some(slash) = rest.iter().position(|&c| c == b'/') else {
            let name = source_path::text(rest);
            files.push((db::sort_key(&name), name, p.raw));
            return Ok(());
        };
        let key = &rest[..=slash];
        let parent = &rest[..=rest.iter().rposition(|&c| c == b'/').expect("has one")];
        match &mut pending {
            Some(f) if f.key == key => {
                let n = common_dir(&f.common, parent);
                f.common.truncate(n);
            }
            _ => {
                if let Some(done) = pending.replace(Pending {
                    key: key.to_vec(),
                    common: parent.to_vec(),
                    files: 0,
                    bytes: 0,
                }) {
                    flush(done, &mut folders);
                }
            }
        }
        let f = pending.as_mut().expect("set above");
        f.files += 1;
        f.bytes += p.size.max(0) as u64;
        Ok(())
    })?;
    if let Some(done) = pending {
        flush(done, &mut folders);
    }
    // Equal texts (a byte that is not UTF-8, and its escape spelled out) by
    // their bytes: `dir` is them in hex, which sorts as they do.
    folders.sort_by_cached_key(|f| (db::sort_key(&f.name), f.name.clone(), f.dir.clone()));
    files.sort_by(|a, b| (&a.0, &a.1, &a.2).cmp(&(&b.0, &b.1, &b.2)));

    let end = files.len().min(offset.saturating_add(PAGE));
    let start = offset.min(end);
    let page = files[start..end]
        .iter()
        .map(|(_, name, raw)| {
            let path = source_path::text(raw);
            Ok(File {
                name_hex: source_path::hex_if_needed(name, &raw[dir.len()..]),
                path_hex: source_path::hex_if_needed(&path, raw),
                name: name.clone(),
                path,
                versions: versions(conn, device, raw)?,
            })
        })
        .collect::<Result<_>>()?;
    Ok(Listing {
        folders,
        files: page,
        more_files: files.len() - end,
    })
}

/// Every content of one path, latest ingest first.
fn versions(conn: &Connection, device: &str, raw: &[u8]) -> Result<Vec<Version>> {
    let mut stmt = conn.prepare_cached(
        "SELECT hash, size, mtime, first_at, last_at FROM provenance
         WHERE device = ?1 AND raw = ?2 ORDER BY last_seq DESC, last_at DESC, hash DESC",
    )?;
    let mut kind = conn.prepare_cached("SELECT kind, mime FROM blobs WHERE hash = ?1")?;
    let rows = stmt.query_map(params![device, raw], |r| {
        Ok(Version {
            hash: r.get(0)?,
            size: r.get(1)?,
            mtime: r.get(2)?,
            first_at: r.get(3)?,
            last_at: r.get(4)?,
            kind: String::new(),
            mime: None,
        })
    })?;
    let mut out = Vec::new();
    for v in rows {
        let mut v = v?;
        if let Some((k, m)) = kind
            .query_row([&v.hash], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
        {
            (v.kind, v.mime) = (k, m);
        } else {
            v.kind = "other".into();
        }
        out.push(v);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::Analysis;

    /// Ingest `content` (its hash is made from it) from `raw` on `device`.
    fn add(conn: &Connection, device: &str, raw: &[u8], content: &str, mime: &str, seq: u64) {
        let hash = format!("{:0>64}", source_path::to_hex(content.as_bytes()));
        let a = Analysis {
            mime: Some(mime.to_string()),
            kind: crate::extract::kind_of(Some(mime)),
            media: None,
            text: None,
            phash: None,
        };
        if !db::has_blob(conn, &hash).unwrap() {
            db::put_blob(conn, &hash, content.len() as u64, &a, seq as i64).unwrap();
        }
        db::add_provenance(
            conn,
            &db::Source {
                device,
                path: &source_path::text(raw),
                raw,
                hash: &hash,
                size: content.len() as u64,
                mtime: Some(seq as i64 * 10),
                mtime_ns: None,
                at: seq as i64 * 100,
                seq,
            },
        )
        .unwrap();
    }

    fn hash_of(content: &str) -> String {
        format!("{:0>64}", source_path::to_hex(content.as_bytes()))
    }

    fn names(l: &Listing) -> (Vec<(&str, u64)>, Vec<&str>) {
        (
            l.folders
                .iter()
                .map(|f| (f.name.as_str(), f.files))
                .collect(),
            l.files.iter().map(|f| f.name.as_str()).collect(),
        )
    }

    fn dir(conn: &Connection, device: &str, d: &str, filter: &Filter) -> Listing {
        list(conn, device, d.as_bytes(), filter, 0).unwrap()
    }

    fn fixture() -> Connection {
        let conn = db::memory().unwrap();
        let mut seq = 0;
        let mut add_ = |dev: &str, path: &str, content: &str, mime: &str| {
            seq += 1;
            add(&conn, dev, path.as_bytes(), content, mime, seq);
        };
        add_(
            "laptop",
            "/home/sam/pics/2023/beach.jpg",
            "beach",
            "image/jpeg",
        );
        add_(
            "laptop",
            "/home/sam/pics/2023/dunes.jpg",
            "dunes",
            "image/jpeg",
        );
        add_(
            "laptop",
            "/home/sam/pics/2024/trip/hill.jpg",
            "hill",
            "image/jpeg",
        );
        add_("laptop", "/home/sam/pics/notes.txt", "v1", "text/plain");
        add_("laptop", "/home/sam/pics-old/x.txt", "x", "text/plain");
        add_("laptop", "/home/sam/pics/notes.txt", "v2", "text/plain");
        add_("laptop", "/home/sam/pics/notes.txt", "v1", "text/plain");
        add_("laptop", "/home/sam/pics/copy.jpg", "beach", "image/jpeg");
        add_("phone", "/DCIM/a.jpg", "phone-a", "image/jpeg");
        drop(add_);
        conn
    }

    #[test]
    fn devices_count_paths_by_their_current_content() {
        let conn = fixture();
        let all = devices(&conn, &Filter::default()).unwrap();
        assert_eq!(
            all,
            vec![
                Device {
                    name: "laptop".into(),
                    files: 6,
                    // beach, dunes, hill, v1, x, beach
                    bytes: 5 + 5 + 4 + 2 + 1 + 5,
                },
                Device {
                    name: "phone".into(),
                    files: 1,
                    bytes: 7,
                },
            ]
        );
        let text = Filter {
            blobs: Some(HashSet::from([hash_of("v2"), hash_of("x")])),
            path: None,
        };
        // notes.txt is v1 again: only x matches; the phone has nothing.
        let found = devices(&conn, &text).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].files, found[0].bytes), (1, 1));
    }

    #[test]
    fn chains_of_single_folders_collapse() {
        let conn = fixture();
        let all = Filter::default();
        let top = dir(&conn, "laptop", "", &all);
        assert_eq!(names(&top), (vec![("/home/sam", 6)], vec![]));
        assert_eq!(top.folders[0].dir, source_path::to_hex(b"/home/sam/"));
        assert_eq!(top.folders[0].path, "/home/sam/");

        let sam = dir(&conn, "laptop", "/home/sam/", &all);
        // `pics-old` sorts after `pics` by name, though `-` comes before `/`.
        assert_eq!(names(&sam), (vec![("pics", 5), ("pics-old", 1)], vec![]));
        let pics = dir(&conn, "laptop", "/home/sam/pics/", &all);
        assert_eq!(
            names(&pics),
            (
                vec![("2023", 2), ("2024/trip", 1)],
                vec!["copy.jpg", "notes.txt"]
            )
        );
        assert_eq!(pics.folders[1].path, "/home/sam/pics/2024/trip/");
        assert_eq!(pics.more_files, 0);
        // A device whose paths share only the root.
        let phone = dir(&conn, "phone", "", &all);
        assert_eq!(names(&phone), (vec![("/DCIM", 1)], vec![]));
        add(&conn, "phone", b"/b.jpg", "b", "image/jpeg", 50);
        let phone = dir(&conn, "phone", "", &all);
        assert_eq!(names(&phone), (vec![("/", 2)], vec![]));
        assert_eq!(phone.folders[0].dir, "2f");
    }

    #[test]
    fn files_show_every_version_latest_first() {
        let conn = fixture();
        let pics = dir(&conn, "laptop", "/home/sam/pics/", &Filter::default());
        let notes = &pics.files[1];
        assert_eq!(notes.path, "/home/sam/pics/notes.txt");
        // v1, v2, v1 again: two contents, v1 current, first seen at seq 4.
        let v: Vec<_> = notes
            .versions
            .iter()
            .map(|v| (v.hash.clone(), v.first_at, v.last_at, v.mtime))
            .collect();
        assert_eq!(
            v,
            vec![
                (hash_of("v1"), 400, 700, Some(70)),
                (hash_of("v2"), 600, 600, Some(60)),
            ]
        );
        assert_eq!(notes.versions[0].kind, "text");
        assert_eq!(notes.versions[0].mime.as_deref(), Some("text/plain"));
        // The same content at two paths is at both.
        assert_eq!(pics.files[0].versions[0].hash, hash_of("beach"));
        let y2023 = dir(&conn, "laptop", "/home/sam/pics/2023/", &Filter::default());
        assert_eq!(y2023.files[0].versions[0].hash, hash_of("beach"));
    }

    #[test]
    fn filters_hide_folders_without_matches_and_count_matches() {
        let conn = fixture();
        let images = Filter {
            blobs: Some(HashSet::from([
                hash_of("beach"),
                hash_of("dunes"),
                hash_of("hill"),
            ])),
            path: None,
        };
        let sam = dir(&conn, "laptop", "/home/sam/", &images);
        // pics-old has no image; pics collapses no further (files and folders).
        assert_eq!(names(&sam), (vec![("pics", 4)], vec![]));
        let pics = dir(&conn, "laptop", "/home/sam/pics/", &images);
        assert_eq!(
            names(&pics),
            (vec![("2023", 2), ("2024/trip", 1)], vec!["copy.jpg"])
        );
        // An old version matching is not enough.
        let v2 = Filter {
            blobs: Some(HashSet::from([hash_of("v2")])),
            path: None,
        };
        assert_eq!(dir(&conn, "laptop", "", &v2).folders, vec![]);

        // The path filter tests the path itself, not other paths of its content.
        let in_2023 = Filter {
            blobs: None,
            path: Some("/pics/2023/".into()),
        };
        let top = dir(&conn, "laptop", "", &in_2023);
        assert_eq!(names(&top), (vec![("/home/sam/pics/2023", 2)], vec![]));
        assert_eq!(top.folders[0].bytes, 10);
    }

    #[test]
    fn records_without_seq_are_current_by_time_then_hash() {
        // Log records from before sequence numbers: all seq 0. The old
        // content's hash sorts first, so the hash order alone keeps it.
        let conn = db::memory().unwrap();
        let src = |content: &str, at: i64| {
            let hash = format!("{:0<64}", if content == "old" { "1" } else { "f" });
            if !db::has_blob(&conn, &hash).unwrap() {
                let a = Analysis {
                    mime: Some("text/plain".into()),
                    kind: crate::extract::kind_of(Some("text/plain")),
                    media: None,
                    text: None,
                    phash: None,
                };
                db::put_blob(&conn, &hash, content.len() as u64, &a, at).unwrap();
            }
            db::add_provenance(
                &conn,
                &db::Source {
                    device: "d",
                    path: "/notes.txt",
                    raw: b"/notes.txt",
                    hash: &hash,
                    size: content.len() as u64,
                    mtime: None,
                    mtime_ns: None,
                    at,
                    seq: 0,
                },
            )
            .unwrap();
            hash
        };
        let _old = src("old", 100);
        let newer = src("newer", 200);
        let top = list(&conn, "d", b"/", &Filter::default(), 0).unwrap();
        assert_eq!(top.files[0].versions[0].hash, newer);
        let only_newer = Filter {
            blobs: Some(HashSet::from([newer.clone()])),
            path: None,
        };
        assert_eq!(devices(&conn, &only_newer).unwrap()[0].bytes, 5);
        assert_eq!(devices(&conn, &Filter::default()).unwrap()[0].bytes, 5);

        // A full tie (same seq and time): the later hash, in both.
        let conn = db::memory().unwrap();
        for content in ["a", "b"] {
            add(&conn, "d", b"/t.txt", content, "text/plain", 7);
        }
        let top = list(&conn, "d", b"/", &Filter::default(), 0).unwrap();
        let current = &top.files[0].versions[0];
        let counted = Filter {
            blobs: Some(HashSet::from([current.hash.clone()])),
            path: None,
        };
        assert_eq!(devices(&conn, &counted).unwrap().len(), 1);
    }

    #[test]
    fn large_folders_come_in_pages() {
        let conn = db::memory().unwrap();
        for i in 0..PAGE + 3 {
            add(
                &conn,
                "d",
                format!("/many/f{i:04}.txt").as_bytes(),
                &format!("c{i}"),
                "text/plain",
                i as u64 + 1,
            );
        }
        let first = dir(&conn, "d", "/many/", &Filter::default());
        assert_eq!((first.files.len(), first.more_files), (PAGE, 3));
        assert_eq!(first.files[0].name, "f0000.txt");
        let rest = list(&conn, "d", b"/many/", &Filter::default(), PAGE).unwrap();
        assert_eq!((rest.files.len(), rest.more_files), (3, 0));
        assert_eq!(rest.files[0].name, format!("f{PAGE:04}.txt"));
        assert!(rest.folders.is_empty() || rest.folders == first.folders);
        let past = list(&conn, "d", b"/many/", &Filter::default(), 10 * PAGE).unwrap();
        assert_eq!((past.files.len(), past.more_files), (0, 0));
    }

    #[test]
    fn paths_that_are_not_utf8_are_listed_by_their_bytes() {
        let conn = db::memory().unwrap();
        add(&conn, "d", b"/caf\xe9/a.txt", "a", "text/plain", 1);
        add(&conn, "d", b"/caf\xe9/b\xff.txt", "b", "text/plain", 2);
        add(&conn, "d", b"/cafe/c.txt", "c", "text/plain", 3);
        let top = dir(&conn, "d", "", &Filter::default());
        assert_eq!(names(&top), (vec![("/", 3)], vec![]));
        let root = list(&conn, "d", b"/", &Filter::default(), 0).unwrap();
        assert_eq!(names(&root), (vec![("caf\\xE9", 2), ("cafe", 1)], vec![]));
        let odd = &root.folders[0];
        assert_eq!(odd.dir, source_path::to_hex(b"/caf\xe9/"));
        let bytes = source_path::from_hex(&odd.dir).unwrap();
        let inside = list(&conn, "d", &bytes, &Filter::default(), 0).unwrap();
        assert_eq!(names(&inside).1, vec!["a.txt", "b\\xFF.txt"]);
        assert_eq!(inside.files[1].path, "/caf\\xE9/b\\xFF.txt");
        // Its text is another folder's bytes: that one is empty.
        let text = list(&conn, "d", b"/caf\\xE9/", &Filter::default(), 0).unwrap();
        assert!(text.files.is_empty() && text.folders.is_empty());

        // `X_hex` only where the text `X` does not say the bytes.
        assert_eq!(odd.name_hex.as_deref(), Some("636166e9"));
        assert_eq!(odd.path_hex.as_deref(), Some("2f636166e92f"));
        assert_eq!(
            (
                root.folders[1].name_hex.as_ref(),
                root.folders[1].path_hex.as_ref()
            ),
            (None, None)
        );
        assert_eq!(inside.files[1].name_hex.as_deref(), Some("62ff2e747874"));
        assert_eq!(
            inside.files[1].path_hex.as_deref(),
            Some("2f636166e92f62ff2e747874")
        );
        // A plain name in a folder whose bytes are not UTF-8: only the path needs them.
        assert_eq!(inside.files[0].name_hex, None);
        assert_eq!(
            inside.files[0].path_hex.as_deref(),
            Some("2f636166e92f612e747874")
        );
        let json = serde_json::to_value(&root.folders[1]).unwrap();
        assert!(
            json.get("name_hex").is_none() && json.get("path_hex").is_none(),
            "left out where the text says the bytes: {json}"
        );

        // A byte that is not UTF-8, and its escape spelled out: equal texts,
        // ordered by their bytes, whatever order they were ingested in.
        let conn = db::memory().unwrap();
        add(&conn, "d", b"/x/\\xE9/a.txt", "1", "text/plain", 1);
        add(&conn, "d", b"/x/\xe9/b.txt", "2", "text/plain", 2);
        add(&conn, "d", b"/x/\\xE9.txt", "3", "text/plain", 3);
        add(&conn, "d", b"/x/\xe9.txt", "4", "text/plain", 4);
        let x = list(&conn, "d", b"/x/", &Filter::default(), 0).unwrap();
        let dirs: Vec<_> = x
            .folders
            .iter()
            .map(|f| (f.name.as_str(), f.path_hex.is_some()))
            .collect();
        // `\` (0x5c) sorts before 0xe9.
        assert_eq!(dirs, [("\\xE9", false), ("\\xE9", true)]);
        let files: Vec<_> = x
            .files
            .iter()
            .map(|f| (f.name.as_str(), f.name_hex.is_some()))
            .collect();
        assert_eq!(files, [("\\xE9.txt", false), ("\\xE9.txt", true)]);
    }
}
