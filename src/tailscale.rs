//! `serve --tailscale`: the web UI on the tailnet, over HTTPS, through
//! `tailscale serve`. Tailscale terminates TLS and forwards requests for
//! `https://<machine>.<tailnet>.ts.net:<port>` to a second listener of
//! `serve`'s, on 127.0.0.1. Everything arriving there needs the tailnet login
//! (see `web.rs`); telling the two apart by listener means no forwarded
//! header has to be trusted.
//!
//! A device signs in with a one-time code from a device already signed in
//! (a QR code or typed), which it trades for a cookie holding the tailnet
//! token. The token is kept in castle's data directory, so devices stay signed
//! in across restarts. `castle serve --tailscale-reset` replaces it; running
//! servers read it again within a second, which signs every device out.
//!
//! The Serve config is machine-wide. castle never replaces another route on
//! its port, and removes only the route it created. Each route it creates is
//! recorded in `tailscale-routes/<port>` in the data directory: a route that
//! a castle left behind (killed before it could remove it) is recognized there
//! and replaced. Only one castle can listen on a port, so a recorded route on
//! its own port is never that of a castle still running. Routes left on other
//! ports (`serve.port` or the default changed since) are removed once castle is
//! on the tailnet, each while castle holds its port, for the same reason.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::watch;

use crate::secret::Kept;

/// The tailscale CLI: on PATH, or the one inside the macOS app.
#[cfg(target_os = "macos")]
const PROGRAMS: &[&str] = &[
    "tailscale",
    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
];
#[cfg(not(target_os = "macos"))]
const PROGRAMS: &[&str] = &["tailscale"];

/// How long one `tailscale` command may take.
const TIMEOUT: Duration = Duration::from_secs(10);
/// How soon to try again after a failure.
const RETRY: Duration = Duration::from_secs(10);
/// While serving, how often to check that the route is still there.
const CHECK: Duration = Duration::from_secs(30);

/// How long a one-time code works, and how many may wait at once.
pub const CODE_TTL: Duration = Duration::from_secs(120);
const MAX_CODES: usize = 16;
/// Crockford's base32: no I, L, O or U, which are easily misread. Ten
/// characters (50 bits) are plenty for a code that works once, briefly.
const CODE_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CODE_LEN: usize = 10;

const TOKEN_FILE: &str = "tailnet-token";
const ROUTES_DIR: &str = "tailscale-routes";

/// Whether the UI is on the tailnet yet, as the UI shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum Status {
    Starting,
    Serving {
        url: String,
    },
    /// The last attempt failed; castle keeps trying.
    Error {
        message: String,
    },
}

/// `tailscale status --json`, as far as castle reads it.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct TailscaleStatus {
    backend_state: String,
    #[serde(rename = "Self")]
    node: Option<Node>,
    cert_domains: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct Node {
    #[serde(rename = "DNSName")]
    dns_name: String,
}

/// `tailscale serve status --json`, as far as castle reads it.
#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ServeConfig {
    #[serde(rename = "TCP", default)]
    tcp: HashMap<String, TcpHandler>,
    #[serde(default)]
    web: HashMap<String, WebConfig>,
    /// Routes of `tailscale serve` commands running in the foreground.
    #[serde(default)]
    foreground: HashMap<String, ServeConfig>,
    /// The `host:port`s Funnel serves to the public internet.
    #[serde(default)]
    allow_funnel: HashMap<String, bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct TcpHandler {
    #[serde(rename = "HTTP", default)]
    http: bool,
    #[serde(rename = "TCPForward")]
    tcp_forward: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct WebConfig {
    #[serde(default)]
    handlers: HashMap<String, Handler>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Handler {
    proxy: Option<String>,
    path: Option<String>,
}

/// What the HTTPS root of `host:port` serves.
#[derive(Debug, PartialEq)]
enum Route {
    Free,
    /// A background proxy to this target.
    Proxy(String),
    /// Something castle must leave alone, described.
    Taken(String),
}

/// Whether Funnel serves `host:port` to the public internet: castle must
/// never be there, whatever serves the port now.
fn funneled(config: &ServeConfig, host: &str, port: u16) -> bool {
    let at = format!("{host}:{port}");
    std::iter::once(config)
        .chain(config.foreground.values())
        .flat_map(|c| &c.allow_funnel)
        .any(|(key, on)| *on && key.eq_ignore_ascii_case(&at))
}

/// The background proxy at the root of `host:port`, if any.
fn root_proxy(config: &ServeConfig, host: &str, port: u16) -> Option<String> {
    let at = format!("{host}:{port}");
    config
        .web
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(&at))
        .and_then(|(_, web)| web.handlers.get("/"))
        .and_then(|h| h.proxy.clone())
}

/// What `host:port` serves. castle shares it with nothing: another handler
/// on the port, even below the root, would share castle's origin (and see
/// its cookie), or shadow its paths.
fn route(config: &ServeConfig, host: &str, port: u16) -> Route {
    if funneled(config, host, port) {
        return Route::Taken("Funnel, to the public internet".into());
    }
    let background = std::iter::once((config, false));
    let foreground = config.foreground.values().map(|c| (c, true));
    for (config, foreground) in background.chain(foreground) {
        if let Some(tcp) = config.tcp.get(&port.to_string()) {
            if let Some(target) = &tcp.tcp_forward {
                return Route::Taken(format!("a TCP forward to {target}"));
            }
            if tcp.http {
                return Route::Taken("plain HTTP".into());
            }
        }
        let web = config
            .web
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(&format!("{host}:{port}")));
        let Some((_, web)) = web else {
            continue;
        };
        let mut others: Vec<&str> = web
            .handlers
            .keys()
            .map(String::as_str)
            .filter(|p| *p != "/")
            .collect();
        if !others.is_empty() {
            others.sort_unstable();
            return Route::Taken(format!("other paths ({})", others.join(", ")));
        }
        let Some(root) = web.handlers.get("/") else {
            continue;
        };
        return match (&root.proxy, &root.path) {
            // A foreground route ends with its command: never castle's.
            (Some(target), _) if !foreground => Route::Proxy(target.clone()),
            (Some(target), _) => Route::Taken(format!("a proxy to {target}")),
            (None, Some(path)) => Route::Taken(format!("files from {path}")),
            (None, None) => Route::Taken("text".into()),
        };
    }
    Route::Free
}

