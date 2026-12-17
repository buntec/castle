//! `castle export --folder DEVICE:PATH`: a folder as it was ingested, with
//! its subfolders, into a directory or an archive (zip, tar.gz).
//!
//! A [`plan`] lists what to write, from the index's `provenance` table (as the
//! web UI's Folders view does): each path's current content under its own
//! name and, with `--all-versions`, older contents as `name-vN.ext`. Names
//! that would clash get a number. The plan is then written to a directory
//! (as `export` writes files: exact names, never overwriting, reusing an
//! identical file) or streamed into an archive by [`write_archive`], which
//! takes any `Write`: a file here, an HTTP response for the web UI's
//! "Download as zip".

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use rusqlite::{Connection, params};

use crate::archive::{self, Format};
use crate::export::{self, ExportReply, Exported, Stager};
use crate::folders::Filter;
use crate::progress::Progress;
use crate::query::{self, FilterArgs};
use crate::source_path;
use crate::store::Store;

/// One thing to write: a folder, or a file.
#[derive(Debug, PartialEq)]
pub struct Entry {
    /// Relative, `/`-separated, starting with the exported folder's name.
    /// Exact bytes; UTF-8 if the plan was made with `text_names`.
    pub path: Vec<u8>,
    /// A file's mtime; a folder's is the newest of the files in it.
    pub mtime_ns: Option<i64>,
    /// `None`: a folder.
    pub file: Option<FileEntry>,
}

#[derive(Debug, PartialEq)]
pub struct FileEntry {
    pub hash: String,
    pub size: u64,
    /// As `extract` gives it: whether a zip stores or deflates the file.
    pub kind: String,
    /// The number of an older version, which is in its name; `None` for the
    /// path's current content.
    pub version: Option<u32>,
}

/// What to write: folders before what is in them.
#[derive(Debug, Default)]
pub struct Plan {
    pub entries: Vec<Entry>,
    /// Files, and their size together.
    pub files: u64,
    pub bytes: u64,
    /// Paths left out because they lack a filename or contain `.` or `..` parts.
    pub skipped: u64,
}

/// One content of a path.
struct Version {
    hash: String,
    size: u64,
    mtime_ns: Option<i64>,
    kind: String,
    first_at: i64,
    last_at: i64,
    last_seq: i64,
}

/// A folder of the plan, before names are settled.
#[derive(Default)]
struct Node {
    dirs: BTreeMap<Vec<u8>, Node>,
    /// (the path's name, entry, mtime); [`file_name`] gives a version's.
    files: Vec<(Vec<u8>, FileEntry, Option<i64>)>,
}

/// The name of a path's content: `name`, or for an older version `-vN`
/// added before the extension (`notes-v2.txt`), and ` (n)` too for n > 0.
/// Shortened to fit as `export` shortens names, keeping both numbers.
fn file_name(name: &[u8], version: Option<u32>, n: u32) -> Vec<u8> {
    let mut suffix = version.map(|v| format!("-v{v}")).unwrap_or_default();
    if n > 0 {
        suffix.push_str(&format!(" ({n})"));
    }
    export::with_suffix(name, suffix.as_bytes(), true)
}

/// A folder's name, with ` (n)` added for n > 0, shortened to fit.
fn numbered_dir(name: &[u8], n: u32) -> Vec<u8> {
    let suffix = if n == 0 {
        String::new()
    } else {
        format!(" ({n})")
    };
    export::with_suffix(name, suffix.as_bytes(), false)
}

/// Whether `part` can be one part of a path written below the destination:
/// not empty, `.` or `..`, and without `/`.
fn safe_part(part: &[u8]) -> bool {
    !(part.is_empty() || part == b"." || part == b".." || part.contains(&b'/'))
}

/// The root folder's name for a device's whole tree: the device's name,
/// with `/` as `_`, and `_` for the dots of `.` or `..`, so that it is one
/// folder below the destination.
pub(crate) fn device_root(device: &str) -> Vec<u8> {
    let name = device.replace('/', "_");
    let name = if name == "." || name == ".." {
        name.replace('.', "_")
    } else {
        name
    };
    name.into_bytes()
}

/// A part of a path as an archive's text name: bytes that are not UTF-8 as
/// `�`, and `\` and `:`, which zip names must not have, as `_`.
fn text_name(part: &[u8]) -> Vec<u8> {
    String::from_utf8_lossy(part)
        .replace(['\\', ':'], "_")
        .into_bytes()
}

/// The plan for exporting what was ingested under `prefix` (exact bytes,
/// ending in `/`) on `device`, into a folder named `root`. A path is
/// exported if its current content matches `filter` (as in the Folders view);
/// with `all_versions`, its older contents come along. With `text_names`,
/// every name is text (for zip).
pub fn plan(
    conn: &Connection,
    device: &str,
    prefix: &[u8],
    root: &[u8],
    filter: &Filter,
    all_versions: bool,
    text_names: bool,
) -> Result<Plan> {
    let (last, head) = prefix.split_last().context("empty folder")?;
    // Every path that starts with `prefix` sorts between it and the prefix
    // with its last byte (`/`) one higher.
    let end = [head, &[last + 1]].concat();
    let mut stmt = conn.prepare(
        "SELECT p.raw, p.path, p.hash, p.size, p.mtime, p.mtime_ns, p.first_at, p.last_at,
                p.last_seq, coalesce(b.kind, 'other')
         FROM provenance p LEFT JOIN blobs b ON b.hash = p.hash
         WHERE p.device = ?1 AND p.raw >= ?2 AND p.raw < ?3 ORDER BY p.raw, p.hash",
    )?;
    let mut rows = stmt.query(params![device, prefix, end])?;
    let mut tree = Node::default();
    let mut plan = Plan::default();
    let mut path: Option<(Vec<u8>, String, Vec<Version>)> = None;
    let mut add = |raw: Vec<u8>, text: String, versions: Vec<Version>, plan: &mut Plan| {
        add_path(
            &mut tree,
            &raw,
            &raw[prefix.len()..],
            &text,
            versions,
            filter,
            all_versions,
            text_names,
            plan,
        )
    };
    while let Some(r) = rows.next()? {
        let raw = r.get_ref(0)?.as_bytes()?;
        let (mtime, mtime_ns): (Option<i64>, Option<i64>) = (r.get(4)?, r.get(5)?);
        let version = Version {
            hash: r.get(2)?,
            size: r.get::<_, i64>(3)?.max(0) as u64,
            mtime_ns: mtime_ns.or(mtime.map(|s| s.saturating_mul(1_000_000_000))),
            first_at: r.get(6)?,
            last_at: r.get(7)?,
            last_seq: r.get(8)?,
            kind: r.get(9)?,
        };
        match &mut path {
            Some((p, _, versions)) if p == raw => versions.push(version),
            _ => {
                let next = (raw.to_vec(), r.get(1)?, vec![version]);
                if let Some((raw, text, versions)) = path.replace(next) {
                    add(raw, text, versions, &mut plan);
                }
            }
        }
    }
    if let Some((raw, text, versions)) = path {
        add(raw, text, versions, &mut plan);
    }
    drop(add);
    if plan.files > 0 {
        settle(&tree, root.to_vec(), &mut plan.entries);
    }
    Ok(plan)
}

