//! The agent skill (`skills/castle/SKILL.md`) names only commands and flags
//! that exist: each `castle CMD ... --flag` in it is checked against
//! `castle CMD --help`, as is each `CMD ... --flag` (`ingest --dry-run`), and
//! any other `--flag` in code against all commands. Short flags (`-o`) are
//! checked in castle commands only.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::process::Command;

const SKILL: &str = include_str!("../skills/castle/SKILL.md");

fn help(args: &[&str]) -> Option<String> {
    let home = Home::new();
    let out = Command::new(env!("CARGO_BIN_EXE_castle"))
        .env("HOME", &home.0)
        .args(args)
        .arg("--help")
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8(out.stdout).unwrap())
}

/// The flags in `text`: `--name`, and `-x` if `short` (outside a castle
/// command, `-x` may be another program's: `mktemp -d`).
fn flags(text: &str, short: bool) -> Vec<String> {
    let is_short =
        |w: &str| w.len() == 2 && w.starts_with('-') && w.as_bytes()[1].is_ascii_alphabetic();
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .filter(|w| w.starts_with("--") && w.len() > 2 || short && is_short(w))
        .map(str::to_string)
        .collect()
}

/// `text` without shell command substitutions: `"$(mktemp -d)/x"` is `"/x"`.
fn without_substitutions(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find("$(") {
        out.push_str(&rest[..i]);
        rest = rest[i..].split_once(')').map_or("", |(_, r)| r);
    }
    out + rest
}

/// Whether `help` lists `flag` as an option: exactly one of the names that
/// start an option's line (`-o, --to <TO>` names `-o` and `--to`).
fn lists(help: &str, flag: &str) -> bool {
    help.lines().any(|l| {
        l.split_whitespace()
            .map_while(|w| w.starts_with('-').then(|| w.trim_end_matches(',')))
            .any(|name| name == flag)
    })
}

/// The code in the skill: fenced blocks and inline spans.
fn code() -> Vec<String> {
    let mut out = Vec::new();
    let mut fenced = false;
    for line in SKILL.lines() {
        if line.starts_with("```") {
            fenced = !fenced;
        } else if fenced {
            out.push(line.split(" #").next().unwrap().to_string());
        } else {
            out.extend(line.split('`').skip(1).step_by(2).map(str::to_string));
        }
    }
    out
}

#[test]
fn skill_names_real_commands_and_flags() {
    let top = help(&[]).unwrap();
    let commands: Vec<&str> = top
        .split("Commands:\n")
        .nth(1)
        .unwrap()
        .split("\n\n")
        .next()
        .unwrap()
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|&sub| sub != "help")
        .collect();
    // `castle CMD ...` up to a pipe: the flags each command is given.
    let mut given: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut elsewhere = BTreeSet::new();
    for snippet in code() {
        let mut snippet = without_substitutions(&snippet);
        // `CMD --flag` without `castle`, as in `ingest --dry-run`.
        let first = snippet.split_whitespace().next().unwrap_or("");
        if !snippet.contains("castle ") && commands.contains(&first) {
            snippet = format!("castle {snippet}");
        }
        let mut rest = snippet.as_str();
        while let Some(i) = rest.find("castle ") {
            elsewhere.extend(flags(&rest[..i], false));
            let cmd = &rest[i + "castle ".len()..];
            let end = cmd.find('|').unwrap_or(cmd.len());
            let mut words = cmd[..end].split_whitespace().peekable();
            // Global options before the command.
            let mut globals = Vec::new();
            while let Some(w) = words.next_if(|w| w.starts_with("--")) {
                if w == "--store" || w == "--config" {
                    words.next();
                }
                globals.push(w.to_string());
            }
            for g in globals {
                assert!(lists(&top, &g), "castle has no option {g}");
            }
            let sub = words.next();
            let fs = flags(&words.collect::<Vec<_>>().join(" "), true);
            match sub {
                // `castle <command> --help` names no command: its flags are
                // checked against all of them.
                Some(sub) if !sub.starts_with('<') => {
                    given.entry(sub.to_string()).or_default().extend(fs)
                }
                _ => elsewhere.extend(fs),
            }
            rest = &cmd[end..];
        }
        elsewhere.extend(flags(rest, false));
    }
    assert!(given.contains_key("find"), "no commands found in the skill");

    for (sub, fs) in &given {
        let h = help(&[sub]).unwrap_or_else(|| panic!("castle has no command {sub}"));
        for f in fs {
            assert!(lists(&h, f), "castle {sub} has no option {f}");
        }
    }
    // Flags named on their own, like `--yes`: some command must have them.
    let helps: Vec<String> = commands
        .iter()
        .map(|sub| help(&[sub]).unwrap_or_else(|| panic!("no help for {sub}")))
        .collect();
    for f in elsewhere {
        assert!(
            lists(&top, &f) || helps.iter().any(|h| lists(h, &f)),
            "no command has the option {f}"
        );
    }
}

