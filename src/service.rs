//! `castle service`: run `castle serve` in the background, started at login,
//! as a per-user launchd agent (macOS) or systemd user unit (Linux).
//!
//! The unit runs `castle serve --service`, which differs from a plain `serve`
//! (see `web::serve`): it never opens a browser, stays on its port (8071 or
//! `serve.port`) or fails, prints no token, and writes its sign-in link to an
//! owner-only file (`link_file`) that `castle service open` reads. The token
//! is new on every start, as for any `serve`.
//!
//! Only what the config file cannot say goes into the unit: `--store` and
//! `--config` when given by flag or environment, `PATH` (launchd's lacks
//! Homebrew, where tools may be) and the XDG directories castle looks in.
//! Everything else is read from the config file at each start.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

/// The launchd label, also the plist's file name.
pub const LABEL: &str = "com.castle.serve";
/// The systemd user unit.
pub const UNIT: &str = "castle-serve.service";

/// Environment variables copied into the unit when set at install.
const ENV_VARS: [&str; 4] = ["PATH", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Os {
    Macos,
    Linux,
}

fn os() -> Result<Os> {
    match std::env::consts::OS {
        "macos" => Ok(Os::Macos),
        "linux" => Ok(Os::Linux),
        other => bail!("castle service supports macOS and Linux, not {other}"),
    }
}

fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .context("HOME is not set")
}

/// An absolute XDG directory from the environment (a relative one counts as
/// unset, as in the XDG spec), else `fallback` under the home directory.
fn xdg_dir(var: &str, fallback: &str) -> Result<PathBuf> {
    match std::env::var_os(var).map(PathBuf::from) {
        Some(p) if p.is_absolute() => Ok(p),
        _ => Ok(home()?.join(fallback)),
    }
}

/// Where the running service keeps its sign-in link:
/// `$XDG_STATE_HOME/castle/serve-url`, else `~/.local/state/castle/serve-url`.
pub fn link_file() -> Result<PathBuf> {
    Ok(xdg_dir("XDG_STATE_HOME", ".local/state")?.join("castle/serve-url"))
}

