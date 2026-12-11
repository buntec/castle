//! `castle info` and `/api/info`: what this castle is and how it is set up.
//! The version, the paths it uses, the service's log, and the optional
//! external tools. Paths only: never the config file's contents.
//!
//! Everything is looked at afresh each time, as it is now on disk: a tool
//! installed or removed since `castle serve` started shows as it is, without
//! touching the paths the running process has found (`Tool::path`). Probes
//! that run a program (tesseract, systemctl) are cut off after
//! `PROBE_TIMEOUT`, leaving their answer out.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::Result;
use serde::Serialize;

use crate::config::{self, Config, FileInfo};
use crate::service;
use crate::store::Store;
use crate::tools::{self, Tool};

/// The git commit built, when built from a git checkout (`build.rs`).
pub const COMMIT: Option<&str> = option_env!("CASTLE_COMMIT");

/// How long a program asked for part of the report may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// What `castle info` reports, as `--json` prints it and `/api/info` sends it.
#[derive(Serialize, Clone, Debug)]
pub struct Info {
    pub version: &'static str,
    pub commit: Option<&'static str>,
    pub store: String,
    pub store_exists: bool,
    pub index: String,
    /// None if there is no config file to look for (`HOME` is not set).
    pub config: Option<ConfigFile>,
    pub service: ServiceInfo,
    pub tools: Vec<ToolInfo>,
    /// Languages tesseract has data for; None without tesseract, or when it
    /// does not say in time.
    pub ocr_languages: Option<Vec<String>>,
}

#[derive(Serialize, Clone, Debug)]
pub struct ConfigFile {
    pub path: String,
    /// Whether the file is there now.
    pub exists: bool,
    /// Whether this castle read it when it started: for `castle serve`, a
    /// file created or changed since takes a restart.
    pub loaded: bool,
}

/// `castle service`: whether it is installed and where it logs. All None on
/// an OS without one.
#[derive(Serialize, Clone, Debug, Default)]
pub struct ServiceInfo {
    /// None when that cannot be told in time.
    pub installed: Option<bool>,
    /// macOS: the file launchd writes the service's output to.
    pub log_file: Option<String>,
    /// Linux: the command that shows its log (journald).
    pub log_command: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct ToolInfo {
    pub name: &'static str,
    /// An executable file is at `path` now.
    pub found: bool,
    /// Where it was found on PATH, or the path `[tools]` gives (also when
    /// that is not an executable file: then `found` is false).
    pub path: Option<String>,
    /// `config` (the `[tools]` table) or `PATH`; None when not on PATH.
    pub from: Option<&'static str>,
    pub package: &'static str,
    /// What is lost without it.
    pub without: &'static str,
}

/// What `Info` is gathered from, kept by `castle serve` to answer each
/// request afresh.
#[derive(Clone, Debug)]
pub struct Setup {
    store: PathBuf,
    /// `exists`: whether it was read at startup.
    config: Option<FileInfo>,
    /// The paths `[tools]` gives, by tool name.
    configured: Vec<(&'static str, PathBuf)>,
}

impl Setup {
    /// Only the store: no config file, no tools set in one.
    pub fn bare(store: PathBuf) -> Setup {
        Setup {
            store,
            config: None,
            configured: Vec::new(),
        }
    }

    pub fn of(config: &Config) -> Setup {
        Setup {
            store: config.store.value.clone(),
            config: config.file.clone(),
            configured: config::TOOLS
                .iter()
                .zip(&config.tools)
                .filter_map(|(t, s)| Some((t.name, s.value.clone()?)))
                .collect(),
        }
    }

    /// The report, as things are now. Runs tesseract and (on Linux)
    /// systemctl, each for at most `PROBE_TIMEOUT`.
    pub fn gather(&self) -> Info {
        let store = Store::at(&self.store);
        let service = match service::log() {
            Some(log) => {
                let (log_file, log_command) = match log {
                    service::Log::File(p) => (Some(text(&p)), None),
                    service::Log::Command(c) => (None, Some(c)),
                };
                ServiceInfo {
                    installed: service::installed(PROBE_TIMEOUT),
                    log_file,
                    log_command,
                }
            }
            None => ServiceInfo::default(),
        };
        let tools: Vec<ToolInfo> = config::TOOLS.iter().map(|t| self.probe(t)).collect();
        let ocr_languages = tools
            .iter()
            .find(|t| t.name == tools::TESSERACT.name && t.found)
            .and_then(|t| ocr_languages(Path::new(t.path.as_deref()?)));
        Info {
            version: env!("CARGO_PKG_VERSION"),
            commit: COMMIT,
            store: text(store.root()),
            store_exists: store.exists(),
            index: text(&store.index_path()),
            config: self.config.as_ref().map(|f| ConfigFile {
                path: text(&f.path),
                exists: f.path.is_file(),
                loaded: f.exists,
            }),
            service,
            tools,
            ocr_languages,
        }
    }

