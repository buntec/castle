//! `castle info` and `/api/info`: what this castle is and how it is set up.
//! The version, the paths it uses, the service's log, and the optional
//! external tools. Paths only: never the config file's contents.

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::Serialize;

use crate::config::{self, Config, FileInfo};
use crate::service;
use crate::store::Store;
use crate::tools::Tool;

/// The git commit built, when built from a git checkout (`build.rs`).
pub const COMMIT: Option<&str> = option_env!("CASTLE_COMMIT");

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
    /// Languages tesseract has data for; None without tesseract.
    pub ocr_languages: Option<Vec<String>>,
}

#[derive(Serialize, Clone, Debug)]
pub struct ConfigFile {
    pub path: String,
    pub exists: bool,
}

/// `castle service`: whether it is installed and where it logs. All None on
/// an OS without one.
#[derive(Serialize, Clone, Debug, Default)]
pub struct ServiceInfo {
    /// None when that cannot be told cheaply.
    pub installed: Option<bool>,
    /// macOS: the file launchd writes the service's output to.
    pub log_file: Option<String>,
    /// Linux: the command that shows its log (journald).
    pub log_command: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct ToolInfo {
    pub name: &'static str,
    pub found: bool,
    pub path: Option<String>,
    /// `config` (the `[tools]` table) or `PATH`; None when not found.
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
    config: Option<FileInfo>,
    /// The tools `[tools]` gives a path for.
    configured: Vec<&'static str>,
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
                .filter(|(_, s)| s.value.is_some())
                .map(|(t, _)| t.name)
                .collect(),
        }
    }

    /// Everything but the OCR languages, which ask tesseract: pass them in.
    pub fn gather(&self, ocr_languages: Option<Vec<String>>) -> Info {
        let store = Store::at(&self.store);
        let service = match service::log() {
            Some(log) => {
                let (log_file, log_command) = match log {
                    service::Log::File(p) => (Some(text(&p)), None),
                    service::Log::Command(c) => (None, Some(c)),
                };
                ServiceInfo {
                    installed: service::installed(),
                    log_file,
                    log_command,
                }
            }
            None => ServiceInfo::default(),
        };
        Info {
            version: env!("CARGO_PKG_VERSION"),
            commit: COMMIT,
            store: text(store.root()),
            store_exists: store.exists(),
            index: text(&store.index_path()),
            config: self.config.as_ref().map(|f| ConfigFile {
                path: text(&f.path),
                exists: f.exists,
            }),
            service,
            tools: config::TOOLS
                .iter()
                .map(|t| tool_info(t, self.configured.contains(&t.name)))
                .collect(),
            ocr_languages,
        }
    }
}

fn tool_info(tool: &Tool, configured: bool) -> ToolInfo {
    let path = tool.path();
    ToolInfo {
        name: tool.name,
        found: path.is_some(),
        path: path.map(text),
        from: path.map(|_| if configured { "config" } else { "PATH" }),
        package: tool.package,
        without: tool.without,
    }
}

fn text(path: &Path) -> String {
    path.display().to_string()
}

/// `castle info [--json]`.
pub fn run(config: &Config, json: bool) -> Result<()> {
    let langs = crate::ocr::installed_languages().ok();
    let info = Setup::of(config).gather(langs);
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
            Some(f) if f.exists => f.path.clone(),
            Some(f) => format!("{} (not found: using defaults)", f.path),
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

    out.push_str("\ntools\n");
    let width = info.tools.iter().map(|t| t.name.len()).max().unwrap_or(0);
    for t in &info.tools {
        let what = match (&t.path, t.from) {
            (Some(p), Some(from)) => format!("{p} (from {from})"),
            _ => format!(
                "missing: install {}; without it: no {}",
                t.package, t.without
            ),
        };
        out.push_str(&format!("  {:width$}  {what}\n", t.name));
    }

    if let Some(langs) = &info.ocr_languages {
        let langs = if langs.is_empty() {
            "none installed".to_string()
        } else {
            langs.join(", ")
        };
        out.push_str(&format!("\nOCR languages: {langs}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(dir: &Path, config_exists: bool, configured: &[&'static str]) -> Setup {
        Setup {
            store: dir.join("store"),
            config: Some(FileInfo {
                path: dir.join("config.toml"),
                source: config::Source::Default,
                exists: config_exists,
            }),
            configured: configured.to_vec(),
        }
    }

    #[test]
    fn reports_version_paths_and_every_tool() {
        let dir = std::env::temp_dir().join(format!("castle-info-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let info = setup(&dir, false, &[]).gather(None);
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
        assert!(!info.store_exists);
        assert!(info.index.starts_with(&info.store), "{info:?}");
        assert!(!info.config.as_ref().unwrap().exists);
        let names: Vec<&str> = info.tools.iter().map(|t| t.name).collect();
        for t in config::TOOLS {
            assert!(names.contains(&t.name), "{} missing", t.name);
        }
        for name in ["tesseract", "pdftoppm", "restic"] {
            assert!(names.contains(&name));
        }
        for t in &info.tools {
            assert_eq!(t.found, t.path.is_some());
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
    fn tools_from_the_config_file_say_so() {
        let found = config::TOOLS.iter().find(|t| t.path().is_some());
        let Some(tool) = found else {
            say!("no optional tool installed; skipping");
            return;
        };
        let dir = std::env::temp_dir();
        let info = setup(&dir, true, &[tool.name]).gather(Some(vec!["eng".into()]));
        let t = info.tools.iter().find(|t| t.name == tool.name).unwrap();
        assert_eq!(t.from, Some("config"));
        let text = summary(&info);
        assert!(text.contains("(from config)"), "{text}");
        assert!(text.contains("OCR languages: eng"), "{text}");
    }

    #[test]
    fn missing_tools_say_what_to_install_and_what_is_lost() {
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
            tools: vec![ToolInfo {
                name: "djvutxt",
                found: false,
                path: None,
                from: None,
                package: "djvulibre",
                without: "text",
            }],
            ocr_languages: None,
        };
        let text = summary(&info);
        assert!(text.starts_with("castle 1.2.3 (commit abc)\n"), "{text}");
        assert!(text.contains("djvutxt  missing: install djvulibre; without it: no text"));
        assert!(text.contains("`journalctl --user -u x` (service not installed)"));
        assert!(text.contains("none (HOME is not set)"));
        assert!(!text.contains("OCR languages"));
        let json = serde_json::to_value(&info).unwrap();
        assert_eq!(json["tools"][0]["from"], serde_json::Value::Null);
        assert_eq!(json["service"]["log_file"], serde_json::Value::Null);
    }
}
