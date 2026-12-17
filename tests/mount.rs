//! Exercise the foreground process and the kernel's FUSE client.
#[cfg(not(target_os = "linux"))]
#[test]
fn unsupported_before_opening_a_store() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_castle"))
        .args(["--store", "missing", "mount", "."])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not supported yet"));
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs::{self, File};
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;
    use std::process::{Child, Command};
    use std::thread;
    use std::time::{Duration, Instant, UNIX_EPOCH};
    use wait_timeout::ChildExt;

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
        let dir = std::env::temp_dir().join(format!("castle-dest-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("src")).unwrap();
        fs::write(dir.join("src/file"), "text").unwrap();
        ingest(&dir);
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
        fs::write(dir.join("src/later"), "later").unwrap();
        ingest(dir);
        assert!(!root.join("later").exists());

        // Even with warm kernel pages, a new open must consult the store.
        let mut held = File::open(&path).unwrap();
        let hash = blake3::hash(&expected).to_hex();
        Process(
            castle(dir)
                .args(["remove", "--yes", &hash])
                .spawn()
                .unwrap(),
        )
        .success();
        assert_eq!(
            File::open(&path).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        let mut bytes = Vec::new();
        held.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, expected);
    }

    #[test]
    fn read_only_snapshot_and_shutdown() {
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
            Process(
                Command::new("fusermount3")
                    .arg("-u")
                    .arg(&mount)
                    .spawn()
                    .unwrap(),
            )
            .success();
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
            if let Some(sig) = signal {
                process.signal(sig);
            } else {
                unmount();
            }
            process.success();
            assert!(mount.read_dir().unwrap().next().is_none());
        }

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
        assert_eq!(
            File::open(&path).unwrap_err().raw_os_error(),
            Some(libc::EIO)
        );
        drop(reader);

        process.signal(libc::SIGKILL);
        assert!(!process.0.wait().unwrap().success());
        let retry = castle(&dir).args(["mount", "mnt"]).output().unwrap();
        unmount();
        assert!(!retry.status.success());
        let message = String::from_utf8_lossy(&retry.stderr);
        assert!(
            message.contains("earlier mount") && message.contains("fusermount3 -u mnt"),
            "{message}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