/// The machine's tailnet name and the UI's URL on `port`, from
/// `tailscale status --json`.
fn tailnet_url(status: &[u8], port: u16) -> Result<(String, String), String> {
    let status: TailscaleStatus =
        serde_json::from_slice(status).map_err(|e| format!("unexpected tailscale status: {e}"))?;
    if status.backend_state != "Running" {
        return Err(format!("Tailscale is {}", status.backend_state));
    }
    let name = status
        .node
        .map(|n| n.dns_name.trim_end_matches('.').to_ascii_lowercase())
        .filter(|n| !n.is_empty())
        .ok_or("this machine has no tailnet name: enable MagicDNS for the tailnet")?;
    if !status
        .cert_domains
        .unwrap_or_default()
        .iter()
        .any(|d| d.eq_ignore_ascii_case(&name))
    {
        return Err(
            "enable HTTPS certificates for the tailnet: https://tailscale.com/kb/1153/enabling-https"
                .into(),
        );
    }
    let url = if port == 443 {
        format!("https://{name}")
    } else {
        format!("https://{name}:{port}")
    };
    Ok((name, url))
}

/// The UI on the tailnet: its route, its login and its one-time codes.
pub struct Tailnet {
    /// The tailnet's HTTPS port: the same as `serve`'s on 127.0.0.1.
    port: u16,
    /// Where `tailscale serve` forwards to: the tailnet listener.
    proxy: String,
    /// `tailnet-token` in the data directory.
    token: Kept,
    cookie: String,
    programs: Vec<PathBuf>,
    /// `tailscale-routes/<port>`, the record of the route castle created.
    record: PathBuf,
    status: watch::Sender<Status>,
    /// The tailnet name, once known; requests must name it.
    host: Mutex<Option<String>>,
    codes: Mutex<HashMap<String, Instant>>,
    route: tokio::sync::Mutex<RouteState>,
}

#[derive(Default)]
struct RouteState {
    /// castle created the route it serves on.
    owned: bool,
    stopped: bool,
}

impl Tailnet {
    /// For `port`, forwarding to `target` on 127.0.0.1, with the token kept
    /// in `data_dir`.
    pub fn new(data_dir: &Path, port: u16, target: u16, token: String) -> Tailnet {
        let programs = PROGRAMS.iter().map(PathBuf::from).collect();
        Tailnet::with_programs(data_dir, port, target, token, programs)
    }

    fn with_programs(
        data_dir: &Path,
        port: u16,
        target: u16,
        token: String,
        programs: Vec<PathBuf>,
    ) -> Tailnet {
        Tailnet {
            port,
            proxy: format!("http://127.0.0.1:{target}"),
            token: Kept::new(data_dir.join(TOKEN_FILE), token),
            // `__Host-`: the browser takes it only from HTTPS, for the whole
            // host and path `/`, so no other path or plain-HTTP service on
            // the host can set one that shadows it.
            cookie: format!("__Host-castle_tailnet_{port}"),
            programs,
            record: data_dir.join(ROUTES_DIR).join(port.to_string()),
            status: watch::Sender::new(Status::Starting),
            host: Mutex::new(None),
            codes: Mutex::new(HashMap::new()),
            route: tokio::sync::Mutex::new(RouteState::default()),
        }
    }

    /// Serving on `host:port`, for tests of the listener.
    #[cfg(test)]
    pub fn serving_for_tests(host: &str, port: u16, token: &str) -> Tailnet {
        let t =
            Tailnet::with_programs(Path::new("/nonexistent"), port, 1, token.into(), Vec::new());
        *t.host.lock().unwrap() = Some(host.into());
        t.report(Status::Serving {
            url: format!("https://{host}:{port}"),
        });
        t
    }

    /// The token a signed-in browser's cookie holds: the one in the file,
    /// read again within a second, so a reset signs every device out of a
    /// running server too.
    pub fn token(&self) -> String {
        self.token.get()
    }

