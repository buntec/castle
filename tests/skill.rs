//! The agent skill (`skills/castle/SKILL.md`) names only commands and flags
//! that exist: each `castle CMD ... --flag` in it is checked against
//! `castle CMD --help`, as is each `CMD ... --flag` (`ingest --dry-run`), and
//! any other `--flag` in code against all commands. Short flags (`-o`) are
//! checked in castle commands only.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

const SKILL: &str = include_str!("../skills/castle/SKILL.md");

fn help(args: &[&str]) -> Option<String> {
    let out = Command::new(env!("CARGO_BIN_EXE_castle"))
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
