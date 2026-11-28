mod db;
mod export;
mod extract;
mod ingest;
mod log;
mod maintenance;
mod query;
mod store;
mod tools;

use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::{Parser, Subcommand};

use crate::store::Store;

#[derive(Parser)]
#[command(
    name = "castle",
    version,
    about = "Content-addressed personal archive: ingest files, then find them by what they are"
)]
struct Cli {
    /// Store directory [env: CASTLE_STORE] [default: ~/.local/share/castle/store]
    #[arg(long, global = true)]
    store: Option<PathBuf>,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Copy files into the store and index them. Originals are left untouched.
    Ingest {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Only report what would be stored; write nothing
        #[arg(long)]
        dry_run: bool,
        /// Device name recorded with each source path [default: hostname]
        #[arg(long)]
        device: Option<String>,
        /// Hash files even if the same path was ingested before with the same size and mtime
        #[arg(long)]
        rehash: bool,
        /// Additional file or directory names to skip (repeatable)
        #[arg(long)]
        exclude: Vec<String>,
        /// Ingest content that was removed from the store before
        #[arg(long)]
        allow_removed: bool,
    },
    /// Search by text, source path, kind, type, capture time and location
    Find(query::FindArgs),
    /// Show everything known about one blob (hash prefix is enough)
    Show { hash: String },
    /// Summary: sources, stored blobs, duplication, metadata coverage
    Stats,
    /// List content ingested from more than one path, largest first
    Dups {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Copy blobs out of the store under their original names (hash prefixes are enough)
    Export {
        #[arg(required = true)]
        hashes: Vec<String>,
        /// Destination directory
        #[arg(long, short = 'o', default_value = ".")]
        to: PathBuf,
    },
    /// Open blobs with the default application [env: CASTLE_OPENER]; waits for the opener to exit
    Open {
        #[arg(required = true)]
        hashes: Vec<String>,
    },
    /// Permanently delete blobs from the store (hash prefixes are enough)
    Remove {
        #[arg(required = true)]
        hashes: Vec<String>,
        /// Do not ask for confirmation
        #[arg(long)]
        yes: bool,
    },
    /// Rebuild the index from the store's blobs and log
    Reindex,
    /// Check that store and index agree
    Verify {
        /// Also re-hash every blob to detect corruption (reads the whole store)
        #[arg(long)]
        full: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let root = cli
        .store
        .or_else(|| std::env::var_os("CASTLE_STORE").map(PathBuf::from))
        .unwrap_or_else(default_store);
    let hostname = || gethostname::gethostname().to_string_lossy().into_owned();

    // A dry run must not create or change anything, not even an empty store.
    if let Cmd::Ingest { dry_run: true, .. } = cli.cmd {
        let store = Store::at(&root);
        let (_lock, mut conn) = if store.exists() {
            let store = Store::open(&root)?;
            let lock = store.lock(false)?;
            let conn = if maintenance::needs_rebuild(&store)? {
                maintenance::replay_minimal(&store)?
            } else {
                db::open_read_only(&store.index_path())?
            };
            (Some(lock), conn)
        } else {
            (None, db::memory()?)
        };
        return run(cli.cmd, &store, &mut conn, &hostname());
    }

    let store = match cli.cmd {
        Cmd::Ingest { .. } => Store::open_or_create(&root)?,
        _ => Store::open(&root)?,
    };
    let changes_store = matches!(
        cli.cmd,
        Cmd::Ingest { .. } | Cmd::Remove { .. } | Cmd::Reindex
    );
    // Rebuilding the index is a change too.
    let mut lock = store.lock(changes_store || maintenance::needs_rebuild(&store)?)?;
    if let Cmd::Reindex = cli.cmd {
        return finish_reindex(maintenance::reindex(&store)?);
    }
    if maintenance::needs_rebuild(&store)? {
        if !changes_store {
            drop(lock);
            lock = store.lock(true)?;
        }
        if maintenance::needs_rebuild(&store)? {
            eprintln!("the index is missing or outdated; rebuilding it from the store first");
            let summary = maintenance::reindex(&store)?;
            if !summary.complete() {
                eprintln!("warning: the rebuilt index is incomplete; run `castle verify`");
            }
        }
    }
    let mut conn = db::open(&store.index_path())?;
    let result = run(cli.cmd, &store, &mut conn, &hostname());
    drop(conn);
    drop(lock);
    result
}

fn finish_reindex(summary: maintenance::ReindexSummary) -> Result<()> {
    if !summary.complete() {
        anyhow::bail!(
            "the index was rebuilt, but {} blobs are missing and {} could not be read; \
             run `castle verify`",
            summary.missing,
            summary.errors
        );
    }
    Ok(())
}

fn run(cmd: Cmd, store: &Store, conn: &mut rusqlite::Connection, hostname: &str) -> Result<()> {
    match cmd {
        Cmd::Ingest {
            paths,
            dry_run,
            device,
            rehash,
            exclude,
            allow_removed,
        } => {
            let opts = ingest::Options {
                device: device.unwrap_or_else(|| hostname.to_string()),
                rehash,
                exclude,
                dry_run,
                allow_removed,
            };
            ingest::run(store, conn, &paths, &opts)
        }
        Cmd::Find(args) => query::find(store, conn, &args),
        Cmd::Show { hash } => query::show(store, conn, &hash),
        Cmd::Stats => query::stats(conn),
        Cmd::Dups { limit } => query::dups(conn, limit),
        Cmd::Export { hashes, to } => export::export(store, conn, &hashes, &to),
        Cmd::Open { hashes } => {
            export::open(store, conn, &hashes, &export::default_opener()).map(drop)
        }
        Cmd::Remove { hashes, yes } => maintenance::remove(store, conn, &hashes, hostname, yes),
        Cmd::Reindex => unreachable!("handled before opening the index"),
        Cmd::Verify { full } => {
            let problems = maintenance::verify(store, conn, full)?.problems();
            if problems > 0 {
                anyhow::bail!("verify found {problems} problems");
            }
            Ok(())
        }
    }
}

fn default_store() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("castle/store")
}
