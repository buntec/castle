mod db;
mod extract;
mod index;
mod query;
mod tools;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "castle",
    version,
    about = "Content-addressed personal archive — indexer prototype"
)]
struct Cli {
    /// Index database [env: CASTLE_DB] [default: ~/.local/share/castle/index.sqlite]
    #[arg(long, global = true)]
    db: Option<PathBuf>,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Walk directories, hash files (BLAKE3) and extract metadata into the index.
    /// Files are read in place; nothing is copied or modified.
    Index {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Device name recorded in provenance [default: hostname]
        #[arg(long)]
        device: Option<String>,
        /// Re-hash files even if size and mtime are unchanged
        #[arg(long)]
        rehash: bool,
        /// Additional file or directory names to skip (repeatable)
        #[arg(long)]
        exclude: Vec<String>,
    },
    /// Search the index by text, original path, type, capture time and location
    Find(query::FindArgs),
    /// Show everything known about one blob (hash prefix is enough)
    Show { hash: String },
    /// Summary: files, unique blobs, duplication, metadata coverage
    Stats,
    /// List duplicated content, largest waste first
    Dups {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let db_path = cli
        .db
        .or_else(|| std::env::var_os("CASTLE_DB").map(PathBuf::from))
        .unwrap_or_else(db::default_path);
    let mut conn = db::open(&db_path)?;

    match cli.cmd {
        Cmd::Index {
            paths,
            device,
            rehash,
            exclude,
        } => {
            let device =
                device.unwrap_or_else(|| gethostname::gethostname().to_string_lossy().into_owned());
            let opts = index::Options {
                device,
                rehash,
                exclude,
                db_path,
            };
            index::run(&mut conn, &paths, &opts)
        }
        Cmd::Find(args) => query::find(&conn, &args),
        Cmd::Show { hash } => query::show(&conn, &hash),
        Cmd::Stats => query::stats(&conn),
        Cmd::Dups { limit } => query::dups(&conn, limit),
    }
}
