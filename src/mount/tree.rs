//! Snapshot indexed by inode. Layouts supply paths, the builder assigns names
//! and inode numbers. No open database, store lock or filesystem protocol here.
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use anyhow::{Result, ensure};
use rusqlite::Connection;

use crate::{Layout, MountView, annotate, db, export, folder_export, folders, source_path, store};

pub const ROOT: u64 = 1;

pub struct Tree {
    pub nodes: HashMap<u64, Node>,
    pub skipped: usize,
    // Successful probes of selected hashes, including unknown types.
    extensions: HashMap<String, Option<&'static str>>,
    next: u64,
}

#[derive(PartialEq)]
pub struct Node {
    pub parent: u64,
    pub mtime_ns: Option<i64>,
    pub kind: Kind,
}

#[derive(PartialEq)]
pub enum Kind {
    // Sorted for binary search and stable, directly indexable readdir offsets.
    Directory(Arc<[Entry]>),
    File { hash: String, size: u64 },
}

// Self-contained so a directory handle can share just this listing
// across refreshes without retaining the tree or any blob hashes.
#[derive(PartialEq)]
pub struct Entry {
    pub name: Box<[u8]>,
    pub id: u64,
    pub is_dir: bool,
}

impl Node {
    pub fn child(&self, name: &[u8]) -> Option<u64> {
        let Kind::Directory(entries) = &self.kind else {
            return None;
        };
        let i = entries
            .binary_search_by(|entry| entry.name.as_ref().cmp(name))
            .ok()?;
        Some(entries[i].id)
    }
}

/// Use the previous tree's numbers for surviving paths, provided their bytes
/// haven't changed. Carry its high-water mark forward even across deletions.
fn allocate(
    old: Option<&Tree>,
    next: &mut u64,
    parent: u64,
    name: &[u8],
    hash: Option<&str>,
) -> u64 {
    if let Some(tree) = old
        && let Some(id) = tree.nodes.get(&parent).and_then(|p| p.child(name))
    {
        let previous = match &tree.nodes[&id].kind {
            Kind::Directory(_) => None,
            Kind::File { hash, .. } => Some(hash.as_str()),
        };
        if previous == hash {
            return id;
        }
    }
    let id = *next;
    *next += 1;
    id
}

struct File {
    name: Vec<u8>,
    hash: String,
    size: u64,
    mtime_ns: Option<i64>,
}

#[derive(Default)]
struct Directory {
    dirs: BTreeMap<Vec<u8>, usize>,
    files: Vec<File>,
    newest: Option<i64>,
}

struct Builder {
    // Parents precede children. Even arbitrarily deep log paths need no recursion.
    dirs: Vec<Directory>,
    by_tag: bool,
    skipped: usize,
}

// Keep raw keys until directories have been grouped. A literal "\xFF"
// and an escaped byte need separate entries even when they look alike.
fn visible(name: Vec<u8>) -> Vec<u8> {
    if cfg!(target_os = "macos") && std::str::from_utf8(&name).is_err() {
        source_path::text(&name).into_bytes()
    } else {
        name
    }
}

impl Builder {
    fn new() -> Self {
        Self {
            dirs: vec![Directory::default()],
            by_tag: false,
            skipped: 0,
        }
    }

    fn directory(&mut self, parent: usize, part: &[u8]) -> usize {
        if let Some(&id) = self.dirs[parent].dirs.get(part) {
            return id;
        }
        let id = self.dirs.len();
        self.dirs.push(Directory::default());
        self.dirs[parent].dirs.insert(part.to_vec(), id);
        id
    }

