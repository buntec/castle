//! Only the refresh thread touches SQLite or the store lock after startup.
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::Path;
use std::sync::{Arc, RwLock, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Result, bail, ensure};
use fuser::{INodeNo, Notifier};
use rusqlite::Connection;

use super::tree::{self, Kind, Tree};
use crate::{
    db, log,
    query::FilterArgs,
    store::{Busy, INDEX_REBUILDING, Store},
};

#[derive(Clone)]
pub(super) struct Current(Arc<RwLock<Arc<Tree>>>);

impl Current {
    pub fn new(tree: Tree) -> Self {
        Self(Arc::new(RwLock::new(Arc::new(tree))))
    }

    pub fn get(&self) -> Arc<Tree> {
        self.0.read().unwrap().clone()
    }
}

// reindex replaces the file. Appends change the size of an existing
// device log without touching the directory. No SQLite opens on idle polls.
#[derive(PartialEq)]
struct FileStamp {
    inode: u64,
    size: u64,
    changed: (i64, i64),
}

fn stat(path: &Path) -> io::Result<FileStamp> {
    let m = fs::metadata(path)?;
    Ok(FileStamp {
        inode: m.ino(),
        size: m.len(),
        changed: (m.ctime(), m.ctime_nsec()),
    })
}

#[derive(PartialEq)]
pub(super) struct Stamp {
    index: Option<FileStamp>,
    rebuilding: bool,
    logs: Vec<FileStamp>,
}

impl Stamp {
    fn read(store: &Store) -> Result<Self> {
        let index = match stat(&store.index_path()) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            result => Some(result?),
        };
        Ok(Self {
            index,
            rebuilding: store.root().join(INDEX_REBUILDING).try_exists()?,
            logs: log::log_files(store)?
                .iter()
                .map(|p| stat(p))
                .collect::<io::Result<_>>()?,
        })
    }
}

pub struct Snapshot {
    pub(super) builder: tree::Builder,
    pub(super) stamp: Stamp,
}

impl Snapshot {
    // Take the initial stamp under the same lock as the query, so a write
    // during mount setup is visible on the first poll.
    pub fn build(store: &Store, conn: &Connection, filter: &FilterArgs) -> Result<Self> {
        Ok(Self {
            builder: tree::build(conn, filter)?,
            stamp: Stamp::read(store)?,
        })
    }
}

const INTERVAL: Duration = Duration::from_secs(1);
const RETRY: Duration = Duration::from_secs(30);

struct Watch {
    filter: FilterArgs,
    last_good: Option<Stamp>,
    failed: Option<(Stamp, Instant)>,
}

impl Watch {
    fn warn(&mut self, error: anyhow::Error) {
        // Revalidate after an error even if the original stamp returns
        // (e.g. the swap marker disappears without an index replacement).
        if self.last_good.take().is_some() {
            say!("cannot refresh mount, keeping previous tree: {error:#}");
        }
    }

    fn needs_scan(&self, stamp: &Stamp) -> bool {
        // A damaged log can make even checking the index expensive. A
        // repair that changes the stamp bypasses the retry delay.
        self.last_good.as_ref() != Some(stamp)
            && !self
                .failed
                .as_ref()
                .is_some_and(|(bad, since)| stamp == bad && since.elapsed() < RETRY)
    }

    fn poll(&mut self, store: &Store) -> Result<Option<Snapshot>> {
        // Avoid even a brief shared lock on idle polls. Recheck changes
        // (and transient errors during a rename) with the writer excluded.
        if Stamp::read(store).is_ok_and(|stamp| !self.needs_scan(&stamp)) {
            return Ok(None);
        }
        let _lock = match store.try_lock_shared() {
            Err(e) if e.is::<Busy>() => return Ok(None),
            other => other?,
        };
        let stamp = Stamp::read(store)?;
        if !self.needs_scan(&stamp) {
            return Ok(None);
        }
        match scan(store, &stamp, &self.filter) {
            Ok(builder) => Ok(Some(Snapshot { builder, stamp })),
            Err(e) => {
                self.failed = Some((stamp, Instant::now()));
                Err(e)
            }
        }
    }
}