const STUB: &str = ".agents/skills/castle/SKILL.md";
const LINK: &str = ".claude/skills/castle";

struct Home(std::path::PathBuf);

impl Home {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("castle-skill-{}", getrandom::u64().unwrap()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_castle"));
        cmd.env("HOME", &self.0)
            .arg("--config")
            .arg(&self.0) // Reading a directory as config would fail.
            .arg("--store")
            .arg(self.0.join("store"))
            .arg("skill");
        cmd
    }

    fn run(&self, action: &str) -> String {
        let out = self.command().arg(action).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!self.0.join("store").exists());
        String::from_utf8(out.stdout).unwrap()
    }

    fn refuses_changes(&self) {
        for action in ["install", "remove"] {
            let out = self.command().arg(action).output().unwrap();
            assert!(!out.status.success());
            assert!(String::from_utf8_lossy(&out.stderr).contains("npx skills remove castle"));
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn show_prints_the_guide_verbatim() {
    let home = Home::new();
    assert_eq!(home.run("show"), SKILL);
    assert!(!home.0.join(".agents").exists());
}

#[test]
fn install_twice_and_remove_without_claude() {
    let home = Home::new();
    let path = home.0.join(STUB);
    assert!(home.run("remove").contains("Already absent"));
    let installed = home.run("install");
    assert!(installed.contains("Installed"));
    assert!(installed.contains(path.to_str().unwrap()));
    let stub = fs::read_to_string(&path).unwrap();
    assert_eq!(
        stub.split_once("\n---\n").unwrap().0,
        SKILL.split_once("\n---\n").unwrap().0
    );
    assert!(stub.contains("castle skill show"));
    assert!(home.run("install").contains("Already up to date"));
    assert!(!home.0.join(".claude").exists());
    assert!(home.run("remove").contains("Removed"));
    assert!(!path.exists());
    assert!(home.run("remove").contains("Already absent"));
}

#[test]
fn updates_an_older_shortcut() {
    let home = Home::new();
    let path = home.0.join(STUB);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let body = "Earlier guide";
    let hash = blake3::hash(body.as_bytes());
    fs::write(
        &path,
        format!("{body}\n<!-- castle skill install blake3:{hash} -->\n"),
    )
    .unwrap();
    assert!(home.run("install").contains("Updated"));
    assert!(
        fs::read_to_string(path)
            .unwrap()
            .contains("castle skill show")
    );
}

#[test]
fn preserves_manual_and_edited_files() {
    let home = Home::new();
    fs::create_dir(home.0.join(".claude")).unwrap();
    home.run("install");
    let path = home.0.join(STUB);
    let edited = fs::read_to_string(&path)
        .unwrap()
        .replace("name: castle", "name: custom");
    for content in [&edited[..], "Hand-written skill", SKILL] {
        fs::write(&path, content).unwrap();
        home.refuses_changes();
        assert_eq!(fs::read_to_string(&path).unwrap(), content);
        #[cfg(unix)]
        assert!(home.0.join(LINK).is_symlink());
    }
}

#[cfg(unix)]
#[test]
fn follows_a_symlink_to_the_shared_skills_directory() {
    let home = Home::new();
    fs::create_dir(home.0.join(".agents")).unwrap();
    fs::create_dir_all(home.0.join("dot/skills")).unwrap();
    let link = home.0.join(".agents/skills");
    std::os::unix::fs::symlink("../dot/skills", &link).unwrap();
    let stub = home.0.join("dot/skills/castle/SKILL.md");
    home.run("install");
    assert!(stub.is_file());
    home.run("remove");
    assert!(!stub.exists());
    assert!(link.is_symlink());
}

#[cfg(unix)]
#[test]
fn refuses_symlinked_directory_or_file() {
    use std::os::unix::fs::symlink;
    let home = Home::new();
    home.run("install");
    let path = home.0.join(STUB);
    for entry in [path.parent().unwrap(), &path] {
        let target = entry.with_extension("saved");
        fs::rename(entry, &target).unwrap();
        symlink(&target, entry).unwrap();
        home.refuses_changes();
        assert_eq!(fs::read_link(entry).unwrap(), target);
        fs::remove_file(entry).unwrap();
        fs::rename(target, entry).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn manages_only_our_claude_link() {
    let home = Home::new();
    home.run("install");
    fs::create_dir(home.0.join(".claude")).unwrap();
    home.run("install");
    let link = home.0.join(LINK);
    assert_eq!(
        fs::read_link(&link).unwrap(),
        std::path::Path::new("../../.agents/skills/castle")
    );
    assert!(link.join("SKILL.md").is_file());
    home.run("remove");
    assert!(!link.is_symlink());

    home.run("install");
    fs::remove_dir_all(home.0.join(".agents")).unwrap();
    assert!(link.is_symlink());
    home.run("remove");
    assert!(!link.is_symlink());
    assert!(!home.0.join(".agents").exists());

    fs::create_dir(&link).unwrap();
    let out = home.command().arg("install").output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("Leaving existing"));
    home.run("remove");
    assert!(link.is_dir());
}

#[cfg(unix)]
#[test]
fn preserves_a_claude_link_with_a_different_target_spelling() {
    let home = Home::new();
    let link = home.0.join(LINK);
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    let other = "../../.agents/skills/./castle/";
    std::os::unix::fs::symlink(other, &link).unwrap();
    home.run("install");
    home.run("remove");
    assert_eq!(fs::read_link(link).unwrap().as_os_str(), other);
}

#[cfg(unix)]
#[test]
fn redirected_claude_directory_cannot_link_to_another_archive_skill() {
    let home = Home::new();
    fs::create_dir_all(home.0.join("dot/claude")).unwrap();
    std::os::unix::fs::symlink("dot/claude", home.0.join(".claude")).unwrap();
    let out = home.command().arg("install").output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("Skipping"));
    assert!(home.0.join(STUB).is_file());
    let link = home.0.join(LINK);
    assert!(!link.is_symlink());
    std::os::unix::fs::symlink("../../.agents/skills/castle", &link).unwrap();
    home.run("remove");
    assert!(link.is_symlink());
}

#[test]
fn management_requires_absolute_home() {
    let home = Home::new();
    for action in ["install", "remove"] {
        let out = home
            .command()
            .current_dir(&home.0)
            .env("HOME", ".")
            .arg(action)
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("absolute"));
    }
}

#[test]
fn concurrent_installs_and_removals_are_idempotent() {
    let home = Home::new();
    fs::create_dir(home.0.join(".claude")).unwrap();
    for (action, change) in [("install", "Installed"), ("remove", "Removed")] {
        let children: Vec<_> = (0..8)
            .map(|_| {
                home.command()
                    .arg(action)
                    .stdout(std::process::Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        let mut changes = 0;
        for child in children {
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success());
            if out.stdout.starts_with(change.as_bytes()) {
                changes += 1;
            }
        }
        assert_eq!(changes, 1);
        assert_eq!(home.0.join(STUB).exists(), action == "install");
    }
}

#[cfg(unix)]
#[test]
fn first_install_and_remove_leave_the_link_and_shortcut_in_sync() {
    let home = Home::new();
    fs::create_dir(home.0.join(".claude")).unwrap();
    let mut children = Vec::new();
    for action in ["remove", "install"].into_iter().cycle().take(12) {
        children.push(
            home.command()
                .arg(action)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
    }
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
    assert_eq!(home.0.join(STUB).is_file(), home.0.join(LINK).is_symlink());
}
