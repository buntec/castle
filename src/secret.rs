//! Secrets `serve` keeps in castle's data directory so browsers stay signed
//! in across restarts: the tailnet token (`tailscale.rs`) and, under
//! `serve --service`, the local session secret (`web.rs`). Each is a random
//! token in an owner-only file, created when missing. Replacing the file signs
//! every browser holding the old one out, also of a running server: it reads
//! the file again within a second (`Kept`).

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

/// How often a running server reads a secret's file again, to notice a reset.
pub const RELOAD: Duration = Duration::from_secs(1);

/// The secret kept in `path`, or a new one (kept there) if there is none or
/// `reset`.
pub fn load(path: &Path, reset: bool) -> Result<String> {
    if !reset {
        match std::fs::read_to_string(path) {
            Ok(s) if !s.trim().is_empty() => return Ok(s.trim().to_string()),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }
    let dir = path
        .parent()
        .context("the secret's file has no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let secret = crate::web::random_token()?;
    // Whole or not at all: a running server reads it again any time. Unique:
    // two resets at once must not write into one file.
    let mut new = path.as_os_str().to_owned();
    new.push(format!(".{}.new", std::process::id()));
    let new = PathBuf::from(new);
    crate::store::write_private(&new, secret.as_bytes())?;
    std::fs::rename(&new, path).with_context(|| format!("writing {}", path.display()))?;
    Ok(secret)
}

/// A secret as a running server holds it: read from its file again at most
/// every `RELOAD`.
pub struct Kept {
    file: PathBuf,
    /// The secret, and when it was last read.
    value: Mutex<(String, Instant)>,
}

impl Kept {
    /// `value`, just read from `file`.
    pub fn new(file: PathBuf, value: String) -> Kept {
        Kept {
            file,
            value: Mutex::new((value, Instant::now())),
        }
    }

    /// The secret in the file, read again at most every `RELOAD`, so a reset
    /// signs every browser out of a running server too.
    pub fn get(&self) -> String {
        self.within(RELOAD)
    }

    pub fn within(&self, max_age: Duration) -> String {
        let mut value = self.value.lock().unwrap();
        if value.1.elapsed() >= max_age {
            // Unreadable (or emptied) meanwhile: keep the one there was.
            if let Ok(s) = std::fs::read_to_string(&self.file)
                && !s.trim().is_empty()
            {
                value.0 = s.trim().to_string();
            }
            value.1 = Instant::now();
        }
        value.0.clone()
    }

    /// Make the next `get` read the file again, as it would a second later.
    #[cfg(test)]
    pub fn read_again(&self) {
        let mut value = self.value.lock().unwrap();
        if let Some(earlier) = Instant::now().checked_sub(RELOAD) {
            value.1 = earlier;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_until_reset_owner_only() {
        let dir = crate::store::tests::temp_dir("secret-keep");
        let path = dir.join("sub/secret");
        let first = load(&path, false).unwrap();
        assert_eq!(first.len(), 64);
        assert_eq!(load(&path, false).unwrap(), first);
        let reset = load(&path, true).unwrap();
        assert_ne!(reset, first);
        assert_eq!(load(&path, false).unwrap(), reset);
        #[cfg(unix)]
        assert_eq!(crate::store::tests::mode(&path) & 0o777, 0o600);
        // No temporary file is left behind.
        assert_eq!(std::fs::read_dir(dir.join("sub")).unwrap().count(), 1);
    }

    #[test]
    fn an_empty_file_gets_a_new_secret() {
        let dir = crate::store::tests::temp_dir("secret-empty");
        let path = dir.join("secret");
        std::fs::write(&path, "\n").unwrap();
        let s = load(&path, false).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), s);
    }

    #[test]
    fn running_servers_notice_a_reset() {
        let dir = crate::store::tests::temp_dir("secret-reload");
        let path = dir.join("secret");
        let first = load(&path, false).unwrap();
        let kept = Kept::new(path.clone(), first.clone());
        assert_eq!(kept.get(), first);
        let reset = load(&path, true).unwrap();
        assert_eq!(kept.get(), first, "read again only every second");
        assert_eq!(kept.within(Duration::ZERO), reset);
        // A file gone meanwhile keeps the secret there was.
        std::fs::remove_file(&path).unwrap();
        assert_eq!(kept.within(Duration::ZERO), reset);
    }
}
