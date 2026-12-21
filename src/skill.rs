//! The installed shortcut delegates to the guide embedded in this binary.

use anyhow::{Context, Result, bail, ensure};
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

#[derive(clap::Subcommand)]
pub enum Action {
    /// Install or update the shortcut in ~/.agents/skills/castle
    Install,
    /// Print the full guide from this version of castle
    Show,
    /// Remove the shortcut if it is still unmodified
    Remove,
}

const GUIDE: &str = include_str!("../skills/castle/SKILL.md");
const MARKER: &str = "\n<!-- castle skill install blake3:";

pub fn run(action: Action) -> Result<()> {
    let install = match action {
        Action::Show => return Ok(io::stdout().lock().write_all(GUIDE.as_bytes())?),
        Action::Install => true,
        Action::Remove => false,
    };
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .context("skill: set HOME to an absolute directory")?;
    let skills = home.join(".agents/skills");
    let path = skills.join("castle/SKILL.md");

    let mut options = fs::File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_DIRECTORY);
    }
    options.read(true);
    // Before the first install there is no skills directory to lock. Serialize
    // its creation with dangling link cleanup, then recheck under that lock.
    let claude = home.join(".claude");
    let creation_lock = if !skills.try_exists()? && claude.is_dir() {
        let directory = options.open(&claude)?;
        directory.lock()?;
        Some(directory)
    } else {
        None
    };
    if install {
        fs::create_dir_all(&skills).with_context(|| skills.display().to_string())?;
    }
    let parent = match options.open(&skills) {
        Err(e) if !install && e.kind() == ErrorKind::NotFound => {
            #[cfg(unix)]
            claude_link(&home, false)?;
            println!("Already absent: {}", path.display());
            return Ok(());
        }
        result => {
            result.with_context(|| format!("Expected a directory at {}", skills.display()))?
        }
    };
    drop(creation_lock);
    // The shortcut and its immediate parent can both disappear on removal.
    // Keep the stable parent locked through the Claude link change too.
    parent.lock()?;
    let status = manage(&path, install).with_context(|| path.display().to_string())?;
    println!("{status}: {}", path.display());
    #[cfg(unix)]
    claude_link(&home, install)?;
    Ok(())
}

fn marked(body: &str) -> String {
    let hash = blake3::hash(body.as_bytes());
    format!("{body}{MARKER}{hash} -->\n")
}

fn stub() -> Result<String> {
    let guide = GUIDE.replace("\r\n", "\n");
    let (metadata, _) = guide
        .split_once("\n---\n")
        .context("Missing skill frontmatter")?;
    Ok(marked(&format!(
        "{metadata}\n---\n\n\
         <!-- Managed by `castle skill install`. Remove with `castle skill remove`. Editing this file stops castle from updating or removing it. -->\n\n\
         Run `castle skill show` and follow the guide it prints.\n\
         If this version of castle lacks that command, use `castle --help` and `castle COMMAND --help`.\n\
         If castle isn't installed, point the user to https://buntec.github.io/castle/install/ and stop.\n"
    )))
}

fn manage(path: &Path, install: bool) -> Result<&'static str> {
    let dir = path.parent().unwrap();
    let advice = if install {
        "Move it aside first. For an npx skills copy, run `npx skills remove castle`, then `castle skill install`."
    } else {
        "Leaving it alone. For an npx skills copy, run `npx skills remove castle`. Otherwise remove it manually if no longer needed."
    };
    match dir.symlink_metadata() {
        Ok(meta) => ensure!(
            meta.is_dir(),
            "Skill directory is a symlink or not a directory. {advice}"
        ),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let current = stub()?;
    let exists = match path.symlink_metadata() {
        Ok(meta) => {
            ensure!(
                meta.is_file(),
                "SKILL.md is a symlink or not a regular file. {advice}"
            );
            let foreign = || anyhow::anyhow!("Unrecognized SKILL.md. {advice}");
            if meta.len() > 8192 {
                return Err(foreign());
            }
            let bytes = fs::read(path)?;
            let text = std::str::from_utf8(&bytes).map_err(|_| foreign())?;
            let (body, _) = text.rsplit_once(MARKER).ok_or_else(foreign)?;
            ensure!(marked(body) == text, "SKILL.md was edited. {advice}");
            if install && text == current {
                return Ok("Already up to date");
            }
            true
        }
        Err(e) if e.kind() == ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };

    if !install {
        if !exists {
            return Ok("Already absent");
        }
        fs::remove_file(path)?;
        // Preserve any other files in the skill directory.
        let _ = fs::remove_dir(dir);
        return Ok("Removed");
    }

    // Publish a complete file so an interrupted update cannot leave a broken marker.
    fs::create_dir_all(dir)?;
    let temp = dir.join(format!(".SKILL.md.{}", std::process::id()));
    let mut file = fs::File::create_new(&temp)?;
    let result = file.write_all(current.as_bytes()).and_then(|()| {
        if exists {
            fs::rename(&temp, path)
        } else {
            fs::hard_link(&temp, path)
        }
    });
    if !exists || result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result?;
    Ok(if exists { "Updated" } else { "Installed" })
}

#[cfg(unix)]
fn claude_link(home: &Path, install: bool) -> Result<()> {
    let claude = home.join(".claude");
    if !claude.is_dir() {
        return Ok(());
    }
    let skills = claude.join("skills");
    let link = skills.join("castle");
    let target = Path::new("../../.agents/skills/castle");
    // A relative link starts at the physical directory. A redirected Claude
    // directory can make the same link text name someone else's skill.
    if install {
        fs::create_dir_all(&skills).with_context(|| skills.display().to_string())?;
    } else if !skills.try_exists()? || !skills.metadata()?.is_dir() {
        return Ok(());
    }
    if skills.join("../..").canonicalize()? != home.canonicalize()? {
        say!(
            "Skipping {}: the relative Claude link would resolve from a different home directory",
            link.display()
        );
        return Ok(());
    }
    match link.symlink_metadata() {
        Ok(meta) => {
            if !meta.is_symlink() || fs::read_link(&link)?.as_os_str() != target.as_os_str() {
                say!("Leaving existing Claude skill alone: {}", link.display());
            } else if !install {
                fs::remove_file(&link)?;
                println!("Removed link: {}", link.display());
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if install {
                std::os::unix::fs::symlink(target, &link)
                    .with_context(|| format!("Linking {}", link.display()))?;
                println!("Linked: {}", link.display());
            }
        }
        Err(e) => bail!("{}: {e}", link.display()),
    }
    Ok(())
}
