//! `castle service`: run `castle serve` in the background, started at login,
//! as a per-user launchd agent (macOS) or systemd user unit (Linux).
//!
//! The unit runs `castle serve --service`, which differs from a plain `serve`
//! (see `web::serve`): it never opens a browser, stays on its port (8071 or
//! `serve.port`) or fails, prints no token, and writes its sign-in link to an
//! owner-only file (`link_file`) that `castle service open` reads. The token
//! in the link is new on every start, as for any `serve`, but the session
//! cookie a browser trades it for holds a secret kept in castle's data
//! directory (`session_file`), so browsers stay signed in across restarts
//! and upgrades. `castle service sign-out` replaces that secret.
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

/// Set in the environment of a service that something else manages: Home
/// Manager's `programs.castle.service` sets it to `home-manager`. `install`
/// and `uninstall` leave such a service alone.
pub const MANAGER_VAR: &str = "CASTLE_SERVICE_MANAGER";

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

/// Where `serve --service` keeps its session secret: `serve-session` in
/// castle's data directory (`$XDG_DATA_HOME/castle`, else
/// `~/.local/share/castle`), next to the tailnet token.
pub fn session_file(data_dir: &Path) -> PathBuf {
    data_dir.join("serve-session")
}

/// `castle service sign-out`: a new session secret, which signs every browser
/// out of the service's web UI. The running service reads it within a second.
pub fn sign_out(data_dir: &Path) -> Result<()> {
    crate::secret::load(&session_file(data_dir), true)?;
    say!(
        "signed every browser out of the service's web UI, also of the running service \
         (within a second, no restart needed); `castle service open` signs a browser in again"
    );
    Ok(())
}