/// Write the sign-in link for `castle service open`, owner-only, replacing
/// the one of an earlier start at once.
pub fn write_link(path: &Path, url: &str) -> Result<()> {
    let dir = path.parent().context("the link file has no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    crate::store::make_private(dir, 0o700)?;
    let tmp = path.with_extension("tmp");
    crate::store::write_private(&tmp, format!("{url}\n").as_bytes())?;
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

/// What `install` puts in the unit.
struct Spec {
    exe: String,
    /// After the executable.
    args: Vec<String>,
    env: Vec<(String, String)>,
}

fn utf8(what: &str, s: OsString) -> Result<String> {
    s.into_string()
        .map_err(|s| anyhow::anyhow!("{what} is not valid UTF-8: {}", s.to_string_lossy()))
}

fn absolute(p: &Path) -> Result<String> {
    let abs = std::path::absolute(p).with_context(|| format!("resolving {}", p.display()))?;
    utf8("the path", abs.into_os_string())
}

fn spec(store: Option<&Path>, config: Option<&Path>) -> Result<Spec> {
    let exe = std::env::current_exe().context("finding the castle executable")?;
    let exe = absolute(&exe)?;
    let mut args = Vec::new();
    if let Some(s) = store {
        args.extend(["--store".to_string(), absolute(s)?]);
    }
    if let Some(c) = config {
        args.extend(["--config".to_string(), absolute(c)?]);
    }
    args.extend(["serve".to_string(), "--service".to_string()]);
    let mut env = Vec::new();
    for var in ENV_VARS {
        let Some(value) = std::env::var_os(var).filter(|v| !v.is_empty()) else {
            continue;
        };
        if var.starts_with("XDG_") && !Path::new(&value).is_absolute() {
            continue;
        }
        env.push((var.to_string(), utf8(var, value)?));
    }
    Ok(Spec { exe, args, env })
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// The launchd agent: started at load (and so at login), started again after
/// a failure, at most once a minute (a store on a drive not yet mounted), not
/// after it exits cleanly.
fn plist(spec: &Spec, log: &Path) -> String {
    let string = |s: &str| format!("        <string>{}</string>\n", xml_escape(s));
    let argv: String = std::iter::once(spec.exe.as_str())
        .chain(spec.args.iter().map(String::as_str))
        .map(string)
        .collect();
    let env: String = spec
        .env
        .iter()
        .map(|(k, v)| {
            format!(
                "        <key>{}</key>\n        <string>{}</string>\n",
                xml_escape(k),
                xml_escape(v)
            )
        })
        .collect();
    let log = xml_escape(&log.display().to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
{argv}    </array>
    <key>EnvironmentVariables</key>
    <dict>
{env}    </dict>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <dict>
        <key>SuccessfulExit</key>
        <false/>
    </dict>
    <key>ThrottleInterval</key>
    <integer>60</integer>
    <key>ProcessType</key>
    <string>Background</string>
    <key>StandardOutPath</key>
    <string>{log}</string>
    <key>StandardErrorPath</key>
    <string>{log}</string>
</dict>
</plist>
"#
    )
}

/// One word of a systemd command line or `Environment=` assignment, quoted:
/// systemd expands `%` specifiers and `$` variables, and splits at spaces.
fn systemd_quote(s: &str) -> String {
    let escaped = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$")
        .replace('\n', "\\n");
    format!("\"{escaped}\"")
}

/// The systemd user unit: started at login, started again after a failure,
/// giving up after 5 failures within 5 minutes.
fn unit(spec: &Spec) -> String {
    let exec: Vec<String> = std::iter::once(&spec.exe)
        .chain(&spec.args)
        .map(|a| systemd_quote(a))
        .collect();
    let env: String = spec
        .env
        .iter()
        .map(|(k, v)| format!("Environment={}\n", systemd_quote(&format!("{k}={v}"))))
        .collect();
    format!(
        "[Unit]\n\
         Description=castle web UI (castle serve)\n\
         StartLimitIntervalSec=300\n\
         StartLimitBurst=5\n\
         \n\
         [Service]\n\
         ExecStart={}\n\
         {env}\
         Restart=on-failure\n\
         RestartSec=10\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        exec.join(" ")
    )
}

fn plist_path() -> Result<PathBuf> {
    Ok(home()?.join(format!("Library/LaunchAgents/{LABEL}.plist")))
}

fn log_path() -> Result<PathBuf> {
    Ok(home()?.join("Library/Logs/castle/serve.log"))
}

fn unit_path() -> Result<PathBuf> {
    Ok(xdg_dir("XDG_CONFIG_HOME", ".config")?
        .join("systemd/user")
        .join(UNIT))
}

#[cfg(target_os = "macos")]
fn uid() -> u32 {
    // SAFETY: getuid cannot fail and touches no memory of ours.
    unsafe { libc::getuid() }
}

#[cfg(not(target_os = "macos"))]
fn uid() -> u32 {
    unreachable!("launchd is only on macOS")
}

fn launchd_target() -> String {
    format!("gui/{}/{LABEL}", uid())
}

/// Run a service manager command quietly; its error output on failure.
fn run(program: &str, args: &[&str]) -> Result<std::result::Result<(), String>> {
    let out = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("running {program}"))?;
    if out.status.success() {
        Ok(Ok(()))
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Ok(Err(format!("{program} {}: {err}", args.join(" "))))
    }
}

fn must(program: &str, args: &[&str]) -> Result<()> {
    run(program, args)?.map_err(anyhow::Error::msg)
}

/// Write `content` to `path`, creating its directory.
fn write_file(path: &Path, content: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(path, content).with_context(|| format!("writing {}", path.display()))
}

/// `castle service install`: write the unit and (re)start the service, or
/// with `print` only print the unit. `store` and `config` are passed on to
/// `serve` (given by flag or environment, not by the config file).
pub fn install(store: Option<&Path>, config: Option<&Path>, print: bool) -> Result<()> {
    let os = os()?;
    let spec = spec(store, config)?;
    let content = match os {
        Os::Macos => plist(&spec, &log_path()?),
        Os::Linux => unit(&spec),
    };
    if print {
        print!("{content}");
        return Ok(());
    }
    let exe = Path::new(&spec.exe);
    if exe.components().any(|c| c.as_os_str() == "target") || exe.starts_with("/nix/store") {
        say!(
            "warning: {} may go away (a rebuild, a cleanup, an upgrade), and the \
             service with it; install from a castle that stays put",
            spec.exe
        );
    }
    match os {
        Os::Macos => {
            let path = plist_path()?;
            let log = log_path()?;
            let dir = log.parent().expect("the log has a directory");
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
            let target = launchd_target();
            // Replace an earlier install; none is fine.
            let _ = run("launchctl", &["bootout", &target])?;
            write_file(&path, &content)?;
            say!("wrote {}", path.display());
            let _ = run("launchctl", &["enable", &target])?;
            let domain = format!("gui/{}", uid());
            let path_str = path.to_string_lossy();
            // Bootout finishes in the background: bootstrap fails until it has.
            let mut tries = 0;
            loop {
                match run("launchctl", &["bootstrap", &domain, &path_str])? {
                    Ok(()) => break,
                    Err(_) if tries < 10 => {
                        tries += 1;
                        std::thread::sleep(std::time::Duration::from_millis(300));
                    }
                    Err(e) => bail!("{e}"),
                }
            }
            say!(
                "started {LABEL}; it starts at login, logging to {}",
                log.display()
            );
        }
        Os::Linux => {
            let path = unit_path()?;
            write_file(&path, &content)?;
            say!("wrote {}", path.display());
            must("systemctl", &["--user", "daemon-reload"])?;
            must("systemctl", &["--user", "enable", UNIT])?;
            // Restart, not start: an earlier install may be running.
            must("systemctl", &["--user", "restart", UNIT])?;
            say!("started {UNIT}; it starts at login (journalctl --user -u {UNIT})");
        }
    }
    say!("`castle service open` opens the web UI");
    Ok(())
}

/// `castle service uninstall`: stop the service and remove its unit.
pub fn uninstall() -> Result<()> {
    let path = match os()? {
        Os::Macos => {
            let _ = run("launchctl", &["bootout", &launchd_target()])?;
            plist_path()?
        }
        Os::Linux => {
            let _ = run("systemctl", &["--user", "disable", "--now", UNIT])?;
            unit_path()?
        }
    };
    match std::fs::remove_file(&path) {
        Ok(()) => say!("removed {}", path.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            say!("not installed: no {}", path.display());
        }
        Err(e) => return Err(e).with_context(|| format!("removing {}", path.display())),
    }
    if os()? == Os::Linux {
        must("systemctl", &["--user", "daemon-reload"])?;
    }
    let _ = std::fs::remove_file(link_file()?);
    Ok(())
}

/// `castle service restart`, e.g. after an upgrade or a config change.
pub fn restart() -> Result<()> {
    match os()? {
        Os::Macos => must("launchctl", &["kickstart", "-k", &launchd_target()])
            .context("restarting the service; is it installed (`castle service install`)?")?,
        Os::Linux => must("systemctl", &["--user", "restart", UNIT])
            .context("restarting the service; is it installed (`castle service install`)?")?,
    }
    say!("restarted");
    Ok(())
}

/// `castle service status`: the service manager's own report. Exits with its
/// status.
pub fn status() -> Result<()> {
    let status = match os()? {
        Os::Macos => Command::new("launchctl")
            .args(["print", &launchd_target()])
            .status()
            .context("running launchctl")?,
        Os::Linux => Command::new("systemctl")
            .args(["--user", "status", UNIT])
            .status()
            .context("running systemctl")?,
    };
    std::process::exit(status.code().unwrap_or(1));
}

/// The port of a link written by `write_link`.
fn link_port(url: &str) -> Option<u16> {
    let rest = url.strip_prefix("http://127.0.0.1:")?;
    rest.split('/').next()?.parse().ok()
}

/// `castle service open`: open the running service's web UI, signed in.
pub fn open(theme: crate::config::Theme) -> Result<()> {
    let path = link_file()?;
    let not_running = || {
        anyhow::anyhow!(
            "the service is not running (`castle service status` says why; \
             `castle service install` starts it)"
        )
    };
    let url = match std::fs::read_to_string(&path) {
        Ok(s) => s.trim().to_string(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(not_running()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let port = link_port(&url).with_context(|| format!("no link in {}", path.display()))?;
    // A link left by a service that crashed leads nowhere.
    let addr = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, port));
    if std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(2)).is_err() {
        return Err(not_running());
    }
    say!("opening http://127.0.0.1:{port}/");
    crate::web::open_browser(&url, theme)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> Spec {
        Spec {
            exe: "/opt/castle & co/castle".to_string(),
            args: vec![
                "--store".to_string(),
                "/data/my store".to_string(),
                "serve".to_string(),
                "--service".to_string(),
            ],
            env: vec![("PATH".to_string(), "/usr/bin:/opt/100%$x".to_string())],
        }
    }

    #[test]
    fn plist_runs_serve_service() {
        let p = plist(&example(), Path::new("/home/a/serve.log"));
        assert!(p.contains("<string>com.castle.serve</string>"));
        assert!(p.contains("<string>/opt/castle &amp; co/castle</string>"));
        assert!(p.contains(
            "        <string>--store</string>\n        <string>/data/my store</string>\n"
        ));
        assert!(p.contains("<string>serve</string>\n        <string>--service</string>"));
        assert!(p.contains("<key>PATH</key>\n        <string>/usr/bin:/opt/100%$x</string>"));
        assert!(p.contains("<key>SuccessfulExit</key>\n        <false/>"));
        assert!(p.contains("<string>/home/a/serve.log</string>"));
    }

    #[test]
    fn unit_quotes_for_systemd() {
        let u = unit(&example());
        assert!(u.contains(
            "ExecStart=\"/opt/castle & co/castle\" \"--store\" \"/data/my store\" \"serve\" \"--service\"\n"
        ));
        assert!(u.contains("Environment=\"PATH=/usr/bin:/opt/100%%$$x\"\n"));
        assert!(u.contains("Restart=on-failure\n"));
        assert!(u.contains("WantedBy=default.target\n"));
        assert_eq!(systemd_quote(r#"a"b\c"#), r#""a\"b\\c""#);
    }

    #[test]
    fn link_ports() {
        assert_eq!(link_port("http://127.0.0.1:8071/#token=ab"), Some(8071));
        assert_eq!(link_port("http://example.com:8071/"), None);
        assert_eq!(link_port("http://127.0.0.1:x/"), None);
    }

    #[test]
    fn links_are_private() {
        let dir = std::env::temp_dir().join(format!("castle-link-{}", std::process::id()));
        let path = dir.join("castle/serve-url");
        write_link(&path, "http://127.0.0.1:1/#token=a").unwrap();
        write_link(&path, "http://127.0.0.1:2/#token=b").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "http://127.0.0.1:2/#token=b\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().unwrap()), 0o700);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
