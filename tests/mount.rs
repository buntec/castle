//! Exercise the foreground process and the kernel's FUSE or NFS client.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[test]
fn unsupported_before_opening_a_store() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_castle"))
        .args(["--store", "missing", "mount", "."])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not supported yet"));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod supported {
    use std::fs::{self, File};
    use std::io::{Read, Seek, SeekFrom, Write};
    #[cfg(target_os = "linux")]
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::Path;
    use std::process::{Child, Command};
    use std::thread;
    use std::time::{Duration, Instant, UNIX_EPOCH};
    use wait_timeout::ChildExt;
    use walkdir::os::unix::PermissionsExt as _;

    const LIMIT: Duration = Duration::from_secs(15);

    struct Process(Child);
    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    impl Process {
        fn signal(&self, sig: i32) {
            assert_eq!(unsafe { libc::kill(self.0.id() as i32, sig) }, 0);
        }

        fn success(&mut self) {
            assert!(
                self.0
                    .wait_timeout(LIMIT)
                    .unwrap()
                    .expect("command hung")
                    .success()
            );
        }
    }

    fn castle(dir: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_castle"));
        command
            .current_dir(dir)
            .args(["--store", "store"])
            .env("HOME", dir)
            .env_remove("CASTLE_CONFIG")
            .env("XDG_CONFIG_HOME", dir);
        command
    }

    fn ingest(dir: &Path) {
        Process(
            castle(dir)
                .args(["ingest", "--device", "box", "--root-path", "src", "src"])
                .spawn()
                .unwrap(),
        )
        .success();
    }

    #[test]
    fn mount_point_checks() {
        #[cfg(target_os = "macos")]
        if !mount_available() {
            let out = castle(&std::env::temp_dir())
                .args(["mount", "."])
                .output()
                .unwrap();
            assert!(!out.status.success());
            assert!(String::from_utf8_lossy(&out.stderr).contains("macOS 27 or later"));
            return;
        }
        let dir = std::env::temp_dir().join(format!("castle-dest-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("src")).unwrap();
        fs::write(dir.join("src/file"), "text").unwrap();
        ingest(&dir);
        let out = castle(&dir)
            .args([
                "mount",
                "absent",
                "invoice AND",
                "--near",
                "Paris",
                "--radius",
                "12",
            ])
            .output()
            .unwrap();
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("near Paris, Île-de-France, France ("),
            "{out:?}"
        );
        assert!(stderr.contains("within 12 km"), "{out:?}");
        assert!(stderr.contains("fts5"), "{out:?}");
        symlink("store/tmp", dir.join("alias")).unwrap();
        for (path, expected) in [
            ("absent", "existing directory"),
            ("src/file", "not a directory"),
            ("src", "must be empty"),
            ("alias", "outside the store"),
        ] {
            let out = castle(&dir).args(["mount", path]).output().unwrap();
            assert!(!out.status.success());
            assert!(
                String::from_utf8_lossy(&out.stderr).contains(expected),
                "{out:?}"
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }

    fn eventually(condition: impl Fn() -> bool) {
        let start = Instant::now();
        while !condition() {
            assert!(start.elapsed() < LIMIT, "mount did not refresh");
            thread::sleep(Duration::from_millis(25));
        }
    }

    #[cfg(target_os = "linux")]
    fn cached(file: &File) -> bool {
        // Inspect the first page without faulting it back in.
        unsafe {
            let addr = libc::mmap(
                std::ptr::null_mut(),
                1,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            );
            assert_ne!(addr, libc::MAP_FAILED);
            let mut resident = 0;
            assert_eq!(libc::mincore(addr, 1, &mut resident), 0);
            assert_eq!(libc::munmap(addr, 1), 0);
            resident & 1 != 0
        }
    }

    fn check_reindex(dir: &Path) {
        let root = dir.join("mnt/box");
        let warnings = || {
            fs::read_to_string(dir.join("mount.log"))
                .unwrap()
                .matches("cannot refresh mount")
                .count()
        };
        let lock = File::open(dir.join("store/lock")).unwrap();
        lock.lock().unwrap();
        // Simulate an interrupted ingest. Only the log changes.
        let log = dir.join("store/log/box.jsonl");
        let records = fs::read_to_string(&log).unwrap();
        let mut record: serde_json::Value =
            serde_json::from_str(records.lines().last().unwrap()).unwrap();
        record["seq"] = (record["seq"].as_u64().unwrap() + 1).into();
        record["path"] = "replayed".into();
        writeln!(File::options().append(true).open(log).unwrap(), "{record}").unwrap();
        thread::sleep(Duration::from_millis(1250));
        assert_eq!(warnings(), 0);
        assert!(!root.join("replayed").exists());
        Process(
            Command::new("cat")
                .arg(root.join("later"))
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        )
        .success();
        lock.unlock().unwrap();

        eventually(|| warnings() == 1);
        thread::sleep(Duration::from_millis(1250));
        assert_eq!(warnings(), 1);
        assert!(
            fs::read_to_string(dir.join("mount.log"))
                .unwrap()
                .contains("behind the log")
        );
        assert!(!root.join("replayed").exists());
        let index = dir.join("store/index.sqlite");
        let inode = index.metadata().unwrap().ino();
        Process(castle(dir).arg("reindex").spawn().unwrap()).success();
        assert_ne!(index.metadata().unwrap().ino(), inode);
        eventually(|| root.join("replayed").is_file());

        lock.lock().unwrap();
        rusqlite::Connection::open(index)
            .unwrap()
            .pragma_update(None, "user_version", 999)
            .unwrap();
        lock.unlock().unwrap();
        eventually(|| warnings() == 2);
        assert!(
            fs::read_to_string(dir.join("mount.log"))
                .unwrap()
                .contains("another version")
        );
        assert_eq!(fs::read(root.join("later")).unwrap(), b"later");
        Process(castle(dir).arg("reindex").spawn().unwrap()).success();
    }

    fn check_files(dir: &Path) {
        let root = dir.join("mnt/box");
        let path = root.join("docs/data");
        let expected = fs::read(dir.join("src/docs/data")).unwrap();
        thread::scope(|scope| {
            for offset in [11, 9301, 65533, 134567] {
                let (path, expected) = (&path, &expected);
                scope.spawn(move || {
                    let mut file = File::open(path).unwrap();
                    file.seek(SeekFrom::Start(offset)).unwrap();
                    let mut bytes = Vec::new();
                    file.read_to_end(&mut bytes).unwrap();
                    assert_eq!(bytes, expected[offset as usize..]);
                });
            }
        });
        let mut files = 0;
        for entry in walkdir::WalkDir::new(&root) {
            let entry = entry.unwrap();
            if entry.file_type().is_file() {
                let path = entry.path();
                let original = dir.join("src").join(path.strip_prefix(&root).unwrap());
                assert_eq!(fs::read(path).unwrap(), fs::read(&original).unwrap());
                let meta = entry.metadata().unwrap();
                assert_eq!(
                    meta.modified().unwrap(),
                    original.metadata().unwrap().modified().unwrap()
                );
                assert_eq!(meta.permissions().mode() & 0o777, 0o400);
                files += 1;
            }
        }
        assert_eq!(files, 2);
        for result in [
            fs::write(&path, "edit"),
            fs::write(root.join("new"), "create"),
            fs::create_dir(root.join("dir")),
            fs::remove_file(&path),
            fs::rename(&path, root.join("renamed")),
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)),
        ] {
            assert_eq!(result.unwrap_err().raw_os_error(), Some(libc::EROFS));
        }
        let inode = |p: &Path| p.metadata().unwrap().ino();
        let unchanged = inode(&path);
        let folder = inode(&root);
        let replaced = root.join("empty");
        let original = inode(&replaced);
        let mut empty = File::open(&replaced).unwrap();
        fs::write(dir.join("src/empty"), "updated").unwrap();
        fs::write(dir.join("src/later"), "later").unwrap();
        ingest(dir);
        // The name exists throughout. Exercise cached opens and stats even
        // between the tree swap and the kernel processing invalidations.
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < LIMIT, "replacement did not appear");
            let bytes = fs::read(&replaced).unwrap();
            let current = inode(&replaced);
            if bytes == b"updated" && current != original {
                break;
            }
            assert!(bytes.is_empty() || bytes == b"updated");
        }
        eventually(|| root.join("later").is_file());
        assert_ne!(inode(&replaced), original);
        assert_eq!(inode(&path), unchanged);
        assert_eq!(inode(&root), folder);
        assert_eq!(empty.read(&mut [0]).unwrap(), 0);
        check_reindex(dir);

        // Removing the last child retires the directory too. Its open
        // descriptors must still support fstat.
        let docs = root.join("docs");
        let docs_ino = inode(&docs);
        let directory = File::open(&docs).unwrap();
        // NFS has no opendir. The first readdir after removal can
        // legitimately see a stale directory handle.
        #[cfg(target_os = "linux")]
        let mut listing = fs::read_dir(&docs).unwrap();

        // Warm the kernel cache before removing the blob.
        let mut held = File::open(&path).unwrap();
        held.read_exact(&mut [0]).unwrap();
        held.rewind().unwrap();
        #[cfg(target_os = "linux")]
        assert!(cached(&held));
        let hash = blake3::hash(&expected).to_hex();
        Process(
            castle(dir)
                .args(["remove", "--yes", &hash])
                .spawn()
                .unwrap(),
        )
        .success();
        #[cfg(target_os = "linux")]
        {
            assert_eq!(
                File::open(&path).unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            );
            eventually(|| !path.exists() && !cached(&held));
        }
        eventually(|| !docs.exists());
        assert!(File::open(&path).is_err());
        assert_eq!(directory.metadata().unwrap().ino(), docs_ino);
        #[cfg(target_os = "linux")]
        {
            assert_eq!(listing.next().unwrap().unwrap().file_name(), "data");
            assert!(listing.next().is_none());
        }
        assert_eq!(held.metadata().unwrap().ino(), unchanged);
        let mut bytes = Vec::new();
        held.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, expected);
    }

    #[cfg(target_os = "macos")]
    fn mount_available() -> bool {
        let output = Command::new("/usr/bin/sw_vers")
            .arg("-productVersion")
            .output()
            .unwrap();
        assert!(output.status.success());
        let version = String::from_utf8(output.stdout).unwrap();
        let major = version.trim().split('.').next().unwrap();
        if major.parse::<u32>().unwrap() < 27 {
            // Skip reasons should be visible even with libtest capture.
            writeln!(
                std::io::stderr().lock(),
                "skipping mount test on macOS {} (requires macOS 27 or later)",
                version.trim()
            )
            .unwrap();
            return false;
        }
        true
    }

    #[cfg(target_os = "linux")]
    fn mount_available() -> bool {
        if !Path::new("/dev/fuse").exists()
            || !Command::new("fusermount3")
                .arg("-V")
                .output()
                .is_ok_and(|out| out.status.success())
        {
            assert!(
                std::env::var_os("CI").is_none(),
                "Linux CI needs /dev/fuse and fuse3"
            );
            return false;
        }
        true
    }

    #[test]
    fn tagging_changes_filtered_mount() {
        if !mount_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("castle-filter-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mount = dir.join("mnt");
        fs::create_dir(&mount).unwrap();
        fs::create_dir_all(dir.join("src/docs")).unwrap();
        fs::write(dir.join("src/docs/note.txt"), "invoice").unwrap();
        fs::write(dir.join("src/docs/other.txt"), "letter").unwrap();
        // Same tagged content as note.txt, outside the requested folder.
        fs::write(dir.join("src/copy.txt"), "invoice").unwrap();
        ingest(&dir);
        let log = dir.join("mount.log");
        let mut process = Process(
            castle(&dir)
                .args([
                    "mount",
                    "mnt",
                    "invoice",
                    "--tag",
                    "travel",
                    "--path-glob",
                    "*/docs/*",
                ])
                .stderr(File::create(&log).unwrap())
                .spawn()
                .unwrap(),
        );
        eventually(|| {
            fs::read_to_string(&log)
                .unwrap()
                .contains("mounted read-only")
        });
        assert!(
            fs::read_to_string(&log)
                .unwrap()
                .contains("no matching files")
        );
        let empty = || fs::read_dir(&mount).unwrap().next().is_none();
        assert!(empty());
        let hashes = castle(&dir).args(["find", "--hashes"]).output().unwrap();
        let hashes = String::from_utf8(hashes.stdout).unwrap();
        assert_eq!(hashes.lines().count(), 2);
        let change = |op| {
            Process(
                castle(&dir)
                    .args([op, "travel"])
                    .args(hashes.lines())
                    .spawn()
                    .unwrap(),
            )
            .success()
        };
        change("tag");
        let note = mount.join("box/docs/note.txt");
        eventually(|| note.exists());
        assert_eq!(fs::read_to_string(note).unwrap(), "invoice");
        assert!(!mount.join("box/docs/other.txt").exists());
        assert!(!mount.join("box/copy.txt").exists());
        change("untag");
        eventually(empty);
        process.signal(libc::SIGTERM);
        process.success();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn listed_tag_folders_fill_and_empty_while_mounted() {
        if !mount_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("castle-tags-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mount = dir.join("mnt");
        fs::create_dir(&mount).unwrap();
        fs::create_dir_all(dir.join("src/docs")).unwrap();
        fs::write(dir.join("src/docs/note.txt"), "invoice").unwrap();
        fs::write(dir.join("src/other.txt"), "letter").unwrap();
        ingest(&dir);
        let change = |op: &str, tag: &str| {
            Process(
                castle(&dir)
                    .args([
                        op,
                        tag,
                        &blake3::hash(b"invoice").to_hex(),
                        &blake3::hash(b"letter").to_hex(),
                    ])
                    .spawn()
                    .unwrap(),
            )
            .success()
        };
        change("tag", "family");
        change("tag", "taxes");
        let log = dir.join("mount.log");
        let mut process = Process(
            castle(&dir)
                .args([
                    "mount",
                    "mnt",
                    "--layout",
                    "tags=Taxes,Travel",
                    "--tag",
                    "family",
                    "--path-glob",
                    "*/docs/*",
                ])
                .stderr(File::create(&log).unwrap())
                .spawn()
                .unwrap(),
        );
        eventually(|| {
            fs::read_to_string(&log)
                .unwrap()
                .contains("mounted read-only")
        });
        assert!(
            fs::read_to_string(&log)
                .unwrap()
                .contains("tag \"Travel\" has no matching files")
        );
        let taxes = mount.join("Taxes/note.txt");
        let travel = mount.join("Travel/note.txt");
        assert_eq!(fs::read_dir(&mount).unwrap().count(), 2);
        assert!(taxes.exists());
        assert!(!mount.join("Taxes/other.txt").exists());
        let empty = || mount.join("Travel").read_dir().unwrap().next().is_none();
        assert!(empty());
        change("tag", "travel");
        eventually(|| travel.exists());
        assert_eq!(fs::read_to_string(&travel).unwrap(), "invoice");
        assert!(taxes.exists());
        change("untag", "travel");
        eventually(empty);
        assert!(taxes.exists());
        change("untag", "family");
        eventually(|| !taxes.exists());
        assert!(mount.join("Taxes").is_dir());
        process.signal(libc::SIGTERM);
        process.success();
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn nfs_names_from_other_filesystems() {
        if !mount_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("castle-names-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("mnt")).unwrap();
        fs::create_dir(dir.join("src")).unwrap();
        fs::write(dir.join("src/sample"), "text").unwrap();
        ingest(&dir);
        // Reproduce names a default APFS source directory cannot hold together.
        let log = dir.join("store/log/box.jsonl");
        let mut record: serde_json::Value =
            serde_json::from_slice(&fs::read(&log).unwrap()).unwrap();
        let mut out = File::options().append(true).open(log).unwrap();
        let names = ["Case", "case", "é", "e\u{301}", r"\xFF/\xFE"];
        for (i, name) in names.iter().enumerate() {
            record["seq"] = (i + 2).into();
            record["path"] = format!("/{name}").into();
            if name.starts_with('\\') {
                record["path_hex"] = "2fff2ffe".into();
            }
            writeln!(out, "{record}").unwrap();
        }
        drop(out);
        Process(castle(&dir).arg("reindex").spawn().unwrap()).success();
        let mut process = Process(castle(&dir).args(["mount", "mnt"]).spawn().unwrap());
        let root = dir.join("mnt/box");
        eventually(|| root.is_dir());
        let mut inodes = std::collections::HashSet::new();
        for name in names {
            let path = root.join(name);
            assert_eq!(fs::read(&path).unwrap(), b"text");
            assert!(inodes.insert(path.metadata().unwrap().ino()));
        }
        process.signal(libc::SIGINT);
        process.success();
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn second_signal_exits_with_a_blocked_blob_open() {
        if !mount_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("castle-blocked-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mount = dir.join("mnt");
        fs::create_dir(&mount).unwrap();
        fs::create_dir(dir.join("src")).unwrap();
        fs::write(dir.join("src/file"), "text").unwrap();
        ingest(&dir);

        // A FIFO without a writer stalls the filesystem callback in open(2).
        let hash = blake3::hash(b"text").to_hex();
        let blob = dir
            .join("store/blobs")
            .join(&hash[..2])
            .join(&hash[2..4])
            .join(hash.as_str());
        fs::remove_file(&blob).unwrap();
        Process(Command::new("mkfifo").arg(blob).spawn().unwrap()).success();

        let log = dir.join("mount.log");
        let mut process = Process(
            castle(&dir)
                .args(["mount", "mnt"])
                .stderr(File::create(&log).unwrap())
                .spawn()
                .unwrap(),
        );
        let path = mount.join("box/file");
        eventually(|| path.is_file());
        let mut reader = Process(
            Command::new("cat")
                .arg(path)
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        assert!(
            reader
                .0
                .wait_timeout(Duration::from_millis(500))
                .unwrap()
                .is_none()
        );
        process.signal(libc::SIGINT);
        let start = Instant::now();
        while !fs::read_to_string(&log).unwrap().contains("Ctrl-C again") {
            assert!(
                process.0.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(5),
                "missing shutdown advice: {}",
                fs::read_to_string(&log).unwrap()
            );
            thread::sleep(Duration::from_millis(20));
        }
        process.signal(libc::SIGTERM);
        process.success();
        assert!(!reader.0.wait_timeout(LIMIT).unwrap().unwrap().success());
        eventually(|| {
            mount
                .read_dir()
                .is_ok_and(|mut entries| entries.next().is_none())
        });
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn read_only_refresh_and_shutdown() {
        if !mount_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("castle-mount-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mount = dir.join("mnt");
        fs::create_dir(&mount).unwrap();
        fs::create_dir_all(dir.join("src/docs")).unwrap();
        fs::write(dir.join("src/empty"), []).unwrap();
        let mut file = File::create(dir.join("src/docs/data")).unwrap();
        std::io::Write::write_all(
            &mut file,
            &(0..300000).map(|n| (n % 251) as u8).collect::<Vec<_>>(),
        )
        .unwrap();
        file.set_modified(UNIX_EPOCH + Duration::new(1_600_000_000, 123456789))
            .unwrap();
        drop(file);
        ingest(&dir);
        let log = dir.join("mount.log");
        let start_mount = || {
            let mut process = Process(
                castle(&dir)
                    .args(["mount", "mnt"])
                    .stderr(File::create(&log).unwrap())
                    .spawn()
                    .unwrap(),
            );
            let start = Instant::now();
            while !mount.join("box").is_dir() {
                assert!(
                    process.0.try_wait().unwrap().is_none() && start.elapsed() < LIMIT,
                    "mount failed to start: {}",
                    fs::read_to_string(&log).unwrap()
                );
                thread::sleep(Duration::from_millis(20));
            }
            process
        };
        let unmount = || {
            #[cfg(target_os = "linux")]
            let mut command = Command::new("fusermount3");
            #[cfg(target_os = "linux")]
            command.arg("-u");
            #[cfg(target_os = "macos")]
            let mut command = Command::new("umount");
            Process(command.arg(&mount).spawn().unwrap()).success();
        };
        for signal in [
            Some(libc::SIGINT),
            Some(libc::SIGTERM),
            Some(libc::SIGHUP),
            None,
        ] {
            let mut process = start_mount();
            if signal == Some(libc::SIGINT) {
                check_files(&dir);
            }
            // Like Finder, keep the directory in use during shutdown.
            #[cfg(target_os = "macos")]
            let _open_dir = signal.map(|_| File::open(mount.join("box")).unwrap());
            if let Some(sig) = signal {
                process.signal(sig);
            } else {
                unmount();
            }
            process.success();
            assert!(mount.read_dir().unwrap().next().is_none());
        }

        #[cfg(target_os = "linux")]
        {
            // Lazy unmount keeps serving open handles until they close or the
            // user explicitly asks to quit again.
            let mut process = start_mount();
            let mut held = File::open(mount.join("box/later")).unwrap();
            process.signal(libc::SIGTERM);
            let start = Instant::now();
            while !fs::read_to_string(&log).unwrap().contains("Ctrl-C again") {
                assert!(
                    process.0.try_wait().unwrap().is_none() && start.elapsed() < LIMIT,
                    "missing shutdown advice: {}",
                    fs::read_to_string(&log).unwrap()
                );
                thread::sleep(Duration::from_millis(20));
            }
            assert!(mount.read_dir().unwrap().next().is_none());
            let mut contents = String::new();
            held.read_to_string(&mut contents).unwrap();
            assert_eq!(contents, "later");
            process.signal(libc::SIGINT);
            process.success();
            drop(held);
        }
        // A damaged blob must not silently turn into a successful short copy.
        let mut process = start_mount();
        let path = mount.join("box/later");
        let mut reader = File::open(&path).unwrap();
        let hash = blake3::hash(b"later").to_hex();
        let blob = dir
            .join("store/blobs")
            .join(&hash[..2])
            .join(&hash[2..4])
            .join(hash.as_str());
        fs::set_permissions(&blob, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(blob, b"la").unwrap();
        assert_eq!(
            reader
                .read_to_end(&mut Vec::new())
                .unwrap_err()
                .raw_os_error(),
            Some(libc::EIO)
        );
        // macOS can coalesce concurrent opens into a single NFS open.
        #[cfg(target_os = "macos")]
        drop(reader);
        assert_eq!(
            File::open(&path).unwrap_err().raw_os_error(),
            Some(libc::EIO)
        );

        #[cfg(target_os = "linux")]
        drop(reader);
        process.signal(libc::SIGKILL);
        assert!(!process.0.wait().unwrap().success());
        #[cfg(target_os = "macos")]
        eventually(|| {
            mount
                .read_dir()
                .is_ok_and(|mut entries| entries.next().is_none())
        });
        #[cfg(target_os = "linux")]
        {
            let retry = castle(&dir).args(["mount", "mnt"]).output().unwrap();
            unmount();
            assert!(!retry.status.success());
            let message = String::from_utf8_lossy(&retry.stderr);
            assert!(
                message.contains("earlier mount") && message.contains("fusermount3 -u mnt"),
                "{message}"
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