fn scan(store: &Store, stamp: &Stamp, filter: &FilterArgs) -> Result<tree::Builder> {
    let store = Store::open(store.root())?;
    ensure!(
        !stamp.rebuilding,
        "incomplete index swap. Run castle reindex"
    );
    let conn = match db::state(&store.index_path())? {
        db::State::Current => {
            let conn = db::open_read_only(&store.index_path())?;
            ensure!(
                db::applied_seq(&conn)? >= log::max_seq(&store)?,
                "index is behind the log. Run castle reindex"
            );
            conn
        }
        db::State::Missing if !log::has_records(&store)? => db::memory()?,
        db::State::Missing | db::State::Interrupted => {
            bail!("missing or incomplete index. Run castle reindex")
        }
        db::State::Stale | db::State::Outdated => {
            bail!("index is from another version of castle. Run castle reindex with this version")
        }
    };
    tree::build(&conn, filter)
}

// Dropping the sender stops polling. As with the session thread, a forced
// exit must never wait on I/O.
pub(super) fn start(
    store: Arc<Store>,
    current: Current,
    stamp: Stamp,
    filter: FilterArgs,
    notify: Notifier,
) -> io::Result<mpsc::Sender<()>> {
    let (stop, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("mount-refresh".into())
        .spawn(move || {
            let mut watch = Watch {
                filter,
                last_good: Some(stamp),
                failed: None,
            };
            let mut delay = INTERVAL;
            while let Err(mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(delay) {
                let started = Instant::now();
                delay = INTERVAL;
                match watch.poll(&store) {
                    Ok(None) => continue, // idle or busy
                    Err(e) => {
                        watch.warn(e);
                    }
                    Ok(Some(snapshot)) => {
                        // poll has closed SQLite and released the store lock.
                        let old = current.get();
                        let new = Arc::new(snapshot.builder.finish(Some(&old)));
                        *current.0.write().unwrap() = new.clone();
                        invalidate(&notify, &old, &new);
                        watch.last_good = Some(snapshot.stamp);
                        watch.failed = None;
                    }
                }
                // Bound the duty cycle even during a stream of web uploads
                // or OCR results. Include invalidation and dropping the old tree.
                delay = INTERVAL.max(started.elapsed() * 10);
            }
        })?;
    Ok(stop)
}

// Send notifications after publishing, without holding either lock. The
// kernel may be waiting on a request. Missing cache entries are OK in fuser.
fn invalidate(notify: &Notifier, old: &Tree, new: &Tree) {
    let mut error = None;
    for (&id, node) in &old.nodes {
        let next = new.nodes.get(&id);
        if next == Some(node) {
            continue;
        }
        if let Kind::Directory(entries) = &node.kind {
            // A child inode is retained only under the same parent and
            // name. Negative lookups are never cached.
            for entry in entries.iter() {
                if !new.nodes.contains_key(&entry.id)
                    && let Err(e) = notify.inval_entry(INodeNo(id), OsStr::from_bytes(&entry.name))
                {
                    error = Some(e);
                }
            }
        }
        // Offset zero through EOF evicts removed pages, -1 only metadata.
        if let Err(e) = notify.inval_inode(INodeNo(id), if next.is_none() { 0 } else { -1 }, 0) {
            error = Some(e);
        }
    }
    if let Some(e) = error {
        say!("could not invalidate mount cache: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_swap_marker_rechecks_the_unchanged_index() {
        let dir = crate::store::tests::temp_dir("mount-swap");
        let store = Store::open_or_create(&dir).unwrap();
        let marker = dir.join(INDEX_REBUILDING);
        let mut watch = Watch {
            filter: FilterArgs::default(),
            last_good: Some(Stamp::read(&store).unwrap()),
            failed: None,
        };
        assert!(watch.poll(&store).unwrap().is_none());
        fs::write(&marker, b"").unwrap();
        let error = watch.poll(&store).err().unwrap();
        watch.warn(error);
        assert!(watch.poll(&store).unwrap().is_none());
        fs::remove_file(marker).unwrap();
        assert!(watch.poll(&store).unwrap().is_some());
    }
}
