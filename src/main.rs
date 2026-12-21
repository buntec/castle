#[macro_use]
mod progress;
mod annotate;
mod archive;
mod audio;
mod backup;
mod books;
mod comic;
mod config;
mod dataless;
mod db;
mod epub;
mod export;
mod extract;
mod fb2;
mod folder_export;
mod folders;
#[cfg(test)]
mod format_tests;
mod fsync;
mod info;
mod ingest;
mod log;
mod maintenance;
mod mobi;
#[cfg(any(target_os = "linux", target_os = "macos", test))]
mod mount;
mod ocr;
mod ocr_jobs;
mod office;
mod phash;
mod places;
mod query;
mod rar;
mod raw;
mod remote;
mod replicate;
mod secret;
mod service;
mod skill;
mod source_path;
mod store;
mod tailscale;
#[cfg(all(test, unix))]
mod test_script;
mod thumb;
mod tools;
mod video;
mod web;
mod web_ingest;
mod xml;
mod zipread;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

use crate::config::Config;
use crate::store::Store;

#[derive(Parser)]
#[command(
    name = "castle",
    version,
    about = "Content-addressed personal archive: ingest files, then find them by what they are"
)]
struct Cli {
    /// Store directory [env: CASTLE_STORE] [default: `store` in the config
    /// file, else ~/.local/share/castle/store]
    #[arg(long, global = true)]
    store: Option<PathBuf>,

    /// Config file [env: CASTLE_CONFIG] [default: ~/.config/castle/config.toml]
    #[arg(long, global = true, value_name = "PATH")]
    config: Option<PathBuf>,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Default)]
enum Layout {
    #[default]
    Folders,
    #[cfg_attr(
        not(any(target_os = "linux", target_os = "macos", test)),
        allow(dead_code)
    )]
    Tags(Vec<String>),
}

impl std::str::FromStr for Layout {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, String> {
        match value {
            "folders" => Ok(Self::Folders),
            "tags" => Ok(Self::Tags(Vec::new())),
            _ => {
                let list = value
                    .strip_prefix("tags=")
                    .ok_or("expected folders, tags or tags=TAG,TAG,...")?;
                let tags = list.split(',').map(String::from).collect::<Vec<_>>();
                annotate::normalize_tags(&tags)
                    .map(Self::Tags)
                    .map_err(|e| e.to_string())
            }
        }
    }
}

#[derive(clap::Args, Default)]
struct MountView {
    /// Group by device and source path (folders), by tag (tags), or by selected tags (tags=taxes,travel)
    #[arg(long, default_value = "folders")]
    layout: Layout,
    #[command(flatten)]
    filter: query::FilterArgs,
}