/// Add a path (its bytes `raw`, `rel` below the prefix) with its versions to
/// `tree`, if it and its current content match.
#[allow(clippy::too_many_arguments)]
fn add_path(
    tree: &mut Node,
    raw: &[u8],
    rel: &[u8],
    text: &str,
    mut versions: Vec<Version>,
    filter: &Filter,
    all_versions: bool,
    text_names: bool,
    plan: &mut Plan,
) {
    // The current content: the latest ingest, as in the Folders view.
    let current = (0..versions.len())
        .max_by(|&a, &b| {
            let key = |v: &Version| (v.last_seq, v.last_at, v.hash.clone());
            key(&versions[a]).cmp(&key(&versions[b]))
        })
        .expect("a path has a version");
    if !filter.accepts(&versions[current].hash, text, raw) {
        return;
    }
    let parts: Vec<&[u8]> = rel
        .split(|&c| c == b'/')
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() || parts.iter().any(|p| *p == b"." || *p == b"..") {
        plan.skipped += 1;
        return;
    }
    let name_of = |p: &[u8]| if text_names { text_name(p) } else { p.to_vec() };
    let (name, dirs) = parts.split_last().expect("not empty");
    let mut node = tree;
    for d in dirs {
        node = node.dirs.entry(name_of(d)).or_default();
    }
    let name = name_of(name);
    let current_hash = versions[current].hash.clone();
    // Numbered oldest first by their first ingest at this path; the current
    // one keeps the plain name, and its number is not used.
    versions.sort_by(|a, b| (a.first_at, &a.hash).cmp(&(b.first_at, &b.hash)));
    for (i, v) in versions.into_iter().enumerate() {
        let is_current = v.hash == current_hash;
        if !is_current && !all_versions {
            continue;
        }
        let number = (!is_current).then_some(i as u32 + 1);
        plan.files += 1;
        plan.bytes += v.size;
        node.files.push((
            name.clone(),
            FileEntry {
                hash: v.hash,
                size: v.size,
                kind: v.kind,
                version: number,
            },
            v.mtime_ns,
        ));
    }
}

/// Settle the names in `node` (to be written at `path`) and list its
/// entries: the folder, its files, then its subfolders. Names that clash
/// get a number: current contents claim theirs first, then older versions,
/// then folders. Returns the folder's mtime.
fn settle(node: &Node, path: Vec<u8>, out: &mut Vec<Entry>) -> Option<i64> {
    let at = out.len();
    out.push(Entry {
        path: path.clone(),
        mtime_ns: None,
        file: None,
    });
    let mut used: HashSet<Vec<u8>> = HashSet::new();
    let mut claim = |numbered: &dyn Fn(u32) -> Vec<u8>| -> Vec<u8> {
        (0..)
            .map(numbered)
            .find(|c| used.insert(c.clone()))
            .expect("a free name")
    };
    let child = |name: &[u8]| [&path[..], b"/", name].concat();
    let mut files: Vec<&(Vec<u8>, FileEntry, Option<i64>)> = node.files.iter().collect();
    files.sort_by_cached_key(|(name, file, _)| {
        (file.version.is_some(), file_name(name, file.version, 0))
    });
    let mut newest = None;
    for (name, file, mtime) in files {
        let name = claim(&|n| file_name(name, file.version, n));
        newest = newest.max(*mtime);
        out.push(Entry {
            path: child(&name),
            mtime_ns: *mtime,
            file: Some(FileEntry {
                hash: file.hash.clone(),
                size: file.size,
                kind: file.kind.clone(),
                version: file.version,
            }),
        });
    }
    let dirs: Vec<(Vec<u8>, &Node)> = node
        .dirs
        .iter()
        .map(|(name, sub)| (claim(&|n| numbered_dir(name, n)), sub))
        .collect();
    for (name, sub) in dirs {
        newest = newest.max(settle(sub, child(&name), out));
    }
    out[at].mtime_ns = newest;
    newest
}

/// What was written of one file: where (a path, or a name in an archive),
/// and whether an identical file was there already.
struct Written {
    hash: String,
    path: Vec<u8>,
    version: Option<u32>,
    reused: bool,
}

/// Write `plan` into directory `dest`: its root folder is made there, or an
/// existing one is added to. Returns the root folder and what was written.
fn write_dir(
    store: &Store,
    plan: &Plan,
    dest: &Path,
    progress: &Progress,
) -> Result<(PathBuf, Vec<Written>)> {
    fs::create_dir_all(dest).with_context(|| format!("creating {}", dest.display()))?;
    let stager = Stager::new(dest)?;
    // Where each planned folder went.
    let mut dirs: HashMap<&[u8], PathBuf> = HashMap::new();
    let mut written = Vec::new();
    for e in &plan.entries {
        let (parent, name) = match e.path.iter().rposition(|&c| c == b'/') {
            Some(i) => (&e.path[..i], &e.path[i + 1..]),
            None => (&b""[..], &e.path[..]),
        };
        let parent_dir = match dirs.get(parent) {
            Some(d) => d.clone(),
            None if parent.is_empty() => dest.to_path_buf(),
            None => bail!(
                "internal error: folder of {} not made",
                e.path.escape_ascii()
            ),
        };
        match &e.file {
            None => {
                dirs.insert(&e.path, make_dir(&parent_dir, name)?);
            }
            Some(f) => {
                let (path, reused) =
                    stager.put(store, &f.hash, f.size, e.mtime_ns, &parent_dir, name)?;
                progress.inc(f.size);
                written.push(Written {
                    hash: f.hash.clone(),
                    path: source_path::raw(&path),
                    version: f.version,
                    reused,
                });
            }
        }
    }
    let root = plan
        .entries
        .first()
        .and_then(|e| dirs.get(&e.path[..]))
        .cloned()
        .unwrap_or_else(|| dest.to_path_buf());
    Ok((root, written))
}

