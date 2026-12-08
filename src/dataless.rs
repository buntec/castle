//! Files stored only in iCloud: on macOS, files in iCloud Drive can be
//! evicted ("Optimize Mac Storage") and left as dataless placeholders. A read
//! downloads them, unless the process's I/O policy forbids it: the policy is
//! inherited from the parent process, and some turn it off. Then `read` fails
//! with `EDEADLK`.

use std::io;
use std::path::Path;

/// How to get such files, for the summary after an ingest.
pub const HINT: &str = "download them first (in Finder: Download Now, or \
                        `brctl download PATH`), then ingest again";

#[cfg(target_os = "macos")]
mod sys {
    // From <sys/resource.h>; the libc crate does not declare them.
    pub const IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES: libc::c_int = 3;
    pub const IOPOL_SCOPE_PROCESS: libc::c_int = 0;
    pub const IOPOL_MATERIALIZE_DATALESS_FILES_ON: libc::c_int = 2;
    // From <sys/stat.h>: the file's content is not on disk.
    pub const SF_DATALESS: u32 = 0x4000_0000;

    unsafe extern "C" {
        pub fn setiopolicy_np(
            iotype: libc::c_int,
            scope: libc::c_int,
            policy: libc::c_int,
        ) -> libc::c_int;
        #[cfg(test)]
        pub fn getiopolicy_np(iotype: libc::c_int, scope: libc::c_int) -> libc::c_int;
    }
}

/// Let reads of dataless files download them, whatever the parent process's
/// policy. Call it before starting threads. Failing is not fatal: the reads
/// that need a download then fail, and are reported (`not_downloaded`).
pub fn allow_downloads() {
    #[cfg(target_os = "macos")]
    // SAFETY: plain system call, no pointers.
    unsafe {
        sys::setiopolicy_np(
            sys::IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES,
            sys::IOPOL_SCOPE_PROCESS,
            sys::IOPOL_MATERIALIZE_DATALESS_FILES_ON,
        );
    }
}

/// What `ingest` reports for a file that `not_downloaded` describes.
pub const NOT_DOWNLOADED: &str = "stored only in iCloud and could not be downloaded";

/// The plain message for `err`, from reading `path`, if it is because the file
/// is stored only in iCloud and could not be downloaded; `None` otherwise.
pub fn message(err: &anyhow::Error, path: &Path) -> Option<&'static str> {
    not_downloaded(err, path).then_some(NOT_DOWNLOADED)
}

/// Whether `err`, from reading `path`, is because the file is stored only in
/// iCloud and could not be downloaded: a read refused with `EDEADLK`, or any
/// error on a file that is still dataless (offline, for example).
fn not_downloaded(err: &anyhow::Error, path: &Path) -> bool {
    err.chain()
        .filter_map(|e| e.downcast_ref::<io::Error>())
        .any(is_refused_download)
        || is_dataless(path)
}

/// A read of a dataless file that the I/O policy did not let download it.
#[cfg(target_os = "macos")]
fn is_refused_download(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::EDEADLK)
}

#[cfg(not(target_os = "macos"))]
fn is_refused_download(_e: &io::Error) -> bool {
    false
}

#[cfg(target_os = "macos")]
fn is_dataless(path: &Path) -> bool {
    use std::os::macos::fs::MetadataExt;
    std::fs::symlink_metadata(path).is_ok_and(|md| md.st_flags() & sys::SF_DATALESS != 0)
}

#[cfg(not(target_os = "macos"))]
fn is_dataless(_path: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;

    #[cfg(unix)]
    #[test]
    fn refused_read_is_not_downloaded() {
        let path = Path::new("/nonexistent/castle-test/a.jpg");
        let err = Err::<(), _>(io::Error::from_raw_os_error(libc::EDEADLK))
            .context("reading /nonexistent/castle-test/a.jpg")
            .unwrap_err();
        assert_eq!(not_downloaded(&err, path), cfg!(target_os = "macos"));
        let expected = cfg!(target_os = "macos").then_some(NOT_DOWNLOADED);
        assert_eq!(message(&err, path), expected);

        let other = Err::<(), _>(io::Error::from_raw_os_error(libc::EIO))
            .context("reading /nonexistent/castle-test/a.jpg")
            .unwrap_err();
        assert!(!not_downloaded(&other, path));
        assert_eq!(message(&other, path), None);
    }

    #[test]
    fn ordinary_file_is_not_dataless() {
        assert!(!is_dataless(Path::new(file!())));
        assert!(!is_dataless(Path::new("/nonexistent/castle-test/a.jpg")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn downloads_allowed() {
        allow_downloads();
        // SAFETY: plain system call, no pointers.
        let policy = unsafe {
            sys::getiopolicy_np(
                sys::IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES,
                sys::IOPOL_SCOPE_PROCESS,
            )
        };
        assert_eq!(policy, sys::IOPOL_MATERIALIZE_DATALESS_FILES_ON);
    }
}
