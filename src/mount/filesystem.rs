//! Read-only FUSE operations. The kernel rejects mutations with EROFS on a
//! read-only mount, before dispatch. Each open still checks the blob exists.
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::{ffi::OsStrExt, fs::FileExt};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use fuser::{
    Errno, FileAttr, FileHandle, FileType, FopenFlags, Generation, INodeNo, LockOwner, OpenAccMode,
    OpenFlags, ReplyAttr, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyOpen, Request,
};

use super::refresh::Current;
use super::tree::{Entry, Kind, Node};
use crate::store::Store;

const TTL: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Handles {
    next: u64,
    dirs: HashMap<FileHandle, Arc<OpenDir>>,
    files: HashMap<FileHandle, Arc<OpenBlob>>,
}

struct OpenDir {
    attr: FileAttr,
    parent: INodeNo,
    entries: Arc<[Entry]>,
}

struct OpenBlob {
    file: File,
    attr: FileAttr,
}

pub struct Filesystem {
    store: Arc<Store>,
    tree: Current,
    handles: Mutex<Handles>,
    #[cfg(target_os = "macos")]
    pub(super) stopped: Arc<tokio::sync::Notify>,
}

fn file_type(node: &Node) -> FileType {
    match node.kind {
        Kind::Directory(_) => FileType::Directory,
        Kind::File { .. } => FileType::RegularFile,
    }
}

fn attr(ino: INodeNo, node: &Node) -> FileAttr {
    let ns = node.mtime_ns.unwrap_or_default();
    let elapsed = Duration::from_nanos(ns.unsigned_abs());
    let mtime = if ns < 0 {
        UNIX_EPOCH - elapsed
    } else {
        UNIX_EPOCH + elapsed
    };
    let (size, perm) = match node.kind {
        Kind::Directory(_) => (0, 0o500),
        Kind::File { size, .. } => (size, 0o400),
    };
    FileAttr {
        ino,
        size,
        blocks: size.div_ceil(512),
        atime: mtime,
        mtime,
        ctime: mtime,
        crtime: mtime,
        kind: file_type(node),
        perm,
        // A directory link count of one tells find to skip its leaf optimization.
        nlink: 1,
        uid: unsafe { libc::geteuid() },
        gid: unsafe { libc::getegid() },
        rdev: 0,
        blksize: 4096,
        flags: 0,
    }
}

impl Filesystem {
    pub fn new(store: Arc<Store>, tree: Current) -> Self {
        Self {
            store,
            tree,
            handles: Mutex::default(),
            #[cfg(target_os = "macos")]
            stopped: Arc::default(),
        }
    }
}

// A cached name can point at a retired inode until invalidation reaches
// Linux. ESTALE makes it retry the lookup, which can find a replacement.
// Only a missing name (or missing blob) means ENOENT.
impl fuser::Filesystem for Filesystem {
    #[cfg(target_os = "macos")]
    fn destroy(&self) {
        self.stopped.notify_one();
    }

