//! The user's config file, `$XDG_CONFIG_HOME/castle/config.toml` (else
//! `~/.config/castle/config.toml`): defaults for flags, so they need not be
//! repeated. See docs/config.md.
//!
//! Config only changes what castle does and where, never how stored bytes
//! are read: nothing here may change what `reindex` derives from the blobs
//! and the log. Each setting comes, in order of precedence, from a flag, an
//! environment variable, the file or the built-in default; `castle config`
//! prints which.
//!
//! Parsing is strict: an unknown key, a wrong type or an invalid value is an
//! error naming the file, line and key, so a typo is never silently ignored.
//! The file is a set of tables (`[ocr]`, `[serve]`, ...), so later versions
//! can add tables (`[replicas]`, say) or keys without changing existing ones.

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use toml::Spanned;
use toml::de::{DeTable, DeValue};

use crate::tools::{self, Tool};

/// Environment variable naming the config file, like `--config`.
pub const ENV: &str = "CASTLE_CONFIG";
pub const DEFAULT_FIND_LIMIT: usize = 50;
pub const DEFAULT_OCR_LANG: &str = "eng";
/// OCR jobs `castle serve` runs at once, by default and at most: each one
/// keeps a core busy for seconds per page.
pub const DEFAULT_OCR_JOBS: usize = 1;
pub const MAX_OCR_JOBS: usize = 4;

/// The web UI's color theme until the browser has a choice of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    /// Follow the operating system's light or dark setting.
    System,
    Light,
    Dark,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::System, Theme::Light, Theme::Dark];

    pub fn as_str(self) -> &'static str {
        match self {
            Theme::System => "system",
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
    }

    pub fn parse(s: &str) -> Option<Theme> {
        Theme::ALL.into_iter().find(|t| t.as_str() == s)
    }
}

