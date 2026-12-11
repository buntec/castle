//! Builds the web UI (`frontend/`) into `frontend/dist`, which `src/web.rs`
//! embeds in the binary. Needs Bun (https://bun.sh).
//!
//! Also sets `CASTLE_COMMIT`, the git commit built, for `castle info`; only
//! when building from a git checkout, so builds from a source tarball or a
//! Nix source (no `.git`) leave it unset.

use std::path::Path;
use std::process::Command;

fn main() {
    // Every input must be there: a source filtered by a list of its own (the
    // Nix package's fileset) that leaves one out builds a UI that is missing
    // files, such as `public/theme-init.js`, without any error.
    for path in [
        "frontend/src",
        "frontend/index.html",
        "frontend/public",
        "frontend/package.json",
        "frontend/bun.lock",
        "frontend/vite.config.ts",
        "frontend/tsconfig.json",
    ] {
        assert!(
            Path::new(path).exists(),
            "{path} is missing; does the source include it (nix/package.nix)?"
        );
        println!("cargo:rerun-if-changed={path}");
    }

    commit();

    if !Path::new("frontend/node_modules").exists() {
        bun(&["install", "--frozen-lockfile"]);
    }
    bun(&["run", "build"]);
}

/// `CASTLE_COMMIT`: the short hash of `HEAD`, if this is a git checkout of
/// its own (not some repository it happens to be inside) and git is there.
fn commit() {
    // A file in a worktree, a directory otherwise.
    if !Path::new(".git").exists() {
        return;
    }
    let git = |args: &[&str]| -> Option<String> {
        let out = Command::new("git").args(args).output().ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        (out.status.success() && !text.trim().is_empty()).then(|| text.trim().to_string())
    };
    let Some(hash) = git(&["rev-parse", "--short=12", "HEAD"]) else {
        return;
    };
    println!("cargo:rustc-env=CASTLE_COMMIT={hash}");
    // Built again when HEAD moves: a checkout, or a commit on the branch.
    if let Some(dir) = git(&["rev-parse", "--absolute-git-dir"]) {
        println!("cargo:rerun-if-changed={dir}/HEAD");
    }
    if let (Some(common), Some(head)) = (
        git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]),
        git(&["symbolic-ref", "-q", "HEAD"]),
    ) {
        let packed = Path::new(&common).join("packed-refs");
        if packed.exists() {
            println!("cargo:rerun-if-changed={}", packed.display());
        }
        // The branch's own file; while it is only in packed-refs, the
        // nearest directory above it that exists, where the next commit
        // writes it.
        let loose = Path::new(&common).join(&head);
        // Not all of the git directory: that changes with every `git add`.
        let mut dirs = loose.ancestors().take_while(|p| *p != Path::new(&common));
        if let Some(watch) = dirs.find(|p| p.exists()) {
            println!("cargo:rerun-if-changed={}", watch.display());
        }
    }
}

fn bun(args: &[&str]) {
    let status = Command::new("bun")
        .args(args)
        .current_dir("frontend")
        .status()
        .unwrap_or_else(|e| {
            panic!(
                "running `bun {}` to build the web UI: {e}; is Bun installed?",
                args.join(" ")
            )
        });
    assert!(status.success(), "`bun {}` failed", args.join(" "));
}
