//! Builds the web UI (`frontend/`) into `frontend/dist`, which `src/web.rs`
//! embeds in the binary. Needs Bun (https://bun.sh).

use std::path::Path;
use std::process::Command;

fn main() {
    for path in [
        "frontend/src",
        "frontend/index.html",
        "frontend/public",
        "frontend/package.json",
        "frontend/bun.lock",
        "frontend/vite.config.ts",
        "frontend/tsconfig.json",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }

    if !Path::new("frontend/node_modules").exists() {
        bun(&["install", "--frozen-lockfile"]);
    }
    bun(&["run", "build"]);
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
