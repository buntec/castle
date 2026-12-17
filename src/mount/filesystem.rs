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

use super::tree::{Kind, Node, Tree};
use crate::store::Store;

const TTL: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Handles {
    next: u64,
    files: HashMap<FileHandle, Arc<OpenBlob>>,
}

struct OpenBlob {
    file: File,
    size: u64,
}

pub struct Filesystem {
    store: Store,
    tree: Tree,
    handles: Mutex<Handles>,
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
    pub fn new(store: Store, tree: Tree) -> Self {
        Self {
            store,
            tree,
            handles: Mutex::default(),
        }
    }
}

impl fuser::Filesystem for Filesystem {
    fn lookup(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        match self
            .tree
            .nodes
            .get(&parent.0)
            .and_then(|p| p.child(name.as_bytes()))
        {
            Some(id) => reply.entry(
                &TTL,
                &attr(INodeNo(id), &self.tree.nodes[&id]),
                Generation(0),
            ),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn getattr(&self, _: &Request, ino: INodeNo, _: Option<FileHandle>, reply: ReplyAttr) {
        match self.tree.nodes.get(&ino.0) {
            Some(node) => reply.attr(&TTL, &attr(ino, node)),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn readdir(
        &self,
        _: &Request,
        ino: INodeNo,
        _: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let Some(node) = self.tree.nodes.get(&ino.0) else {
            return reply.error(Errno::ENOENT);
        };
        let Kind::Directory(entries) = &node.kind else {
            return reply.error(Errno::ENOTDIR);
        };
        if offset == 0 && reply.add(ino, 1, FileType::Directory, ".") {
            return reply.ok();
        }
        if offset <= 1 && reply.add(INodeNo(node.parent), 2, FileType::Directory, "..") {
            return reply.ok();
        }
        for (i, (name, id)) in entries
            .iter()
            .enumerate()
            .skip(offset.saturating_sub(2) as usize)
        {
            if reply.add(
                INodeNo(*id),
                i as u64 + 3,
                file_type(&self.tree.nodes[id]),
                OsStr::from_bytes(name),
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
        let Some(node) = self.tree.nodes.get(&ino.0) else {
            return reply.error(Errno::ENOENT);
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
        handles
            .files
            .insert(fh, Arc::new(OpenBlob { file, size: *size }));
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
        let len = blob.size.saturating_sub(offset).min(u64::from(size));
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