    fn add(&mut self, device: &str, raw: &[u8], hash: String, size: u64, mtime_ns: Option<i64>) {
        let mut parts = raw.split(|&b| b == b'/').filter(|p| !p.is_empty());
        let Some(name) = parts.next_back() else {
            self.skipped += 1;
            return;
        };
        if raw.contains(&0)
            || name == b"."
            || name == b".."
            || parts.clone().any(|p| p == b"." || p == b"..")
        {
            self.skipped += 1;
            return;
        }
        let mut at = 0;
        for part in std::iter::once(device.as_bytes()).chain(parts) {
            self.dirs[at].newest = self.dirs[at].newest.max(mtime_ns);
            at = self.directory(at, part);
        }
        self.dirs[at].newest = self.dirs[at].newest.max(mtime_ns);
        self.dirs[at].files.push(File {
            name: visible(name.to_vec()),
            hash,
            size,
            mtime_ns,
        });
    }

    fn finish(self, old: Option<&Tree>) -> Tree {
        let mut next = old.map_or(ROOT + 1, |t| t.next);
        let mut nodes = HashMap::new();
        let mut ids = vec![(ROOT, ROOT); self.dirs.len()];
        for (i, dir) in self.dirs.into_iter().enumerate() {
            let (id, parent) = ids[i];
            let mut children = BTreeMap::new();
            // Reserve literal directory names before sanitized or shortened
            // names, even if the latter sort first (e.g. a/b before a_b).
            let mut renamed = Vec::new();
            for (raw, index) in dir.dirs {
                let name = if id == ROOT {
                    folder_export::device_root(
                        std::str::from_utf8(&raw).expect("root name is text"),
                    )
                } else {
                    visible(raw.clone())
                };
                let name = if name.is_empty() || name.contains(&0) {
                    vec![b'_']
                } else {
                    name
                };
                let shown = export::with_suffix(&name, b"", false);
                if shown != raw {
                    renamed.push((raw, index, shown));
                    continue;
                }
                let child = allocate(old, &mut next, id, &shown, None);
                ids[index] = (child, id);
                children.insert(shown, (child, true));
            }
            for (raw, index, mut shown) in renamed {
                if children.contains_key(&shown) {
                    shown = disambiguate(&children, &shown, &blake3::hash(&raw).to_hex(), false);
                }
                let child = allocate(old, &mut next, id, &shown, None);
                ids[index] = (child, id);
                children.insert(shown, (child, true));
            }
            // Reserve plain names before assigning any suffixes.
            let mut clashes = Vec::new();
            let mut files = dir.files.into_iter().peekable();
            while let Some(file) = files.next() {
                let name = export::with_suffix(&file.name, b"", true);
                if children.contains_key(&name)
                    || self.by_tag && files.peek().is_some_and(|next| next.name == name)
                {
                    clashes.push(file);
                    while let Some(other) = files.next_if(|next| self.by_tag && next.name == name) {
                        clashes.push(other);
                    }
                } else {
                    insert_file(old, &mut next, &mut nodes, &mut children, id, name, file);
                }
            }
            for file in clashes {
                let name = disambiguate(&children, &file.name, &file.hash, true);
                insert_file(old, &mut next, &mut nodes, &mut children, id, name, file);
            }
            nodes.insert(
                id,
                Node {
                    parent,
                    mtime_ns: dir.newest,
                    kind: Kind::Directory(
                        children
                            .into_iter()
                            .map(|(name, (id, is_dir))| Entry {
                                name: name.into_boxed_slice(),
                                id,
                                is_dir,
                            })
                            .collect(),
                    ),
                },
            );
        }
        Tree {
            nodes,
            skipped: self.skipped,
            extensions: HashMap::new(),
            next,
        }
    }
}

fn insert_file(
    old: Option<&Tree>,
    next: &mut u64,
    nodes: &mut HashMap<u64, Node>,
    children: &mut BTreeMap<Vec<u8>, (u64, bool)>,
    parent: u64,
    name: Vec<u8>,
    file: File,
) {
    let id = allocate(old, next, parent, &name, Some(&file.hash));
    children.insert(name, (id, false));
    nodes.insert(
        id,
        Node {
            parent,
            mtime_ns: file.mtime_ns,
            kind: Kind::File {
                hash: file.hash,
                size: file.size,
            },
        },
    );
}