    /// The token in the file now, for a new cookie: never one just reset.
    pub fn fresh_token(&self) -> String {
        self.token.fresh()
    }

    /// The session cookie's name: per port, as cookies are shared between
    /// ports of one host.
    pub fn cookie(&self) -> &str {
        &self.cookie
    }

    pub fn status(&self) -> Status {
        self.status.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Status> {
        self.status.subscribe()
    }

    /// Whether `host` (a Host header) names this machine on the tailnet.
    pub fn is_own_host(&self, host: &str) -> bool {
        let Some(name) = self.host.lock().unwrap().clone() else {
            return false;
        };
        let host = host.to_ascii_lowercase();
        host == format!("{name}:{}", self.port) || (self.port == 443 && host == name)
    }

    /// Whether `origin` (an Origin header) is the UI's on the tailnet.
    /// Browsers leave out the default port, 443.
    pub fn is_own_origin(&self, origin: &str) -> bool {
        let Some(name) = self.host.lock().unwrap().clone() else {
            return false;
        };
        let origin = origin.to_ascii_lowercase();
        origin == format!("https://{name}:{}", self.port)
            || (self.port == 443 && origin == format!("https://{name}"))
    }

    /// A new one-time code, as typed (no dashes).
    pub fn create_code(&self) -> Result<String, String> {
        let mut codes = self.codes.lock().unwrap();
        let now = Instant::now();
        codes.retain(|_, expires| *expires > now);
        if codes.len() >= MAX_CODES {
            return Err("too many codes wait to be used; try again in two minutes".into());
        }
        let mut bytes = [0u8; CODE_LEN];
        getrandom::fill(&mut bytes).map_err(|e| format!("no random numbers: {e}"))?;
        let code: String = bytes
            .iter()
            .map(|b| CODE_ALPHABET[usize::from(b & 31)] as char)
            .collect();
        codes.insert(code.clone(), now + CODE_TTL);
        Ok(code)
    }

    /// Use up `code`; whether it was valid. Case, spaces and dashes do not
    /// matter, and misread letters count as the digits they look like.
    pub fn redeem_code(&self, code: &str) -> bool {
        // Far longer than any code: not worth normalizing.
        if code.len() > 4 * CODE_LEN {
            return false;
        }
        let code = normalize_code(code);
        let mut codes = self.codes.lock().unwrap();
        codes
            .remove(&code)
            .is_some_and(|expires| expires > Instant::now())
    }

    /// Run `tailscale` with `args`; its stdout, or why it failed.
    async fn cli(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        for program in &self.programs {
            let mut command = Command::new(program);
            command
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            let mut child = match command.spawn() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("running {}: {e}", program.display())),
                Ok(child) => child,
            };
            let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
            // Read as it comes, so a command that times out still says why:
            // `serve` waits after printing where to enable Serve.
            let run = async {
                let (out, err) = (child.stdout.take(), child.stderr.take());
                let (_, _, status) = tokio::join!(
                    async {
                        if let Some(mut out) = out {
                            out.read_to_end(&mut stdout).await.ok();
                        }
                    },
                    async {
                        if let Some(mut err) = err {
                            err.read_to_end(&mut stderr).await.ok();
                        }
                    },
                    child.wait(),
                );
                status
            };
            let status = tokio::time::timeout(TIMEOUT, run).await;
            let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
            let said = [text(&stderr), text(&stdout)]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            let command = format!("`tailscale {}`", args.join(" "));
            return match status {
                Err(_) if said.is_empty() => Err(format!("{command} timed out")),
                Err(_) => Err(format!("{command} timed out: {said}")),
                Ok(Err(e)) => Err(format!("{command}: {e}")),
                Ok(Ok(s)) if s.success() => Ok(stdout),
                Ok(Ok(_)) if said.is_empty() => Err(format!("{command} failed")),
                Ok(Ok(_)) => Err(format!("{command} failed: {said}")),
            };
        }
        Err("the tailscale command is not installed".into())
    }

    async fn serve_config(&self) -> Result<ServeConfig, String> {
        let out = self.cli(&["serve", "status", "--json"]).await?;
        if out.trim_ascii().is_empty() {
            return Ok(ServeConfig::default());
        }
        serde_json::from_slice(&out).map_err(|e| format!("unexpected serve status: {e}"))
    }

    /// Remove the root handler on `port`: without `--set-path`, `off`
    /// would remove other handlers on it too.
    async fn off(&self, port: u16) -> Result<(), String> {
        let port = format!("--https={port}");
        self.cli(&["serve", &port, "--set-path=/", "off"])
            .await
            .map(drop)
    }

    fn recorded(&self) -> Option<String> {
        read_record(&self.record)
    }

    /// The routes recorded on other ports: port, record and target.
    fn recorded_elsewhere(&self) -> Vec<(u16, PathBuf, String)> {
        let Some(Ok(entries)) = self.record.parent().map(std::fs::read_dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let port: u16 = entry.file_name().to_str()?.parse().ok()?;
                let target = read_record(&entry.path())?;
                (port != self.port).then_some((port, entry.path(), target))
            })
            .collect()
    }

    /// Remove the routes that killed castles left on other ports. Only a
    /// route that still goes where its record says, and only while holding its
    /// port on 127.0.0.1, where a castle still running would listen. A port in
    /// use, by a castle or not, is left as it is.
    async fn remove_left_behind(&self) {
        // `stop` waits for this: changes to the Serve config must not overlap.
        let state = self.route.lock().await;
        if state.stopped {
            return;
        }
        let Some(host) = self.host.lock().unwrap().clone() else {
            return;
        };
        // Records first, then the config: a record unchanged once the port is
        // held means that no castle started there in between.
        let records = self.recorded_elsewhere();
        if records.is_empty() {
            return;
        }
        let config = match self.serve_config().await {
            Ok(config) => config,
            Err(e) => {
                say!("warning: could not check for tailscale serve routes left behind: {e}");
                return;
            }
        };
        for (port, record, target) in records {
            let Ok(_held) = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)) else {
                continue;
            };
            if read_record(&record).as_ref() != Some(&target) {
                continue;
            }
            if root_proxy(&config, &host, port).as_ref() == Some(&target) {
                if let Err(e) = self.off(port).await {
                    say!(
                        "warning: could not remove the tailscale serve route left on port {port}: {e}"
                    );
                    continue;
                }
                say!("removed the tailscale serve route an earlier castle left on port {port}");
            }
            // Removed now, or gone or replaced since: nothing of castle's.
            if let Err(e) = std::fs::remove_file(&record) {
                say!("warning: could not remove {}: {e}", record.display());
            }
        }
    }

    fn set_record(&self, proxy: Option<&str>) {
        let write = || -> std::io::Result<()> {
            match proxy {
                Some(proxy) => {
                    std::fs::create_dir_all(self.record.parent().unwrap_or(Path::new(".")))?;
                    std::fs::write(&self.record, proxy)
                }
                None => match std::fs::remove_file(&self.record) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    r => r,
                },
            }
        };
        if let Err(e) = write() {
            say!(
                "warning: could not record the tailscale serve route in {}: {e}",
                self.record.display()
            );
        }
    }

    /// Set up the route unless it is taken; the URL, or None once stopped.
    async fn attempt(&self) -> Result<Option<String>, String> {
        let mut state = self.route.lock().await;
        if state.stopped {
            return Ok(None);
        }
        let (host, url) = tailnet_url(&self.cli(&["status", "--json"]).await?, self.port)?;
        *self.host.lock().unwrap() = Some(host.clone());
        let config = self.serve_config().await?;
        let ours = |t: String| t == self.proxy || self.recorded() == Some(t);
        if funneled(&config, &host, self.port)
            && root_proxy(&config, &host, self.port).is_some_and(ours)
        {
            // Funnel was turned on for castle's port: never be public.
            self.off(self.port).await?;
            state.owned = false;
            self.set_record(None);
        }
        match route(&config, &host, self.port) {
            Route::Proxy(target) if target == self.proxy => return Ok(Some(url)),
            // Left by a castle that was killed: this port is ours now.
            Route::Proxy(target) if self.recorded().as_ref() == Some(&target) => {
                self.off(self.port).await?
            }
            Route::Proxy(target) => return Err(self.taken(&host, &format!("a proxy to {target}"))),
            Route::Taken(what) => return Err(self.taken(&host, &what)),
            Route::Free => {}
        }
        // Before the command: Tailscale may keep the route even if it fails.
        state.owned = true;
        self.set_record(Some(&self.proxy));
        let port = format!("--https={}", self.port);
        self.cli(&["serve", "--bg", "--yes", &port, &self.proxy])
            .await?;
        Ok(Some(url))
    }

    fn taken(&self, host: &str, what: &str) -> String {
        format!(
            "{host}:{} already serves {what}; remove that route \
             (`tailscale serve --https={} off`) or choose another --port",
            self.port, self.port
        )
    }

    fn report(&self, status: Status) -> bool {
        self.status.send_if_modified(|current| {
            let changed = *current != status;
            *current = status;
            changed
        })
    }

    /// Set up the route, then keep checking it: Tailscale may stop, or the
    /// route be removed, while castle runs. Returns once stopped.
    pub async fn run(&self) {
        self.run_every(CHECK, RETRY).await;
    }

    async fn run_every(&self, check: Duration, retry: Duration) {
        let mut looked_behind = false;
        loop {
            let wait = match self.attempt().await {
                Ok(Some(url)) => {
                    self.report(Status::Serving { url });
                    // Once: it briefly takes ports other castles may want.
                    if !std::mem::replace(&mut looked_behind, true) {
                        self.remove_left_behind().await;
                    }
                    check
                }
                Ok(None) => return,
                Err(message) => {
                    self.report(Status::Error { message });
                    retry
                }
            };
            tokio::time::sleep(wait).await;
        }
    }

    /// Stop setting up, and remove the route if castle created it and it is
    /// still castle's.
    pub async fn stop(&self) {
        let mut state = self.route.lock().await;
        state.stopped = true;
        if !state.owned {
            return;
        }
        let Some(host) = self.host.lock().unwrap().clone() else {
            return;
        };
        let removed = match self.serve_config().await {
            // The root handler alone: Funnel or another path on the port
            // since must not keep castle's route pointing at a port it lets go.
            Ok(c) if root_proxy(&c, &host, self.port).as_deref() == Some(self.proxy.as_str()) => {
                self.off(self.port).await
            }
            // Gone or replaced since: not castle's to remove.
            Ok(_) => Ok(()),
            Err(e) => Err(e),
        };
        match removed {
            Ok(()) => {
                state.owned = false;
                self.set_record(None);
            }
            // The record stays: the next start replaces or removes the route.
            Err(e) => say!("warning: could not remove the tailscale serve route: {e}"),
        }
    }
}