/// Where a setting's value came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Default,
    /// The config file, at this line.
    File(usize),
    Env(&'static str),
    Flag(&'static str),
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Default => write!(f, "default"),
            Source::File(line) => write!(f, "file, line {line}"),
            Source::Env(var) => write!(f, "env {var}"),
            Source::Flag(flag) => write!(f, "flag {flag}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Setting<T> {
    pub value: T,
    pub source: Source,
}

impl<T> Setting<T> {
    fn default(value: T) -> Self {
        Setting {
            value,
            source: Source::Default,
        }
    }

    /// A flag's value, if given, overrides this one.
    pub fn flag(self, flag: &'static str, value: Option<T>) -> Self {
        match value {
            Some(value) => Setting {
                value,
                source: Source::Flag(flag),
            },
            None => self,
        }
    }
}

/// The config file in use, and how it was chosen.
#[derive(Clone, Debug, PartialEq)]
pub struct FileInfo {
    pub path: PathBuf,
    pub source: Source,
    pub exists: bool,
}

/// The effective settings: built-in defaults, overridden by the file, and
/// (for `store`) by `CASTLE_STORE` and `--store`. Flags of single commands
/// are applied where those run, with `Setting::flag`.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// None if there is no default location (no `HOME`) and none was given.
    pub file: Option<FileInfo>,
    pub store: Setting<PathBuf>,
    pub ocr_languages: Setting<Vec<String>>,
    pub ocr_on_ingest: Setting<bool>,
    /// OCR jobs `castle serve` runs at once (1 to `MAX_OCR_JOBS`).
    pub ocr_jobs: Setting<usize>,
    /// None: 8071, or any free port if that is taken.
    pub serve_port: Setting<Option<u16>>,
    pub serve_open_browser: Setting<bool>,
    /// The web UI's theme where the browser has not chosen one.
    pub serve_theme: Setting<Theme>,
    /// Serve the web UI on the tailnet too, through `tailscale serve`.
    pub serve_tailscale: Setting<bool>,
    /// Whether the web UI may remove files from the store (`castle remove`).
    pub serve_allow_remove: Setting<bool>,
    pub find_limit: Setting<usize>,
    /// restic's `--repo` for `castle backup` and `restore`; None leaves it
    /// to restic's environment (`RESTIC_REPOSITORY`, ...).
    pub backup_repository: Setting<Option<String>>,
    /// restic's `--password-command`; None leaves it to restic's environment.
    pub backup_password_command: Setting<Option<String>>,
    /// Explicit paths for external tools, in the order of `TOOLS`; None
    /// means looked up on PATH.
    pub tools: Vec<Setting<Option<PathBuf>>>,
}

/// The tools whose paths `[tools]` can set.
pub const TOOLS: [&Tool; 9] = [
    &tools::PDFTOTEXT,
    &tools::PDFINFO,
    &tools::DJVUTXT,
    &tools::FFPROBE,
    &tools::FFMPEG,
    &tools::PDFTOPPM,
    &tools::TESSERACT,
    &tools::BSDTAR,
    &tools::RESTIC,
];

/// What the environment says, read once so tests can supply their own.
#[derive(Default)]
pub struct Env {
    pub home: Option<PathBuf>,
    pub xdg_config_home: Option<PathBuf>,
    pub xdg_data_home: Option<PathBuf>,
    pub castle_config: Option<PathBuf>,
    pub castle_store: Option<PathBuf>,
}

impl Env {
    pub fn from_process() -> Env {
        Env::from_vars(|name| std::env::var_os(name))
    }

    fn from_vars(get: impl Fn(&str) -> Option<std::ffi::OsString>) -> Env {
        // Empty is unset, as is a relative XDG directory (the XDG spec).
        let var = |name: &str| get(name).filter(|v| !v.is_empty());
        let absolute = |name: &str| var(name).map(PathBuf::from).filter(|p| p.is_absolute());
        Env {
            home: var("HOME").map(PathBuf::from),
            xdg_config_home: absolute("XDG_CONFIG_HOME"),
            xdg_data_home: absolute("XDG_DATA_HOME"),
            castle_config: var(ENV).map(PathBuf::from),
            castle_store: var("CASTLE_STORE").map(PathBuf::from),
        }
    }

    /// The default config file: the same on macOS as on Linux.
    fn default_config(&self) -> Option<PathBuf> {
        self.xdg_config_home
            .clone()
            .or_else(|| self.home.as_ref().map(|h| h.join(".config")))
            .map(|d| d.join("castle/config.toml"))
    }

    fn default_store(&self) -> PathBuf {
        self.data_dir().join("store")
    }

    /// castle's data directory: the default store's parent, and where
    /// `serve --tailscale` keeps its login, whatever the store.
    pub fn data_dir(&self) -> PathBuf {
        self.xdg_data_home
            .clone()
            .or_else(|| self.home.as_ref().map(|h| h.join(".local/share")))
            .unwrap_or_else(|| PathBuf::from("."))
            .join("castle")
    }
}

/// The config file to read: `--config`, else `CASTLE_CONFIG`, else the
/// default location. `exists` is false until `Config::load` reads it.
pub fn locate(flag: Option<&Path>, env: &Env) -> Option<FileInfo> {
    let (path, source) = if let Some(p) = flag {
        (p.to_path_buf(), Source::Flag("--config"))
    } else if let Some(p) = &env.castle_config {
        (p.clone(), Source::Env(ENV))
    } else {
        (env.default_config()?, Source::Default)
    };
    Some(FileInfo {
        exists: false,
        path,
        source,
    })
}

impl Config {
    /// Built-in defaults and the environment, without a file.
    pub fn defaults(env: &Env) -> Config {
        let store = match &env.castle_store {
            Some(s) => Setting {
                value: s.clone(),
                source: Source::Env("CASTLE_STORE"),
            },
            None => Setting::default(env.default_store()),
        };
        Config {
            file: None,
            store,
            ocr_languages: Setting::default(vec![DEFAULT_OCR_LANG.to_string()]),
            ocr_on_ingest: Setting::default(false),
            ocr_jobs: Setting::default(DEFAULT_OCR_JOBS),
            serve_port: Setting::default(None),
            serve_open_browser: Setting::default(true),
            serve_theme: Setting::default(Theme::System),
            serve_tailscale: Setting::default(false),
            serve_allow_remove: Setting::default(true),
            find_limit: Setting::default(DEFAULT_FIND_LIMIT),
            backup_repository: Setting::default(None),
            backup_password_command: Setting::default(None),
            tools: TOOLS.iter().map(|_| Setting::default(None)).collect(),
        }
    }

    /// The effective settings for `--config` and `--store`. A missing file at
    /// the default location means all defaults; one that was named
    /// explicitly must exist.
    pub fn load(
        config_flag: Option<&Path>,
        store_flag: Option<&Path>,
        env: &Env,
    ) -> Result<Config> {
        let mut config = Config::defaults(env);
        let mut file = locate(config_flag, env);
        if let Some(f) = &mut file {
            // Only a file that is not there means defaults: a file castle
            // cannot read (permissions, a dangling symlink) is an error, not
            // a silent switch to another store.
            match std::fs::read_to_string(&f.path) {
                Ok(text) => {
                    config.read(&f.path, &text, env)?;
                    f.exists = true;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if f.path.symlink_metadata().is_ok() {
                        bail!(
                            "config file {} is a symbolic link to a file that does not exist",
                            f.path.display()
                        );
                    }
                    if f.source != Source::Default {
                        bail!(
                            "config file {} (from {}) does not exist",
                            f.path.display(),
                            f.source
                        );
                    }
                }
                Err(e) => {
                    return Err(e)
                        .with_context(|| format!("reading config file {}", f.path.display()));
                }
            }
        }
        config.file = file;
        config.store = config
            .store
            .flag("--store", store_flag.map(Path::to_path_buf));
        Ok(config)
    }

    /// Apply the settings in `text`, the file at `path`.
    pub fn read(&mut self, path: &Path, text: &str, env: &Env) -> Result<()> {
        let err = |span: std::ops::Range<usize>, key: &str, msg: &str| {
            let line = line_of(text, span.start);
            if key.is_empty() {
                anyhow::anyhow!("{}:{line}: {msg}", path.display())
            } else {
                anyhow::anyhow!("{}:{line}: {key}: {msg}", path.display())
            }
        };
        let doc = match DeTable::parse(text) {
            Ok(doc) => doc,
            Err(e) => {
                let span = e.span().unwrap_or(0..0);
                return Err(err(span, "", e.message().trim()));
            }
        };
        let file = |span: &std::ops::Range<usize>| Source::File(line_of(text, span.start));

        for (key, value) in doc.get_ref() {
            let name = key.get_ref().as_ref();
            match name {
                "store" => {
                    let s = string(value, name, &err)?;
                    let p = expand_path(s, env).map_err(|m| err(value.span(), name, &m))?;
                    // The environment and flags still override it.
                    if self.store.source == Source::Default {
                        self.store = Setting {
                            value: p,
                            source: file(&value.span()),
                        };
                    }
                }
                "ocr" | "serve" | "find" | "backup" | "tools" => {
                    let DeValue::Table(table) = value.get_ref() else {
                        return Err(err(
                            value.span(),
                            name,
                            &format!(
                                "expected a table [{name}], found {}",
                                value.get_ref().type_str()
                            ),
                        ));
                    };
                    for (k, v) in table {
                        let sub = k.get_ref().as_ref();
                        let full = format!("{name}.{sub}");
                        let full = full.as_str();
                        let at = file(&v.span());
                        let tool = TOOLS.iter().position(|t| t.name == sub);
                        match (name, sub) {
                            ("ocr", "languages") => {
                                let DeValue::Array(items) = v.get_ref() else {
                                    return Err(type_err(v, full, "an array of strings", &err));
                                };
                                let mut langs = Vec::new();
                                for item in items.iter() {
                                    let l = string(item, full, &err)?;
                                    check_lang(l).map_err(|m| err(item.span(), full, &m))?;
                                    langs.push(l.to_string());
                                }
                                if langs.is_empty() {
                                    return Err(err(
                                        v.span(),
                                        full,
                                        "must name at least one language",
                                    ));
                                }
                                self.ocr_languages = Setting {
                                    value: langs,
                                    source: at,
                                };
                            }
                            ("ocr", "on_ingest") => {
                                self.ocr_on_ingest = Setting {
                                    value: boolean(v, full, &err)?,
                                    source: at,
                                };
                            }
                            ("ocr", "jobs") => {
                                let n = integer(v, full, &err)?;
                                let jobs = usize::try_from(n)
                                    .ok()
                                    .filter(|j| (1..=MAX_OCR_JOBS).contains(j))
                                    .ok_or_else(|| {
                                        err(v.span(), full, &format!("must be 1 to {MAX_OCR_JOBS}"))
                                    })?;
                                self.ocr_jobs = Setting {
                                    value: jobs,
                                    source: at,
                                };
                            }
                            ("serve", "port") => {
                                let n = integer(v, full, &err)?;
                                let port =
                                    u16::try_from(n).ok().filter(|p| *p > 0).ok_or_else(|| {
                                        err(v.span(), full, "must be a port, 1 to 65535")
                                    })?;
                                self.serve_port = Setting {
                                    value: Some(port),
                                    source: at,
                                };
                            }
                            ("serve", "open_browser") => {
                                self.serve_open_browser = Setting {
                                    value: boolean(v, full, &err)?,
                                    source: at,
                                };
                            }
                            ("serve", "theme") => {
                                let s = string(v, full, &err)?;
                                let theme = Theme::parse(s).ok_or_else(|| {
                                    err(v.span(), full, "must be \"system\", \"light\" or \"dark\"")
                                })?;
                                self.serve_theme = Setting {
                                    value: theme,
                                    source: at,
                                };
                            }
                            ("serve", "tailscale") => {
                                self.serve_tailscale = Setting {
                                    value: boolean(v, full, &err)?,
                                    source: at,
                                };
                            }
                            ("serve", "allow_remove") => {
                                self.serve_allow_remove = Setting {
                                    value: boolean(v, full, &err)?,
                                    source: at,
                                };
                            }
                            ("find", "limit") => {
                                let n = integer(v, full, &err)?;
                                let limit = usize::try_from(n)
                                    .ok()
                                    .filter(|l| *l > 0)
                                    .ok_or_else(|| err(v.span(), full, "must be at least 1"))?;
                                self.find_limit = Setting {
                                    value: limit,
                                    source: at,
                                };
                            }
                            ("backup", "repository") => {
                                let s = string(v, full, &err)?;
                                if s.is_empty() {
                                    return Err(err(v.span(), full, "must not be empty"));
                                }
                                // A path or a URL (`sftp:host:/srv/restic`);
                                // only a path can start with ~.
                                let repo = if s.starts_with('~') {
                                    expand_path(s, env)
                                        .map_err(|m| err(v.span(), full, &m))?
                                        .to_string_lossy()
                                        .into_owned()
                                } else {
                                    s.to_string()
                                };
                                self.backup_repository = Setting {
                                    value: Some(repo),
                                    source: at,
                                };
                            }
                            ("backup", "password_command") => {
                                let s = string(v, full, &err)?;
                                if s.trim().is_empty() {
                                    return Err(err(v.span(), full, "must not be empty"));
                                }
                                self.backup_password_command = Setting {
                                    value: Some(s.to_string()),
                                    source: at,
                                };
                            }
                            ("tools", _) if let Some(i) = tool => {
                                let s = string(v, full, &err)?;
                                let p = expand_path(s, env).map_err(|m| err(v.span(), full, &m))?;
                                self.tools[i] = Setting {
                                    value: Some(p),
                                    source: at,
                                };
                            }
                            _ => {
                                let known: &[&str] = match name {
                                    "ocr" => &["languages", "on_ingest", "jobs"],
                                    "serve" => &[
                                        "port",
                                        "open_browser",
                                        "theme",
                                        "tailscale",
                                        "allow_remove",
                                    ],
                                    "find" => &["limit"],
                                    "backup" => &["repository", "password_command"],
                                    _ => &TOOLS.map(|t| t.name),
                                };
                                return Err(err(
                                    k.span(),
                                    full,
                                    &format!("unknown key; [{name}] takes {}", known.join(", ")),
                                ));
                            }
                        }
                    }
                }
                _ => {
                    return Err(err(
                        key.span(),
                        name,
                        "unknown key; known are store, [ocr], [serve], [find], [backup], [tools] \
                         (an older castle refuses settings that newer ones added)",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Point the tools at the paths `[tools]` gives. Fails if one is not an
    /// executable file. Call before any tool is used.
    pub fn apply_tools(&self) -> Result<()> {
        self.check_tools()?;
        for (tool, setting) in TOOLS.iter().zip(&self.tools) {
            if let Some(path) = &setting.value {
                tool.set_path(path.clone());
            }
        }
        Ok(())
    }

    /// Fails if a path `[tools]` gives is not an executable file.
    fn check_tools(&self) -> Result<()> {
        for (tool, setting) in TOOLS.iter().zip(&self.tools) {
            let Some(path) = &setting.value else { continue };
            if !tools::is_executable(path) {
                bail!(
                    "{}: tools.{}: {} is not an executable file",
                    self.where_(&setting.source),
                    tool.name,
                    path.display()
                );
            }
        }
        Ok(())
    }

    /// `path:line` of a setting from the file.
    pub fn where_(&self, source: &Source) -> String {
        match (&self.file, source) {
            (Some(f), Source::File(line)) => format!("{}:{line}", f.path.display()),
            (_, s) => s.to_string(),
        }
    }

    /// Where the OCR languages came from, for errors about them.
    pub fn ocr_languages_origin(&self) -> String {
        match &self.ocr_languages.source {
            Source::File(_) => format!(
                "ocr.languages in {}",
                self.where_(&self.ocr_languages.source)
            ),
            _ => "the default languages".to_string(),
        }
    }

    /// `castle config show`: each setting, its value and where it came from.
    pub fn show(&self) -> String {
        let mut out = String::new();
        match &self.file {
            Some(f) => {
                let state = if f.exists {
                    ""
                } else {
                    ", not found: using defaults"
                };
                out.push_str(&format!(
                    "# config file: {} ({}{state})\n",
                    f.path.display(),
                    f.source
                ));
            }
            None => out.push_str("# config file: none (HOME is not set)\n"),
        }
        let mut rows: Vec<(String, String, String)> = Vec::new();
        let mut row = |k: &str, v: String, s: &Source| rows.push((k.to_string(), v, s.to_string()));
        row(
            "store",
            quoted(&self.store.value.display().to_string()),
            &self.store.source,
        );
        let langs: Vec<String> = self.ocr_languages.value.iter().map(|l| quoted(l)).collect();
        row(
            "ocr.languages",
            format!("[{}]", langs.join(", ")),
            &self.ocr_languages.source,
        );
        row(
            "ocr.on_ingest",
            self.ocr_on_ingest.value.to_string(),
            &self.ocr_on_ingest.source,
        );
        row(
            "ocr.jobs",
            self.ocr_jobs.value.to_string(),
            &self.ocr_jobs.source,
        );
        let port = match self.serve_port.value {
            Some(p) => p.to_string(),
            None => format!("# unset: {}, or any free port", crate::web::DEFAULT_PORT),
        };
        row("serve.port", port, &self.serve_port.source);
        row(
            "serve.open_browser",
            self.serve_open_browser.value.to_string(),
            &self.serve_open_browser.source,
        );
        row(
            "serve.theme",
            quoted(self.serve_theme.value.as_str()),
            &self.serve_theme.source,
        );
        row(
            "serve.tailscale",
            self.serve_tailscale.value.to_string(),
            &self.serve_tailscale.source,
        );
        row(
            "serve.allow_remove",
            self.serve_allow_remove.value.to_string(),
            &self.serve_allow_remove.source,
        );
        row(
            "find.limit",
            self.find_limit.value.to_string(),
            &self.find_limit.source,
        );
        let restic = |s: &Setting<Option<String>>, unset: &str| match &s.value {
            Some(v) => quoted(v),
            None => format!("# unset: restic's environment ({unset})"),
        };
        row(
            "backup.repository",
            restic(&self.backup_repository, "RESTIC_REPOSITORY, ..."),
            &self.backup_repository.source,
        );
        row(
            "backup.password_command",
            restic(
                &self.backup_password_command,
                "RESTIC_PASSWORD_FILE, RESTIC_PASSWORD_COMMAND, ...",
            ),
            &self.backup_password_command.source,
        );
        for (tool, s) in TOOLS.iter().zip(&self.tools) {
            let value = match &s.value {
                Some(p) => quoted(&p.display().to_string()),
                None => match tools::find_in_path(tool.name) {
                    Some(p) => format!("# unset: on PATH, {}", p.display()),
                    None => "# unset: not on PATH".to_string(),
                },
            };
            row(&format!("tools.{}", tool.name), value, &s.source);
        }
        let width = rows.iter().map(|r| r.0.len()).max().unwrap_or(0);
        for (k, v, s) in rows {
            let v = if v.starts_with('#') {
                format!("{v}; {s}")
            } else {
                format!("{v}  # {s}")
            };
            out.push_str(&format!("{k:width$} = {v}\n"));
        }
        out
    }
}

/// `castle config init`: a commented example file at `path`; never replaces
/// one that exists.
pub fn init(path: &Path) -> Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut f = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            bail!("{} already exists; not replacing it", path.display())
        }
        Err(e) => return Err(e).with_context(|| format!("creating {}", path.display())),
    };
    f.write_all(EXAMPLE.as_bytes())
        .and_then(|()| f.sync_all())
        .with_context(|| format!("writing {}", path.display()))?;
    say!("wrote {}", path.display());
    Ok(())
}

/// The file `castle config init` writes: every setting, commented out, at
/// its default.
pub const EXAMPLE: &str = r#"# castle config file. Every setting is optional; the values shown are the
# defaults. Flags and environment variables override what is set here.
# `castle config` shows the settings in effect. See docs/config.md.

# The store. `--store` and CASTLE_STORE override it.
# store = "~/.local/share/castle/store"

[ocr]
# Tesseract languages, as `--ocr-lang deu+eng` would give them.
# languages = ["eng"]
# OCR scans on `castle ingest` without `--ocr` (`--no-ocr` turns it off).
# on_ingest = false
# OCR jobs the web UI (`castle serve`) runs at once, 1 to 4.
# jobs = 1

[serve]
# Port for `castle serve` [default: 8071, or any free port if it is taken].
# port = 8071
# Open the web UI in the default browser (`--no-open`).
# open_browser = true
# The web UI's theme: "system", "light" or "dark". A choice made in the
# UI's header wins in that browser.
# theme = "system"
# Serve the web UI on the tailnet too, through `tailscale serve`
# (`--tailscale`, `--no-tailscale`).
# tailscale = false
# Let the web UI remove files from the store, as `castle remove` does.
# allow_remove = true

[find]
# Results `castle find` shows without `--limit`.
# limit = 50

[backup]
# The restic repository for `castle backup` and `castle restore` (restic's
# --repo): a path or a URL like "sftp:nas:/srv/restic". Unset, restic's own
# environment says (RESTIC_REPOSITORY, ...).
# repository = "/mnt/backup/restic"
# A command printing the repository's password (restic's --password-command).
# Unset, restic's own environment says (RESTIC_PASSWORD_FILE, ...).
# password_command = "pass show restic"

[tools]
# Absolute paths of external tools, used instead of looking them up on PATH.
# pdftotext = "/usr/bin/pdftotext"
# pdfinfo = "/usr/bin/pdfinfo"
# djvutxt = "/usr/bin/djvutxt"
# ffprobe = "/usr/bin/ffprobe"
# ffmpeg = "/usr/bin/ffmpeg"
# pdftoppm = "/usr/bin/pdftoppm"
# tesseract = "/usr/bin/tesseract"
# bsdtar = "/usr/bin/bsdtar"
# restic = "/usr/bin/restic"
"#;

type ErrFn<'a> = dyn Fn(std::ops::Range<usize>, &str, &str) -> anyhow::Error + 'a;

fn type_err(v: &Spanned<DeValue>, key: &str, want: &str, err: &ErrFn) -> anyhow::Error {
    err(
        v.span(),
        key,
        &format!("expected {want}, found {}", v.get_ref().type_str()),
    )
}

fn string<'v>(v: &'v Spanned<DeValue>, key: &str, err: &ErrFn) -> Result<&'v str> {
    v.get_ref()
        .as_str()
        .ok_or_else(|| type_err(v, key, "a string", err))
}

fn boolean(v: &Spanned<DeValue>, key: &str, err: &ErrFn) -> Result<bool> {
    v.get_ref()
        .as_bool()
        .ok_or_else(|| type_err(v, key, "true or false", err))
}

fn integer(v: &Spanned<DeValue>, key: &str, err: &ErrFn) -> Result<i64> {
    let n = v
        .get_ref()
        .as_integer()
        .ok_or_else(|| type_err(v, key, "an integer", err))?;
    i64::from_str_radix(n.as_str(), n.radix())
        .map_err(|_| err(v.span(), key, "number out of range"))
}

/// Tesseract language names: `deu`, `chi_sim`, `script/Latin`.
fn check_lang(l: &str) -> Result<(), String> {
    let ok = !l.is_empty()
        && !l.starts_with(['-', '/'])
        && l.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/'))
        && !l.split('/').any(|part| part.is_empty() || part == "..");
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{l:?} is not a tesseract language name like \"eng\" or \"chi_sim\" \
             (one per string, not joined with +)"
        ))
    }
}