/// The folder `name` (exact bytes) in `parent`: made, or the one already
/// there; a name taken by something else gets a number (`name (1)`). A name
/// the filesystem refuses (not UTF-8, on APFS) is tried as text.
fn make_dir(parent: &Path, name: &[u8]) -> Result<PathBuf> {
    if !safe_part(name) {
        bail!(
            "cannot make a folder named {:?}",
            name.escape_ascii().to_string()
        );
    }
    let text = String::from_utf8_lossy(name);
    let mut first_error = None;
    for name in [name, text.as_bytes()] {
        for n in 0.. {
            let candidate = parent.join(source_path::os_string(&numbered_dir(name, n)));
            match fs::create_dir(&candidate) {
                Ok(()) => return Ok(candidate),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    // Not a link to a folder: that could be anywhere.
                    if fs::symlink_metadata(&candidate).is_ok_and(|m| m.is_dir()) {
                        return Ok(candidate);
                    }
                }
                Err(e) => {
                    first_error.get_or_insert_with(|| {
                        anyhow::Error::from(e).context(format!("creating {}", candidate.display()))
                    });
                    break;
                }
            }
        }
        if text.as_bytes() == name {
            break;
        }
    }
    Err(first_error.unwrap_or_else(|| anyhow!("creating a folder in {}", parent.display())))
}

/// Stream `plan` as an archive to `out`, calling `progress` with each file's
/// size once it is written. Returns `out`, with the whole archive written.
/// For zip, the plan must have been made with `text_names`.
pub fn write_archive<W: Write>(
    store: &Store,
    plan: &Plan,
    format: Format,
    out: W,
    mut progress: impl FnMut(u64),
) -> Result<W> {
    let mut archive = archive::Writer::new(format, out);
    for e in &plan.entries {
        match &e.file {
            None => archive.add_dir(&e.path, e.mtime_ns)?,
            Some(f) => {
                let blob = store.blob_path(&f.hash);
                let mut data = fs::File::open(&blob).with_context(|| {
                    format!(
                        "blob {} is missing from the store (run `castle verify`)",
                        &f.hash[..12]
                    )
                })?;
                archive
                    .add_file(&e.path, f.size, e.mtime_ns, &f.kind, &mut data)
                    .with_context(|| format!("adding {}", source_path::text(&e.path)))?;
                progress(f.size);
            }
        }
    }
    archive.finish()
}

/// Write `plan` as a new archive file `to`; never replaces a file. A failed
/// archive is deleted.
fn write_archive_file(
    store: &Store,
    plan: &Plan,
    format: Format,
    to: &Path,
    progress: &Progress,
) -> Result<Vec<Written>> {
    if let Some(parent) = to.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let file = match OpenOptions::new().write(true).create_new(true).open(to) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => bail!(
            "{} already exists; castle never replaces a file (delete it or choose another name)",
            to.display()
        ),
        Err(e) => return Err(e).with_context(|| format!("creating {}", to.display())),
    };
    let result = write_archive(store, plan, format, BufWriter::new(file), |n| {
        progress.inc(n)
    })
    .and_then(|w| {
        let file = w.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        Ok(())
    })
    .with_context(|| format!("writing {}", to.display()));
    if result.is_err() {
        let _ = fs::remove_file(to);
    }
    result?;
    Ok(plan
        .entries
        .iter()
        .filter_map(|e| {
            e.file.as_ref().map(|f| Written {
                hash: f.hash.clone(),
                path: e.path.clone(),
                version: f.version,
                reused: false,
            })
        })
        .collect())
}

fn files_text(n: usize) -> String {
    match n {
        1 => "1 file".to_string(),
        n => format!("{n} files"),
    }
}

/// `DEVICE:PATH` (or `PATH`, starting with `/`) as (device, path bytes).
fn parse_folder(arg: &OsStr) -> Result<(Option<String>, Vec<u8>)> {
    let bytes = source_path::raw(Path::new(arg));
    let (device, path) = if bytes.starts_with(b"/") {
        (None, bytes)
    } else {
        let colon = bytes
            .iter()
            .position(|&c| c == b':')
            .context("--folder takes DEVICE:PATH, or PATH if the store has one device")?;
        let device = std::str::from_utf8(&bytes[..colon])
            .context("a device name is text")?
            .to_string();
        (Some(device), bytes[colon + 1..].to_vec())
    };
    if !path.starts_with(b"/") {
        bail!("--folder takes an absolute path, as ingested (DEVICE:/path/to/folder)");
    }
    if path.split(|&c| c == b'/').any(|p| p == b"." || p == b"..") {
        bail!("--folder takes a path without `.` or `..` parts, as ingested");
    }
    Ok((device, path))
}