/// Write the sign-in link for `castle service open`, owner-only, replacing
/// the one of an earlier start at once.
pub fn write_link(path: &Path, url: &str) -> Result<()> {
    let dir = path.parent().context("the link file has no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    crate::store::make_private(dir, 0o700)?;
    // Unique: a service stopping may overlap with the next one starting.
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    crate::store::write_private(&tmp, format!("{url}\n").as_bytes())?;
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

/// Remove the link file if it still holds `url`: a service started since
/// (while this one finished its last responses) wrote its own.
pub fn remove_link(path: &Path, url: &str) {
    if std::fs::read_to_string(path).is_ok_and(|s| s.trim() == url) {
        let _ = std::fs::remove_file(path);
    }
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

/// The castle executable as it was run: `current_exe` resolves symlinks on
/// Linux, and a symlink such as `~/.nix-profile/bin/castle` or Homebrew's
/// stays put across upgrades while what it points to does not.
fn invoked_exe() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("finding the castle executable")?;
    let real = std::fs::canonicalize(&exe).ok();
    let arg0 = std::env::args_os().next().map(PathBuf::from);
    let candidate = arg0.and_then(|a| {
        if a.components().count() > 1 {
            std::path::absolute(&a).ok()
        } else {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .filter(|d| d.is_absolute())
                .map(|d| d.join(&a))
                .find(|p| p.is_file())
        }
    });
    Ok(match candidate {
        Some(c) if real.is_some() && std::fs::canonicalize(&c).ok() == real => c,
        _ => exe,
    })
}

fn spec(store: Option<&Path>, config: Option<&Path>) -> Result<Spec> {
    let exe = absolute(&invoked_exe()?)?;
    if exe.contains('$') {
        // systemd cannot run a program whose path has a `$`.
        bail!("the castle executable's path has a `$`: {exe}");
    }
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

/// Seconds launchd and systemd give a stopping service before killing it:
/// enough for OCR jobs to stop (`web::OCR_SHUTDOWN_PATIENCE`).
const EXIT_TIMEOUT_SECS: u64 = 45;
const _: () = assert!(EXIT_TIMEOUT_SECS > crate::web::OCR_SHUTDOWN_PATIENCE.as_secs() + 10);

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
    <key>ExitTimeOut</key>
    <integer>{EXIT_TIMEOUT_SECS}</integer>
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
/// systemd splits at spaces and expands `%` specifiers everywhere, `$`
/// variables only in a command's arguments (`dollars`).
fn systemd_quote(s: &str, dollars: bool) -> String {
    let mut escaped = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('\n', "\\n");
    if dollars {
        escaped = escaped.replace('$', "$$");
    }
    format!("\"{escaped}\"")
}

/// The systemd user unit: started at login, started again after a failure,
/// giving up after 5 failures within 5 minutes.
fn unit(spec: &Spec) -> String {
    // The program itself is never expanded; `spec` refuses a `$` in it.
    let exec: Vec<String> = std::iter::once(systemd_quote(&spec.exe, false))
        .chain(spec.args.iter().map(|a| systemd_quote(a, true)))
        .collect();
    let mut env: String = spec
        .env
        .iter()
        .map(|(k, v)| {
            format!(
                "Environment={}\n",
                systemd_quote(&format!("{k}={v}"), false)
            )
        })
        .collect();
    // An XDG directory not set at install must not come from the user
    // manager's environment (environment.d) either: the service would use
    // another store, config or link file than `install` and `open` do.
    for var in ENV_VARS.iter().filter(|v| v.starts_with("XDG_")) {
        if !spec.env.iter().any(|(k, _)| k == var) {
            env.push_str(&format!("UnsetEnvironment={var}\n"));
        }
    }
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
         TimeoutStopSec={EXIT_TIMEOUT_SECS}\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        exec.join(" ")
    )
}

fn plist_path() -> Result<PathBuf> {
    Ok(home()?.join(format!("Library/LaunchAgents/{LABEL}.plist")))
}

/// The launchd agent's log: its standard output and error.
pub fn log_path() -> Result<PathBuf> {
    Ok(home()?.join("Library/Logs/castle/serve.log"))
}

/// The command that shows the systemd unit's log: it logs to journald.
pub fn journal_command() -> String {
    format!("journalctl --user -u {UNIT}")
}

/// Where the service's log is, for `castle info`.
pub enum Log {
    File(PathBuf),
    Command(String),
}

/// The service's log on this OS; None where there is no service (or no
/// `HOME`).
pub fn log() -> Option<Log> {
    match os().ok()? {
        Os::Macos => log_path().ok().map(Log::File),
        Os::Linux => Some(Log::Command(journal_command())),
    }
}

/// Whether the service is installed: its unit file is there. None if that
/// cannot be told within `timeout` (another OS, no `HOME`, no systemd, a
/// user manager that does not answer).
pub fn installed(timeout: std::time::Duration) -> Option<bool> {
    let path = match os().ok()? {
        Os::Macos => plist_path().ok()?,
        Os::Linux => {
            let systemctl = crate::tools::find_in_path("systemctl")?;
            let mut cmd = Command::new(systemctl);
            cmd.args(["--user", "show-environment"]);
            unit_path_in(&crate::tools::ask(cmd, timeout)?).ok()?
        }
    };
    Some(path.exists())
}

/// Where systemd looks for the unit: under the user manager's
/// `XDG_CONFIG_HOME`, which need not be the shell's, else `~/.config`.
fn unit_path() -> Result<PathBuf> {
    let out = Command::new("systemctl")
        .args(["--user", "show-environment"])
        .output()
        .context("running systemctl")?;
    if !out.status.success() {
        bail!(
            "systemctl --user show-environment: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    unit_path_in(&String::from_utf8_lossy(&out.stdout))
}

/// The unit's path, from `systemctl --user show-environment` output.
fn unit_path_in(manager_env: &str) -> Result<PathBuf> {
    let config_home = match manager_config_home(manager_env)? {
        Some(dir) => dir,
        None => home()?.join(".config"),
    };
    Ok(config_home.join("systemd/user").join(UNIT))
}

/// `XDG_CONFIG_HOME` in `systemctl --user show-environment` output, if set
/// to an absolute path (a relative one counts as unset, as in the XDG spec).
/// systemd quotes values with special characters: `'...'` is undone, other
/// quoting refused rather than misread.
fn manager_config_home(env: &str) -> Result<Option<PathBuf>> {
    let Some(value) = env.lines().find_map(|l| l.strip_prefix("XDG_CONFIG_HOME=")) else {
        return Ok(None);
    };
    let value = match value.strip_prefix('\'') {
        Some(rest) => match rest.strip_suffix('\'') {
            Some(inner) if !inner.contains('\'') => inner,
            _ => bail!("cannot read systemd's XDG_CONFIG_HOME: {value}"),
        },
        None if value.starts_with("$'") || value.contains(['"', '\\']) => {
            bail!("cannot read systemd's XDG_CONFIG_HOME: {value}")
        }
        None => value,
    };
    let path = PathBuf::from(value);
    Ok(path.is_absolute().then_some(path))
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

/// Whether launchd has the agent loaded.
fn launchd_loaded() -> Result<bool> {
    Ok(run("launchctl", &["print", &launchd_target()])?.is_ok())
}

/// Unload the agent if loaded, and wait until it is gone: `bootout` may
/// return before the process has stopped, and a new one cannot be loaded
/// until it has.
fn launchd_unload() -> Result<()> {
    if !launchd_loaded()? {
        return Ok(());
    }
    // An agent stopping meanwhile is fine; one still loaded is checked below.
    let bootout = run("launchctl", &["bootout", &launchd_target()])?;
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(EXIT_TIMEOUT_SECS + 15);
    while launchd_loaded()? {
        if std::time::Instant::now() > deadline {
            bail!(
                "{LABEL} did not stop{}",
                bootout.err().map(|e| format!(" ({e})")).unwrap_or_default()
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    Ok(())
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

/// The unit file, for this OS.
fn unit_file(os: Os) -> Result<PathBuf> {
    match os {
        Os::Macos => plist_path(),
        Os::Linux => unit_path(),
    }
}

/// What manages a unit, by its `MANAGER_VAR`: an `Environment=` line of a
/// systemd unit, or a key of a plist's `EnvironmentVariables`. Not the name
/// anywhere else, say in a path.
fn manager(content: &str) -> Option<String> {
    let systemd = content.lines().find_map(|l| {
        let value = l.trim().strip_prefix("Environment=")?;
        let value = value.strip_prefix('"').unwrap_or(value);
        let rest = value.strip_prefix(MANAGER_VAR)?.strip_prefix('=')?;
        Some(
            rest.split(['"', ' '])
                .next()
                .unwrap_or_default()
                .to_string(),
        )
    });
    let plist = || {
        let (_, rest) = content.split_once(&format!("<key>{MANAGER_VAR}</key>"))?;
        let rest = rest.trim_start().strip_prefix("<string>")?;
        Some(rest.split_once("</string>")?.0.to_string())
    };
    systemd.or_else(plist)
}

/// Refuse to replace or remove a unit that something else (Home Manager)
/// manages, by its `MANAGER_VAR`: it would be put back, or fail to be
/// written (read-only).
fn refuse_managed(path: &Path) -> Result<()> {
    let content = match std::fs::read(path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let Some(manager) = manager(&String::from_utf8_lossy(&content)) else {
        return Ok(());
    };
    let by = match manager.as_str() {
        "home-manager" => "Home Manager (`programs.castle.service`)".to_string(),
        other => other.to_string(),
    };
    bail!(
        "{} is managed by {by}: change it there; `castle service open`, \
         `status` and `restart` work as usual",
        path.display()
    )
}

/// For `install`, before anything else: refuse to replace a unit that Home
/// Manager manages.
pub fn check_unmanaged() -> Result<()> {
    refuse_managed(&unit_file(os()?)?)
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
    let before = read_link()?;
    match os {
        Os::Macos => {
            let path = plist_path()?;
            let log = log_path()?;
            let dir = log.parent().expect("the log has a directory");
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
            let target = launchd_target();
            // Written first: a plist that cannot be written leaves an
            // earlier install running. launchd reads it at `bootstrap`.
            write_file(&path, &content)?;
            say!("wrote {}", path.display());
            // Replace an earlier install, once it has stopped.
            launchd_unload()?;
            let _ = run("launchctl", &["enable", &target])?;
            let domain = format!("gui/{}", uid());
            must(
                "launchctl",
                &["bootstrap", &domain, &path.to_string_lossy()],
            )?;
            say!("started {LABEL}; it starts at login");
        }
        Os::Linux => {
            let path = unit_path()?;
            write_file(&path, &content)?;
            say!("wrote {}", path.display());
            must("systemctl", &["--user", "daemon-reload"])?;
            must("systemctl", &["--user", "enable", UNIT])?;
            systemd_restart()?;
            say!("started {UNIT}; it starts at login");
        }
    }
    wait_ready(before.as_deref(), os)
}

/// Restart the systemd unit, or start it. Forget earlier failures first:
/// after 5 in 5 minutes (a store not mounted yet) systemd refuses even a
/// manual start until then.
fn systemd_restart() -> Result<()> {
    let _ = run("systemctl", &["--user", "reset-failed", UNIT])?;
    must("systemctl", &["--user", "restart", UNIT])
}

/// `castle service uninstall`: stop the service and remove its unit. Keeps
/// the unit if the service could not be stopped, so that it can be tried again.
pub fn uninstall() -> Result<()> {
    let os = os()?;
    let path = unit_file(os)?;
    refuse_managed(&path)?;
    if os == Os::Macos {
        launchd_unload()?;
    }
    if !path.exists() {
        say!("not installed: no {}", path.display());
        return Ok(());
    }
    if os == Os::Linux {
        must("systemctl", &["--user", "disable", "--now", UNIT])?;
    }
    std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
    say!("removed {}", path.display());
    if os == Os::Linux {
        must("systemctl", &["--user", "daemon-reload"])?;
    }
    let _ = std::fs::remove_file(link_file()?);
    Ok(())
}

/// `castle service restart`, e.g. after an upgrade or a config change.
pub fn restart() -> Result<()> {
    let os = os()?;
    let before = read_link()?;
    match os {
        Os::Macos => must("launchctl", &["kickstart", "-k", &launchd_target()]),
        Os::Linux => systemd_restart(),
    }
    .context("restarting the service (`castle service status` shows it)")?;
    say!("restarted");
    wait_ready(before.as_deref(), os)
}

/// How long `install` and `restart` wait for the service to be up.
const READY_PATIENCE: std::time::Duration = std::time::Duration::from_secs(30);

/// The link in the link file, if there is one.
fn read_link() -> Result<Option<String>> {
    let path = link_file()?;
    match std::fs::read_to_string(&path) {
        Ok(s) => Ok(Some(s.trim().to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// The token of a link written by `write_link`.
fn link_token(url: &str) -> Option<&str> {
    url.split_once("#token=").map(|(_, t)| t)
}

/// Whether the server on the link's port takes its token: is the one that
/// wrote it, not another `serve` on that port since (one killed leaves its
/// link behind). Asks the sign-in endpoint, as the browser will.
fn accepts(url: &str) -> bool {
    use std::io::{Read, Write};
    let (Some(port), Some(token)) = (link_port(url), link_token(url)) else {
        return false;
    };
    let timeout = std::time::Duration::from_secs(2);
    let addr = std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = std::net::TcpStream::connect_timeout(&addr, timeout) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let body = serde_json::json!({ "token": token }).to_string();
    let request = format!(
        "POST /api/session HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut response = Vec::new();
    let _ = stream.take(4096).read_to_end(&mut response);
    signed_in(&response)
}

/// Whether an HTTP response to a sign-in says it worked (204).
fn signed_in(response: &[u8]) -> bool {
    let line = response.split(|&b| b == b'\n').next().unwrap_or_default();
    let mut words = line.split(|&b| b == b' ');
    words.next().is_some_and(|v| v.starts_with(b"HTTP/1."))
        && words.next() == Some(b"204".as_slice())
}

/// Wait for the service just started to write its link, other than `before`
/// (each start has a new token), and to take its token, so that
/// `castle service open` right after opens the new one. Not up within
/// `READY_PATIENCE` (rebuilding an index, waiting for an ingest, failing)
/// is said, not an error.
fn wait_ready(before: Option<&str>, os: Os) -> Result<()> {
    let deadline = std::time::Instant::now() + READY_PATIENCE;
    loop {
        if let Some(url) = read_link()?
            && Some(url.as_str()) != before
            && accepts(&url)
        {
            say!("ready: `castle service open` opens the web UI");
            return Ok(());
        }
        if std::time::Instant::now() > deadline {
            let log = match os {
                Os::Macos => log_path()?.display().to_string(),
                Os::Linux => journal_command(),
            };
            say!(
                "still starting after {} s; `castle service status` and the log ({log}) say why",
                READY_PATIENCE.as_secs()
            );
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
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
            "the service is not running, or still starting (`castle service status` \
             says which and why; `castle service restart` starts it again, \
             `castle service install` installs it)"
        )
    };
    let Some(url) = read_link()? else {
        return Err(not_running());
    };
    let port = link_port(&url).with_context(|| format!("no link in {}", path.display()))?;
    // A link left by a service that crashed leads nowhere.
    if !accepts(&url) {
        return Err(not_running());
    }
    say!("opening http://127.0.0.1:{port}/");
    crate::web::open_browser(&url, theme, true)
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
        assert!(p.contains("<key>ExitTimeOut</key>\n    <integer>45</integer>"));
    }

    #[test]
    fn unit_quotes_for_systemd() {
        let u = unit(&example());
        assert!(u.contains(
            "ExecStart=\"/opt/castle & co/castle\" \"--store\" \"/data/my store\" \"serve\" \"--service\"\n"
        ));
        assert!(u.contains("Environment=\"PATH=/usr/bin:/opt/100%%$x\"\n"));
        // Not set at install, so not taken from the user manager either.
        assert!(u.contains("UnsetEnvironment=XDG_DATA_HOME\n"));
        assert!(!u.contains("UnsetEnvironment=PATH"));
        assert!(u.contains("TimeoutStopSec=45\n"));
        assert!(u.contains("Restart=on-failure\n"));
        assert!(u.contains("WantedBy=default.target\n"));
        assert_eq!(systemd_quote(r#"a"b\c"#, false), r#""a\"b\\c""#);
        assert_eq!(systemd_quote("a$b%c", true), r#""a$$b%%c""#);
        assert_eq!(systemd_quote("a$b%c", false), r#""a$b%%c""#);
    }

    #[test]
    fn managed_units() {
        let hm = Some("home-manager".to_string());
        assert_eq!(manager(&unit(&example())), None);
        assert_eq!(manager(&plist(&example(), Path::new("/a.log"))), None);
        // The name elsewhere, say in a path, is not the marker.
        let mut named = example();
        named.args[1] = "/mnt/CASTLE_SERVICE_MANAGER=x/store".to_string();
        named.env[0].1 = "/opt/CASTLE_SERVICE_MANAGER/bin".to_string();
        assert_eq!(manager(&unit(&named)), None);
        assert_eq!(manager(&plist(&named, Path::new("/a.log"))), None);
        // As Home Manager writes them.
        assert_eq!(
            manager("[Service]\nEnvironment=\"CASTLE_SERVICE_MANAGER=home-manager\"\n"),
            hm
        );
        assert_eq!(
            manager("\t\t<key>CASTLE_SERVICE_MANAGER</key>\n\t\t<string>home-manager</string>"),
            hm
        );
        assert_eq!(
            manager("Environment=CASTLE_SERVICE_MANAGER=other\n"),
            Some("other".to_string())
        );
        let dir = std::env::temp_dir().join(format!("castle-managed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(UNIT);
        refuse_managed(&path).unwrap();
        std::fs::write(&path, unit(&example())).unwrap();
        refuse_managed(&path).unwrap();
        std::fs::write(
            &path,
            "Environment=\"CASTLE_SERVICE_MANAGER=home-manager\"\n",
        )
        .unwrap();
        let err = refuse_managed(&path).unwrap_err().to_string();
        assert!(err.contains("programs.castle.service"), "{err}");
        std::fs::write(&path, "Environment=\"CASTLE_SERVICE_MANAGER=other\"\n").unwrap();
        let err = refuse_managed(&path).unwrap_err().to_string();
        assert!(err.contains("managed by other:"), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn manager_config_homes() {
        let env = "HOME=/home/a\nXDG_CONFIG_HOME=/home/a/cfg\n";
        assert_eq!(
            manager_config_home(env).unwrap(),
            Some(PathBuf::from("/home/a/cfg"))
        );
        assert_eq!(
            manager_config_home("XDG_CONFIG_HOME='/home/a/my cfg'\n").unwrap(),
            Some(PathBuf::from("/home/a/my cfg"))
        );
        assert_eq!(manager_config_home("HOME=/home/a\n").unwrap(), None);
        assert_eq!(manager_config_home("XDG_CONFIG_HOME=cfg\n").unwrap(), None);
        assert!(manager_config_home("XDG_CONFIG_HOME=$'/a\\nb'\n").is_err());
    }

    #[test]
    fn sign_in_responses() {
        assert!(signed_in(b"HTTP/1.1 204 No Content\r\n\r\n"));
        assert!(!signed_in(b"HTTP/1.1 401 Unauthorized\r\n\r\n"));
        assert!(!signed_in(b""));
        assert_eq!(link_token("http://127.0.0.1:1/#token=ab"), Some("ab"));
        assert_eq!(link_token("http://127.0.0.1:1/"), None);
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
        // An earlier service stopping leaves the next one's link alone.
        remove_link(&path, "http://127.0.0.1:1/#token=a");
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
        remove_link(&path, "http://127.0.0.1:2/#token=b");
        assert!(!path.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sign_out_replaces_the_session_secret() {
        let dir = crate::store::tests::temp_dir("service-sign-out");
        let data_dir = dir.join("castle");
        let file = session_file(&data_dir);
        assert_eq!(file, data_dir.join("serve-session"));
        // A service's first start creates it, a second keeps it.
        let first = crate::secret::load(&file, false).unwrap();
        assert_eq!(crate::secret::load(&file, false).unwrap(), first);
        sign_out(&data_dir).unwrap();
        let after = std::fs::read_to_string(&file).unwrap();
        assert_ne!(after, first);
        assert_eq!(after.len(), 64);
        assert_eq!(crate::secret::load(&file, false).unwrap(), after);
        #[cfg(unix)]
        assert_eq!(crate::store::tests::mode(&file) & 0o777, 0o600);
        // Without a service ever started, it works too.
        let other = dir.join("other");
        sign_out(&other).unwrap();
        assert!(session_file(&other).exists());
    }
}