/// A path from the file: a leading `~` is the home directory. It must then
/// be absolute, so it does not depend on the directory castle runs in.
fn expand_path(s: &str, env: &Env) -> Result<PathBuf, String> {
    let path = if s == "~" || s.starts_with("~/") {
        let home = env
            .home
            .as_ref()
            .ok_or_else(|| "starts with ~, but HOME is not set".to_string())?;
        home.join(s.trim_start_matches('~').trim_start_matches('/'))
    } else if s.starts_with('~') {
        return Err(format!("{s:?}: only ~ and ~/ are expanded, not ~user"));
    } else {
        PathBuf::from(s)
    };
    if !path.is_absolute() {
        return Err(format!("{s:?} must be an absolute path (or start with ~/)"));
    }
    Ok(path)
}

/// The 1-based line of byte `at` in `text`.
fn line_of(text: &str, at: usize) -> usize {
    1 + text.as_bytes()[..at.min(text.len())]
        .iter()
        .filter(|b| **b == b'\n')
        .count()
}

/// `s` as a TOML basic string, so `castle config` prints what a file holds.
fn quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Env {
        Env {
            home: Some(PathBuf::from("/home/u")),
            ..Env::default()
        }
    }

    fn parse(text: &str) -> Result<Config> {
        let mut c = Config::defaults(&env());
        c.read(Path::new("/c.toml"), text, &env())?;
        Ok(c)
    }

    fn error(text: &str) -> String {
        format!("{:#}", parse(text).unwrap_err())
    }

    #[test]
    fn defaults() {
        let c = Config::defaults(&env());
        assert_eq!(
            c.store.value,
            Path::new("/home/u/.local/share/castle/store")
        );
        assert_eq!(c.ocr_languages.value, ["eng"]);
        assert!(!c.ocr_on_ingest.value);
        assert_eq!(c.ocr_jobs.value, 1);
        assert_eq!(c.serve_port.value, None);
        assert!(c.serve_open_browser.value);
        assert_eq!(c.serve_theme.value, Theme::System);
        assert!(!c.serve_tailscale.value);
        assert!(c.serve_allow_remove.value);
        assert_eq!(c.find_limit.value, 50);
        assert!(c.tools.iter().all(|t| t.value.is_none()));
        assert_eq!(c.backup_repository.value, None);
        assert_eq!(c.backup_password_command.value, None);
        // An empty file, or the example (all commented out), changes nothing.
        assert_eq!(parse("").unwrap(), c);
        assert_eq!(parse(EXAMPLE).unwrap(), c);
    }

    #[test]
    fn every_setting_is_read() {
        let c = parse(
            "store = \"~/archive\"\n\
             [ocr]\nlanguages = [\"deu\", \"eng\"]\non_ingest = true\njobs = 2\n\
             [serve]\nport = 9000\nopen_browser = false\ntheme = \"dark\"\ntailscale = true\n\
             allow_remove = false\n\
             [find]\nlimit = 10\n\
             [tools]\nffmpeg = \"/opt/bin/ffmpeg\"\ntesseract = \"~/bin/tesseract\"\n\
             [backup]\nrepository = \"sftp:nas:/srv/restic\"\npassword_command = \"pass restic\"\n",
        )
        .unwrap();
        assert_eq!(c.store.value, Path::new("/home/u/archive"));
        assert_eq!(c.store.source, Source::File(1));
        assert_eq!(c.ocr_languages.value, ["deu", "eng"]);
        assert_eq!(c.ocr_languages.source, Source::File(3));
        assert!(c.ocr_on_ingest.value);
        assert_eq!(c.ocr_jobs.value, 2);
        assert_eq!(c.serve_port.value, Some(9000));
        assert!(!c.serve_open_browser.value);
        assert_eq!(c.serve_theme.value, Theme::Dark);
        assert_eq!(c.serve_theme.source, Source::File(9));
        assert!(c.serve_tailscale.value);
        assert_eq!(c.serve_tailscale.source, Source::File(10));
        assert!(!c.serve_allow_remove.value);
        assert_eq!(c.serve_allow_remove.source, Source::File(11));
        assert_eq!(c.find_limit.value, 10);
        let tool = |name: &str| {
            let i = TOOLS.iter().position(|t| t.name == name).unwrap();
            c.tools[i].value.clone()
        };
        assert_eq!(tool("ffmpeg"), Some(PathBuf::from("/opt/bin/ffmpeg")));
        assert_eq!(
            tool("tesseract"),
            Some(PathBuf::from("/home/u/bin/tesseract"))
        );
        assert_eq!(tool("ffprobe"), None);
        assert_eq!(
            c.backup_repository.value.as_deref(),
            Some("sftp:nas:/srv/restic")
        );
        assert_eq!(c.backup_repository.source, Source::File(18));
        assert_eq!(
            c.backup_password_command.value.as_deref(),
            Some("pass restic")
        );
        // A repository at a path may start with ~/.
        let c = parse("[backup]\nrepository = \"~/restic\"\n").unwrap();
        assert_eq!(c.backup_repository.value.as_deref(), Some("/home/u/restic"));
        // Inline tables are tables too.
        let c = parse("serve = { port = 8080 }").unwrap();
        assert_eq!(c.serve_port.value, Some(8080));
        for theme in Theme::ALL {
            let c = parse(&format!("[serve]\ntheme = \"{}\"\n", theme.as_str())).unwrap();
            assert_eq!(c.serve_theme.value, theme);
        }
    }

    #[test]
    fn tilde_expansion() {
        let e = env();
        assert_eq!(expand_path("~", &e).unwrap(), Path::new("/home/u"));
        assert_eq!(expand_path("~/a/b", &e).unwrap(), Path::new("/home/u/a/b"));
        assert_eq!(expand_path("/a/~/b", &e).unwrap(), Path::new("/a/~/b"));
        assert!(expand_path("~other/a", &e).unwrap_err().contains("~user"));
        assert!(expand_path("a/b", &e).unwrap_err().contains("absolute"));
        assert!(
            expand_path("~/a", &Env::default())
                .unwrap_err()
                .contains("HOME")
        );
    }

    #[test]
    fn strict_errors_name_file_line_and_key() {
        for (text, want) in [
            ("[serve]\nprot = 1\n", "/c.toml:2: serve.prot: unknown key"),
            ("stor = \"/s\"\n", "/c.toml:1: stor: unknown key"),
            (
                "\n[replicas]\nnas = 1\n",
                "/c.toml:2: replicas: unknown key",
            ),
            (
                "[serve]\nport = \"80\"\n",
                "/c.toml:2: serve.port: expected an integer, found string",
            ),
            ("[ocr]\njobs = 0\n", "/c.toml:2: ocr.jobs: must be 1 to 4"),
            ("[ocr]\njobs = 5\n", "/c.toml:2: ocr.jobs: must be 1 to 4"),
            (
                "[serve]\nport = 0\n",
                "/c.toml:2: serve.port: must be a port",
            ),
            (
                "[serve]\nport = 70000\n",
                "/c.toml:2: serve.port: must be a port",
            ),
            (
                "[serve]\nopen_browser = 1\n",
                "serve.open_browser: expected true or false",
            ),
            (
                "[serve]\ntheme = \"Dark\"\n",
                "/c.toml:2: serve.theme: must be \"system\", \"light\" or \"dark\"",
            ),
            (
                "[serve]\ntheme = true\n",
                "/c.toml:2: serve.theme: expected a string, found boolean",
            ),
            (
                "[find]\nlimit = -1\n",
                "/c.toml:2: find.limit: must be at least 1",
            ),
            (
                "[find]\n\nlimit = 0\n",
                "/c.toml:3: find.limit: must be at least 1",
            ),
            (
                "[ocr]\nlanguages = \"eng\"\n",
                "ocr.languages: expected an array of strings",
            ),
            (
                "[ocr]\nlanguages = []\n",
                "ocr.languages: must name at least one",
            ),
            (
                "[ocr]\nlanguages = [\"deu+eng\"]\n",
                "/c.toml:2: ocr.languages: \"deu+eng\" is not",
            ),
            (
                "[ocr]\nlanguages = [\"../x\"]\n",
                "ocr.languages: \"../x\" is not",
            ),
            (
                "[ocr]\nlanguages = [1]\n",
                "ocr.languages: expected a string, found integer",
            ),
            (
                "[tools]\nconvert = \"/x\"\n",
                "/c.toml:2: tools.convert: unknown key; [tools] takes pdftotext",
            ),
            (
                "[tools]\nffmpeg = \"ffmpeg\"\n",
                "tools.ffmpeg: \"ffmpeg\" must be an absolute path",
            ),
            (
                "[backup]\nrepo = \"/r\"\n",
                "/c.toml:2: backup.repo: unknown key; [backup] takes repository, password_command",
            ),
            (
                "[backup]\nrepository = \"\"\n",
                "/c.toml:2: backup.repository: must not be empty",
            ),
            (
                "[backup]\npassword_command = \" \"\n",
                "/c.toml:2: backup.password_command: must not be empty",
            ),
            (
                "[backup]\nrepository = 1\n",
                "backup.repository: expected a string, found integer",
            ),
            (
                "store = \"rel\"\n",
                "/c.toml:1: store: \"rel\" must be an absolute path",
            ),
            (
                "ocr = 1\n",
                "/c.toml:1: ocr: expected a table [ocr], found integer",
            ),
            ("[find]\nlimit = 1\nlimit = 2\n", "/c.toml:3:"),
            ("[find\n", "/c.toml:1:"),
        ] {
            let got = error(text);
            assert!(got.contains(want), "{text:?}: {got}");
        }
    }

    #[test]
    fn precedence_flag_env_file_default() {
        let dir = std::env::temp_dir().join(format!("castle-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.toml");
        std::fs::write(&file, "store = \"/from/file\"\n[find]\nlimit = 7\n").unwrap();
        let mut e = env();

        // Default location, missing: all defaults.
        e.xdg_config_home = Some(dir.join("none"));
        let c = Config::load(None, None, &e).unwrap();
        assert_eq!(c.store.source, Source::Default);
        let f = c.file.unwrap();
        assert_eq!(f.path, dir.join("none/castle/config.toml"));
        assert!(!f.exists);

        // CASTLE_CONFIG, then --config, name the file; missing is an error.
        e.castle_config = Some(file.clone());
        let c = Config::load(None, None, &e).unwrap();
        assert_eq!(c.file.as_ref().unwrap().source, Source::Env(ENV));
        assert_eq!(c.store.value, Path::new("/from/file"));
        assert_eq!(c.store.source, Source::File(1));
        assert_eq!(c.find_limit.value, 7);
        let missing = dir.join("missing.toml");
        let c = Config::load(Some(&missing), None, &e);
        assert!(format!("{:#}", c.unwrap_err()).contains("does not exist"));
        e.castle_config = Some(missing);
        assert!(Config::load(None, None, &e).is_err());
        let c = Config::load(Some(&file), None, &e).unwrap();
        assert_eq!(c.file.unwrap().source, Source::Flag("--config"));

        // CASTLE_STORE beats the file; --store beats both.
        e.castle_store = Some(PathBuf::from("/from/env"));
        let c = Config::load(Some(&file), None, &e).unwrap();
        assert_eq!(c.store.value, Path::new("/from/env"));
        assert_eq!(c.store.source, Source::Env("CASTLE_STORE"));
        let c = Config::load(Some(&file), Some(Path::new("/from/flag")), &e).unwrap();
        assert_eq!(c.store.value, Path::new("/from/flag"));
        assert_eq!(c.store.source, Source::Flag("--store"));
        let limit = c.find_limit.clone().flag("--limit", Some(3));
        assert_eq!((limit.value, limit.source), (3, Source::Flag("--limit")));
        assert_eq!(c.find_limit.clone().flag("--limit", None).value, 7);

        // XDG_CONFIG_HOME, else ~/.config.
        let c = Config::load(None, None, &env()).unwrap();
        assert_eq!(
            c.file.unwrap().path,
            Path::new("/home/u/.config/castle/config.toml")
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn empty_variables_are_unset() {
        let e = Env::from_vars(|name| match name {
            "HOME" => Some("/home/u".into()),
            "XDG_CONFIG_HOME" => Some("relative".into()),
            _ => Some("".into()),
        });
        assert_eq!(e.home, Some(PathBuf::from("/home/u")));
        assert_eq!((e.castle_store, e.castle_config), (None, None));
        assert_eq!((e.xdg_config_home, e.xdg_data_home), (None, None));
        let e = Env::from_vars(|name| (name == "CASTLE_STORE").then(|| "/s".into()));
        assert_eq!(e.castle_store, Some(PathBuf::from("/s")));
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_files_are_errors_not_defaults() {
        let dir = std::env::temp_dir().join(format!("castle-config-bad-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("castle")).unwrap();
        let mut e = env();
        e.xdg_config_home = Some(dir.clone());
        // A dangling symlink at the default location.
        std::os::unix::fs::symlink(dir.join("gone"), dir.join("castle/config.toml")).unwrap();
        let err = format!("{:#}", Config::load(None, None, &e).unwrap_err());
        assert!(
            err.contains("symbolic link to a file that does not exist"),
            "{err}"
        );
        // A directory where the file should be.
        let d = dir.join("d.toml");
        std::fs::create_dir(&d).unwrap();
        let err = format!("{:#}", Config::load(Some(&d), None, &e).unwrap_err());
        assert!(err.contains("reading config file"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn tools_must_be_executable_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("castle-config-tools-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let plain = dir.join("plain");
        std::fs::write(&plain, "").unwrap();
        let exe = dir.join("exe");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        for (path, ok) in [
            (&exe, true),
            (&plain, false),
            (&dir, false),
            (&dir.join("none"), false),
        ] {
            let c = parse(&format!(
                "\n[tools]\nffprobe = {:?}\n",
                path.to_str().unwrap()
            ))
            .unwrap();
            match c.check_tools() {
                Ok(()) => assert!(ok, "{}", path.display()),
                Err(e) => {
                    assert!(!ok, "{}", path.display());
                    let e = format!("{e:#}");
                    assert!(
                        e.contains("line 3: tools.ffprobe: ") && e.contains("not an executable"),
                        "{e}"
                    );
                }
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn init_writes_the_example_once() {
        let dir = std::env::temp_dir().join(format!("castle-config-init-{}", std::process::id()));
        let path = dir.join("castle/config.toml");
        init(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), EXAMPLE);
        std::fs::write(&path, "[find]\nlimit = 5\n").unwrap();
        assert!(format!("{:#}", init(&path).unwrap_err()).contains("already exists"));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[find]\nlimit = 5\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn show_says_where_each_value_comes_from() {
        let mut c = parse("[find]\nlimit = 20\n").unwrap();
        c.file = Some(FileInfo {
            path: PathBuf::from("/c.toml"),
            source: Source::Default,
            exists: true,
        });
        let out = c.show();
        assert!(
            out.starts_with("# config file: /c.toml (default)\n"),
            "{out}"
        );
        assert!(
            out.contains("find.limit              = 20  # file, line 2\n"),
            "{out}"
        );
        assert!(
            out.contains("ocr.on_ingest           = false  # default\n"),
            "{out}"
        );
        assert!(
            out.contains("serve.port              = # unset: 8071"),
            "{out}"
        );
        assert!(
            out.contains("serve.theme             = \"system\"  # default\n"),
            "{out}"
        );
        assert!(
            out.contains(
                "backup.repository       = # unset: restic's environment (RESTIC_REPOSITORY, ...); default\n"
            ),
            "{out}"
        );
    }
}