fn devices(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT DISTINCT device FROM provenance ORDER BY device")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The name of the folder an export of `folder` (on `device`) is rooted at:
/// the folder's own name, or for the device's root (`/`) the device's. With
/// `text_names`, as text (for zip). Always one safe part of a path.
pub fn root_name(device: &str, folder: &[u8], text_names: bool) -> Result<Vec<u8>> {
    let mut path = folder;
    while let Some(rest) = path.strip_suffix(b"/") {
        path = rest;
    }
    let root = match path.iter().rposition(|&c| c == b'/') {
        Some(i) if i + 1 < path.len() => path[i + 1..].to_vec(),
        _ => device_root(device),
    };
    let mut root = numbered_dir(&root, 0);
    if text_names {
        root = numbered_dir(&text_name(&root), 0);
    }
    if !safe_part(&root) {
        bail!(
            "internal error: unsafe folder name {:?}",
            root.escape_ascii().to_string()
        );
    }
    Ok(root)
}

/// The device and folder (ending in `/`) `--folder` names.
fn resolve_folder(conn: &Connection, arg: &OsStr) -> Result<(String, Vec<u8>)> {
    let (device, mut path) = parse_folder(arg)?;
    let all = devices(conn)?;
    let device = match device {
        Some(d) if all.contains(&d) => d,
        Some(d) => bail!("no device {d} in the store (devices: {})", all.join(", ")),
        None => match &all[..] {
            [one] => one.clone(),
            [] => bail!("nothing has been ingested"),
            _ => bail!(
                "the store has files from several devices ({}): give one, as DEVICE:PATH",
                all.join(", ")
            ),
        },
    };
    while path.len() > 1 && path.ends_with(b"/") {
        path.pop();
    }
    let file: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM provenance WHERE device = ?1 AND raw = ?2)",
        params![device, path],
        |r| r.get(0),
    )?;
    if !path.ends_with(b"/") {
        path.push(b'/');
    }
    let end = [&path[..path.len() - 1], b"0"].concat();
    let any: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM provenance WHERE device = ?1 AND raw >= ?2 AND raw < ?3)",
        params![device, path, end],
        |r| r.get(0),
    )?;
    if !any {
        let shown = source_path::text(&path);
        if file {
            bail!(
                "{device}:{} is a file, not a folder: export it with `castle export HASH`",
                shown.trim_end_matches('/')
            );
        }
        bail!("nothing was ingested under {device}:{shown} (`castle find --path` searches paths)");
    }
    Ok((device, path))
}

/// `castle export --folder`.
pub struct Args {
    pub folder: std::ffi::OsString,
    pub to: PathBuf,
    pub all_versions: bool,
    pub json: bool,
    pub filter: FilterArgs,
}

pub fn run(store: &Store, conn: &Connection, args: Args) -> Result<()> {
    if let Some(at) = args.filter.near.filter(|at| at.place.is_some()) {
        say!("near {at}, within {} km", args.filter.radius);
    }
    let (device, prefix) = resolve_folder(conn, &args.folder)?;
    let format = Format::of(&args.to);
    let text_names = format.is_some_and(Format::text_names);
    let root = root_name(&device, &prefix, text_names)?;
    let filter = Filter::of(conn, args.filter)?;
    let plan = plan(
        conn,
        &device,
        &prefix,
        &root,
        &filter,
        args.all_versions,
        text_names,
    )?;
    if plan.skipped > 0 {
        say!(
            "skipped {} paths with no filename or a `.` or `..` part, which cannot be recreated",
            plan.skipped
        );
    }
    if plan.files == 0 {
        say!("no matches: nothing exported");
        if args.json {
            query::print_json(&ExportReply::new(&args.to, format.is_some(), Vec::new(), 0))?;
        }
        return Ok(());
    }
    let progress = Progress::bytes(plan.bytes, "exporting");
    let (to, written) = match format {
        Some(format) => (
            args.to.clone(),
            write_archive_file(store, &plan, format, &args.to, &progress)?,
        ),
        None => write_dir(store, &plan, &args.to, &progress)?,
    };
    drop(progress);
    let reused = written.iter().filter(|w| w.reused).count();
    if args.json {
        let files = written
            .iter()
            .map(|w| Exported::new(&w.hash, &w.path, w.version, w.reused))
            .collect();
        query::print_json(&ExportReply::new(&to, format.is_some(), files, plan.bytes))?;
    } else if format.is_some() {
        println!("{}", to.display());
    } else {
        for w in &written {
            println!("{}", source_path::os_string(&w.path).to_string_lossy());
        }
    }
    let already = match reused {
        0 => String::new(),
        n => format!(", {n} of them already there"),
    };
    say!(
        "exported {} ({}) to {}{already}",
        files_text(written.len()),
        query::human_bytes(plan.bytes as i64),
        to.display()
    );
    Ok(())
}

/// `find`'s filters for `export --folder`: the same flags, but the text
/// query is `--text` (`export` takes hashes as arguments), and each needs
/// `--folder`.
pub struct FolderFilters(pub FilterArgs);

/// The ids of the filters' arguments.
const FILTER_IDS: [&str; 13] = [
    "text",
    "path",
    "path_glob",
    "mime",
    "artist",
    "album",
    "no_text",
    "kind",
    "after",
    "before",
    "tags",
    "near",
    "radius",
];

impl clap::FromArgMatches for FolderFilters {
    fn from_arg_matches(m: &clap::ArgMatches) -> Result<Self, clap::Error> {
        FilterArgs::from_arg_matches(m).map(FolderFilters)
    }
    fn update_from_arg_matches(&mut self, m: &clap::ArgMatches) -> Result<(), clap::Error> {
        self.0.update_from_arg_matches(m)
    }
}

impl clap::Args for FolderFilters {
    fn augment_args(cmd: clap::Command) -> clap::Command {
        let mut cmd =
            FilterArgs::augment_args(cmd).mut_arg("text", |a| a.long("text").value_name("QUERY"));
        for id in FILTER_IDS {
            cmd = cmd.mut_arg(id, |a| a.requires("folder"));
        }
        cmd
    }
    fn augment_args_for_update(cmd: clap::Command) -> clap::Command {
        Self::augment_args(cmd)
    }
}

#[cfg(test)]
mod tests {
    use super::plan as make_plan;
    use super::*;
    use crate::archive::tests::{read_tar_gz, read_zip};
    use crate::db;
    use crate::ingest::ingest;
    use crate::ingest::tests::{opts, setup};
    use std::fs::File;
    use std::time::{Duration, UNIX_EPOCH};

    /// The source folder as ingested (temp dirs may be behind a symlink).
    fn src_of(conn: &Connection) -> Vec<u8> {
        let raw: Vec<u8> = conn
            .query_row(
                "SELECT raw FROM provenance WHERE path LIKE '%/src/a/note.txt'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        raw[..raw.len() - "/a/note.txt".len()].to_vec()
    }

    fn folder(conn: &Connection, below: &str) -> std::ffi::OsString {
        let mut arg = b"test:".to_vec();
        arg.extend_from_slice(&src_of(conn));
        arg.extend_from_slice(below.as_bytes());
        source_path::os_string(&arg)
    }

    fn args(folder: std::ffi::OsString, to: &Path) -> Args {
        Args {
            folder,
            to: to.to_path_buf(),
            all_versions: false,
            json: false,
            filter: FilterArgs::default(),
        }
    }

    /// Every file below `dir`, relative, with its content.
    fn tree(dir: &Path) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = walkdir::WalkDir::new(dir)
            .into_iter()
            .map(Result::unwrap)
            .filter(|e| e.file_type().is_file())
            .map(|e| {
                let rel = e.path().strip_prefix(dir).unwrap();
                (
                    rel.to_string_lossy().into_owned(),
                    fs::read_to_string(e.path()).unwrap(),
                )
            })
            .collect();
        out.sort();
        out
    }