fn disambiguate(
    children: &BTreeMap<Vec<u8>, (u64, bool)>,
    name: &[u8],
    hash: &str,
    file: bool,
) -> Vec<u8> {
    // Even the full hash can already be a literal name.
    for n in 8.. {
        let suffix = if n <= hash.len() {
            format!("~{}", &hash[..n])
        } else {
            format!("~{hash}-{}", n - hash.len())
        };
        let candidate = export::with_suffix(name, suffix.as_bytes(), file);
        if !children.contains_key(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

/// Collect the selected paths under the store lock. Naming and inode
/// allocation in Builder::finish need only this in-memory data.
pub(super) fn build(conn: &Connection, view: &MountView) -> Result<Selection> {
    let filter = folders::Filter::of(conn, view.filter.clone())?;
    match &view.layout {
        Layout::Folders => Ok(Selection {
            builder: folders(conn, &filter)?,
            tagged: Vec::new(),
        }),
        Layout::Tags(list) => tags(conn, &filter, list),
    }
}

pub(super) struct Selection {
    builder: Builder,
    tagged: Vec<Tagged>,
}

struct Tagged {
    hash: String,
    name: std::ffi::OsString,
    size: u64,
    mtime_ns: Option<i64>,
    tags: Vec<Arc<str>>,
}

impl Selection {
    pub(super) fn finish(self, store: &store::Store, old: Option<&Tree>) -> Tree {
        let Self {
            mut builder,
            tagged,
        } = self;
        // Carry forward only successful probes for hashes still in this view.
        // An unrelated edit shouldn't reread every extensionless blob.
        let mut extensions = HashMap::new();
        for file in tagged {
            let mut extension = old
                .and_then(|tree| tree.extensions.get(&file.hash))
                .copied();
            let name = export::add_extension(file.name, || {
                if let Some(ext) = extension {
                    return ext;
                }
                let result = export::sniff_extension(&store.blob_path(&file.hash));
                if let export::Extension::Complete(ext) = result {
                    extension = Some(ext);
                }
                result.suffix()
            });
            let name = visible(source_path::raw(name.as_ref()));
            if name.contains(&0) {
                builder.skipped += 1;
                continue;
            }
            let name = export::with_suffix(&name, b"", true);
            builder.dirs[0].newest = builder.dirs[0].newest.max(file.mtime_ns);
            for tag in file.tags {
                let at = builder.directory(0, tag.as_bytes());
                let dir = &mut builder.dirs[at];
                dir.newest = dir.newest.max(file.mtime_ns);
                dir.files.push(File {
                    name: name.clone(),
                    hash: file.hash.clone(),
                    size: file.size,
                    mtime_ns: file.mtime_ns,
                });
            }
            if let Some(ext) = extension {
                extensions.insert(file.hash, ext);
            }
        }
        if builder.by_tag {
            // Group clashing names, breaking ties between equal hash prefixes
            // deterministically even if the source paths change order.
            for (tag, &at) in &builder.dirs[0].dirs {
                let files = &builder.dirs[at].files;
                if old.is_none() && files.is_empty() {
                    say!(
                        "tag {:?} has no matching files, mounting an empty folder",
                        String::from_utf8_lossy(tag)
                    );
                }
            }
            for dir in &mut builder.dirs {
                dir.files
                    .sort_unstable_by(|a, b| a.name.cmp(&b.name).then_with(|| a.hash.cmp(&b.hash)));
            }
        }
        let mut tree = builder.finish(old);
        tree.extensions = extensions;
        tree
    }
}

fn tags(conn: &Connection, filter: &folders::Filter, list: &[String]) -> Result<Selection> {
    let names = if list.is_empty() {
        db::tag_counts(conn)?
            .into_iter()
            .map(|row| row.tag)
            .collect()
    } else {
        list.to_vec()
    };
    let names: HashMap<_, Arc<str>> = names
        .into_iter()
        .map(|name| (annotate::tag_key(&name), name.into()))
        .collect();
    let mut by_hash = HashMap::<String, Vec<Arc<str>>>::new();
    let mut stmt = conn.prepare("SELECT hash, tag_key FROM tags")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if let Some(name) = names.get(row.get_ref(1)?.as_str()?) {
            by_hash.entry(row.get(0)?).or_default().push(name.clone());
        }
    }
    let mut files = Vec::new();
    // Consume each hash at its first matching current path. Its export name
    // can come from a different path, even one outside the path filter.
    folders::for_each_path(conn, folders::Scope::All, |p| {
        if filter.matches(&p)
            && let Some(tags) = by_hash.remove(&p.hash)
        {
            ensure!(store::is_hash(&p.hash), "invalid blob hash in index");
            let (name, mtime_ns) = export::source_name(conn, &p.hash)?;
            files.push(Tagged {
                hash: p.hash,
                name,
                size: p.size.try_into()?,
                mtime_ns,
                tags,
            });
        }
        Ok(())
    })?;
    let mut builder = Builder::new();
    builder.by_tag = true;
    for name in list {
        builder.directory(0, name.as_bytes());
    }
    Ok(Selection {
        builder,
        tagged: files,
    })
}

fn folders(conn: &Connection, filter: &folders::Filter) -> Result<Builder> {
    let mut builder = Builder::new();
    // One ordered scan, even for paths with many historical versions.
    folders::for_each_path(conn, folders::Scope::All, |p| {
        ensure!(store::is_hash(&p.hash), "invalid blob hash in index");
        if filter.matches(&p) {
            builder.add(&p.device, &p.raw, p.hash, p.size.try_into()?, p.mtime_ns);
        }
        Ok(())
    })?;
    Ok(builder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query;

    fn test_store() -> store::Store {
        store::Store::at(
            &std::env::temp_dir().join(format!("castle-unused-{}", std::process::id())),
        )
    }

    fn add(conn: &Connection, device: &str, path: &[u8], hash: &str, seq: i64) {
        conn.execute(
            "INSERT INTO provenance (device,raw,path,hash,size,mtime,first_at,last_at,last_seq)
            VALUES (?1,?2,'',?3,12,?4,1,1,?4)",
            rusqlite::params![device, path, hash.repeat(64), seq],
        )
        .unwrap();
    }

    fn lookup(tree: &Tree, path: &[u8]) -> u64 {
        path.split(|b| *b == b'/')
            .fold(ROOT, |at, part| tree.nodes[&at].child(part).unwrap())
    }

    fn tag(conn: &Connection, hash: &str, tag: &str) {
        conn.execute(
            "INSERT INTO tags (hash, tag, tag_key) VALUES (?1,?2,?3)",
            rusqlite::params![hash, tag, annotate::tag_key(tag)],
        )
        .unwrap();
    }

    fn view(layout: &str) -> MountView {
        MountView {
            layout: layout.parse().unwrap(),
            ..Default::default()
        }
    }

    #[test]
    fn tag_folders_use_export_names_and_keep_distinct_tags_apart() {
        for invalid in ["tags=", "tags=a,,b", "tags=foo,", "folders=a", "tag"] {
            assert!(invalid.parse::<Layout>().is_err());
        }
        let conn = db::memory().unwrap();
        add(&conn, "box", b"/a.txt", "a", 1);
        add(&conn, "box", b"/b.txt", "a", 2);
        add(&conn, "box", b"/old.txt", "c", 1);
        add(&conn, "box", b"/old.txt", "b", 2);
        for name in ["Straße", "a/b", "a_b", ".", ".."] {
            tag(&conn, &"a".repeat(64), name);
        }
        tag(&conn, &"c".repeat(64), "STRASSE");
        let tree = build(&conn, &view("tags"))
            .unwrap()
            .finish(&test_store(), None);
        assert_eq!(tree.nodes.len(), 11);
        for name in ["STRASSE", "a_b", "_", "__"] {
            let id = lookup(&tree, format!("{name}/b.txt").as_bytes());
            assert_eq!(tree.nodes[&id].mtime_ns, Some(2_000_000_000));
        }
        let suffix = blake3::hash(b"a/b").to_hex();
        lookup(&tree, format!("a_b~{}/b.txt", &suffix[..8]).as_bytes());

        let mut selected = view("tags=straße,STRASSE,Future");
        selected.filter.path_glob = Some(query::parse_path_glob("*/a.txt").unwrap());
        let tree = build(&conn, &selected).unwrap().finish(&test_store(), None);
        assert_eq!(tree.nodes.len(), 4);
        lookup(&tree, "straße/b.txt".as_bytes());
        lookup(&tree, b"Future");
    }

    #[test]
    fn tag_mtimes_match_folders_at_the_nanosecond_limits() {
        let conn = db::memory().unwrap();
        add(&conn, "box", b"/note.txt", "a", 1);
        tag(&conn, &"a".repeat(64), "Work");
        // Even a representable timestamp can round down to whole seconds
        // outside the nanosecond range. Prefer the precise value when present.
        let early = i64::MIN + 1;
        for (seconds, ns, expected) in [
            (i64::MAX, None, i64::MAX),
            (i64::MIN, None, i64::MIN),
            (early.div_euclid(1_000_000_000), Some(early), early),
        ] {
            conn.execute(
                "UPDATE provenance SET mtime = ?1, mtime_ns = ?2",
                (seconds, ns),
            )
            .unwrap();
            for (layout, path) in [("folders", "box/note.txt"), ("tags", "Work/note.txt")] {
                let tree = build(&conn, &view(layout))
                    .unwrap()
                    .finish(&test_store(), None);
                assert_eq!(
                    tree.nodes[&lookup(&tree, path.as_bytes())].mtime_ns,
                    Some(expected)
                );
            }
        }
    }

    #[test]
    fn refresh_reuses_only_successful_extension_probes_for_selected_hashes() {
        use std::fs;
        let dir = export::private_temp_dir().unwrap();
        let store = store::Store::open_or_create(&dir).unwrap();
        let conn = db::memory().unwrap();
        let image = "a".repeat(64);
        let unknown = "b".repeat(64);
        for (letter, name) in [
            ("a", "photo"),
            ("b", "note"),
            ("c", "archive"),
            ("d", "rar"),
        ] {
            add(&conn, "box", name.as_bytes(), letter, 1);
            tag(&conn, &letter.repeat(64), "Work");
        }
        let refresh = |old: Option<&Tree>| build(&conn, &view("tags")).unwrap().finish(&store, old);
        let missing = refresh(None);
        assert!(missing.extensions.is_empty());
        lookup(&missing, b"Work/photo");

        let write = |hash: &str, data: &[u8]| {
            let path = store.blob_path(hash);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        };
        write(&image, b"GIF89a");
        write(&unknown, b"plain text");
        // Incomplete archive listings can supply a fallback but must be retried.
        write(&"c".repeat(64), b"PK\x03\x04 junk");
        write(&"d".repeat(64), b"Rar!\x1a\x07\x00 junk");
        let first = refresh(Some(&missing));
        assert_eq!(first.extensions.len(), 2);
        assert_eq!(first.extensions[&unknown], None);
        let id = lookup(&first, b"Work/photo.gif");
        lookup(&first, b"Work/archive.zip");
        lookup(&first, b"Work/rar.rar");

        fs::remove_file(store.blob_path(&image)).unwrap();
        fs::remove_file(store.blob_path(&unknown)).unwrap();
        tag(&conn, &image, "New");
        let next = refresh(Some(&first));
        assert_eq!(next.extensions, first.extensions);
        assert_eq!(lookup(&next, b"Work/photo.gif"), id);
        lookup(&next, b"New/photo.gif");
        conn.execute("DELETE FROM tags WHERE hash = ?1", [&image])
            .unwrap();
        let removed = refresh(Some(&next));
        assert!(!removed.extensions.contains_key(&image));
        tag(&conn, &image, "Work");
        let restored = refresh(Some(&removed));
        lookup(&restored, b"Work/photo");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shared_hash_prefixes_keep_their_names_when_source_order_changes() {
        let conn = db::memory().unwrap();
        for (device, digit) in [("first", "b"), ("last", "a")] {
            add(&conn, device, b"/doc.txt", digit, 1);
            let hash = format!("12345678{}", digit.repeat(56));
            conn.execute(
                "UPDATE provenance SET hash = ?1 WHERE device = ?2",
                (&hash, device),
            )
            .unwrap();
            tag(&conn, &hash, "Work");
        }
        let refresh = |old: Option<&Tree>| {
            build(&conn, &view("tags"))
                .unwrap()
                .finish(&test_store(), old)
        };
        let first = refresh(None);
        let short = lookup(&first, b"Work/doc~12345678.txt");
        let long = lookup(&first, b"Work/doc~12345678b.txt");
        conn.execute(
            "UPDATE provenance SET device = 'before' WHERE device = 'last'",
            [],
        )
        .unwrap();
        let reversed = refresh(Some(&first));
        assert_eq!(lookup(&reversed, b"Work/doc~12345678.txt"), short);
        assert_eq!(lookup(&reversed, b"Work/doc~12345678b.txt"), long);

        conn.execute("DELETE FROM tags WHERE hash LIKE '12345678b%'", [])
            .unwrap();
        let single = refresh(Some(&reversed));
        assert_eq!(single.nodes.len(), 3);
        lookup(&single, b"Work/doc.txt");
        conn.execute("DELETE FROM tags", []).unwrap();
        assert_eq!(refresh(Some(&single)).nodes.len(), 1);
    }

    #[test]
    fn thousands_of_clashes_reserve_literal_names_and_suffix_every_copy() {
        let conn = db::memory().unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        for i in 0..4096 {
            let hash = format!("{i:08x}{}", "a".repeat(56));
            let raw = format!("/{i}/doc.txt").into_bytes();
            tx.execute(
                "INSERT INTO provenance (device,raw,path,hash,size,mtime,first_at,last_at,last_seq)
            VALUES ('box',?1,'',?2,12,1,1,1,1)",
                rusqlite::params![raw, hash],
            )
            .unwrap();
            tag(&tx, &hash, "Work");
        }
        add(&tx, "box", b"/doc~00000000.txt", "f", 1);
        tag(&tx, &"f".repeat(64), "work");
        tx.commit().unwrap();
        let tree = build(&conn, &view("tags"))
            .unwrap()
            .finish(&test_store(), None);
        assert_eq!(tree.nodes.len(), 4099);
        lookup(&tree, b"Work/doc~00000000.txt");
        lookup(&tree, b"Work/doc~00000000a.txt");
        for i in 1..4096 {
            let id = lookup(&tree, format!("Work/doc~{i:08x}.txt").as_bytes());
            assert!(
                matches!(&tree.nodes[&id].kind, Kind::File {hash,..} if hash.starts_with(&format!("{i:08x}")))
            );
        }
    }

    #[test]
    fn invalid_search_on_empty_index() {
        let args = query::FilterArgs {
            text: Some("invoice AND".into()),
            kind: Some("image".into()),
            ..Default::default()
        };
        assert!(
            build(
                &db::memory().unwrap(),
                &MountView {
                    filter: args,
                    ..Default::default()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn mounted_paths_match_folders() {
        use clap::Parser;
        let conn = folders::tests::fixture();
        for (flags, count) in [
            (&["--kind", "image"][..], 5),
            (&["--path", "BEACH"], 1),
            (&["--path-glob", "*/2023/*", "--mime", "image/"], 2),
            (&["--kind", "image", "--path", "notes"], 0),
        ] {
            let crate::Cmd::Mount { view, .. } = crate::Cli::parse_from(
                ["castle", "mount", "mnt"]
                    .into_iter()
                    .chain(flags.iter().copied()),
            )
            .cmd
            else {
                unreachable!()
            };
            let tree = build(&conn, &view).unwrap().finish(&test_store(), None);
            let filter = view.filter;
            let filter = folders::Filter::of(&conn, filter).unwrap();
            let mut files = 0;
            let mut seen = std::collections::HashSet::from([ROOT]);
            for device in folders::devices(&conn, &filter).unwrap() {
                let mut pending = vec![String::new()];
                while let Some(dir) = pending.pop() {
                    let listing =
                        folders::list(&conn, &device.name, dir.as_bytes(), &filter, 0).unwrap();
                    pending.extend(listing.folders.into_iter().map(|f| f.path));
                    for file in listing.files {
                        let path = format!("{}{}", device.name, file.path);
                        let mut id = ROOT;
                        for part in path.split('/') {
                            id = tree.nodes[&id].child(part.as_bytes()).unwrap();
                            seen.insert(id);
                        }
                        assert!(
                            matches!(&tree.nodes[&id].kind, Kind::File {hash, ..} if hash == &file.versions[0].hash)
                        );
                        files += 1;
                    }
                }
            }
            assert_eq!(files, count, "{flags:?}");
            assert_eq!(seen.len(), tree.nodes.len(), "{flags:?}");
        }
    }

    #[test]
    fn current_versions_and_inode_lifetimes() {
        let conn = db::memory().unwrap();
        let build = |old: Option<&Tree>| {
            folders(&conn, &folders::Filter::default())
                .unwrap()
                .finish(old)
        };
        add(&conn, "a/b", b"/docs/a", "f", 1);
        add(&conn, "a/b", b"/docs/a", "a", 2);
        add(&conn, "other", b"/docs/a", "a", 1);
        let first = build(None);
        let a = lookup(&first, b"a_b/docs/a");
        let other = lookup(&first, b"other/docs/a");
        assert_ne!(a, other);
        let node = &first.nodes[&a];
        assert!(matches!(&node.kind,Kind::File{hash,size:12} if *hash=="a".repeat(64)));
        assert_eq!(node.parent, lookup(&first, b"a_b/docs"));
        assert_eq!(first.nodes[&ROOT].mtime_ns, Some(2_000_000_000));
        add(&conn, "a/b", b"/docs/a", "b", 3);
        add(&conn, "a/b", b"/docs/a", "c", 3);
        add(&conn, "0", b"/new", "a", 1);
        let second = build(Some(&first));
        let replaced = lookup(&second, b"a_b/docs/a");
        assert_ne!(a, replaced);
        assert!(
            matches!(&second.nodes[&replaced].kind,Kind::File{hash,..} if *hash=="c".repeat(64))
        );
        assert_eq!(node.parent, second.nodes[&replaced].parent);
        assert_eq!(lookup(&second, b"other/docs/a"), other);
        conn.execute("DELETE FROM provenance WHERE last_seq=3", [])
            .unwrap();
        let third = build(Some(&second));
        assert!(lookup(&third, b"a_b/docs/a") >= second.next);
    }

    #[test]
    fn latest_version_supplies_size_and_time_before_filtering() {
        let conn = db::memory().unwrap();
        add(&conn, "box", b"/doc", "a", 1);
        add(&conn, "box", b"/doc", "b", 1);
        add(&conn, "box", b"/doc", "0", 1);
        conn.execute(
            "UPDATE provenance SET last_at=2, size=42, mtime_ns=123 WHERE hash=?1",
            ["a".repeat(64)],
        )
        .unwrap();
        let tree = folders(&conn, &folders::Filter::default())
            .unwrap()
            .finish(None);
        let file = &tree.nodes[&lookup(&tree, b"box/doc")];
        assert_eq!(file.mtime_ns, Some(123));
        assert!(matches!(file.kind, Kind::File { size: 42, .. }));
        let filter = folders::Filter {
            blobs: Some(["b".repeat(64)].into()),
            ..Default::default()
        };
        assert_eq!(folders(&conn, &filter).unwrap().finish(None).nodes.len(), 1);
    }

    #[test]
    fn literal_device_names_survive_new_clashes() {
        let conn = db::memory().unwrap();
        let build = |old: Option<&Tree>| {
            folders(&conn, &folders::Filter::default())
                .unwrap()
                .finish(old)
        };
        add(&conn, "a_b", b"/original", "a", 1);
        add(&conn, "_", b"/original", "b", 1);
        let first = build(None);
        for device in ["a/b", ".", ""] {
            add(&conn, device, b"/new", "c", 2);
        }
        let second = build(Some(&first));
        for name in ["a_b", "_", "a_b/original", "_/original"] {
            assert_eq!(
                lookup(&first, name.as_bytes()),
                lookup(&second, name.as_bytes())
            );
        }
        for (device, base) in [("a/b", "a_b"), (".", "_"), ("", "_")] {
            let hash = blake3::hash(device.as_bytes()).to_hex();
            lookup(&second, format!("{base}~{}/new", &hash[..8]).as_bytes());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn escaped_bytes_can_clash_with_literal_names_in_both_layouts() {
        let conn = db::memory().unwrap();
        add(&conn, "box", b"/\xff/\xfe.txt", "a", 1);
        add(&conn, "box", br"/\xFF/\xFE.txt", "b", 2);
        for hash in ["a", "b"] {
            tag(&conn, &hash.repeat(64), "Work");
        }
        let tree = build(&conn, &view("folders"))
            .unwrap()
            .finish(&test_store(), None);
        lookup(&tree, br"box/\xFF/\xFE.txt");
        let suffix = blake3::hash(b"\xff").to_hex();
        lookup(
            &tree,
            format!(r"box/\xFF~{}/\xFE.txt", &suffix[..8]).as_bytes(),
        );
        let tree = build(&conn, &view("tags"))
            .unwrap()
            .finish(&test_store(), None);
        lookup(&tree, br"Work/\xFE~aaaaaaaa.txt");
        lookup(&tree, br"Work/\xFE~bbbbbbbb.txt");
    }

    #[test]
    fn folders_win_and_literal_names_are_reserved() {
        let conn = db::memory().unwrap();
        add(&conn, "dev", b"/a.txt", "a", 1);
        add(&conn, "dev", b"/a.txt/\xff", "b", 2);
        add(&conn, "dev", b"/a~aaaaaaaa.txt", "c", 3);
        add(&conn, "dev", b"/bad/./x", "d", 4);
        add(&conn, "dev", b"/../x", "d", 5);
        let long = "x".repeat(251);
        add(&conn, "dev", format!("/{long}.pdf").as_bytes(), "f", 1);
        add(
            &conn,
            "dev",
            format!("/{long}.pdf/child").as_bytes(),
            "e",
            2,
        );
        let tree = folders(&conn, &folders::Filter::default())
            .unwrap()
            .finish(None);
        assert_eq!(tree.skipped, 2);
        #[cfg(target_os = "macos")]
        lookup(&tree, br"dev/a.txt/\xFF");
        #[cfg(not(target_os = "macos"))]
        lookup(&tree, b"dev/a.txt/\xff");
        lookup(&tree, b"dev/a~aaaaaaaaa.txt");
        lookup(&tree, b"dev/a~aaaaaaaa.txt");
        lookup(
            &tree,
            format!("dev/{}~ffffffff.pdf", "x".repeat(242)).as_bytes(),
        );
        lookup(&tree, format!("dev/{long}.pdf/child").as_bytes());
        assert!(tree.nodes[&lookup(&tree, b"dev")].child(b"bad").is_none());
    }
}
