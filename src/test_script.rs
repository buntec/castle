//! Executable scripts for tests, safe to run at once. Shared by the unit
//! tests (`mod test_script` in `main.rs`) and the integration tests
//! (`#[path]`).
//!
//! Writing a script from the test process and running it right away can fail
//! with ETXTBSY ("Text file busy", on Linux): another test thread may fork
//! while the file is open for writing, and the child keeps a writable copy of
//! that descriptor until it execs. Here a short-lived `sh` writes the file, so
//! the test process never holds it open for writing.

use std::path::Path;
use std::process::Command;

/// Writes `body` to `path` and makes it executable (mode 0755).
pub fn write_script(path: &Path, body: &str) {
    let status = Command::new("sh")
        .arg("-c")
        .arg(r#"printf '%s' "$1" > "$2" && chmod 755 "$2""#)
        .arg("sh")
        .arg(body)
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success(), "writing {}", path.display());
}
