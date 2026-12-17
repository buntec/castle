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
//!
//! Rows ticked in the view (devices, folders, files, earlier versions) are
//! resolved here too ([`select`]): to the contents an action then changes.

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::db;
use crate::query;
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
    /// A glob the path itself must match.
    pub path_glob: Option<query::PathGlob>,
}

impl Filter {
    /// The filters of a search: `path` and `path_glob` on the path itself,
    /// the others on its content (see [`Filter`]). Errors are nearly always the query's,
    /// such as FTS5 syntax.
    pub fn of(conn: &Connection, mut args: query::FilterArgs) -> Result<Filter> {
        Ok(Filter {
            // Not the search's `path` and `path_glob`, which match any path
            // of the content.
            path: args.path.take().map(|p| p.to_lowercase()),
            path_glob: args.path_glob.take(),
            blobs: if args.filters_content() {
                Some(query::matching_hashes(conn, &args)?)
            } else {
                None
            },
        })
    }

    pub(crate) fn matches(&self, current: &PathRow) -> bool {
        self.accepts(&current.hash, &current.path, &current.raw)
    }

    /// Whether a path (as text, and its bytes) whose current content is
    /// `hash` matches.
    pub fn accepts(&self, hash: &str, path: &str, raw: &[u8]) -> bool {
        self.blobs.as_ref().is_none_or(|b| b.contains(hash))
            && self
                .path
                .as_ref()
                .is_none_or(|p| path.to_lowercase().contains(p.as_str()))
            && self.path_glob.as_ref().is_none_or(|g| g.is_match(raw))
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
    /// When the content was taken (a document: its date), corrected by hand
    /// if it was.
    pub taken_at: Option<String>,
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
pub(crate) struct PathRow {
    pub device: String,
    pub raw: Vec<u8>,
    path: String,
    pub hash: String,
    pub size: i64,
    pub mtime_ns: Option<i64>,
    last_seq: i64,
    last_at: i64,
}

/// Which paths [`for_each_path`] reads.
#[derive(Clone, Copy)]
pub(crate) enum Scope<'a> {
    /// Every path, device by device.
    All,
    /// The paths on a device that start with these bytes (empty: all of them).
    Under(&'a str, &'a [u8]),
    /// One path.
    Exact(&'a str, &'a [u8]),
}

/// Call `f` with each path's current row, path by path in the order of
/// `raw` (device by device for [`Scope::All`]), of the paths in `scope`.
///
/// The current row is the latest ingest by `last_seq`, then `last_at` (log
/// records from before sequence numbers all have 0), then hash: the order of
/// `versions`. (`db::last_ingest` orders by the first two only, so on a full
/// tie it may pick another.)
pub(crate) fn for_each_path(
    conn: &Connection,
    scope: Scope,
    mut f: impl FnMut(PathRow) -> Result<()>,
) -> Result<()> {
    let cols =
        "SELECT device, raw, path, hash, size, last_seq, last_at, mtime_ns, mtime FROM provenance";
    let modified = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Option<i64>> {
        let ns: Option<i64> = r.get(7)?;
        let seconds: Option<i64> = r.get(8)?;
        Ok(ns.or_else(|| seconds.map(|s| s.saturating_mul(1_000_000_000))))
    };
    let mut stmt;
    let mut rows = match scope {
        Scope::All => {
            stmt = conn.prepare_cached(&format!("{cols} ORDER BY device, raw, hash"))?;
            stmt.query([])?
        }
        Scope::Exact(d, raw) => {
            stmt = conn.prepare_cached(&format!(
                "{cols} WHERE device = ?1 AND raw = ?2 ORDER BY raw, hash"
            ))?;
            stmt.query(params![d, raw])?
        }
        Scope::Under(d, prefix) => match prefix.split_last() {
            None => {
                stmt =
                    conn.prepare_cached(&format!("{cols} WHERE device = ?1 ORDER BY raw, hash"))?;
                stmt.query([d])?
            }
            Some((last, head)) => {
                // Every path that starts with `prefix` sorts between it and the
                // prefix with its last byte (`/`) one higher.
                let mut end = head.to_vec();
                end.push(last + 1);
                stmt = conn.prepare_cached(&format!(
                    "{cols} WHERE device = ?1 AND raw >= ?2 AND raw < ?3 ORDER BY raw, hash"
                ))?;
                stmt.query(params![d, prefix, end])?
            }
        },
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
                    c.mtime_ns = modified(r)?;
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
            mtime_ns: modified(r)?,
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
    for_each_path(conn, Scope::All, |p| {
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
    for_each_path(conn, Scope::Under(device, dir), |p| {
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

/// A row ticked or unticked in the Folders view: a whole device (`path`
/// empty), a folder (its bytes, ending in `/`) or a file (its path's bytes).
/// The nearest mark at or above a path says whether it is selected.
#[derive(Debug, Clone)]
pub struct Mark {
    pub device: String,
    pub path: Vec<u8>,
    pub include: bool,
}

/// One content of one path, ticked by itself: an earlier version.
#[derive(Debug, Clone)]
pub struct VersionPick {
    pub device: String,
    pub path: Vec<u8>,
    pub hash: String,
}

/// A path the content was also ingested from, outside the selection.
#[derive(Serialize, Debug, PartialEq)]
pub struct OtherPath {
    pub device: String,
    /// As text: bytes that are not UTF-8 as `\xNN`.
    pub path: String,
    /// The exact bytes of `path` in hex, only when `path` does not say them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_hex: Option<String>,
}

/// Other paths named, at most, of the contents also elsewhere.
pub const OTHER_PATHS_SHOWN: usize = 10;

/// What a selection in the Folders view holds: different contents, which
/// is what changes when the selection is changed.
#[derive(Debug, Default, PartialEq)]
pub struct Selected {
    /// Different contents.
    pub files: usize,
    /// Each content once, in the order of the paths it was found at: only
    /// when kept (see [`select`]), else empty.
    pub hashes: Vec<String>,
    /// Different paths selected (one path may bring several contents).
    pub paths: usize,
    /// The contents' total size.
    pub bytes: u64,
    /// The contents also elsewhere, with `hashes`.
    pub elsewhere: Option<Elsewhere>,
    /// The marks (their positions in those given) that select or leave out
    /// nothing, or the same as the marks above them: of rows no longer
    /// shown, or left over. Dropping them changes nothing selected.
    pub unused_marks: Vec<usize>,
    /// The versions (positions) not selected: gone, or of a file not shown.
    pub unused_versions: Vec<usize>,
}

/// The contents of a selection with a path outside it: on any device, as
/// any version. They lose those paths too when deleted.
#[derive(Debug, Default, PartialEq)]
pub struct Elsewhere {
    /// In the order of [`Selected::hashes`].
    pub hashes: Vec<String>,
    /// The devices of those paths, by name.
    pub devices: Vec<String>,
    /// The first of those paths, by device and bytes, of the contents in
    /// the order of `hashes`.
    pub other_paths: Vec<OtherPath>,
    /// How many different paths those are.
    pub other_path_count: usize,
}

type Marks<'a> = std::collections::HashMap<&'a [u8], bool>;

/// The mark that decides a path: the nearest at or above it (`marks`: one
/// device's, by bytes), and whether it selects. None: not selected.
fn nearest<'a>(marks: &Marks<'a>, raw: &[u8]) -> Option<(&'a [u8], bool)> {
    let at = |p: &[u8]| marks.get_key_value(p).map(|(&k, &v)| (k, v));
    if let Some(m) = at(raw) {
        return Some(m);
    }
    nearest_above(marks, raw)
}

/// The nearest mark above a path, not at it: a folder it is in, or its device.
fn nearest_above<'a>(marks: &Marks<'a>, path: &[u8]) -> Option<(&'a [u8], bool)> {
    let at = |p: &[u8]| marks.get_key_value(p).map(|(&k, &v)| (k, v));
    if path.is_empty() {
        return None;
    }
    // Not a folder's own `/`.
    let mut end = path.len() - 1;
    while let Some(i) = path[..end].iter().rposition(|&c| c == b'/') {
        if let Some(m) = at(&path[..=i]) {
            return Some(m);
        }
        end = i;
    }
    at(b"")
}

/// Whether a path is selected: by the mark that decides it.
fn is_marked(marks: &Marks, raw: &[u8]) -> bool {
    nearest(marks, raw).is_some_and(|(_, include)| include)
}

/// Whether a mark at `path` lies under an including mark of `marks`
/// above it (not at it): its device, or a folder it is in.
fn under_include(marks: &Marks, path: &[u8]) -> bool {
    let above = |p: &[u8]| marks.get(p) == Some(&true);
    // Not the folder's own `/`.
    let inside = &path[..path.len().saturating_sub(1)];
    !path.is_empty()
        && (above(b"")
            || inside
                .iter()
                .enumerate()
                .any(|(i, &c)| c == b'/' && above(&path[..=i])))
}

/// A device (empty) or a folder (ending in `/`), not a file.
fn is_dir(path: &[u8]) -> bool {
    path.is_empty() || path.ends_with(b"/")
}

/// A content's hash as 32 bytes: a smaller key than its hex (always 64
/// lowercase digits in the index).
fn hash_key(hash: &str) -> [u8; 32] {
    let digit = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
    let mut key = [0; 32];
    for (k, pair) in key.iter_mut().zip(hash.as_bytes().chunks(2)) {
        *k = digit(pair[0]) << 4 | pair.get(1).map_or(0, |&c| digit(c));
    }
    key
}

/// The contents a selection holds: the paths under its marks (as a folder
/// lists them: each path's current content, of the paths whose current
/// content matches `filter`), and the versions ticked by themselves, of
/// paths whose current content matches (as the tree shows them).
///
/// With `keep_up_to`, if there are at most that many contents, keeps their
/// hashes and looks up which are also elsewhere (a lookup per content, most
/// of the work for a large selection). Otherwise it only counts, keeping
/// little per path.
pub fn select(
    conn: &Connection,
    filter: &Filter,
    marks: &[Mark],
    versions: &[VersionPick],
    keep_up_to: Option<usize>,
) -> Result<Selected> {
    use std::collections::{BTreeMap, HashMap};
    // Device by device; a later mark of the same row wins.
    let mut by_device: BTreeMap<&str, HashMap<&[u8], bool>> = BTreeMap::new();
    for m in marks {
        by_device
            .entry(&m.device)
            .or_default()
            .insert(&m.path, m.include);
    }
    let keeps = |files: usize| keep_up_to.is_some_and(|k| files <= k);
    let mut out = Selected::default();
    let mut seen: HashSet<[u8; 32]> = HashSet::new();
    // (device, path, hash) selected, while the hashes are kept: what is not
    // elsewhere.
    let mut pairs: Option<HashSet<(String, Vec<u8>, String)>> = keeps(0).then(HashSet::new);
    let mut add = |device: &str, raw: &[u8], hash: &str, size: i64, out: &mut Selected| {
        if seen.insert(hash_key(hash)) {
            out.files += 1;
            out.bytes += size.max(0) as u64;
            if keeps(out.files) {
                out.hashes.push(hash.to_string());
            } else if pairs.is_some() {
                // Too many to keep: counted only from here on.
                out.hashes = Vec::new();
                pairs = None;
            }
        }
        if let Some(p) = &mut pairs {
            p.insert((device.to_string(), raw.to_vec(), hash.to_string()));
        }
    };
    // (device, mark) of the marks that decide a path that matches.
    let mut deciding: HashSet<(&str, &[u8])> = HashSet::new();
    for (device, dm) in &by_device {
        // The marks to read paths under: those that include and are not
        // under another that does (it reads them already), by bytes. So
        // each path is read once.
        let mut starts: Vec<&[u8]> = dm
            .iter()
            .filter(|&(&p, &inc)| inc && !under_include(dm, p))
            .map(|(&p, _)| p)
            .collect();
        starts.sort();
        for start in starts {
            let scope = if is_dir(start) {
                Scope::Under(device, start)
            } else {
                Scope::Exact(device, start)
            };
            for_each_path(conn, scope, |p| {
                if !filter.matches(&p) {
                    return Ok(());
                }
                let Some((at, include)) = nearest(dm, &p.raw) else {
                    return Ok(());
                };
                deciding.insert((*device, at));
                if include {
                    out.paths += 1;
                    add(&p.device, &p.raw, &p.hash, p.size, &mut out);
                }
                Ok(())
            })?;
        }
    }
    let no_marks = HashMap::new();
    let mut version = conn.prepare_cached(
        "SELECT size FROM provenance WHERE device = ?1 AND raw = ?2 AND hash = ?3",
    )?;
    // Paths counted for their versions: those the marks did not select.
    let mut version_paths: HashSet<(&str, &[u8])> = HashSet::new();
    for (i, v) in versions.iter().enumerate() {
        out.unused_versions.push(i);
        let mut current = None;
        for_each_path(conn, Scope::Exact(&v.device, &v.path), |p| {
            current = Some(p);
            Ok(())
        })?;
        // As the tree shows it: under a file whose current content matches.
        let Some(current) = current.filter(|c| filter.matches(c)) else {
            continue;
        };
        let size: Option<i64> = version
            .query_row(params![v.device, v.path, v.hash], |r| r.get(0))
            .optional()?;
        let Some(size) = size else { continue };
        let dm = by_device.get(v.device.as_str()).unwrap_or(&no_marks);
        if !is_marked(dm, &current.raw) && version_paths.insert((&v.device, &v.path)) {
            out.paths += 1;
        }
        add(&v.device, &v.path, &v.hash, size, &mut out);
        out.unused_versions.pop();
    }
    drop(add);
    out.unused_marks = unused_marks(marks, &by_device, &deciding);
    if let Some(pairs) = pairs {
        out.elsewhere = Some(elsewhere(conn, &out.hashes, &pairs)?);
    }
    Ok(out)
}

/// The marks (positions in `marks`) to drop: those that decide no path
/// that matches, or decide as the marks kept above them would; and the
/// earlier of two at the same row. Top down, so that a mark is weighed
/// against the marks above it that stay.
fn unused_marks(
    marks: &[Mark],
    by_device: &std::collections::BTreeMap<&str, Marks>,
    deciding: &HashSet<(&str, &[u8])>,
) -> Vec<usize> {
    let mut kept: std::collections::BTreeMap<&str, Marks> = std::collections::BTreeMap::new();
    for (device, dm) in by_device {
        let mut rows: Vec<(&[u8], bool)> = dm.iter().map(|(&p, &inc)| (p, inc)).collect();
        rows.sort_by_key(|(p, _)| p.len());
        let k = kept.entry(device).or_default();
        for (path, include) in rows {
            let above = nearest_above(k, path).is_some_and(|(_, inc)| inc);
            if deciding.contains(&(*device, path)) && include != above {
                k.insert(path, include);
            }
        }
    }
    // A later mark of the same row is the one that counts.
    let mut last: std::collections::HashMap<(&str, &[u8]), usize> =
        std::collections::HashMap::new();
    for (i, m) in marks.iter().enumerate() {
        last.insert((&m.device, &m.path), i);
    }
    marks
        .iter()
        .enumerate()
        .filter(|&(i, m)| {
            last[&(m.device.as_str(), m.path.as_slice())] != i
                || !kept
                    .get(m.device.as_str())
                    .is_some_and(|k| k.contains_key(m.path.as_slice()))
        })
        .map(|(i, _)| i)
        .collect()
}

/// Which of `hashes` have a path not among `pairs` (device, path, hash).
fn elsewhere(
    conn: &Connection,
    hashes: &[String],
    pairs: &HashSet<(String, Vec<u8>, String)>,
) -> Result<Elsewhere> {
    let mut rows = conn.prepare_cached(
        "SELECT device, raw, path FROM provenance WHERE hash = ?1 ORDER BY device, raw",
    )?;
    let mut out = Elsewhere::default();
    let mut devices = std::collections::BTreeSet::new();
    // A path once, though it had several of the contents.
    let mut others: HashSet<(String, Vec<u8>)> = HashSet::new();
    for hash in hashes {
        let mut is_elsewhere = false;
        let mut q = rows.query([hash])?;
        while let Some(r) = q.next()? {
            let device: String = r.get(0)?;
            let raw: Vec<u8> = r.get(1)?;
            let key = (device, raw, hash.clone());
            if pairs.contains(&key) {
                continue;
            }
            let (device, raw, _) = key;
            is_elsewhere = true;
            if !others.insert((device.clone(), raw.clone())) {
                continue;
            }
            out.other_path_count += 1;
            if out.other_paths.len() < OTHER_PATHS_SHOWN {
                let path: String = r.get(2)?;
                out.other_paths.push(OtherPath {
                    path_hex: source_path::hex_if_needed(&path, &raw),
                    path,
                    device: device.clone(),
                });
            }
            devices.insert(device);
        }
        if is_elsewhere {
            out.hashes.push(hash.clone());
        }
    }
    out.devices = devices.into_iter().collect();
    Ok(out)
}

/// Every content of one path, latest ingest first.
fn versions(conn: &Connection, device: &str, raw: &[u8]) -> Result<Vec<Version>> {
    let mut stmt = conn.prepare_cached(
        "SELECT hash, size, mtime, first_at, last_at FROM provenance
         WHERE device = ?1 AND raw = ?2 ORDER BY last_seq DESC, last_at DESC, hash DESC",
    )?;
    let mut content = conn.prepare_cached(&format!(
        "SELECT b.kind, b.mime, {} FROM blobs b {} WHERE b.hash = ?1",
        query::TAKEN,
        query::MEDIA_JOIN
    ))?;
    let rows = stmt.query_map(params![device, raw], |r| {
        Ok(Version {
            hash: r.get(0)?,
            size: r.get(1)?,
            mtime: r.get(2)?,
            first_at: r.get(3)?,
            last_at: r.get(4)?,
            kind: String::new(),
            mime: None,
            taken_at: None,
        })
    })?;
    let mut out = Vec::new();
    for v in rows {
        let mut v = v?;
        if let Some((k, m, t)) = content
            .query_row([&v.hash], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?
        {
            (v.kind, v.mime, v.taken_at) = (k, m, t);
        } else {
            v.kind = "other".into();
        }
        out.push(v);
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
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
            doc: None,
            audio: None,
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

    pub(crate) fn fixture() -> Connection {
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
            path_glob: None,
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
    fn versions_show_their_date_corrected_if_it_was() {
        let conn = fixture();
        // v1 has a date and a location-only correction (its file's date stays);
        // v2's file says a date, overridden by a correction;
        // dunes has no media row at all, only a hand-set date.
        conn.execute_batch(&format!(
            "INSERT INTO media (hash, taken_at, taken_source) VALUES
                 ('{v1}', '2021-03-04T10:00:00', 'filename'),
                 ('{v2}', '2022-05-06T11:00:00', 'metadata');
             INSERT INTO corrections (hash, taken_at, lat, lon) VALUES
                 ('{v1}', NULL, 38.7, -9.1),
                 ('{v2}', '2019-06', NULL, NULL),
                 ('{dunes}', '2020-01-02', NULL, NULL);",
            v1 = hash_of("v1"),
            v2 = hash_of("v2"),
            dunes = hash_of("dunes"),
        ))
        .unwrap();
        let pics = dir(&conn, "laptop", "/home/sam/pics/", &Filter::default());
        let notes = &pics.files[1];
        assert_eq!(notes.path, "/home/sam/pics/notes.txt");
        let taken: Vec<_> = notes
            .versions
            .iter()
            .map(|v| (v.hash.clone(), v.taken_at.as_deref()))
            .collect();
        assert_eq!(
            taken,
            vec![
                (hash_of("v1"), Some("2021-03-04T10:00:00")),
                (hash_of("v2"), Some("2019-06")),
            ]
        );
        // A content without a date has none.
        assert_eq!(pics.files[0].versions[0].taken_at, None);
        // A correction sets a date even when the file itself had none.
        let y2023 = dir(&conn, "laptop", "/home/sam/pics/2023/", &Filter::default());
        assert_eq!(y2023.files[1].name, "dunes.jpg");
        assert_eq!(
            y2023.files[1].versions[0].taken_at.as_deref(),
            Some("2020-01-02")
        );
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
            path_glob: None,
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
            path_glob: None,
        };
        assert_eq!(dir(&conn, "laptop", "", &v2).folders, vec![]);

        // The path filter tests the path itself, not other paths of its content.
        let in_2023 = Filter {
            blobs: None,
            path: Some("/pics/2023/".into()),
            path_glob: None,
        };
        let top = dir(&conn, "laptop", "", &in_2023);
        assert_eq!(names(&top), (vec![("/home/sam/pics/2023", 2)], vec![]));
        assert_eq!(top.folders[0].bytes, 10);
    }

    #[test]
    fn a_path_glob_tests_each_path_itself() {
        let conn = fixture();
        let of = |g: &str, kind: Option<&str>| {
            Filter::of(
                &conn,
                query::FilterArgs {
                    path_glob: Some(query::PathGlob::new(g).unwrap()),
                    kind: kind.map(String::from),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        // copy.jpg has beach.jpg's content, but not a path in 2023.
        let in_2023 = of("*/2023/*", None);
        let top = dir(&conn, "laptop", "", &in_2023);
        assert_eq!(names(&top), (vec![("/home/sam/pics/2023", 2)], vec![]));
        // `*` crosses `/`; the whole path must match; case is ignored.
        let jpgs = of("/HOME/*.JPG", None);
        let pics = dir(&conn, "laptop", "/home/sam/pics/", &jpgs);
        assert_eq!(
            names(&pics),
            (vec![("2023", 2), ("2024/trip", 1)], vec!["copy.jpg"])
        );
        assert_eq!(devices(&conn, &jpgs).unwrap().len(), 1);
        // With a filter on the content.
        let texts = of("*/pics*/*", Some("text"));
        let sam = dir(&conn, "laptop", "/home/sam/", &texts);
        assert_eq!(names(&sam), (vec![("pics", 1), ("pics-old", 1)], vec![]));
    }

    fn mark(device: &str, path: &str, include: bool) -> Mark {
        Mark {
            device: device.into(),
            path: path.as_bytes().to_vec(),
            include,
        }
    }

    fn picked(
        conn: &Connection,
        filter: &Filter,
        marks: &[Mark],
        versions: &[VersionPick],
    ) -> Selected {
        let s = select(conn, filter, marks, versions, Some(usize::MAX)).unwrap();
        // Counting alone finds the same, and does not look elsewhere.
        let counted = select(conn, filter, marks, versions, None).unwrap();
        assert_eq!(s.files, s.hashes.len());
        assert_eq!(
            counted,
            Selected {
                files: s.files,
                hashes: Vec::new(),
                paths: s.paths,
                bytes: s.bytes,
                elsewhere: None,
                unused_marks: s.unused_marks.clone(),
                unused_versions: s.unused_versions.clone(),
            }
        );
        s
    }

    fn others(s: &Selected) -> &Elsewhere {
        s.elsewhere.as_ref().expect("asked for")
    }

    #[test]
    fn a_folder_selects_the_current_content_of_every_path_under_it() {
        let conn = fixture();
        let all = Filter::default();
        let pics = picked(&conn, &all, &[mark("laptop", "/home/sam/pics/", true)], &[]);
        // Not pics-old, though its bytes start the same; beach at two paths.
        // By path: copy.jpg (beach again) before notes.txt.
        assert_eq!(pics.hashes, ["beach", "dunes", "hill", "v1"].map(hash_of));
        assert_eq!((pics.paths, pics.bytes), (5, 5 + 5 + 4 + 2));
        // Both of beach's paths are in it; v2 is only an earlier version.
        assert_eq!(others(&pics), &Elsewhere::default());

        let device = picked(&conn, &all, &[mark("phone", "", true)], &[]);
        assert_eq!(device.hashes, vec![hash_of("phone-a")]);
        assert!(picked(&conn, &all, &[], &[]).hashes.is_empty());
    }

    #[test]
    fn the_nearest_mark_decides_and_content_elsewhere_is_counted() {
        let conn = fixture();
        let all = Filter::default();
        let marks = [
            mark("laptop", "/home/sam/pics/", true),
            mark("laptop", "/home/sam/pics/2023/", false),
        ];
        let s = picked(&conn, &all, &marks, &[]);
        let mut got = s.hashes.clone();
        got.sort();
        let mut want = vec![hash_of("hill"), hash_of("v1"), hash_of("beach")];
        want.sort();
        assert_eq!((got, s.paths), (want, 3));
        // copy.jpg is in, 2023/beach.jpg is not.
        let e = others(&s);
        assert_eq!(e.hashes, vec![hash_of("beach")]);
        assert_eq!(e.devices, vec!["laptop".to_string()]);
        assert_eq!(
            e.other_paths,
            vec![OtherPath {
                device: "laptop".into(),
                path: "/home/sam/pics/2023/beach.jpg".into(),
                path_hex: None,
            }]
        );
        assert_eq!(e.other_path_count, 1);

        // A file ticked again inside a folder unticked; a file unticked.
        let marks = [
            mark("laptop", "", true),
            mark("laptop", "/home/sam/pics/2023/", false),
            mark("laptop", "/home/sam/pics/2023/dunes.jpg", true),
            mark("laptop", "/home/sam/pics/copy.jpg", false),
        ];
        let s = picked(&conn, &all, &marks, &[]);
        let mut got = s.hashes.clone();
        got.sort();
        let mut want = ["dunes", "hill", "v1", "x"].map(hash_of).to_vec();
        want.sort();
        assert_eq!(got, want);
        assert!(others(&s).hashes.is_empty());
        // A file ticked by itself, under nothing ticked.
        let one = picked(
            &conn,
            &all,
            &[mark("laptop", "/home/sam/pics/copy.jpg", true)],
            &[],
        );
        assert_eq!((one.hashes.len(), others(&one).hashes.len()), (1, 1));
        assert_eq!(
            others(&one).other_paths[0].path,
            "/home/sam/pics/2023/beach.jpg"
        );
    }

    #[test]
    fn content_elsewhere_is_looked_up_only_for_selections_small_enough() {
        let conn = fixture();
        let pics = [mark("laptop", "/home/sam/pics/", true)];
        // Too many: counted only, the hashes not kept.
        let s = select(&conn, &Filter::default(), &pics, &[], Some(3)).unwrap();
        assert_eq!(
            (s.files, s.hashes.len(), s.paths, s.elsewhere),
            (4, 0, 5, None)
        );
        let s = select(&conn, &Filter::default(), &pics, &[], Some(4)).unwrap();
        assert_eq!(s.hashes.len(), 4);
        assert!(s.elsewhere.is_some());
    }

    #[test]
    fn earlier_versions_are_selected_one_by_one_and_filters_apply() {
        let conn = fixture();
        let all = Filter::default();
        let v2 = VersionPick {
            device: "laptop".into(),
            path: b"/home/sam/pics/notes.txt".to_vec(),
            hash: hash_of("v2"),
        };
        let gone = VersionPick {
            hash: hash_of("nothing"),
            ..v2.clone()
        };
        let s = picked(&conn, &all, &[], &[v2.clone(), gone]);
        assert_eq!((s.hashes, s.paths, s.bytes), (vec![hash_of("v2")], 1, 2));
        // The file and its earlier version: one path, two contents.
        let s = picked(
            &conn,
            &all,
            &[mark("laptop", "/home/sam/pics/notes.txt", true)],
            &[v2],
        );
        assert_eq!((s.hashes, s.paths), (vec![hash_of("v1"), hash_of("v2")], 1));

        let images = Filter {
            blobs: Some(HashSet::from([
                hash_of("beach"),
                hash_of("dunes"),
                hash_of("hill"),
            ])),
            path: None,
            path_glob: None,
        };
        let s = picked(&conn, &images, &[mark("laptop", "", true)], &[]);
        assert_eq!((s.hashes.len(), s.paths), (3, 4));

        // A version counts as the tree shows it: under a file whose current
        // content matches. notes.txt's (v1) is no image.
        let v2 = VersionPick {
            device: "laptop".into(),
            path: b"/home/sam/pics/notes.txt".to_vec(),
            hash: hash_of("v2"),
        };
        let s = picked(&conn, &images, &[], std::slice::from_ref(&v2));
        assert_eq!((s.files, s.paths), (0, 0));
        let in_pics = Filter {
            blobs: None,
            path: Some("/pics/".into()),
            path_glob: None,
        };
        assert_eq!(
            picked(&conn, &in_pics, &[], std::slice::from_ref(&v2)).files,
            1
        );
        let elsewhere_only = Filter {
            blobs: None,
            path: Some("/pics-old/".into()),
            path_glob: None,
        };
        assert_eq!(picked(&conn, &elsewhere_only, &[], &[v2]).files, 0);
    }

    #[test]
    fn marks_that_select_or_leave_out_nothing_are_reported() {
        let conn = fixture();
        let images = Filter {
            blobs: Some(HashSet::from([
                hash_of("beach"),
                hash_of("dunes"),
                hash_of("hill"),
            ])),
            path: None,
            path_glob: None,
        };
        let marks = [
            // 0: pics-old holds no image any more (as after an edit).
            mark("laptop", "/home/sam/pics-old/", true),
            // 1, 2: the same row twice: the later one counts.
            mark("laptop", "/home/sam/pics/", true),
            mark("laptop", "/home/sam/pics/", true),
            // 3: leaves out what it holds.
            mark("laptop", "/home/sam/pics/2023/", false),
            // 4: ticked again inside it.
            mark("laptop", "/home/sam/pics/2023/beach.jpg", true),
            // 5: leaves out what nothing above selects.
            mark("laptop", "/elsewhere/", false),
            // 6: a file that is not there.
            mark("laptop", "/home/sam/gone.jpg", true),
            // 7: a device with nothing.
            mark("tablet", "", true),
        ];
        let s = picked(&conn, &images, &marks, &[]);
        assert_eq!(s.unused_marks, vec![0, 1, 5, 6, 7]);
        // Dropping them changes nothing selected.
        let kept: Vec<_> = marks
            .iter()
            .enumerate()
            .filter(|(i, _)| !s.unused_marks.contains(i))
            .map(|(_, m)| m.clone())
            .collect();
        let again = picked(&conn, &images, &kept, &[]);
        assert_eq!((again.hashes, again.paths), (s.hashes, s.paths));
        assert!(again.unused_marks.is_empty());

        // A folder whose files all left the search, with a folder left out
        // below it: once it goes, that one leaves out what is not selected.
        let in_2023 = Filter {
            blobs: None,
            path: Some("/2023/".into()),
            path_glob: None,
        };
        let marks = [
            mark("laptop", "/home/sam/pics/", true),
            mark("laptop", "/home/sam/pics/2023/", false),
        ];
        let s = picked(&conn, &in_2023, &marks, &[]);
        assert_eq!((s.files, s.unused_marks), (0, vec![0, 1]));

        // Versions: one of a file the search does not show, one gone.
        let v2 = VersionPick {
            device: "laptop".into(),
            path: b"/home/sam/pics/notes.txt".to_vec(),
            hash: hash_of("v2"),
        };
        let gone = VersionPick {
            hash: hash_of("nothing"),
            ..v2.clone()
        };
        let all = Filter::default();
        let s = picked(&conn, &all, &[], &[gone.clone(), v2.clone()]);
        assert_eq!(s.unused_versions, vec![0]);
        let s = picked(&conn, &images, &[], &[v2, gone]);
        assert_eq!(s.unused_versions, vec![0, 1]);
    }

    #[test]
    fn a_path_elsewhere_is_named_once_whatever_it_held() {
        // `/a/` holds two contents that `/b/doc.txt` had, one after the other.
        let conn = db::memory().unwrap();
        add(&conn, "d", b"/a/one.txt", "first", "text/plain", 1);
        add(&conn, "d", b"/a/two.txt", "second", "text/plain", 2);
        add(&conn, "d", b"/b/doc.txt", "first", "text/plain", 3);
        add(&conn, "d", b"/b/doc.txt", "second", "text/plain", 4);
        let s = picked(&conn, &Filter::default(), &[mark("d", "/a/", true)], &[]);
        let e = others(&s);
        assert_eq!(e.hashes.len(), 2);
        assert_eq!(e.other_path_count, 1);
        assert_eq!(e.other_paths.len(), 1);
        assert_eq!(e.other_paths[0].path, "/b/doc.txt");
    }

    #[test]
    fn marks_under_an_including_folder_are_read_with_it() {
        let marks: std::collections::HashMap<&[u8], bool> = [
            (&b"/a/"[..], true),
            (&b"/a/b/"[..], false),
            (&b"/c/"[..], false),
        ]
        .into();
        assert!(!under_include(&marks, b"/a/"));
        assert!(under_include(&marks, b"/a/b/"));
        assert!(under_include(&marks, b"/a/b/c/x.txt"));
        // `/ab/` is not in `/a/`; nor is anything under a folder left out.
        assert!(!under_include(&marks, b"/ab/"));
        assert!(!under_include(&marks, b"/c/d/"));
        let device: std::collections::HashMap<&[u8], bool> = [(&b""[..], true)].into();
        assert!(!under_include(&device, b""));
        assert!(under_include(&device, b"/x/"));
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
                    doc: None,
                    audio: None,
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
            path_glob: None,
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
            path_glob: None,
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
