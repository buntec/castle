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

/// What a secret's file holds.
enum Stored {
    Secret(String),
    /// Missing or empty.
    None,
    /// Readable by others, or not the user's: its secret may be known.
    Exposed,
}

fn read(path: &Path) -> Result<Stored> {
    use std::io::Read;
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Stored::None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file
            .metadata()
            .with_context(|| format!("reading {}", path.display()))?;
        // SAFETY: geteuid cannot fail and touches no memory of ours.
        let me = unsafe { libc::geteuid() };
        if meta.mode() & 0o077 != 0 || meta.uid() != me {
            return Ok(Stored::Exposed);
        }
    }
    let mut s = String::new();
    file.read_to_string(&mut s)
        .with_context(|| format!("reading {}", path.display()))?;
    Ok(match s.trim() {
        "" => Stored::None,
        t => Stored::Secret(t.to_string()),
    })
}

/// The secret kept in `path`, or a new one (kept there) if there is none,
/// the file is readable by others or not the user's, or `reset`.
pub fn load(path: &Path, reset: bool) -> Result<String> {
    if !reset {
        match read(path)? {
            Stored::Secret(s) => return Ok(s),
            Stored::None => {}
            Stored::Exposed => say!(
                "warning: {} was readable by others or not yours: replacing it, which signs \
                 every browser holding it out",
                path.display()
            ),
        }
    }
    let dir = path
        .parent()
        .context("the secret's file has no directory")?;
    create_dir_durably(dir)?;
    let secret = crate::web::random_token()?;
    // Whole or not at all: a running server reads it again any time. Unique:
    // two resets at once must not write into one file.
    let mut new = path.as_os_str().to_owned();
    new.push(format!(".{}.new", std::process::id()));
    let new = PathBuf::from(new);
    crate::store::write_private(&new, secret.as_bytes())?;
    std::fs::rename(&new, path).with_context(|| format!("writing {}", path.display()))?;
    // Durable before saying so: a crash must not bring back a revoked secret.
    crate::store::sync_dir(dir)?;
    // A filesystem without permissions shows any file as readable by all:
    // replacing it again on every read would sign every browser out at once.
    if let Stored::Exposed = read(path)? {
        anyhow::bail!(
            "cannot keep {} readable only by you: its filesystem ignores permissions; \
             set XDG_DATA_HOME to a directory on another one",
            path.display()
        );
    }
    Ok(secret)
}

/// Create `dir` and its missing parents, each durably in its own parent.
fn create_dir_durably(dir: &Path) -> Result<()> {
    let missing: Vec<&Path> = dir.ancestors().take_while(|d| !d.exists()).collect();
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    // Deepest first: a directory's entry is synced before its parent's.
    for d in missing {
        if let Some(parent) = d.parent().filter(|p| !p.as_os_str().is_empty()) {
            crate::store::sync_dir(parent)?;
        }
    }
    Ok(())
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

    /// The secret in the file now: for handing out, which must never hand
    /// out one just replaced.
    pub fn fresh(&self) -> String {
        self.within(Duration::ZERO)
    }

    pub fn within(&self, max_age: Duration) -> String {
        let mut value = self.value.lock().unwrap();
        if value.1.elapsed() >= max_age {
            match read(&self.file) {
                Ok(Stored::Secret(s)) => value.0 = s,
                // Its secret may be known: no browser keeps it.
                Ok(Stored::Exposed) => {
                    value.0 = load(&self.file, false).unwrap_or_else(|e| {
                        say!("warning: {e:#}; signing every browser out");
                        // No cookie holds this one: their values never
                        // contain a `;`.
                        crate::web::random_token().unwrap_or_else(|_| ";".into())
                    })
                }
                // Unreadable (or emptied) meanwhile: keep the one there was.
                Ok(Stored::None) | Err(_) => {}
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

    #[cfg(unix)]
    #[test]
    fn a_secret_readable_by_others_is_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::store::tests::temp_dir("secret-exposed");
        let path = dir.join("secret");
        let first = load(&path, false).unwrap();
        let kept = Kept::new(path.clone(), first.clone());
        let expose =
            || std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        expose();
        let second = load(&path, false).unwrap();
        assert_ne!(second, first);
        assert_eq!(crate::store::tests::mode(&path) & 0o777, 0o600);
        // A running server replaces it too, rather than take it.
        expose();
        let third = kept.fresh();
        assert!(third != first && third != second);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), third);
        assert_eq!(crate::store::tests::mode(&path) & 0o777, 0o600);
    }

    #[test]
    fn missing_directories_are_created() {
        let dir = crate::store::tests::temp_dir("secret-dirs");
        let path = dir.join("a/b/secret");
        let s = load(&path, false).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), s);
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
