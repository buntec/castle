//! Snapshot indexed by inode. Layouts supply paths, the builder assigns names
//! and inode numbers. No open database, store lock or filesystem protocol here.
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use anyhow::{Result, ensure};
use rusqlite::Connection;

use crate::{export, folder_export, folders, query, store};

pub const ROOT: u64 = 1;

pub struct Tree {
    pub nodes: HashMap<u64, Node>,
    pub skipped: usize,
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

pub(super) struct Builder {
    // Parents precede children. Even arbitrarily deep log paths need no recursion.
    dirs: Vec<Directory>,
    skipped: usize,
}

impl Builder {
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
            at = match self.dirs[at].dirs.get(part) {
                Some(&id) => id,
                None => {
                    let id = self.dirs.len();
                    self.dirs.push(Directory::default());
                    self.dirs[at].dirs.insert(part.to_vec(), id);
                    id
                }
            };
        }
        self.dirs[at].newest = self.dirs[at].newest.max(mtime_ns);
        self.dirs[at].files.push(File {
            name: name.to_vec(),
            hash,
            size,
            mtime_ns,
        });
    }

    pub(super) fn finish(self, old: Option<&Tree>) -> Tree {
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
                    folder_export::device_root(std::str::from_utf8(&raw).expect("device is text"))
                } else {
                    raw.clone()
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
            for file in dir.files {
                let name = export::with_suffix(&file.name, b"", true);
                if children.contains_key(&name) {
                    clashes.push(file);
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
pub(super) fn build(conn: &Connection, args: &query::FilterArgs) -> Result<Builder> {
    // The matching hashes can change even when no paths have changed.
    folders(conn, &folders::Filter::of(conn, args.clone())?)
}

fn folders(conn: &Connection, filter: &folders::Filter) -> Result<Builder> {
    let mut builder = Builder {
        dirs: vec![Directory::default()],
        skipped: 0,
    };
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
    use crate::db;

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

    #[test]
    fn invalid_search_on_empty_index() {
        let args = query::FilterArgs {
            text: Some("invoice AND".into()),
            kind: Some("image".into()),
            ..Default::default()
        };
        assert!(build(&db::memory().unwrap(), &args).is_err());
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
            let crate::Cmd::Mount { filter, .. } = crate::Cli::parse_from(
                ["castle", "mount", "mnt"]
                    .into_iter()
                    .chain(flags.iter().copied()),
            )
            .cmd
            else {
                unreachable!()
            };
            let tree = build(&conn, &filter).unwrap().finish(None);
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