/// The target in a record of a route castle created.
fn read_record(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// A code as typed, as `create_code` makes them: upper case, without spaces
/// or dashes, misread letters as digits.
fn normalize_code(code: &str) -> String {
    code.chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| match c.to_ascii_uppercase() {
            'I' | 'L' => '1',
            'O' => '0',
            c => c,
        })
        .collect()
}

/// `ABCDE-FGHJK`: a code grouped for reading.
pub fn display_code(code: &str) -> String {
    let (a, b) = code.split_at(code.len() / 2);
    format!("{a}-{b}")
}

/// The tailnet token: the one kept in `data_dir`, or a new one (kept there)
/// if there is none or `reset`.
pub fn load_token(data_dir: &Path, reset: bool) -> Result<String> {
    crate::secret::load(&data_dir.join(TOKEN_FILE), reset)
}

/// A QR code of `text` for a terminal: light modules drawn as blocks, as
/// `qrencode -t UTF8` does, for the usual dark background.
pub fn terminal_qr(text: &str) -> Option<String> {
    use qrcode::render::unicode::Dense1x2;
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    Some(
        code.render::<Dense1x2>()
            .dark_color(Dense1x2::Light)
            .light_color(Dense1x2::Dark)
            .quiet_zone(true)
            .build(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new temporary directory, removed when dropped.
    fn scratch() -> crate::store::tests::TestDir {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        crate::store::tests::temp_dir(&format!("tailscale-{}", N.fetch_add(1, Ordering::Relaxed)))
    }

    fn status(state: &str, certs: &str) -> Vec<u8> {
        format!(
            r#"{{"BackendState":"{state}","Self":{{"DNSName":"Box.tail1.ts.net."}},"CertDomains":{certs}}}"#
        )
        .into_bytes()
    }

    #[test]
    fn derives_the_tailnet_url() {
        let running = status("Running", r#"["box.tail1.ts.net"]"#);
        assert_eq!(
            tailnet_url(&running, 8001).unwrap(),
            (
                "box.tail1.ts.net".to_string(),
                "https://box.tail1.ts.net:8001".to_string()
            )
        );
        assert_eq!(
            tailnet_url(&running, 443).unwrap().1,
            "https://box.tail1.ts.net"
        );
        let stopped = tailnet_url(&status("Stopped", r#"["box.tail1.ts.net"]"#), 8001);
        assert_eq!(stopped.unwrap_err(), "Tailscale is Stopped");
        let no_certs = tailnet_url(&status("Running", "null"), 8001).unwrap_err();
        assert!(no_certs.contains("HTTPS certificates"), "{no_certs}");
    }

    #[test]
    fn classifies_existing_routes() {
        let check = |json: &str| {
            let config: ServeConfig = serde_json::from_str(json).unwrap();
            route(&config, "box.tail1.ts.net", 8001)
        };
        let web = |handler: &str| {
            format!(
                r#"{{"TCP":{{"8001":{{"HTTPS":true}}}},"Web":{{"box.tail1.ts.net:8001":{{"Handlers":{{"/":{handler}}}}}}}}}"#
            )
        };
        assert_eq!(check("{}"), Route::Free);
        assert_eq!(
            check(&web(r#"{"Proxy":"http://127.0.0.1:3000"}"#)),
            Route::Proxy("http://127.0.0.1:3000".into())
        );
        assert_eq!(
            check(&web(r#"{"Path":"/srv"}"#)),
            Route::Taken("files from /srv".into())
        );
        assert_eq!(
            check(r#"{"TCP":{"8001":{"TCPForward":"127.0.0.1:22"}}}"#),
            Route::Taken("a TCP forward to 127.0.0.1:22".into())
        );
        assert_eq!(
            check(r#"{"TCP":{"8001":{"HTTP":true}}}"#),
            Route::Taken("plain HTTP".into())
        );
        // Other ports leave it free.
        assert_eq!(
            check(
                r#"{"Web":{"box.tail1.ts.net:5173":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:5173"}}}}}"#
            ),
            Route::Free
        );
        // Paths below the root take the port: they would share castle's
        // origin, or shadow its paths.
        assert_eq!(
            check(
                r#"{"Web":{"box.tail1.ts.net:8001":{"Handlers":{"/api":{"Proxy":"http://127.0.0.1:9"},"/b":{"Path":"/srv"}}}}}"#
            ),
            Route::Taken("other paths (/api, /b)".into())
        );
        assert_eq!(
            check(
                r#"{"Web":{"box.tail1.ts.net:8001":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:9000"},"/x":{"Proxy":"http://127.0.0.1:9"}}}}}"#
            ),
            Route::Taken("other paths (/x)".into())
        );
        // Funnel on the port, even for a path castle does not need.
        assert_eq!(
            check(r#"{"AllowFunnel":{"Box.tail1.ts.net:8001":true}}"#),
            Route::Taken("Funnel, to the public internet".into())
        );
        assert_eq!(
            check(r#"{"AllowFunnel":{"box.tail1.ts.net:8443":true}}"#),
            Route::Free
        );
        let foreground = format!(
            r#"{{"Foreground":{{"session":{}}}}}"#,
            web(r#"{"Proxy":"http://127.0.0.1:8001"}"#)
        );
        assert!(matches!(check(&foreground), Route::Taken(_)));
    }

    fn tailnet(dir: &Path, programs: Vec<PathBuf>) -> Tailnet {
        Tailnet::with_programs(dir, 8001, 9000, "t".into(), programs)
    }

    #[test]
    fn codes_work_once_and_only_while_fresh() {
        let dir = scratch();
        let t = tailnet(dir.as_path(), Vec::new());
        let code = t.create_code().unwrap();
        assert_eq!(code.len(), CODE_LEN);
        assert!(code.bytes().all(|b| CODE_ALPHABET.contains(&b)));
        assert!(!t.redeem_code("WRONGCODE0"));
        // As typed: lower case, grouped.
        assert!(t.redeem_code(&display_code(&code).to_lowercase()));
        assert!(!t.redeem_code(&code), "a code works once");

        let stale = t.create_code().unwrap();
        t.codes
            .lock()
            .unwrap()
            .insert(stale.clone(), Instant::now() - Duration::from_secs(1));
        assert!(!t.redeem_code(&stale), "an expired code does not work");
    }

    #[test]
    fn limits_codes_waiting() {
        let dir = scratch();
        let t = tailnet(dir.as_path(), Vec::new());
        for _ in 0..MAX_CODES {
            t.create_code().unwrap();
        }
        assert!(t.create_code().is_err());
    }

    #[test]
    fn overlong_codes_are_refused_unread() {
        let dir = scratch();
        let t = tailnet(dir.as_path(), Vec::new());
        assert!(!t.redeem_code(&"A".repeat(1 << 20)));
    }

    #[test]
    fn misread_letters_count_as_digits() {
        assert_eq!(normalize_code(" ab1-oIl "), "AB1011");
    }

    #[test]
    fn keeps_the_token_until_reset() {
        let dir = scratch();
        let first = load_token(dir.as_path(), false).unwrap();
        assert_eq!(load_token(dir.as_path(), false).unwrap(), first);
        let reset = load_token(dir.as_path(), true).unwrap();
        assert_ne!(reset, first);
        assert_eq!(load_token(dir.as_path(), false).unwrap(), reset);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.as_path().join(TOKEN_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn running_servers_notice_a_reset() {
        let dir = scratch();
        let first = load_token(dir.as_path(), false).unwrap();
        let t = Tailnet::with_programs(dir.as_path(), 8001, 9000, first.clone(), Vec::new());
        assert_eq!(t.token(), first);
        let reset = load_token(dir.as_path(), true).unwrap();
        assert_eq!(t.token(), first, "read again only every second");
        assert_eq!(t.token.within(Duration::ZERO), reset);
        // A file gone meanwhile keeps the token there was.
        std::fs::remove_file(dir.join(TOKEN_FILE)).unwrap();
        assert_eq!(t.token.within(Duration::ZERO), reset);
    }

    #[test]
    fn accepts_only_its_tailnet_host() {
        let dir = scratch();
        let t = tailnet(dir.as_path(), Vec::new());
        assert!(!t.is_own_host("box.tail1.ts.net:8001"), "not known yet");
        *t.host.lock().unwrap() = Some("box.tail1.ts.net".into());
        assert!(t.is_own_host("box.tail1.ts.net:8001"));
        assert!(t.is_own_host("Box.Tail1.ts.net:8001"));
        assert!(!t.is_own_host("box.tail1.ts.net"));
        assert!(!t.is_own_host("box.tail1.ts.net:8072"));
        assert!(!t.is_own_host("localhost:8001"));

        assert!(t.is_own_origin("https://box.tail1.ts.net:8001"));
        assert!(!t.is_own_origin("http://box.tail1.ts.net:8001"));
        assert!(!t.is_own_origin("https://box.tail1.ts.net"));
        let on_443 = Tailnet::serving_for_tests("box.tail1.ts.net", 443, "t");
        assert!(on_443.is_own_origin("https://box.tail1.ts.net"));
        assert!(on_443.is_own_origin("https://box.tail1.ts.net:443"));
    }

    #[test]
    fn draws_qr_codes_for_terminals() {
        let qr = terminal_qr("https://box.tail1.ts.net:8001/pair#code=ABCDEFGHJK").unwrap();
        assert!(qr.lines().count() > 10);
    }

    /// A fake `tailscale` CLI keeping the serve routes in `routes`, one
    /// `host:port proxy` per line, and logging its arguments to `calls`.
    #[cfg(unix)]
    struct Fake {
        dir: crate::store::tests::TestDir,
    }

    #[cfg(unix)]
    impl Fake {
        fn new(routes: &[&str]) -> Fake {
            let dir = scratch();
            let d = dir.as_path().display();
            let script = format!(
                r#"#!/bin/sh
echo "$*" >> '{d}/calls'
case "$*" in
  "status --json")
    echo '{{"BackendState":"Running","Self":{{"DNSName":"box.tail1.ts.net."}},"CertDomains":["box.tail1.ts.net"]}}' ;;
  "serve status --json")
    printf '{{"Web":{{'
    sep=
    while read -r at proxy; do
      printf '%s"%s":{{"Handlers":{{"/":{{"Proxy":"%s"}}}}}}' "$sep" "$at" "$proxy"
      sep=,
    done < '{d}/routes'
    printf '}}'
    if [ -f '{d}/funnel' ]; then printf ',"AllowFunnel":{{"%s":true}}' "$(cat '{d}/funnel')"; fi
    printf '}}\n' ;;
  "serve --bg --yes --https="*)
    port=${{4#--https=}}
    echo "box.tail1.ts.net:$port $5" >> '{d}/routes' ;;
  "serve --https="*" --set-path=/ off")
    port=${{2#--https=}}
    grep -v "^box.tail1.ts.net:$port " '{d}/routes' > '{d}/routes.new'
    mv '{d}/routes.new' '{d}/routes' ;;
  *) echo "unexpected: $*" >&2; exit 1 ;;
esac
"#
            );
            let program = dir.as_path().join("tailscale");
            crate::test_script::write_script(&program, &script);
            let routes: String = routes.iter().map(|r| format!("{r}\n")).collect();
            std::fs::write(dir.as_path().join("routes"), routes).unwrap();
            std::fs::write(dir.as_path().join("calls"), "").unwrap();
            Fake { dir }
        }

        fn tailnet(&self) -> Tailnet {
            tailnet(
                self.dir.as_path(),
                vec![self.dir.as_path().join("tailscale")],
            )
        }

        fn routes(&self) -> String {
            std::fs::read_to_string(self.dir.as_path().join("routes")).unwrap()
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn creates_and_removes_its_own_route() {
        let fake = Fake::new(&[]);
        let t = fake.tailnet();
        assert_eq!(
            t.attempt().await.unwrap().unwrap(),
            "https://box.tail1.ts.net:8001"
        );
        assert_eq!(
            fake.routes(),
            "box.tail1.ts.net:8001 http://127.0.0.1:9000\n"
        );
        assert!(t.is_own_host("box.tail1.ts.net:8001"));
        // Checking again leaves it.
        t.attempt().await.unwrap();
        assert_eq!(fake.routes().lines().count(), 1);
        t.stop().await;
        assert_eq!(fake.routes(), "");
        assert_eq!(t.recorded(), None);
        assert_eq!(t.attempt().await.unwrap(), None, "stopped");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn leaves_other_routes_alone() {
        let other = "box.tail1.ts.net:8001 http://127.0.0.1:3000";
        let fake = Fake::new(&[other]);
        let t = fake.tailnet();
        let e = t.attempt().await.unwrap_err();
        assert!(
            e.contains("already serves a proxy to http://127.0.0.1:3000"),
            "{e}"
        );
        t.stop().await;
        assert_eq!(fake.routes(), format!("{other}\n"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn replaces_the_route_a_killed_castle_left() {
        let fake = Fake::new(&["box.tail1.ts.net:8001 http://127.0.0.1:4444"]);
        let t = fake.tailnet();
        t.set_record(Some("http://127.0.0.1:4444"));
        t.attempt().await.unwrap();
        assert_eq!(
            fake.routes(),
            "box.tail1.ts.net:8001 http://127.0.0.1:9000\n"
        );
        assert_eq!(t.recorded().as_deref(), Some("http://127.0.0.1:9000"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn leaves_its_port_when_funnel_is_turned_on() {
        let fake = Fake::new(&[]);
        let t = fake.tailnet();
        t.attempt().await.unwrap();
        std::fs::write(fake.dir.join("funnel"), "box.tail1.ts.net:8001").unwrap();
        let e = t.attempt().await.unwrap_err();
        assert!(e.contains("Funnel"), "{e}");
        assert_eq!(fake.routes(), "", "never on the public internet");
        assert_eq!(t.recorded(), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn removes_its_route_on_stop_although_funnel_was_turned_on() {
        let fake = Fake::new(&[]);
        let t = fake.tailnet();
        t.attempt().await.unwrap();
        // Turned on just before castle stops, before a check noticed.
        std::fs::write(fake.dir.join("funnel"), "box.tail1.ts.net:8001").unwrap();
        t.stop().await;
        assert_eq!(fake.routes(), "");
        assert_eq!(t.recorded(), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn keeps_a_route_it_did_not_create() {
        // Replaced by hand since: not castle's to remove.
        let fake = Fake::new(&[]);
        let t = fake.tailnet();
        t.attempt().await.unwrap();
        std::fs::write(
            fake.dir.as_path().join("routes"),
            "box.tail1.ts.net:8001 http://127.0.0.1:3000\n",
        )
        .unwrap();
        t.stop().await;
        assert_eq!(
            fake.routes(),
            "box.tail1.ts.net:8001 http://127.0.0.1:3000\n"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn puts_back_a_route_that_disappears() {
        let fake = Fake::new(&[]);
        let t = std::sync::Arc::new(fake.tailnet());
        let mut status = t.subscribe();
        let run = tokio::spawn({
            let t = t.clone();
            async move {
                t.run_every(Duration::from_millis(20), Duration::from_millis(20))
                    .await
            }
        });
        status
            .wait_for(|s| matches!(s, Status::Serving { .. }))
            .await
            .unwrap();
        // Tailscale restarted without it, say.
        std::fs::write(fake.dir.as_path().join("routes"), "").unwrap();
        for _ in 0..200 {
            if !fake.routes().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            fake.routes(),
            "box.tail1.ts.net:8001 http://127.0.0.1:9000\n"
        );
        t.stop().await;
        run.await.unwrap();
        assert_eq!(fake.routes(), "");
    }

    /// A port free on 127.0.0.1, held until the listener is dropped.
    #[cfg(unix)]
    fn held_port() -> (std::net::TcpListener, u16) {
        let l = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        (l, port)
    }

    #[cfg(unix)]
    impl Fake {
        /// Record that castle created a route from `port` to `target`.
        fn record(&self, port: u16, target: &str) -> PathBuf {
            let dir = self.dir.join(ROUTES_DIR);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(port.to_string());
            std::fs::write(&path, target).unwrap();
            path
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn removes_the_route_a_killed_castle_left_on_another_port() {
        let (held, old) = held_port();
        let fake = Fake::new(&[&format!("box.tail1.ts.net:{old} http://127.0.0.1:4444")]);
        let record = fake.record(old, "http://127.0.0.1:4444");
        let t = std::sync::Arc::new(fake.tailnet());
        drop(held);
        let run = tokio::spawn({
            let t = t.clone();
            async move {
                t.run_every(Duration::from_millis(10), Duration::from_millis(10))
                    .await
            }
        });
        for _ in 0..500 {
            if !record.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!record.exists());
        assert_eq!(
            fake.routes(),
            "box.tail1.ts.net:8001 http://127.0.0.1:9000\n",
            "its own route stays"
        );
        assert_eq!(t.recorded().as_deref(), Some("http://127.0.0.1:9000"));
        t.stop().await;
        run.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn keeps_the_routes_of_castles_still_running() {
        let (_running, port) = held_port();
        let route = format!("box.tail1.ts.net:{port} http://127.0.0.1:4444");
        let fake = Fake::new(&[&route]);
        let record = fake.record(port, "http://127.0.0.1:4444");
        let t = fake.tailnet();
        t.attempt().await.unwrap();
        t.remove_left_behind().await;
        assert!(fake.routes().contains(&route), "{}", fake.routes());
        assert!(record.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn keeps_routes_on_other_ports_it_did_not_create() {
        let (held_a, replaced) = held_port();
        let (held_b, unrecorded) = held_port();
        let routes = [
            format!("box.tail1.ts.net:{replaced} http://127.0.0.1:3000"),
            format!("box.tail1.ts.net:{unrecorded} http://127.0.0.1:4444"),
        ];
        let fake = Fake::new(&[&routes[0], &routes[1]]);
        let record = fake.record(replaced, "http://127.0.0.1:4444");
        let t = fake.tailnet();
        t.attempt().await.unwrap();
        drop((held_a, held_b));
        t.remove_left_behind().await;
        for route in &routes {
            assert!(fake.routes().contains(route), "{}", fake.routes());
        }
        assert!(!record.exists(), "a record of nothing is dropped");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn keeps_the_record_of_a_route_it_could_not_remove() {
        let (held, old) = held_port();
        let fake = Fake::new(&[&format!("box.tail1.ts.net:{old} http://127.0.0.1:4444")]);
        let record = fake.record(old, "http://127.0.0.1:4444");
        let t = fake.tailnet();
        t.attempt().await.unwrap();
        let program = fake.dir.join("tailscale");
        let script = std::fs::read_to_string(&program).unwrap();
        crate::test_script::write_script(
            &program,
            &script.replace("--set-path=/ off\")", "--no-such-command\")"),
        );
        drop(held);
        t.remove_left_behind().await;
        assert!(fake.routes().contains(&format!(":{old} ")));
        assert!(record.exists(), "the next start tries again");
    }

    #[test]
    fn missing_cli_is_an_error_not_a_panic() {
        let dir = scratch();
        let t = tailnet(dir.as_path(), vec![dir.as_path().join("no-such-tailscale")]);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let e = rt.block_on(t.attempt()).unwrap_err();
        assert_eq!(e, "the tailscale command is not installed");
    }
}