    fn set_mtime(path: &Path, secs: u64) {
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::new(secs, 250_000_000))
            .unwrap();
    }

    #[test]
    fn recreates_the_tree_under_the_folders_name() {
        let (dir, store, mut conn) = setup("folder-tree");
        fs::create_dir_all(dir.join("src/a/deep/er")).unwrap();
        fs::write(dir.join("src/a/deep/er/x.txt"), "deep down").unwrap();
        set_mtime(&dir.join("src/a/note.txt"), 1_000_000_000);
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let out = dir.join("out");
        run(&store, &conn, args(folder(&conn, "/a/"), &out)).unwrap();
        assert_eq!(
            tree(&out),
            [
                ("a/deep/er/x.txt".into(), "deep down".into()),
                ("a/note.txt".into(), "the quick brown fox".into()),
            ]
        );
        // The path's own mtime, to the nanosecond where the source had it.
        let mtime = fs::metadata(out.join("a/note.txt"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(
            mtime,
            UNIX_EPOCH + Duration::new(1_000_000_000, 250_000_000)
        );
        // A trailing `/` is optional; the device's root is named after it.
        let all = dir.join("all");
        run(&store, &conn, args("test:/".into(), &all)).unwrap();
        let src = source_path::text(&src_of(&conn));
        assert!(all.join(format!("test{src}/b/other.txt")).is_file());
        // With one device, it may be left out.
        let mut path = src_of(&conn);
        path.extend_from_slice(b"/b");
        let b = dir.join("b-out");
        run(&store, &conn, args(source_path::os_string(&path), &b)).unwrap();
        assert_eq!(tree(&b).len(), 2);
    }

    #[test]
    fn older_versions_are_numbered_oldest_first() {
        let (dir, store, mut conn) = setup("folder-versions");
        let notes = dir.join("src/a/notes.txt");
        for (i, content) in ["first", "second!", "first"].iter().enumerate() {
            fs::write(&notes, content).unwrap();
            set_mtime(&notes, 1_000_000_000 + i as u64 * 100);
            ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        }
        let out = dir.join("current");
        run(&store, &conn, args(folder(&conn, "/a"), &out)).unwrap();
        assert_eq!(
            fs::read_to_string(out.join("a/notes.txt")).unwrap(),
            "first"
        );
        assert!(!out.join("a/notes-v2.txt").exists());

        let out = dir.join("all");
        let mut a = args(folder(&conn, "/a"), &out);
        a.all_versions = true;
        run(&store, &conn, a).unwrap();
        // "first" is current again: v1's number is not used for anything else.
        assert_eq!(
            tree(&out),
            [
                ("a/note.txt".into(), "the quick brown fox".into()),
                ("a/notes-v2.txt".into(), "second!".into()),
                ("a/notes.txt".into(), "first".into()),
            ]
        );
        let v2 = fs::metadata(out.join("a/notes-v2.txt")).unwrap();
        assert_eq!(
            v2.modified().unwrap(),
            UNIX_EPOCH + Duration::new(1_000_000_100, 250_000_000)
        );
    }

    /// A fixture in the index only: paths on device `d` with given versions,
    /// as (raw, hash, first_at, last_seq).
    fn index(rows: &[(&[u8], &str, i64, u64)]) -> Connection {
        let conn = db::memory().unwrap();
        for (raw, content, at, seq) in rows {
            let hash = format!("{:0>64}", source_path::to_hex(content.as_bytes()));
            db::add_provenance(
                &conn,
                &db::Source {
                    device: "d",
                    path: &source_path::text(raw),
                    raw,
                    hash: &hash,
                    size: content.len() as u64,
                    mtime: Some(*at),
                    mtime_ns: None,
                    at: *at,
                    seq: *seq,
                },
            )
            .unwrap();
        }
        conn
    }

    fn names(plan: &Plan) -> Vec<(String, Option<u32>)> {
        plan.entries
            .iter()
            .map(|e| {
                let mut name = source_path::text(&e.path);
                if e.file.is_none() {
                    name.push('/');
                }
                (name, e.file.as_ref().and_then(|f| f.version))
            })
            .collect()
    }

    #[test]
    fn clashing_names_get_a_number() {
        let conn = index(&[
            (b"/f/notes.txt", "a", 10, 1),
            (b"/f/notes.txt", "b", 20, 2),
            (b"/f/notes.txt", "c", 30, 3),
            // A real file named like a version, and one that is also a folder.
            (b"/f/notes-v1.txt", "real", 15, 4),
            (b"/f/b", "file", 15, 5),
            (b"/f/b/c.txt", "inside", 15, 6),
            (b"/elsewhere/x", "x", 15, 7),
        ]);
        let plan = make_plan(&conn, "d", b"/f/", b"f", &Filter::default(), true, false).unwrap();
        assert_eq!(
            names(&plan),
            [
                ("f/".into(), None),
                ("f/b".into(), None),
                ("f/notes-v1.txt".into(), None),
                ("f/notes.txt".into(), None),
                ("f/notes-v1 (1).txt".into(), Some(1)),
                ("f/notes-v2.txt".into(), Some(2)),
                ("f/b (1)/".into(), None),
                ("f/b (1)/c.txt".into(), None),
            ]
        );
        assert_eq!((plan.files, plan.bytes), (6, 1 + 1 + 1 + 4 + 4 + 6));
        // A folder's mtime is its newest file's.
        assert_eq!(plan.entries[0].mtime_ns, Some(30_000_000_000));
        let current = plan.entries.iter().find(|e| e.path == b"f/notes.txt");
        assert_eq!(current.unwrap().file.as_ref().unwrap().size, 1);
    }

    #[test]
    fn filters_go_by_the_current_content() {
        let conn = index(&[
            (b"/f/old-match.txt", "match", 10, 1),
            (b"/f/old-match.txt", "other", 20, 2),
            (b"/f/now-match.txt", "other2", 10, 3),
            (b"/f/now-match.txt", "match", 20, 4),
        ]);
        let hash = format!("{:0>64}", source_path::to_hex(b"match"));
        let filter = Filter {
            blobs: Some(HashSet::from([hash])),
            path: None,
            path_glob: None,
        };
        let plan = make_plan(&conn, "d", b"/f/", b"f", &filter, true, false).unwrap();
        // The path whose current content matches, with all its versions.
        assert_eq!(
            names(&plan),
            [
                ("f/".into(), None),
                ("f/now-match.txt".into(), None),
                ("f/now-match-v1.txt".into(), Some(1)),
            ]
        );
        // `path` matches the path itself, ignoring case.
        let by_path = Filter {
            blobs: None,
            path: Some("old".into()),
            path_glob: None,
        };
        let p = make_plan(&conn, "d", b"/f/", b"f", &by_path, false, false).unwrap();
        assert_eq!(
            names(&p),
            [("f/".into(), None), ("f/old-match.txt".into(), None)]
        );
        // So does `path_glob`: the whole path, not only below the folder.
        let by_glob = |g: &str| Filter {
            path_glob: Some(crate::query::PathGlob::new(g).unwrap()),
            ..Default::default()
        };
        let p = make_plan(&conn, "d", b"/f/", b"f", &by_glob("/F/NOW-*"), false, false).unwrap();
        assert_eq!(
            names(&p),
            [("f/".into(), None), ("f/now-match.txt".into(), None)]
        );
        let p = make_plan(&conn, "d", b"/f/", b"f", &by_glob("now-*"), false, false).unwrap();
        assert_eq!(p.files, 0);
    }

    #[test]
    fn a_file_recorded_as_slash_has_no_name_to_recreate() {
        let conn = index(&[(b"/", "a", 10, 1), (b"/note.txt", "b", 20, 2)]);
        for text_names in [false, true] {
            let plan = make_plan(
                &conn,
                "d",
                b"/",
                b"d",
                &Filter::default(),
                false,
                text_names,
            )
            .unwrap();
            assert_eq!((plan.skipped, plan.files), (1, 1));
            assert_eq!(
                names(&plan),
                [("d/".into(), None), ("d/note.txt".into(), None)]
            );
        }
    }

    #[test]
    fn dot_parts_are_skipped_and_zip_names_are_text() {
        let conn = index(&[
            (b"/f/../x", "a", 10, 1),
            (b"/f/caf\xe9/a:b\\c.txt", "b", 10, 2),
            (b"/f/caf\xe8/d.txt", "c", 10, 3),
        ]);
        let exact = make_plan(&conn, "d", b"/f/", b"f", &Filter::default(), false, false).unwrap();
        assert_eq!(exact.skipped, 1);
        assert!(
            exact
                .entries
                .iter()
                .any(|e| e.path == b"f/caf\xe9/a:b\\c.txt")
        );
        // Both folders are `caf�` as text: they become one.
        let text = make_plan(&conn, "d", b"/f/", b"f", &Filter::default(), false, true).unwrap();
        assert_eq!(
            names(&text),
            [
                ("f/".into(), None),
                ("f/caf\u{fffd}/".into(), None),
                ("f/caf\u{fffd}/a_b_c.txt".into(), None),
                ("f/caf\u{fffd}/d.txt".into(), None),
            ]
        );
    }

    #[test]
    fn version_names_fit() {
        assert_eq!(file_name(b"notes.txt", Some(3), 0), b"notes-v3.txt");
        assert_eq!(file_name(b".bashrc", Some(1), 0), b".bashrc-v1");
        assert_eq!(file_name(b"a.tar.gz", Some(2), 0), b"a.tar-v2.gz");
        let long = [vec![b'x'; 300], b".jpg".to_vec()].concat();
        let name = file_name(&long, Some(12), 0);
        assert_eq!(name.len(), export::MAX_NAME);
        assert!(name.ends_with(b"-v12.jpg"));
        // A version that also needs a number keeps both.
        let name = file_name(&long, Some(12), 3);
        assert_eq!(name.len(), export::MAX_NAME);
        assert!(name.ends_with(b"-v12 (3).jpg"));
        assert_eq!(file_name(b"notes.txt", Some(1), 1), b"notes-v1 (1).txt");
        assert_eq!(numbered_dir(b"photos.2019", 1), b"photos.2019 (1)");
    }

    /// Give `name` in the source folder the content of `like` under another
    /// path (not UTF-8, which APFS does not let us create as a real file).
    fn add_path_like(conn: &Connection, like: &str, raw: &[u8]) {
        let (hash, size, seq): (String, i64, i64) = conn
            .query_row(
                "SELECT hash, size, last_seq FROM provenance WHERE path LIKE '%' || ?1",
                [like],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        let full = [src_of(conn), raw.to_vec()].concat();
        db::add_provenance(
            conn,
            &db::Source {
                device: "test",
                path: &source_path::text(&full),
                raw: &full,
                hash: &hash,
                size: size as u64,
                mtime: Some(1_234_567_890),
                mtime_ns: None,
                at: 1,
                seq: seq as u64 + 1,
            },
        )
        .unwrap();
    }

    #[test]
    fn names_that_are_not_utf8() {
        let (dir, store, mut conn) = setup("folder-bytes");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        add_path_like(&conn, "/b/other.txt", b"/b/caf\xe9/men\xfc.txt");
        let out = dir.join("out");
        run(&store, &conn, args(folder(&conn, "/b"), &out)).unwrap();
        // Exactly, or (APFS) as text.
        let exact = out.join(source_path::os_string(b"b/caf\xe9/men\xfc.txt"));
        let text = out.join("b/caf\u{fffd}/men\u{fffd}.txt");
        let written = if exact.is_file() { exact } else { text };
        assert_eq!(fs::read_to_string(&written).unwrap(), "something else");
        // A rerun finds it again, wherever it went.
        run(&store, &conn, args(folder(&conn, "/b"), &out)).unwrap();
        assert_eq!(tree(&out).len(), 3);

        // tar.gz keeps the bytes; zip has them as text.
        let tgz = dir.join("b.tgz");
        run(&store, &conn, args(folder(&conn, "/b"), &tgz)).unwrap();
        let names: Vec<Vec<u8>> = read_tar_gz(&fs::read(&tgz).unwrap())
            .into_iter()
            .map(|e| e.0)
            .collect();
        assert!(
            names.contains(&b"b/caf\xe9/men\xfc.txt".to_vec()),
            "{names:?}"
        );
        let zip = dir.join("b.zip");
        run(&store, &conn, args(folder(&conn, "/b"), &zip)).unwrap();
        let names: Vec<String> = read_zip(&fs::read(&zip).unwrap())
            .into_iter()
            .map(|e| e.0)
            .collect();
        assert!(
            names.contains(&"b/caf\u{fffd}/men\u{fffd}.txt".to_string()),
            "{names:?}"
        );
    }

    #[test]
    fn never_overwrites_and_resumes() {
        let (dir, store, mut conn) = setup("folder-resume");
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let out = dir.join("out");
        fs::create_dir_all(out.join("b")).unwrap();
        fs::write(out.join("b/copy.txt"), "mine").unwrap();
        let (root, first) = {
            let filter = Filter::default();
            let (device, prefix) = resolve_folder(&conn, &folder(&conn, "/b")).unwrap();
            let name = root_name(&device, &prefix, false).unwrap();
            let p = make_plan(&conn, &device, &prefix, &name, &filter, false, false).unwrap();
            write_dir(&store, &p, &out, &Progress::bytes(0, "")).unwrap()
        };
        assert_eq!(root, out.join("b"));
        assert_eq!(fs::read_to_string(out.join("b/copy.txt")).unwrap(), "mine");
        assert_eq!(
            fs::read_to_string(out.join("b/copy (1).txt")).unwrap(),
            "the quick brown fox"
        );
        assert!(first.iter().all(|w| !w.reused));
        // Again: everything is there already, nothing new is written.
        let (device, prefix) = resolve_folder(&conn, &folder(&conn, "/b")).unwrap();
        let name = root_name(&device, &prefix, false).unwrap();
        let p = make_plan(
            &conn,
            &device,
            &prefix,
            &name,
            &Filter::default(),
            false,
            false,
        )
        .unwrap();
        let (_, again) = write_dir(&store, &p, &out, &Progress::bytes(0, "")).unwrap();
        assert!(again.iter().all(|w| w.reused));
        assert_eq!(
            again.iter().map(|w| &w.path).collect::<Vec<_>>(),
            first.iter().map(|w| &w.path).collect::<Vec<_>>()
        );
        assert_eq!(tree(&out).len(), 3);
        let staging = fs::read_dir(&out)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".castle-export-")
            })
            .count();
        assert_eq!(staging, 0, "no staging folder left behind");
        // A file where a folder goes: the folder gets a number.
        let blocked = dir.join("blocked");
        fs::create_dir_all(&blocked).unwrap();
        fs::write(blocked.join("b"), "in the way").unwrap();
        let (root, _) = write_dir(&store, &p, &blocked, &Progress::bytes(0, "")).unwrap();
        assert_eq!(root, blocked.join("b (1)"));
    }

    #[test]
    fn archives_hold_the_tree_and_are_never_replaced() {
        let (dir, store, mut conn) = setup("folder-archives");
        let notes = dir.join("src/a/notes.txt");
        for (i, content) in ["first", "second!"].iter().enumerate() {
            fs::write(&notes, content).unwrap();
            set_mtime(&notes, 1_000_000_000 + i as u64 * 100);
            ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        }
        for name in ["a.zip", "a.tar.gz"] {
            let to = dir.join("archives").join(name);
            let mut a = args(folder(&conn, "/a"), &to);
            a.all_versions = true;
            run(&store, &conn, a).unwrap();
            let bytes = fs::read(&to).unwrap();
            let entries: Vec<(String, bool, String, i64)> = if name.ends_with(".zip") {
                read_zip(&bytes)
                    .into_iter()
                    .map(|e| (e.0, e.1, String::from_utf8(e.2).unwrap(), e.3))
                    .collect()
            } else {
                read_tar_gz(&bytes)
                    .into_iter()
                    .map(|e| {
                        let mut n = String::from_utf8(e.0).unwrap();
                        if e.1 {
                            n.push('/');
                        }
                        (n, e.1, String::from_utf8(e.2).unwrap(), e.3)
                    })
                    .collect()
            };
            let files: Vec<(&str, &str, i64)> = entries
                .iter()
                .filter(|e| !e.1)
                .map(|e| (e.0.as_str(), e.2.as_str(), e.3))
                .collect();
            let fox = fs::metadata(dir.join("src/a/note.txt"))
                .unwrap()
                .modified()
                .unwrap()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            assert_eq!(
                files,
                [
                    ("a/note.txt", "the quick brown fox", fox),
                    ("a/notes.txt", "second!", 1_000_000_100),
                    ("a/notes-v1.txt", "first", 1_000_000_000),
                ],
                "{name}"
            );
            assert_eq!(entries[0].0, "a/", "{name}");
            // Never replaced, even by the same archive.
            let err = run(&store, &conn, args(folder(&conn, "/a"), &to)).unwrap_err();
            assert!(err.to_string().contains("already exists"), "{err}");
            assert_eq!(fs::read(&to).unwrap(), bytes);
        }
    }

    #[test]
    fn all_search_filters_require_folder_on_export() {
        use clap::{Args as _, Parser};
        let filters = FilterArgs::augment_args(clap::Command::new("filters"));
        let ids: HashSet<_> = filters
            .get_arguments()
            .map(|a| a.get_id().as_str())
            .collect();
        assert_eq!(ids, HashSet::from(FILTER_IDS));

        for flag in ["--artist", "--album"] {
            let err = crate::Cli::try_parse_from(["castle", "export", "abcdef", flag, "name"])
                .err()
                .expect("a filter requires --folder");
            assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);
            assert!(err.to_string().contains("--folder"), "{err}");
            crate::Cli::try_parse_from([
                "castle",
                "export",
                "--folder",
                "test:/music",
                flag,
                "name",
            ])
            .unwrap();
        }
    }

    #[test]
    fn search_filters_narrow_the_export() {
        let (dir, store, mut conn) = setup("folder-filters");
        let song = crate::audio::tests::flac();
        fs::write(dir.join("src/b/song.flac"), &song).unwrap();
        fs::write(dir.join("src/b/scan"), b"%PDF-1.4\n%%EOF\n").unwrap();
        ingest(&store, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let out = dir.join("text");
        let mut a = args(folder(&conn, "/"), &out);
        a.filter.text = Some("fox".into());
        run(&store, &conn, a).unwrap();
        let src_name = source_path::text(&src_of(&conn));
        let src_name = src_name.rsplit('/').next().unwrap();
        assert_eq!(
            tree(&out),
            [
                (
                    format!("{src_name}/a/note.txt"),
                    "the quick brown fox".into()
                ),
                (
                    format!("{src_name}/b/copy.txt"),
                    "the quick brown fox".into()
                ),
            ]
        );
        let out = dir.join("docs");
        let mut a = args(folder(&conn, "/b"), &out);
        a.filter.kind = Some("document".into());
        run(&store, &conn, a).unwrap();
        assert_eq!(tree(&out).len(), 1);
        assert!(out.join("b/scan").is_file(), "the name is kept as it was");
        let out = dir.join("music");
        let mut a = args(folder(&conn, "/b"), &out);
        a.filter.artist = Some("Bea".into());
        a.filter.album = Some("Harbour".into());
        run(&store, &conn, a).unwrap();
        assert_eq!(listing(&out.join("b")), ["song.flac"]);
        assert_eq!(fs::read(out.join("b/song.flac")).unwrap(), song);
        // Nothing matches: nothing is written.
        let out = dir.join("none");
        let mut a = args(folder(&conn, "/b"), &out.join("x.zip"));
        a.filter.tags = vec!["nope".into()];
        run(&store, &conn, a).unwrap();
        assert!(!out.exists());
    }

    /// Every entry directly in `dir`, by name.
    fn listing(dir: &Path) -> Vec<String> {
        let mut out: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        out.sort();
        out
    }

    #[test]
    fn dot_parts_in_the_folder_are_refused() {
        let conn = index(&[(b"/f/../x", "a", 10, 1), (b"/f/./y", "b", 10, 2)]);
        for arg in ["d:/f/..", "d:/f/../", "d:/f/.", "/f/..", "d:/../f"] {
            let err = resolve_folder(&conn, OsStr::new(arg)).unwrap_err();
            assert!(err.to_string().contains("`..`"), "{arg}: {err}");
        }
    }

    #[test]
    fn a_device_root_stays_inside_the_destination() {
        for (device, root) in [("..", "__"), (".", "_"), ("work/laptop", "work_laptop")] {
            let (dir, store, mut conn) = setup("folder-device-root");
            let o = crate::ingest::Options {
                device: device.into(),
                ..opts()
            };
            ingest(&store, &mut conn, &[dir.join("src/a")], &o).unwrap();
            let around = listing(&dir);
            let out = dir.join("out");
            run(&store, &conn, args(format!("{device}:/").into(), &out)).unwrap();
            assert_eq!(listing(&out), [root], "{device}");
            let mut expected = [around, vec!["out".into()]].concat();
            expected.sort();
            assert_eq!(listing(&dir), expected, "nothing written beside `out`");
            let zip = dir.join("out.zip");
            run(&store, &conn, args(format!("{device}:/").into(), &zip)).unwrap();
            let names: Vec<String> = read_zip(&fs::read(&zip).unwrap())
                .into_iter()
                .map(|e| e.0)
                .collect();
            assert!(
                names.iter().all(|n| n.starts_with(&format!("{root}/"))),
                "{names:?}"
            );
            let tgz = dir.join("out.tgz");
            run(&store, &conn, args(format!("{device}:/").into(), &tgz)).unwrap();
            let names: Vec<Vec<u8>> = read_tar_gz(&fs::read(&tgz).unwrap())
                .into_iter()
                .map(|e| e.0)
                .collect();
            assert!(
                names.iter().all(|n| n.starts_with(root.as_bytes())),
                "{names:?}"
            );
        }
    }

    #[test]
    fn long_folder_names_are_shortened_even_without_a_number() {
        let lossy = String::from_utf8_lossy(&[0xe9; 100]).into_owned();
        assert_eq!(lossy.len(), 300);
        let name = numbered_dir(lossy.as_bytes(), 0);
        assert!(name.len() <= export::MAX_NAME, "{}", name.len());
        assert!(
            std::str::from_utf8(&name).is_ok(),
            "not cut inside a character"
        );
        assert!(numbered_dir(lossy.as_bytes(), 2).ends_with(b" (2)"));
        // As a zip's root and folders.
        let long_dir = [b"/f/".to_vec(), vec![0xe9; 100], b"/a.txt".to_vec()].concat();
        let conn = index(&[(&long_dir, "a", 10, 1)]);
        let p = make_plan(&conn, "d", b"/f/", b"f", &Filter::default(), false, true).unwrap();
        for e in &p.entries {
            for part in e.path.split(|&c| c == b'/') {
                assert!(part.len() <= export::MAX_NAME, "{}", part.len());
            }
        }
    }

    #[test]
    fn a_long_extension_keeps_the_version_and_fits() {
        // The only `.` is near the start: the "extension" is most of the name.
        let name = [b"1.".to_vec(), vec![b'x'; 252]].concat();
        let conn = index(&[
            (&[b"/f/".to_vec(), name.clone()].concat(), "a", 10, 1),
            (&[b"/f/".to_vec(), name.clone()].concat(), "b", 20, 2),
            (&[b"/f/".to_vec(), name.clone()].concat(), "c", 30, 3),
        ]);
        let p = make_plan(&conn, "d", b"/f/", b"f", &Filter::default(), true, false).unwrap();
        let files: Vec<&[u8]> = p
            .entries
            .iter()
            .filter(|e| e.file.is_some())
            .map(|e| &e.path[2..])
            .collect();
        assert_eq!(files.len(), 3);
        assert_eq!(files[0], &name[..]);
        assert!(files[1].ends_with(b"-v1"), "{}", files[1].escape_ascii());
        assert!(files[2].ends_with(b"-v2"), "{}", files[2].escape_ascii());
        for f in &files {
            assert!(f.len() <= export::MAX_NAME, "{}", f.len());
        }
        let numbered = file_name(&name, Some(1), 1);
        assert!(numbered.len() <= export::MAX_NAME, "{}", numbered.len());
        assert!(numbered.ends_with(b"-v1 (1)"));
    }
}