    /// Where `tool` is now: the path `[tools]` gives, else on PATH. Looked
    /// up afresh, not with `Tool::path`, which keeps what it found first.
    fn probe(&self, tool: &Tool) -> ToolInfo {
        let (path, from, found) = match self.configured.iter().find(|(n, _)| *n == tool.name) {
            Some((_, p)) => (Some(p.clone()), Some("config"), tools::is_executable(p)),
            None => match tools::find_in_path(tool.name) {
                Some(p) => (Some(p), Some("PATH"), true),
                None => (None, None, false),
            },
        };
        ToolInfo {
            name: tool.name,
            found,
            path: path.as_deref().map(text),
            from,
            package: tool.package,
            without: tool.without,
        }
    }
}

/// The languages `tesseract` has data for, sorted; None if it fails or
/// takes longer than `PROBE_TIMEOUT`.
fn ocr_languages(tesseract: &Path) -> Option<Vec<String>> {
    let mut cmd = Command::new(tesseract);
    cmd.arg("--list-langs");
    let out = tools::ask(cmd, PROBE_TIMEOUT)?;
    let mut langs = crate::ocr::parse_langs(&out);
    langs.sort();
    Some(langs)
}

fn text(path: &Path) -> String {
    path.display().to_string()
}

/// `castle info [--json]`.
pub fn run(config: &Config, json: bool) -> Result<()> {
    let info = Setup::of(config).gather();
    if json {
        crate::query::print_json(&info)
    } else {
        print!("{}", summary(&info));
        Ok(())
    }
}

/// The readable summary `castle info` prints.
pub fn summary(info: &Info) -> String {
    let mut out = format!("castle {}", info.version);
    if let Some(c) = info.commit {
        out.push_str(&format!(" (commit {c})"));
    }
    out.push_str("\n\n");

    let mut rows: Vec<(&str, String)> = Vec::new();
    let store_note = if info.store_exists {
        ""
    } else {
        " (not there yet: `castle ingest` creates it)"
    };
    rows.push(("store", format!("{}{store_note}", info.store)));
    rows.push(("index", info.index.clone()));
    rows.push((
        "config",
        match &info.config {
            Some(f) => format!("{}{}", f.path, config_note(f)),
            None => "none (HOME is not set)".to_string(),
        },
    ));
    let installed = match info.service.installed {
        Some(true) => " (service installed)",
        Some(false) => " (service not installed)",
        None => "",
    };
    if let Some(f) = &info.service.log_file {
        rows.push(("service log", format!("{f}{installed}")));
    } else if let Some(c) = &info.service.log_command {
        rows.push(("service log", format!("`{c}`{installed}")));
    }
    let width = rows.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
    for (k, v) in rows {
        out.push_str(&format!("{k:width$}  {v}\n"));
    }

    out.push('\n');
    let mut table: Vec<[String; 5]> = vec![[
        "tool".into(),
        "status".into(),
        "package".into(),
        "lost without it".into(),
        "path".into(),
    ]];
    for t in &info.tools {
        let path = match (&t.path, t.from) {
            (Some(p), Some("config")) if !t.found => {
                format!("{p} (from config: not an executable file)")
            }
            (Some(p), Some(from)) => format!("{p} (from {from})"),
            _ => String::new(),
        };
        let status = if t.found { "found" } else { "missing" };
        table.push([
            t.name.into(),
            status.into(),
            t.package.into(),
            t.without.into(),
            path,
        ]);
    }
    let widths: Vec<usize> = (0..4)
        .map(|i| {
            table
                .iter()
                .map(|r| r[i].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    for row in &table {
        let mut line = String::new();
        for (i, cell) in row.iter().enumerate() {
            match widths.get(i) {
                Some(w) => line.push_str(&format!("{cell:w$}  ")),
                None => line.push_str(cell),
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }

    let has_tesseract = info
        .tools
        .iter()
        .any(|t| t.name == tools::TESSERACT.name && t.found);
    let langs = match &info.ocr_languages {
        Some(l) if l.is_empty() => Some("none installed".to_string()),
        Some(l) => Some(l.join(", ")),
        None if has_tesseract => Some(format!(
            "unknown: `tesseract --list-langs` failed or took over {} s",
            PROBE_TIMEOUT.as_secs()
        )),
        None => None,
    };
    if let Some(langs) = langs {
        out.push_str(&format!("\nOCR languages: {langs}\n"));
    }
    out
}

/// After the config file's path: whether it is there, and whether what is
/// there now is what was read at startup.
fn config_note(f: &ConfigFile) -> &'static str {
    match (f.exists, f.loaded) {
        (true, true) => "",
        (false, false) => " (not found: using defaults)",
        (true, false) => " (created since castle started: a restart reads it)",
        (false, true) => " (removed since castle started: its settings stay until a restart)",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("castle-info-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn setup(dir: &Path, loaded: bool, configured: &[(&'static str, PathBuf)]) -> Setup {
        Setup {
            store: dir.join("store"),
            config: Some(FileInfo {
                path: dir.join("config.toml"),
                source: config::Source::Default,
                exists: loaded,
            }),
            configured: configured.to_vec(),
        }
    }

    #[test]
    fn reports_version_paths_and_every_tool() {
        let dir = dir("all");
        let info = setup(&dir, false, &[]).gather();
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
        assert!(!info.store_exists);
        assert!(info.index.starts_with(&info.store), "{info:?}");
        let config = info.config.as_ref().unwrap();
        assert!(!config.exists && !config.loaded);
        let names: Vec<&str> = info.tools.iter().map(|t| t.name).collect();
        let all: Vec<&str> = config::TOOLS.iter().map(|t| t.name).collect();
        assert_eq!(names, all);
        for name in ["tesseract", "pdftoppm", "restic"] {
            assert!(names.contains(&name));
        }
        for t in &info.tools {
            assert_eq!(t.found, t.path.is_some(), "{t:?}");
            assert_eq!(t.found, t.from == Some("PATH"), "{t:?}");
        }
        let text = summary(&info);
        assert!(text.starts_with(&format!("castle {}", info.version)));
        assert!(text.contains("not found: using defaults"), "{text}");
        assert!(text.contains("castle ingest"), "{text}");
        assert!(text.contains("restic"), "{text}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tools_and_the_config_file_are_looked_at_afresh() {
        let dir = dir("fresh");
        let tool = dir.join("bsdtar");
        let s = setup(&dir, false, &[("bsdtar", tool.clone())]);
        let bsdtar = |info: &Info| info.tools.iter().find(|t| t.name == "bsdtar").cloned();

        // Configured, but not there: missing, with the path it should be at.
        let info = s.gather();
        let t = bsdtar(&info).unwrap();
        assert!(!t.found);
        assert_eq!(t.path.as_deref(), Some(text(&tool).as_str()));
        assert_eq!(t.from, Some("config"));
        let out = summary(&info);
        assert!(
            out.contains("(from config: not an executable file)"),
            "{out}"
        );

        // Installed later, the config file written later: both seen.
        crate::test_script::write_script(&tool, "#!/bin/sh\n");
        std::fs::write(dir.join("config.toml"), "").unwrap();
        let info = s.gather();
        assert!(bsdtar(&info).unwrap().found);
        let config = info.config.as_ref().unwrap();
        assert!(config.exists && !config.loaded);
        assert!(summary(&info).contains("a restart reads it"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_tesseract_that_hangs_leaves_out_the_languages() {
        let dir = dir("slow");
        let tesseract = dir.join("tesseract");
        // Not `exec`: the shell's child keeps the pipe open past the timeout.
        crate::test_script::write_script(&tesseract, "#!/bin/sh\nsleep 30\n");
        let s = setup(&dir, true, &[("tesseract", tesseract)]);
        let start = std::time::Instant::now();
        let info = s.gather();
        assert!(start.elapsed() < PROBE_TIMEOUT + Duration::from_secs(5));
        assert!(info.ocr_languages.is_none());
        assert!(info.tools.iter().any(|t| t.name == "tesseract" && t.found));
        let out = summary(&info);
        assert!(out.contains("OCR languages: unknown"), "{out}");

        let quick = dir.join("quick");
        std::fs::create_dir_all(&quick).unwrap();
        let tesseract = quick.join("tesseract");
        crate::test_script::write_script(
            &tesseract,
            "#!/bin/sh\nprintf 'List of available languages (3):\\neng\\nosd\\ndeu\\n'\n",
        );
        let info = setup(&dir, true, &[("tesseract", tesseract)]).gather();
        assert_eq!(info.ocr_languages, Some(vec!["deu".into(), "eng".into()]));
        assert!(summary(&info).contains("OCR languages: deu, eng"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn every_tool_says_its_package_and_what_is_lost() {
        let info = Info {
            version: "1.2.3",
            commit: Some("abc"),
            store: "/s".into(),
            store_exists: true,
            index: "/s/index.sqlite".into(),
            config: None,
            service: ServiceInfo {
                installed: Some(false),
                log_file: None,
                log_command: Some("journalctl --user -u x".into()),
            },
            tools: vec![
                ToolInfo {
                    name: "djvutxt",
                    found: false,
                    path: None,
                    from: None,
                    package: "djvulibre",
                    without: "text",
                },
                ToolInfo {
                    name: "bsdtar",
                    found: true,
                    path: Some("/bin/bsdtar".into()),
                    from: Some("PATH"),
                    package: "libarchive",
                    without: "comic metadata",
                },
            ],
            ocr_languages: None,
        };
        let text = summary(&info);
        assert!(text.starts_with("castle 1.2.3 (commit abc)\n"), "{text}");
        assert!(
            text.contains("tool     status   package     lost without it  path\n"),
            "{text}"
        );
        assert!(
            text.contains("djvutxt  missing  djvulibre   text\n"),
            "{text}"
        );
        assert!(
            text.contains(
                "bsdtar   found    libarchive  comic metadata   /bin/bsdtar (from PATH)\n"
            ),
            "{text}"
        );
        assert!(text.contains("`journalctl --user -u x` (service not installed)"));
        assert!(text.contains("none (HOME is not set)"));
        assert!(!text.contains("OCR languages"));
        let json = serde_json::to_value(&info).unwrap();
        assert_eq!(json["tools"][0]["from"], serde_json::Value::Null);
        assert_eq!(json["service"]["log_file"], serde_json::Value::Null);
    }
}