#[derive(Subcommand)]
enum Cmd {
    /// Copy files into the store and index them. Originals are left untouched.
    Ingest {
        #[arg(required_unless_present = "paths_from")]
        paths: Vec<PathBuf>,
        /// Read NUL-separated file and directory paths from FILE (use - for stdin).
        /// May be combined with path arguments. Relative paths use the current directory.
        /// Empty entries are ignored
        #[arg(long, value_name = "FILE")]
        paths_from: Option<PathBuf>,
        /// Only report what would be stored; write nothing
        #[arg(long)]
        dry_run: bool,
        /// Device name recorded with each source path [default: hostname]
        #[arg(long)]
        device: Option<String>,
        /// Treat DIR as / when recording source paths. Requires --device.
        /// Castle reads the paths you supply, which must resolve to DIR or below it.
        /// For example, --root-path /Volumes/Old --device old-disk records /Volumes/Old/a as /a
        #[arg(long, value_name = "DIR", requires = "device")]
        root_path: Option<PathBuf>,
        /// Hash files even if the same path was ingested before with the same size and mtime
        #[arg(long)]
        rehash: bool,
        /// Skip new paths for content already stored, including earlier in this run
        #[arg(long)]
        skip_dups: bool,
        /// Additional file or directory names to skip (repeatable)
        #[arg(long)]
        exclude: Vec<String>,
        /// Ingest content that was removed from the store before
        #[arg(long)]
        allow_removed: bool,
        /// Tag new, already stored and unchanged content (repeatable).
        /// With --skip-dups, tag only new content unless --tag-dups is set
        #[arg(long = "tag", value_name = "TAG", value_parser = annotate::normalize_tag_arg)]
        tags: Vec<String>,
        /// Also tag already stored content, including unchanged files. Requires --skip-dups and --tag.
        #[arg(long, requires_all = ["skip_dups", "tags"])]
        tag_dups: bool,
        #[command(flatten)]
        ocr: OcrArgs,
        /// Do not OCR, although `ocr.on_ingest` in the config file says to
        #[arg(long, conflicts_with_all = ["ocr", "ocr_lang"])]
        no_ocr: bool,
    },
    /// Search by text, source path, kind, type, capture time and location
    Find(query::FindArgs),
    /// Show everything known about one blob (hash prefix is enough)
    Show {
        hash: String,
        /// Print the details as JSON (see docs/commands.md)
        #[arg(long)]
        json: bool,
    },
    /// Summary: sources, stored blobs, duplication, metadata coverage
    Stats {
        /// Print the summary as JSON (see docs/commands.md)
        #[arg(long)]
        json: bool,
    },
    /// What this castle is and how it is set up: version, store, config
    /// file, index, service log, and which optional tools it found
    Info {
        /// Print it as JSON (see docs/commands.md)
        #[arg(long)]
        json: bool,
    },
    /// List content ingested from more than one path, largest first
    Dups {
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Group photos that look alike instead: resized, re-encoded or lightly
        /// edited copies (by perceptual hash)
        #[arg(long)]
        similar: bool,
        /// With --similar: how many of the hash's 64 bits may differ (0–16) [default: 8]
        #[arg(long, requires = "similar",
              value_parser = clap::value_parser!(u32).range(0..=phash::MAX_THRESHOLD as i64))]
        threshold: Option<u32>,
        /// Print the groups as JSON (see docs/commands.md)
        #[arg(long)]
        json: bool,
    },
    /// Copy blobs out of the store under their original names (hash prefixes
    /// are enough), or a whole folder with --folder
    Export {
        // Not `conflicts_with = "folder"`: clap would then let the filters,
        // which require --folder, go without it. See `run`.
        #[arg(required_unless_present = "folder")]
        hashes: Vec<String>,
        /// Destination directory; with --folder also an archive to create:
        /// a name ending in .zip, .tar.gz or .tgz
        #[arg(long, short = 'o', default_value = ".")]
        to: PathBuf,
        /// Export a folder as it was ingested, with its subfolders: each
        /// path's current content (DEVICE: may be left out if the store has one
        /// device). Search filters (--kind, --tag, --text, ...) narrow it
        #[arg(long, value_name = "DEVICE:PATH")]
        folder: Option<std::ffi::OsString>,
        /// With --folder: older contents of each path too, as NAME-v1.EXT, ...
        #[arg(long, requires = "folder")]
        all_versions: bool,
        /// Print what was exported as JSON (see docs/commands.md)
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        filters: folder_export::FolderFilters,
    },
    /// Mount the store read-only by source path or tag (Linux, macOS 27+)
    Mount {
        /// Existing empty directory outside the store
        dir: PathBuf,
        #[command(flatten)]
        view: MountView,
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
    /// Give blobs a tag (hash prefixes are enough; `-` reads hashes from stdin)
    Tag {
        tag: String,
        #[arg(required = true)]
        hashes: Vec<String>,
    },
    /// Take a tag from blobs (hash prefixes are enough; `-` reads hashes from stdin)
    Untag {
        tag: String,
        #[arg(required = true)]
        hashes: Vec<String>,
    },
    /// List every tag with the number of blobs that have it
    Tags {
        /// Print the tags as JSON (see docs/commands.md)
        #[arg(long)]
        json: bool,
    },
    /// Set a blob's capture time or location by hand, or undo that
    Correct {
        hash: String,
        /// Capture time: 2019-06-14 12:30, 2019-06-14, 2019-06 or 2019
        /// (local time; append Z or an offset like +02:00 if known)
        #[arg(long, value_parser = annotate::parse_taken_arg)]
        taken: Option<String>,
        /// Location: a city or town (`Lisbon`, `Paris, Texas`) or LAT,LON
        #[arg(long, value_parser = query::parse_near, allow_hyphen_values = true)]
        location: Option<query::LatLon>,
        /// Go back to what the file's own metadata says (repeatable)
        #[arg(long, value_enum)]
        reset: Vec<annotate::Field>,
    },
    /// Copy the log records and blobs that another store lacks into it,
    /// creating it if needed. Run it both ways to merge two stores
    Replicate {
        /// The store to copy to: a path, or HOST:PATH for one on another
        /// machine, reached with `ssh` (castle must be installed there)
        to: PathBuf,
        /// Only report what would be copied; write nothing
        #[arg(long)]
        dry_run: bool,
        /// The castle command on the other machine, for HOST:PATH [default: castle]
        #[arg(long, value_name = "COMMAND")]
        remote_castle: Option<String>,
    },
    /// Manage the agent skill for this user
    #[command(subcommand)]
    Skill(skill::Action),
    /// The other end of `replicate HOST:PATH`, run there over SSH: replicates
    /// into the store at `to` from the store at the other end of stdin and
    /// stdout
    #[command(hide = true)]
    ReplicateReceive {
        to: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
    /// OCR scanned PDFs and photos of documents never OCRed before (hash
    /// prefixes are enough; `-` reads hashes from stdin). The text is kept and
    /// searchable; files already OCRed are refused
    Ocr {
        #[arg(required = true)]
        hashes: Vec<String>,
        /// Tesseract languages, e.g. `deu+eng` [default: `ocr.languages` in
        /// the config file, else eng]
        #[arg(long)]
        lang: Option<String>,
        /// Also OCR photos among the hashes read from stdin (photos named on
        /// the command line always are)
        #[arg(long)]
        images: bool,
    },
    /// Rebuild the index from the store's blobs and log
    Reindex {
        #[command(flatten)]
        ocr: OcrArgs,
    },
    /// Check that log, store and index agree
    Verify {
        /// Also re-hash every blob to detect corruption (reads the whole store)
        #[arg(long)]
        full: bool,
    },
    /// Serve a web UI for searching and viewing the store on localhost
    Serve {
        /// Port on 127.0.0.1 [default: `serve.port` in the config file, else
        /// 8001, or any free port if it is taken]
        #[arg(long)]
        port: Option<u16>,
        /// Do not open the UI in the default browser
        #[arg(long, overrides_with = "open")]
        no_open: bool,
        /// Open the UI in the default browser, although `serve.open_browser`
        /// in the config file says not to
        #[arg(long, overrides_with = "no_open")]
        open: bool,
        /// Run as `castle service` installs it: no browser, a fixed port,
        /// the sign-in link written for `castle service open`
        #[arg(long, hide = true)]
        service: bool,
        /// Serve the UI on the tailnet too, over HTTPS through `tailscale
        /// serve`; devices sign in with a one-time code [default:
        /// `serve.tailscale` in the config file, else off]
        #[arg(long, overrides_with = "no_tailscale")]
        tailscale: bool,
        /// Serve on 127.0.0.1 only, although `serve.tailscale` in the config
        /// file says to serve the tailnet too
        #[arg(long, overrides_with = "tailscale")]
        no_tailscale: bool,
        /// Sign every device out of the tailnet UI, then exit: make a new
        /// login token. A running `serve --tailscale` takes it within a second
        #[arg(long)]
        tailscale_reset: bool,
    },
    /// Run `serve` in the background, started at login: a launchd agent on
    /// macOS, a systemd user unit on Linux
    Service {
        #[command(subcommand)]
        action: ServiceCmd,
    },
    /// Show the settings in effect and where each comes from (`config show`),
    /// or write an example config file (`config init`)
    Config {
        #[command(subcommand)]
        action: Option<ConfigCmd>,
    },
    /// Back up the store with restic: a snapshot tagged `castle`, taken
    /// while no ingest or removal can change the store, without the index and
    /// other derived files. Exits with restic's status
    Backup {
        /// Further arguments for `restic backup`, after `--`
        #[arg(last = true, value_name = "RESTIC_ARGS")]
        restic_args: Vec<std::ffi::OsString>,
    },
    /// Restore a store from a snapshot `castle backup` made, into a new or
    /// empty directory, then reindex it and verify it in full
    Restore {
        /// Where to restore the store: a new or empty directory [default: the
        /// store, as for other commands]
        #[arg(conflicts_with = "check")]
        dir: Option<PathBuf>,
        /// The snapshot to restore [default: the newest tagged `castle`]
        #[arg(long, value_name = "ID")]
        snapshot: Option<String>,
        /// Only check that the snapshot restores and verifies: restore it into
        /// a temporary directory in $TMPDIR, deleted afterwards
        #[arg(long)]
        check: bool,
    },
    /// Run a command while no ingest or removal can change the store, e.g. a
    /// backup with another tool. Exits with its status.
    Locked {
        /// The command and its arguments
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<std::ffi::OsString>,
    },
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Print the settings in effect, where each comes from, and the config
    /// file in use (the default)
    Show,
    /// Write a commented example config file; never replaces one
    Init,
}

#[derive(Subcommand)]
enum ServiceCmd {
    /// Install the service and start it. It runs `castle serve`, reading the
    /// config file at each start; `--store` and `--config` given now are
    /// kept. Run it again to update the service.
    Install {
        /// Print the launchd plist or systemd unit instead of installing it
        #[arg(long)]
        print: bool,
    },
    /// Stop the service and remove it
    Uninstall,
    /// Restart the service, e.g. after an upgrade or a config change
    Restart,
    /// Show whether the service runs, as launchd or systemd see it
    Status,
    /// Open the service's web UI in the default browser, signed in
    Open,
    /// Sign every browser out of the service's web UI, also of the running
    /// service (within a second, no restart needed)
    SignOut,
}

#[derive(clap::Args)]
struct OcrArgs {
    /// OCR PDFs that have no text layer (scans), with pdftoppm and tesseract.
    /// Slow; the text is kept in the store, so each PDF is OCRed only once
    #[arg(long)]
    ocr: bool,
    /// Tesseract languages for OCR, e.g. `deu+eng` [default: `ocr.languages`
    /// in the config file, else eng]
    #[arg(long)]
    ocr_lang: Option<String>,
}

impl OcrArgs {
    /// Whether OCR is on: with `--ocr`, or `on` without it. `--ocr-lang` with
    /// OCR off is an error.
    fn enabled(&self, on: bool) -> Result<bool> {
        let enabled = self.ocr || on;
        if !enabled && self.ocr_lang.is_some() {
            anyhow::bail!("--ocr-lang is for OCR, which is off: add --ocr");
        }
        Ok(enabled)
    }

    /// OCR settings, if OCR is on: with `--ocr`, or `on` without it.
    fn options(&self, on: bool, config: &Config) -> Result<Option<ocr::Options>> {
        if !self.enabled(on)? {
            return Ok(None);
        }
        let options = match &self.ocr_lang {
            Some(langs) => ocr::Options::new(langs, "--ocr-lang")?,
            None => ocr::Options::new(
                &config.ocr_languages.value.join("+"),
                &config.ocr_languages_origin(),
            )?,
        };
        Ok(Some(options))
    }
}

/// Whether `ingest` OCRs: `--ocr`, else `ocr.on_ingest` unless `--no-ocr`.
/// A dry run never does, but its flags are checked all the same.
fn ingest_ocr(
    ocr: &OcrArgs,
    no_ocr: bool,
    dry_run: bool,
    config: &Config,
) -> Result<Option<ocr::Options>> {
    let on = config.ocr_on_ingest.value && !no_ocr;
    if dry_run {
        ocr.enabled(on)?;
        return Ok(None);
    }
    let options = ocr.options(on, config);
    if on && !ocr.ocr {
        // Say why OCR is on, and how to turn it off: no flag asked for it.
        return options.with_context(|| {
            format!(
                "ocr.on_ingest in {} turns OCR on; --no-ocr turns it off",
                config.where_(&config.ocr_on_ingest.source)
            )
        });
    }
    options
}

/// A flag pair like `--open` / `--no-open` over a boolean setting.
fn on_off(
    setting: &config::Setting<bool>,
    (on, on_flag): (bool, &'static str),
    (off, off_flag): (bool, &'static str),
) -> config::Setting<bool> {
    if off {
        setting.clone().flag(off_flag, Some(false))
    } else {
        setting.clone().flag(on_flag, on.then_some(true))
    }
}

/// `serve`'s port and whether it opens a browser: flags over the config.
fn serve_settings(
    config: &Config,
    port: Option<u16>,
    no_open: bool,
    open: bool,
) -> (config::Setting<Option<u16>>, config::Setting<bool>) {
    let port = config.serve_port.clone().flag("--port", port.map(Some));
    let open = on_off(
        &config.serve_open_browser,
        (open, "--open"),
        (no_open, "--no-open"),
    );
    (port, open)
}

fn main() -> Result<()> {
    // First, while there is one thread: the I/O policy is per process. Every
    // command, since any may read files in iCloud Drive (sources, a store).
    dataless::allow_downloads();
    let mut cli = Cli::parse();
    #[cfg(not(target_os = "linux"))]
    if matches!(cli.cmd, Cmd::Mount { .. }) {
        #[cfg(target_os = "macos")]
        mount::check_version()?;
        #[cfg(not(target_os = "macos"))]
        anyhow::bail!("castle mount is not supported yet on this system");
    }
    if let Cmd::Skill(action) = cli.cmd {
        return skill::run(action);
    }
    // The other end of `replicate HOST:PATH` is given its store, and reads
    // no config file: a config there must not redirect or break it.
    if let Cmd::ReplicateReceive { to, dry_run } = &cli.cmd {
        return receive_cmd(to, *dry_run);
    }

    // Without the config file: a broken one must not keep a service running.
    if let Cmd::Service { action } = &cli.cmd {
        match action {
            ServiceCmd::Uninstall => return service::uninstall(),
            ServiceCmd::Restart => return service::restart(),
            ServiceCmd::Status => return service::status(),
            ServiceCmd::SignOut => {
                let data_dir = config::Env::from_process().data_dir();
                return service::sign_out(&data_dir);
            }
            ServiceCmd::Install { print: false } => service::check_unmanaged()?,
            ServiceCmd::Install { print: true } | ServiceCmd::Open => {}
        }
    }

    let env = config::Env::from_process();
    if let Cmd::Service {
        action: ServiceCmd::Open,
    } = &cli.cmd
    {
        // The config only colors the page the browser opens on: a broken
        // one must not keep the UI from opening.
        let theme = Config::load(cli.config.as_deref(), cli.store.as_deref(), &env)
            .map(|c| c.serve_theme.value)
            .unwrap_or(config::Theme::System);
        return service::open(theme);
    }
    // Before loading: the file need not exist, and one that does (valid or
    // not) is left alone.
    if let Cmd::Config {
        action: Some(ConfigCmd::Init),
    } = &cli.cmd
    {
        return match config::locate(cli.config.as_deref(), &env) {
            Some(f) => config::init(&f.path),
            None => anyhow::bail!("HOME is not set; name the file with --config"),
        };
    }
    let config = Config::load(cli.config.as_deref(), cli.store.as_deref(), &env)?;
    if let Cmd::Config { .. } = &cli.cmd {
        print!("{}", config.show());
        return Ok(());
    }
    if let Cmd::Service { action } = &cli.cmd {
        return match action {
            ServiceCmd::Install { print } => {
                // Refuse a store that is not there now, rather than at each start.
                store::Store::open(&config.store.value)?;
                // What came from the config file is read again at each start.
                let given = |s: &config::Source| {
                    matches!(s, config::Source::Flag(_) | config::Source::Env(_))
                };
                let store = given(&config.store.source).then_some(config.store.value.as_path());
                let file = config.file.as_ref().filter(|f| given(&f.source));
                // Refuse what would stop `serve` at each start.
                config.apply_tools()?;
                service::install(store, file.map(|f| f.path.as_path()), *print)
            }
            _ => unreachable!("handled before loading the config"),
        };
    }
    // Reads no store: no lock, and it works before there is one. Before the
    // tools are checked: it reports one `[tools]` points nowhere along with
    // everything else, rather than failing.
    if let Cmd::Info { json } = cli.cmd {
        return info::run(&config, json);
    }
    config.apply_tools()?;
    // Before any lock is taken: see `annotate::read_stdin_hashes`.
    if let Cmd::Tag { hashes, .. } | Cmd::Untag { hashes, .. } = &mut cli.cmd {
        *hashes = annotate::read_stdin_hashes(std::mem::take(hashes))?;
    }
    let root = config.store.value.clone();
    let hostname = gethostname::gethostname()
        .to_string_lossy()
        .trim()
        .to_string();
    let hostname = if hostname.is_empty() {
        "unknown".to_string()
    } else {
        hostname
    };
    if let Cmd::Ingest {
        device: Some(d), ..
    } = &cli.cmd
        && d.trim().is_empty()
    {
        anyhow::bail!("--device must not be empty");
    }

    // Missing OCR tools must not leave a new, empty store behind.
    if let Cmd::Ingest {
        paths,
        paths_from,
        ocr,
        no_ocr,
        dry_run,
        ..
    } = &mut cli.cmd
    {
        ingest_ocr(ocr, *no_ocr, *dry_run, &config)?;
        // Finish reading even a slow pipe before opening or locking the store.
        if let Some(file) = paths_from {
            ingest::read_paths(file, paths)?;
            if paths.is_empty() {
                say!("note: --paths-from supplied no paths");
                ingest::report_counts(&ingest::Summary::default(), *dry_run);
                return Ok(());
            }
        }
    }
    if let Cmd::Reindex { ocr } = &cli.cmd {
        ocr.options(false, &config)?;
    }

    // A dry run must not create or change anything, not even an empty store.
    if let Cmd::Ingest {
        dry_run: true,
        skip_dups,
        root_path,
        ..
    } = &cli.cmd
    {
        let store = Store::at(&root);
        let (_lock, mut conn) = if store.exists() {
            let store = Store::open(&root)?;
            let lock = store.lock_shared()?;
            // Match the sources a real run would see after rebuilding. A stale
            // index can change --skip-dups decisions or make --root-path
            // preview a path the real run would skip as unchanged.
            let conn = read_index_or_replay(&store, *skip_dups || root_path.is_some())?;
            (lock, conn)
        } else {
            // Refuse what a real ingest would refuse.
            store::check_creatable(&root)?;
            (None, db::memory()?)
        };
        return run(cli.cmd, &store, &mut conn, &hostname, &config);
    }

    if let Cmd::Locked { command } = &cli.cmd {
        let code = backup::run_locked(&root, |_| {
            let mut cmd = std::process::Command::new(&command[0]);
            cmd.args(&command[1..]);
            cmd
        })?;
        std::process::exit(code);
    }
    if let Cmd::Backup { restic_args } = &cli.cmd {
        let restic = backup::Restic::new(&config)?;
        std::process::exit(backup::backup(&root, &restic, restic_args)?);
    }
    if let Cmd::Restore {
        dir,
        snapshot,
        check,
    } = &cli.cmd
    {
        let restic = backup::Restic::new(&config)?;
        let result = if *check {
            backup::check(&restic, snapshot.as_deref(), &root)
        } else {
            backup::restore(
                &restic,
                dir.as_deref().unwrap_or(&root),
                snapshot.as_deref(),
            )
        };
        if let Err(e) = &result
            && e.is::<backup::Interrupted>()
        {
            say!("{e}");
            std::process::exit(130);
        }
        return result;
    }

    if let Cmd::Replicate {
        to,
        dry_run,
        remote_castle,
    } = &cli.cmd
    {
        if let Some(target) = remote::Target::parse(to)? {
            let source = Store::open(&root)?;
            let _lock = source.lock_shared()?;
            let castle = remote_castle.as_deref().unwrap_or("castle");
            return remote::push(&source, &target, castle, *dry_run);
        }
        if remote_castle.is_some() {
            anyhow::bail!(
                "--remote-castle is only for a store on another machine, HOST:PATH; {} is a local path",
                to.display()
            );
        }
        return replicate_cmd(&root, to, *dry_run);
    }

    if let Cmd::Ocr {
        hashes,
        lang,
        images,
    } = &cli.cmd
    {
        // Languages and tools first: a mistake there need not wait for stdin.
        let options = match lang {
            Some(l) => ocr::Options::new(l, "--lang")?,
            None => ocr::Options::new(
                &config.ocr_languages.value.join("+"),
                &config.ocr_languages_origin(),
            )?,
        };
        // Hashes from stdin before any lock, as for `tag`.
        let (piped, named): (Vec<String>, Vec<String>) = if hashes.iter().any(|h| h == "-") {
            let named: Vec<String> = hashes.iter().filter(|h| *h != "-").cloned().collect();
            let piped = annotate::read_stdin_hashes(vec!["-".to_string()])?;
            (piped, named)
        } else {
            (Vec::new(), hashes.clone())
        };
        if named.is_empty() && piped.is_empty() {
            anyhow::bail!("no hashes given");
        }
        return ocr_jobs::command(&root, &named, &piped, *images, &options);
    }

    if let Cmd::Serve {
        port,
        no_open,
        open,
        service,
        tailscale,
        no_tailscale,
        tailscale_reset,
    } = cli.cmd
    {
        let (port, open) = serve_settings(&config, port, no_open, open);
        let tailscale = on_off(
            &config.serve_tailscale,
            (tailscale, "--tailscale"),
            (no_tailscale, "--no-tailscale"),
        );
        let data_dir = env.data_dir();
        if tailscale_reset {
            tailscale::load_token(&data_dir, true)?;
            say!("signed every device out of the tailnet UI, also of a running `castle serve`");
            return Ok(());
        }
        return web::serve(
            root,
            web::Options {
                port: port.value,
                open: open.value && !service,
                link_file: service.then(service::link_file).transpose()?,
                session_file: service.then(|| service::session_file(&data_dir)),
                device: hostname,
                ocr_langs: config.ocr_languages.value.join("+"),
                ocr_jobs: config.ocr_jobs.value,
                ocr_on_ingest: config.ocr_on_ingest.value,
                theme: config.serve_theme.value,
                tailscale: tailscale.value.then_some(data_dir),
                allow_remove: config.serve_allow_remove.value,
                info: info::Setup::of(&config),
            },
        );
    }

    let changes_store = matches!(
        cli.cmd,
        Cmd::Ingest { .. }
            | Cmd::Remove { .. }
            | Cmd::Reindex { .. }
            | Cmd::Tag { .. }
            | Cmd::Untag { .. }
            | Cmd::Correct { .. }
    );
    if changes_store {
        let store = match cli.cmd {
            Cmd::Ingest { .. } => Store::open_or_create(&root)?,
            _ => Store::open_writable(&root)?,
        };
        let _lock = store.lock_exclusive()?;
        if let Cmd::Reindex { ocr } = &cli.cmd {
            let ocr = ocr.options(false, &config)?;
            return finish_reindex(maintenance::reindex(&store, ocr.as_ref())?);
        }
        rebuild_if_needed(&store)?;
        let mut conn = db::open(&store.index_path())?;
        return run(cli.cmd, &store, &mut conn, &hostname, &config);
    }

    // Reading: shared lock, read-only index. An index that must be rebuilt
    // first is rebuilt under the exclusive lock, which is then given up again.
    let store = Store::open(&root)?;
    let mut lock = store.lock_shared()?;
    // `verify` reports a damaged log, which every other command stops on.
    if let Cmd::Verify { .. } = cli.cmd {
        let damaged = maintenance::check_log(&store)?.len();
        if damaged > 0 {
            anyhow::bail!("verify found {damaged} problems");
        }
    }
    if maintenance::rebuild_before_reading(&store)? {
        drop(lock);
        rebuild_for_reading(&root, true)?;
        lock = store.lock_shared()?;
    } else {
        maintenance::note_stale(&store)?;
    }
    let mut conn = read_index(&store)?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Cmd::Mount { dir, view } = cli.cmd {
        view.filter.report_near_place();
        let snapshot = mount::Snapshot::build(&store, &conn, &view)?;
        drop(conn);
        drop(lock);
        return mount::run(store, &dir, snapshot, view);
    }
    if let Cmd::Open { hashes } = &cli.cmd {
        let paths = export::prepare_open(&store, &conn, hashes)?;
        // The opener may take its time; it needs nothing from the store.
        drop(conn);
        drop(lock);
        return export::launch(&paths, &export::default_opener());
    }
    let result = run(cli.cmd, &store, &mut conn, &hostname, &config);
    drop(lock);
    result
}

/// `castle replicate`: the source is only read (shared lock), the destination
/// changed (exclusive lock). The locks are taken in the order of the stores'
/// paths, so that replicating both ways at once cannot deadlock.
fn replicate_cmd(root: &Path, to: &Path, dry_run: bool) -> Result<()> {
    let source = Store::open(root)?;
    // Neither the same store nor one inside the other (`tmp/` is emptied).
    let apart = |dest: &Store| {
        let (a, b) = (source.root(), dest.root());
        if a.starts_with(b) || b.starts_with(a) {
            anyhow::bail!("{} is or holds the store being replicated", to.display());
        }
        Ok(())
    };
    apart(&Store::at(to))?;
    let lock_both = |dest: &Store, exclusive: bool| -> Result<Vec<Option<store::StoreLock>>> {
        let lock_dest = || -> Result<Option<store::StoreLock>> {
            if exclusive {
                dest.lock_exclusive().map(Some)
            } else {
                dest.lock_shared()
            }
        };
        Ok(if source.root() < dest.root() {
            let s = source.lock_shared()?;
            vec![s, lock_dest()?]
        } else {
            let d = lock_dest()?;
            vec![d, source.lock_shared()?]
        })
    };
    let existed = Store::at(to).exists();
    if !existed {
        // Check the source before creating anything.
        store::check_creatable(to)?;
        let plan = {
            let _lock = source.lock_shared()?;
            replicate::plan(&source, None)?
        };
        if dry_run {
            replicate::report(&plan, &Store::at(to));
            return Ok(());
        }
    } else if dry_run {
        let dest = Store::open(to)?;
        let _locks = lock_both(&dest, false)?;
        replicate::report(&replicate::plan(&source, Some(&dest))?, &dest);
        return Ok(());
    }
    let dest = Store::open_or_create(to)?;
    apart(&dest)?;
    let _locks = lock_both(&dest, true)?;
    if existed {
        // Before a rebuild there changes anything.
        replicate::plan(&source, Some(&dest))?;
    }
    rebuild_if_needed(&dest)?;
    let mut conn = db::open(&dest.index_path())?;
    replicate::run(&source, &dest, &mut conn)?;
    Ok(())
}

/// `castle replicate-receive`: as `replicate_cmd`, into the store at `to`
/// on this machine, from the source at the other end of stdin and stdout
/// (`remote`). The source is locked there. Locks here are only tried: waiting
/// while the source is locked could deadlock with a `replicate` the other way.
fn receive_cmd(to: &Path, dry_run: bool) -> Result<()> {
    progress::forward();
    let source = remote::Peer::stdio()?;
    // Only `Busy` is: other errors (permissions, no locking there) are told
    // as they are.
    let busy = |e: anyhow::Error| {
        if e.is::<store::Busy>() {
            e.context(format!(
                "{} is in use by another castle command; try again when it is done",
                to.display()
            ))
        } else {
            e
        }
    };
    let existed = Store::at(to).exists();
    if !existed {
        store::check_creatable(to)?;
        let plan = replicate::plan(&source, None)?;
        if dry_run {
            replicate::report(&plan, &Store::at(to));
            return source.done();
        }
    } else if dry_run {
        let dest = Store::open(to)?;
        let _lock = dest.try_lock_shared().map_err(busy)?;
        replicate::report(&replicate::plan(&source, Some(&dest))?, &dest);
        return source.done();
    }
    let dest = Store::open_or_create(to)?;
    let _lock = dest.try_lock_exclusive().map_err(busy)?;
    if existed {
        // Before a rebuild there changes anything.
        replicate::plan(&source, Some(&dest))?;
    }
    rebuild_if_needed(&dest)?;
    let mut conn = db::open(&dest.index_path())?;
    replicate::run(&source, &dest, &mut conn)?;
    source.done()
}

/// The index for reading: read-only if current or stale, empty for a store
/// without history, or replayed from the log in memory if it needs a rebuild
/// that this command may not perform (a dry run).
fn read_index(store: &Store) -> Result<rusqlite::Connection> {
    read_index_or_replay(store, false)
}

fn read_index_or_replay(store: &Store, require_current: bool) -> Result<rusqlite::Connection> {
    if maintenance::needs_rebuild(store)? && (require_current || !maintenance::is_stale(store)?) {
        return maintenance::replay_minimal(store);
    }
    match db::state(&store.index_path())? {
        db::State::Current | db::State::Stale => db::open_read_only(&store.index_path()),
        _ => db::memory(),
    }
}

/// For a command that only reads: rebuild the index under the exclusive lock
/// (waiting for it, or failing if it is taken), then give the lock up again.
/// If a stale index cannot be rebuilt (the store or its index cannot be
/// changed by this user, say), it is read as it is instead.
pub fn rebuild_for_reading(root: &Path, wait: bool) -> Result<()> {
    let fall_back = |e: anyhow::Error| -> Result<()> {
        if maintenance::is_stale(&Store::open(root)?)? {
            say!(
                "note: the index lacks newer metadata (it was built by an older castle) \
                 or the latest changes in the log, but could not be rebuilt ({e:#}); \
                 using it as it is"
            );
            Ok(())
        } else {
            Err(e)
        }
    };
    let writable = match Store::open_writable(root) {
        Ok(w) => w,
        Err(e) => return fall_back(e),
    };
    // Waiting for, or failing to get, the lock is no reason to fall back.
    let _exclusive = if wait {
        writable.lock_exclusive()?
    } else {
        writable.try_lock_exclusive()?
    };
    rebuild_if_needed(&writable).or_else(fall_back)
}

/// Rebuild the index if it is missing, outdated or half-swapped. Call with
/// the exclusive lock held.
pub fn rebuild_if_needed(store: &Store) -> Result<()> {
    // A crash during a write leaves a journal that only a writer can roll back.
    db::recover(&store.index_path())?;
    if maintenance::needs_rebuild(store)? {
        say!(
            "the index is missing, outdated or behind the log; rebuilding it from the store first"
        );
        let summary = maintenance::reindex(store, None)?;
        if !summary.complete() {
            say!("warning: the rebuilt index is incomplete; run `castle verify`");
        }
    }
    Ok(())
}

fn finish_reindex(summary: maintenance::ReindexSummary) -> Result<()> {
    if summary.kept_old {
        anyhow::bail!(
            "{} blobs could not be read; the previous index was kept. \
             Run `castle verify --full`",
            summary.errors
        );
    }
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

fn run(
    cmd: Cmd,
    store: &Store,
    conn: &mut rusqlite::Connection,
    hostname: &str,
    config: &Config,
) -> Result<()> {
    match cmd {
        Cmd::Ingest {
            paths,
            paths_from: _,
            dry_run,
            device,
            root_path,
            rehash,
            skip_dups,
            tag_dups,
            exclude,
            allow_removed,
            tags,
            ocr,
            no_ocr,
        } => {
            let opts = ingest::Options {
                device: device.unwrap_or_else(|| hostname.to_string()),
                root_path,
                rehash,
                skip_dups,
                tag_dups,
                exclude,
                dry_run,
                allow_removed,
                ocr: ingest_ocr(&ocr, no_ocr, dry_run, config)?,
                tags,
            };
            ingest::run(store, conn, &paths, &opts)
        }
        Cmd::Find(mut args) => {
            // Output for a pipe or an export is not cut off by the default.
            if args.limit.is_none()
                && args.export.is_none()
                && !args.paths
                && !args.hashes
                && !args.json
            {
                args.limit = Some(config.find_limit.value);
            }
            query::find(store, conn, &args)
        }
        Cmd::Show { hash, json: false } => query::show(store, conn, &hash),
        Cmd::Show { hash, json: true } => query::show_json(store, conn, &hash),
        Cmd::Stats { json: false } => query::stats(conn),
        Cmd::Stats { json: true } => query::print_json(&query::stats_of(conn)?),
        Cmd::Dups {
            limit,
            similar: true,
            threshold,
            json,
        } => {
            let threshold = threshold.unwrap_or(phash::DEFAULT_THRESHOLD);
            if json {
                query::print_json(&query::similar_of(conn, threshold, limit)?)
            } else {
                query::similar(conn, threshold, limit)
            }
        }
        Cmd::Dups {
            limit, json: true, ..
        } => query::print_json(&query::dups_of(conn, limit)?),
        Cmd::Dups { limit, .. } => query::dups(conn, limit),
        Cmd::Export {
            folder: Some(_),
            hashes,
            ..
        } if !hashes.is_empty() => {
            anyhow::bail!("--folder exports a folder: give no hashes with it")
        }
        Cmd::Export {
            folder: Some(folder),
            to,
            all_versions,
            json,
            filters,
            ..
        } => folder_export::run(
            store,
            conn,
            folder_export::Args {
                folder,
                to,
                all_versions,
                json,
                filter: filters.0,
            },
        ),
        Cmd::Export {
            hashes, to, json, ..
        } => {
            if archive::Format::of(&to).is_some() {
                anyhow::bail!("archives are for --folder; give a directory to export blobs into");
            }
            export::export(store, conn, &hashes, &to, json)
        }
        Cmd::Mount { .. } | Cmd::Open { .. } => {
            unreachable!("handled before running other commands")
        }
        Cmd::Remove { hashes, yes } => maintenance::remove(store, conn, &hashes, hostname, yes),
        Cmd::Tag { tag, hashes } => annotate::tag_cmd(store, conn, hostname, &tag, &hashes, true),
        Cmd::Untag { tag, hashes } => {
            annotate::tag_cmd(store, conn, hostname, &tag, &hashes, false)
        }
        Cmd::Tags { json } => annotate::tags_cmd(conn, json),
        Cmd::Correct {
            hash,
            taken,
            location,
            reset,
        } => {
            let mut changes = Vec::new();
            for field in &reset {
                if (*field == annotate::Field::Taken && taken.is_some())
                    || (*field == annotate::Field::Location && location.is_some())
                {
                    anyhow::bail!("--reset {} contradicts setting it", field.name());
                }
                changes.push(field.reset());
            }
            if let Some(t) = taken {
                changes.push(log::Correction::TakenAt(Some(t)));
            }
            if let Some(at) = location {
                if at.place.is_some() {
                    say!("location: {at}");
                }
                changes.push(log::Correction::Location(Some(at.location())));
            }
            annotate::correct_cmd(store, conn, hostname, &hash, &changes)
        }
        Cmd::Reindex { .. }
        | Cmd::Locked { .. }
        | Cmd::Backup { .. }
        | Cmd::Restore { .. }
        | Cmd::Serve { .. }
        | Cmd::Service { .. }
        | Cmd::Ocr { .. }
        | Cmd::Replicate { .. }
        | Cmd::Skill(_)
        | Cmd::ReplicateReceive { .. }
        | Cmd::Info { .. }
        | Cmd::Config { .. } => {
            unreachable!("handled before running other commands")
        }
        Cmd::Verify { full } => {
            let problems = maintenance::verify(store, conn, full)?.problems();
            if problems > 0 {
                anyhow::bail!("verify found {problems} problems");
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::tests::{opts, setup};

    #[test]
    fn serve_flags_override_the_config() {
        let mut c = Config::defaults(&config::Env::default());
        let (port, open) = serve_settings(&c, None, false, false);
        assert_eq!((port.value, open.value), (None, true));
        c.serve_port.value = Some(9000);
        c.serve_open_browser.value = false;
        let (port, open) = serve_settings(&c, None, false, false);
        assert_eq!((port.value, open.value), (Some(9000), false));
        let (port, open) = serve_settings(&c, Some(9001), false, true);
        assert_eq!((port.value, open.value), (Some(9001), true));
        assert_eq!(open.source, config::Source::Flag("--open"));
        c.serve_open_browser.value = true;
        let (_, open) = serve_settings(&c, None, true, false);
        assert_eq!(
            (open.value, open.source),
            (false, config::Source::Flag("--no-open"))
        );
    }

    #[test]
    fn ocr_lang_needs_ocr_on() {
        let mut c = Config::defaults(&config::Env::default());
        let args = |ocr, lang: Option<&str>| OcrArgs {
            ocr,
            ocr_lang: lang.map(String::from),
        };
        // Also on a dry run, which never OCRs.
        assert!(ingest_ocr(&args(false, Some("deu")), false, true, &c).is_err());
        assert!(
            ingest_ocr(&args(false, None), false, true, &c)
                .unwrap()
                .is_none()
        );
        assert!(
            ingest_ocr(&args(true, Some("deu")), false, true, &c)
                .unwrap()
                .is_none()
        );
        // ocr.on_ingest turns it on, --no-ocr off again.
        c.ocr_on_ingest.value = true;
        assert!(ingest_ocr(&args(false, Some("deu")), false, true, &c).is_ok());
        assert!(ingest_ocr(&args(false, Some("deu")), true, true, &c).is_err());
        assert!(
            ingest_ocr(&args(false, None), true, false, &c)
                .unwrap()
                .is_none()
        );
        // reindex: only --ocr.
        assert!(args(false, Some("deu")).options(false, &c).is_err());
    }

    #[test]
    fn replicate_checks_before_writing_anything() {
        let (dir, a, mut conn) = setup("main-replicate");
        crate::ingest::ingest(&a, &mut conn, &[dir.join("src")], &opts()).unwrap();
        let to = dir.join("b");

        // A dry run creates nothing.
        replicate_cmd(a.root(), &to, true).unwrap();
        assert!(!to.exists());
        // Neither the store itself (also through a symlink) nor a directory
        // that is not a store.
        assert!(replicate_cmd(a.root(), a.root(), false).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(a.root(), dir.join("link")).unwrap();
            assert!(replicate_cmd(a.root(), &dir.join("link"), false).is_err());
        }
        assert!(replicate_cmd(a.root(), &a.root().join("tmp/inside"), false).is_err());
        assert!(replicate_cmd(a.root(), &dir, false).is_err());
        assert!(!a.root().join("tmp/inside").exists());
        std::fs::create_dir(dir.join("other")).unwrap();
        std::fs::write(dir.join("other/file"), "x").unwrap();
        assert!(replicate_cmd(a.root(), &dir.join("other"), true).is_err());
        assert!(replicate_cmd(a.root(), &dir.join("other"), false).is_err());

        // A source that lacks a logged blob: nothing is created.
        let blob = a.list_blobs().unwrap().blobs[0].clone();
        let aside = dir.join("aside");
        std::fs::rename(a.blob_path(&blob), &aside).unwrap();
        assert!(replicate_cmd(a.root(), &to, false).is_err());
        assert!(!to.exists());
        std::fs::rename(&aside, a.blob_path(&blob)).unwrap();

        replicate_cmd(a.root(), &to, false).unwrap();
        assert_eq!(
            Store::open(&to).unwrap().list_blobs().unwrap().blobs,
            a.list_blobs().unwrap().blobs
        );
    }
}