    fn lookup(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let tree = self.tree.get();
        match tree
            .nodes
            .get(&parent.0)
            .and_then(|p| p.child(name.as_bytes()))
        {
            Some(id) => reply.entry(&TTL, &attr(INodeNo(id), &tree.nodes[&id]), Generation(0)),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn getattr(&self, _: &Request, ino: INodeNo, _: Option<FileHandle>, reply: ReplyAttr) {
        if let Some(node) = self.tree.get().nodes.get(&ino.0) {
            return reply.attr(&TTL, &attr(ino, node));
        }
        // Linux can request attributes without a handle even for fstat.
        let handles = self.handles.lock().unwrap();
        let held = handles
            .files
            .values()
            .map(|blob| blob.attr)
            .chain(handles.dirs.values().map(|dir| dir.attr))
            .find(|attr| attr.ino == ino);
        drop(handles);
        match held {
            Some(attr) => reply.attr(&TTL, &attr),
            None => reply.error(Errno::ESTALE),
        }
    }

    fn opendir(&self, _: &Request, ino: INodeNo, _: OpenFlags, reply: ReplyOpen) {
        // Keep offsets meaningful across multiple readdir calls.
        let tree = self.tree.get();
        let Some(node) = tree.nodes.get(&ino.0) else {
            return reply.error(Errno::ESTALE);
        };
        let Kind::Directory(entries) = &node.kind else {
            return reply.error(Errno::ENOTDIR);
        };
        let dir = Arc::new(OpenDir {
            attr: attr(ino, node),
            parent: INodeNo(node.parent),
            entries: entries.clone(),
        });
        let mut handles = self.handles.lock().unwrap();
        handles.next += 1;
        let fh = FileHandle(handles.next);
        handles.dirs.insert(fh, dir);
        drop(handles);
        reply.opened(fh, FopenFlags::empty());
    }

    fn releasedir(&self, _: &Request, _: INodeNo, fh: FileHandle, _: OpenFlags, reply: ReplyEmpty) {
        let dir = self.handles.lock().unwrap().dirs.remove(&fh);
        drop(dir);
        reply.ok();
    }

    fn readdir(
        &self,
        _: &Request,
        ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let dir = self.handles.lock().unwrap().dirs.get(&fh).cloned();
        let Some(dir) = dir else {
            return reply.error(Errno::EBADF);
        };
        if offset == 0 && reply.add(ino, 1, FileType::Directory, ".") {
            return reply.ok();
        }
        if offset <= 1 && reply.add(dir.parent, 2, FileType::Directory, "..") {
            return reply.ok();
        }
        for (i, entry) in dir
            .entries
            .iter()
            .enumerate()
            .skip(offset.saturating_sub(2) as usize)
        {
            if reply.add(
                INodeNo(entry.id),
                i as u64 + 3,
                if entry.is_dir {
                    FileType::Directory
                } else {
                    FileType::RegularFile
                },
                OsStr::from_bytes(&entry.name),
            ) {
                break;
            }
        }
        reply.ok();
    }

    fn open(&self, _: &Request, ino: INodeNo, flags: OpenFlags, _: bool, reply: ReplyOpen) {
        if flags.acc_mode() != OpenAccMode::O_RDONLY || flags.0 & libc::O_TRUNC != 0 {
            return reply.error(Errno::EROFS);
        }
        let tree = self.tree.get();
        let Some(node) = tree.nodes.get(&ino.0) else {
            return reply.error(Errno::ESTALE);
        };
        let Kind::File { hash, size } = &node.kind else {
            return reply.error(Errno::EISDIR);
        };
        let file = match File::open(self.store.blob_path(hash)) {
            Ok(f) => f,
            Err(e) => return reply.error(e.into()),
        };
        // Even a cached inode needs a valid backing file on each new open.
        match file.metadata() {
            Ok(meta) if meta.is_file() && meta.len() == *size => {}
            Ok(_) => return reply.error(Errno::EIO),
            Err(e) => return reply.error(e.into()),
        }
        let mut handles = self.handles.lock().unwrap();
        handles.next += 1;
        let fh = FileHandle(handles.next);
        handles.files.insert(
            fh,
            Arc::new(OpenBlob {
                file,
                attr: attr(ino, node),
            }),
        );
        drop(handles);
        reply.opened(fh, FopenFlags::FOPEN_KEEP_CACHE);
    }

    fn read(
        &self,
        _: &Request,
        _: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let blob = self.handles.lock().unwrap().files.get(&fh).cloned();
        let Some(blob) = blob else {
            return reply.error(Errno::EBADF);
        };
        // FUSE treats a short reply as EOF. Only the indexed end is EOF.
        let len = blob.attr.size.saturating_sub(offset).min(u64::from(size));
        let mut data = vec![0; len as usize];
        match blob.file.read_exact_at(&mut data, offset) {
            Ok(()) => reply.data(&data),
            Err(e) => reply.error(e.into()),
        }
    }

    fn release(
        &self,
        _: &Request,
        _: INodeNo,
        fh: FileHandle,
        _: OpenFlags,
        _: Option<LockOwner>,
        _: bool,
        reply: ReplyEmpty,
    ) {
        self.handles.lock().unwrap().files.remove(&fh);
        reply.ok();
    }
}
