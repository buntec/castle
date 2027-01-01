//! `castle serve`: a web UI on localhost for searching and viewing the store.
//!
//! The UI (`frontend/`, built into `frontend/dist` by `build.rs`) is embedded
//! in the binary. It talks to a small JSON API under `/api`, which reads the
//! store, adds files uploaded to it (`web_ingest`), changes only tags and
//! corrections (`annotate`), adds OCR text of files never OCRed, by OCR jobs
//! (`ocr_jobs`), and removes files from the store as `castle remove` does
//! (`maintenance::remove_resolved`), unless `serve.allow_remove` is off: it
//! never changes stored files.
//!
//! The store is private, so is the server: it listens on 127.0.0.1 only,
//! answers only requests addressed to a loopback host name (no DNS
//! rebinding), and serves the API only to a browser that has presented the
//! random token printed at startup (or, run by `castle service`, written to
//! an owner-only file), which it exchanges for a cookie. That token is new on
//! every start. For a plain `serve` the cookie holds it too, so a restart
//! signs browsers out. Under `--service` the cookie holds a session secret
//! kept in castle's data directory (`serve-session`, see `secret.rs`) for 400
//! days, so browsers stay signed in across restarts; `castle service
//! sign-out` replaces it, which signs them out within a second.
//! With `--tailscale`, a second listener on 127.0.0.1 serves the tailnet
//! through `tailscale serve` (`tailscale.rs`): it answers only requests for
//! the machine's tailnet name, from browsers signed in with a one-time code.
//! A separate scan-only capability allows a phone to send encrypted frames
//! without a login (see `scan`). Stored files are served sandboxed and, unless
//! they are media a browser shows without running anything, as downloads.
//!
//! Every request that reads the index takes the shared store lock just long
//! enough to do so. If an ingest or removal still holds the store after a
//! brief wait, the API answers 503 and the UI says so. A tag, a correction or
//! a removal takes the exclusive lock the same way, waiting a moment for readers to
//! finish. Previews read only the blob, which needs no lock, as does OCR
//! until it keeps its result, and a folder's zip once its contents are known.
//! An upload is copied into `tmp/` without it, then published under the
//! exclusive lock (see `web_ingest`). Requests that change something must
//! come from the UI's own origin.

mod scan;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path as UrlPath, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use clap::ValueEnum;
use rusqlite::{Connection, OptionalExtension};
use rust_embed::Embed;
use serde::{Deserialize, Serialize};
use tower::ServiceExt;

use crate::config::Theme;
use crate::log::{Correction, Record};
use crate::query::{self, BlobReply, FilterArgs, FindArgs, FindReply, SortKey};
use crate::store::{Busy, Store};
use crate::tailscale::{self, Tailnet};
use crate::{
    annotate, archive, db, export, folder_export, folders, maintenance, ocr, ocr_jobs, source_path,
    thumb, web_ingest,
};

#[derive(Embed)]
#[folder = "frontend/dist"]
struct Assets;

/// Tried first when no `--port` is given; a free port is used if it is taken.
pub const DEFAULT_PORT: u16 = 8001;
/// How long stopping `serve` waits for responses still being sent.
const RESPONSE_PATIENCE: std::time::Duration = std::time::Duration::from_secs(2);
/// How long stopping `serve` waits for running OCR jobs to end.
pub const OCR_SHUTDOWN_PATIENCE: std::time::Duration = std::time::Duration::from_secs(30);
const MAX_LIMIT: usize = 10_000;
/// Tags added and removed in one change to many files: each is a pass over
/// all of them, under the exclusive lock.
const MAX_BATCH_TAGS: usize = 100;
/// A Folders selection: `MAX_LIMIT` rows, each a path of up to 4 KiB in hex,
/// with a hash for a version.
const SELECTION_BODY_LIMIT: usize = MAX_LIMIT * (2 * 4096 + 256);
/// A check before uploading: `web_ingest::MAX_CHECK` paths, each up to 4 KiB.
const CHECK_BODY_LIMIT: usize = 64 << 20;
const KINDS: [&str; 7] = [
    "image", "video", "audio", "document", "text", "archive", "other",
];

pub struct Options {
    pub port: Option<u16>,
    /// Open the UI in the default browser.
    pub open: bool,
    /// Recorded with the tags, corrections and removals made in the UI.
    pub device: String,
    /// OCR languages when a request names none, as `deu+eng`.
    pub ocr_langs: String,
    /// OCR jobs run at once.
    pub ocr_jobs: usize,
    /// *Add files* offers to OCR new scans (`ocr.on_ingest`).
    pub ocr_on_ingest: bool,
    /// The UI's theme where the browser has not chosen one.
    pub theme: Theme,
    /// Run as `castle service` does: write the sign-in link to this file
    /// rather than print it, and never move to another port.
    pub link_file: Option<PathBuf>,
    /// Under `--service`: the session secret's file (`serve-session` in
    /// castle's data directory), created when missing.
    pub session_file: Option<PathBuf>,
    /// Serve the tailnet too, with the login kept in this directory
    /// (castle's data directory).
    pub tailscale: Option<PathBuf>,
    /// Whether the UI may remove files from the store (`serve.allow_remove`).
    pub allow_remove: bool,
    /// What `/api/info` reports on.
    pub info: crate::info::Setup,
}

struct App {
    root: PathBuf,
    scans: scan::Scans,
    device: String,
    token: String,
    /// Includes the port: cookies are shared between ports of one host.
    cookie: String,
    /// Previews are made one per core at a time; a page asks for many at once.
    previews: Arc<tokio::sync::Semaphore>,
    /// One grouping at a time, keeping the last result for other pages.
    similar: Arc<tokio::sync::Mutex<Option<Arc<query::PhotoGroups>>>>,
    ocr: Arc<ocr_jobs::Queue>,
    // One searchable copy at a time, including slow downloads.
    searchable: Arc<tokio::sync::Mutex<()>>,
    ocr_langs: String,
    /// Languages tesseract has data for, asked once it can say.
    ocr_installed: std::sync::OnceLock<Vec<String>>,
    /// `ocr.on_ingest`: what *Add files* starts with.
    ocr_on_ingest: bool,
    /// Uploads received at once (`web_ingest::MAX_UPLOADS`): each holds its
    /// files open, so more from several browsers wait their turn.
    uploads: Arc<tokio::sync::Semaphore>,
    /// The UI's default theme, written into index.html.
    theme: Theme,
    /// With `--tailscale`.
    tailnet: Option<Arc<Tailnet>>,
    /// Under `--service`: what the local cookie holds, kept across restarts.
    /// Else the startup token is the session secret too.
    kept_session: Option<crate::secret::Kept>,
    /// `serve.allow_remove`: written into index.html, and checked by
    /// `/api/remove`.
    allow_remove: bool,
    /// What `/api/info` reports on.
    info: crate::info::Setup,
}

impl App {
    fn new(root: PathBuf, device: String, token: String, cookie: String) -> App {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        App {
            ocr: ocr_jobs::Queue::new(root.clone(), crate::config::DEFAULT_OCR_JOBS),
            device,
            token,
            cookie,
            scans: Default::default(),
            previews: Arc::new(tokio::sync::Semaphore::new(cores)),
            similar: Arc::default(),
            searchable: Arc::default(),
            ocr_langs: crate::config::DEFAULT_OCR_LANG.to_string(),
            ocr_installed: std::sync::OnceLock::new(),
            ocr_on_ingest: false,
            uploads: Arc::new(tokio::sync::Semaphore::new(web_ingest::MAX_UPLOADS)),
            theme: Theme::System,
            tailnet: None,
            kept_session: None,
            allow_remove: true,
            info: crate::info::Setup::bare(root.clone()),
            root,
        }
    }

    /// With these OCR settings: `jobs` at once, `langs` by default, and
    /// whether *Add files* OCRs new scans by default.
    fn with_ocr(mut self, langs: String, jobs: usize, on_ingest: bool) -> App {
        self.ocr = ocr_jobs::Queue::new(self.root.clone(), jobs);
        self.ocr_langs = langs;
        self.ocr_on_ingest = on_ingest;
        self
    }

    fn with_theme(mut self, theme: Theme) -> App {
        self.theme = theme;
        self
    }

    fn with_allow_remove(mut self, allow: bool) -> App {
        self.allow_remove = allow;
        self
    }

    fn with_info(mut self, info: crate::info::Setup) -> App {
        self.info = info;
        self
    }

    fn with_tailnet(mut self, tailnet: Arc<Tailnet>) -> App {
        self.tailnet = Some(tailnet);
        self
    }

    fn with_kept_session(mut self, session: crate::secret::Kept) -> App {
        self.kept_session = Some(session);
        self
    }

    /// What a local browser's cookie must hold.
    fn session_secret(&self) -> String {
        match &self.kept_session {
            Some(k) => k.get(),
            None => self.token.clone(),
        }
    }

    /// What a local browser's new cookie gets: read from the file now, so a
    /// browser signing in right after `castle service sign-out` does not get
    /// the secret it revoked.
    fn fresh_session_secret(&self) -> String {
        match &self.kept_session {
            Some(k) => k.fresh(),
            None => self.token.clone(),
        }
    }
}

/// Which listener a request came in on: what it must present.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Side {
    /// 127.0.0.1, from this machine's browsers: the startup token, then
    /// the session secret.
    Local,
    /// From `tailscale serve`: a one-time code, then the tailnet token.
    Tailnet,
}

type Shared = Arc<App>;

pub fn serve(root: PathBuf, opts: Options) -> Result<()> {
    // Fail early on a missing store, and rebuild a stale index now (waiting
    // for the lock, like other commands) rather than in the first request.
    {
        let store = Store::open(&root)?;
        let lock = store.lock_shared()?;
        if maintenance::rebuild_before_reading(&store)? {
            drop(lock);
            crate::rebuild_for_reading(&root, true)?;
        } else {
            maintenance::note_stale(&store)?;
        }
    }

    let token = link_token(
        std::env::var("CASTLE_WEB_TOKEN").ok(),
        opts.link_file.is_some(),
    )?;

    let session_secret = match &opts.session_file {
        Some(file) => Some(crate::secret::load(file, false)?),
        None => None,
    };

    let tailnet_token = match &opts.tailscale {
        Some(dir) => Some(tailscale::load_token(dir, false)?),
        None => None,
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let listener = match &opts.link_file {
            // A service stays where it can be found, or fails.
            Some(_) => bind_exactly(opts.port.unwrap_or(DEFAULT_PORT)).await?,
            None => bind(opts.port).await?,
        };
        let port = listener.local_addr()?.port();
        let mut app = App::new(
            root.clone(),
            opts.device,
            token,
            format!("castle_session_{port}"),
        )
        .with_ocr(opts.ocr_langs, opts.ocr_jobs, opts.ocr_on_ingest)
        .with_theme(opts.theme)
        .with_allow_remove(opts.allow_remove)
        .with_info(opts.info);
        if let (Some(file), Some(secret)) = (opts.session_file, session_secret) {
            app = app.with_kept_session(crate::secret::Kept::new(file, secret));
        }
        // `tailscale serve` forwards to a listener of its own, on any free port.
        let mut tailnet_listener = None;
        if let (Some(dir), Some(tailnet_token)) = (&opts.tailscale, tailnet_token) {
            let l = tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
                .await
                .context("listening for the tailnet")?;
            let target = l.local_addr()?.port();
            app = app.with_tailnet(Arc::new(Tailnet::new(dir, port, target, tailnet_token)));
            tailnet_listener = Some(l);
        }
        let app = Arc::new(app);
        if app.tailnet.is_some() {
            tokio::spawn(scan::reap(Arc::downgrade(&app)));
        }
        let url = format!("http://127.0.0.1:{port}/#token={}", app.token);
        if let Some(file) = &opts.link_file {
            // Not in the log: the link signs in.
            crate::service::write_link(file, &url)?;
            say!(
                "serving {} at http://127.0.0.1:{port}/ (`castle service open` signs a browser in)",
                root.display()
            );
        } else {
            say!("serving {} at", root.display());
            println!("{url}");
            say!("(the link signs this browser in; press Ctrl-C to stop)");
        }
        if opts.open
            && let Err(e) = open_browser(&url, opts.theme, false)
        {
            say!("warning: could not open a browser: {e:#}");
        }
        let tailnet = app.tailnet.clone();
        let (stop, stopped) = tokio::sync::watch::channel(false);
        tokio::spawn({
            let tailnet = tailnet.clone();
            async move {
                stop_signal().await;
                // Removing the route can take a while (the tailscale CLI): a
                // second signal stops at once. The route it leaves is
                // recorded, and the next start on this port replaces it.
                tokio::spawn(async {
                    stop_signal().await;
                    std::process::exit(130);
                });
                // Remove the route first, while castle still answers on the
                // port it forwards to: once castle is gone, another program
                // could listen there.
                if let Some(t) = tailnet {
                    t.stop().await;
                }
                let _ = stop.send(true);
            }
        });
        let until_stopped = |mut stopped: tokio::sync::watch::Receiver<bool>| async move {
            let _ = stopped.wait_for(|s| *s).await;
        };
        // Stopping waits for responses still being sent, but only so long: a
        // download (a folder's zip, above all) can take hours, or wait on a
        // paused browser for ever. Then it is cut off.
        let patiently = |stopped: tokio::sync::watch::Receiver<bool>, serve| async move {
            tokio::select! {
                served = serve => served,
                _ = async {
                    until_stopped(stopped).await;
                    tokio::time::sleep(RESPONSE_PATIENCE).await;
                } => Ok(()),
            }
        };
        let on_tailnet = match (&tailnet, tailnet_listener) {
            (Some(t), Some(l)) => {
                tokio::spawn({
                    let t = Arc::clone(t);
                    async move { t.run().await }
                });
                tokio::spawn(announce(Arc::clone(t)));
                let serve = axum::serve(l, tailnet_router(Arc::clone(&app)))
                    .with_graceful_shutdown(until_stopped(stopped.clone()))
                    .into_future();
                Some(tokio::spawn(patiently(stopped.clone(), serve)))
            }
            _ => None,
        };
        let ocr = Arc::clone(&app.ocr);
        let serve = axum::serve(listener, router(app))
            .with_graceful_shutdown(until_stopped(stopped.clone()))
            .into_future();
        let served = patiently(stopped, serve).await.context("serving");
        if let Some(t) = tailnet {
            // Stopped otherwise (serving failed): remove it now. A no-op if
            // the signal did.
            t.stop().await;
        }
        if let Some(file) = &opts.link_file {
            crate::service::remove_link(file, &url);
        }
        if let Some(s) = on_tailnet {
            // Stopped otherwise, no signal ends the tailnet's listener.
            if served.is_err() {
                s.abort();
            }
            if let Ok(Err(e)) = s.await {
                say!("warning: serving the tailnet: {e}");
            }
        }
        // OCR jobs stop with the server: their tools are killed, and a job
        // keeping its result gets a moment to finish writing it.
        let _ = tokio::task::spawn_blocking(move || ocr.shutdown(OCR_SHUTDOWN_PATIENCE)).await;
        served
    })
}

/// Ctrl-C, or SIGTERM as launchd and systemd send to stop a service.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn bind_exactly(port: u16) -> Result<tokio::net::TcpListener> {
    let at = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    tokio::net::TcpListener::bind(at)
        .await
        .with_context(|| format!("listening on {at}"))
}

/// Say when the UI is on the tailnet, and why not when it fails. The first
/// time, show a QR code that signs a phone in, if a terminal shows it.
async fn announce(tailnet: Arc<Tailnet>) {
    use std::io::IsTerminal;
    let mut status = tailnet.subscribe();
    let mut shown_qr = false;
    loop {
        let now = status.borrow_and_update().clone();
        match now {
            tailscale::Status::Starting => {}
            tailscale::Status::Serving { url } => {
                say!("on the tailnet at {url}");
                if !shown_qr && std::io::stderr().is_terminal() {
                    shown_qr = true;
                    if let Ok(code) = tailnet.create_code() {
                        let link = pairing_link(&url, &code);
                        if let Some(qr) = tailscale::terminal_qr(&link) {
                            for line in qr.lines() {
                                say!("{line}");
                            }
                        }
                        say!(
                            "scan it, or open {url} and enter {}, to sign a device in \
                             (once, within {} minutes; the UI's Connect button makes new codes)",
                            tailscale::display_code(&code),
                            tailscale::CODE_TTL.as_secs() / 60
                        );
                    }
                }
            }
            tailscale::Status::Error { message } => {
                say!("not on the tailnet yet: {message} (trying again)");
            }
        }
        if status.changed().await.is_err() {
            return;
        }
    }
}

/// The link a QR code holds: opening it alone does not use the code up.
fn pairing_link(url: &str, code: &str) -> String {
    format!("{url}/pair#code={code}")
}

async fn bind(port: Option<u16>) -> Result<tokio::net::TcpListener> {
    let at = |port| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    match tokio::net::TcpListener::bind(at(port.unwrap_or(DEFAULT_PORT))).await {
        Ok(l) => Ok(l),
        Err(e) if port.is_none() && e.kind() == std::io::ErrorKind::AddrInUse => {
            Ok(tokio::net::TcpListener::bind(at(0)).await?)
        }
        Err(e) => Err(e).with_context(|| format!("listening on {}", at(port.unwrap_or(0)))),
    }
}

/// The UI on 127.0.0.1, for this machine's browsers.
fn router(app: Shared) -> Router {
    router_for(app, Side::Local)
}

/// The UI for the tailnet, behind `tailscale serve`.
fn tailnet_router(app: Shared) -> Router {
    router_for(app, Side::Tailnet)
}

fn router_for(app: Shared, side: Side) -> Router {
    let api = Router::new()
        .route("/find", get(find))
        .route("/blobs/{hash}", get(blob))
        .route("/blobs/{hash}/tags", put(set_tags))
        .route("/blobs/{hash}/corrections", post(correct))
        .route("/batch", post(batch))
        .route("/remove", post(remove))
        .route("/tags", get(tags))
        .route("/blobs/{hash}/content", get(content))
        .route("/blobs/{hash}/searchable", post(searchable))
        .route("/blobs/{hash}/thumbnail", get(thumbnail))
        .route("/timeline", get(timeline))
        .route("/folders", get(folders))
        .route("/folders/zip", get(folder_zip))
        .route(
            "/folders/selection",
            post(folder_selection)
                .layer(axum::extract::DefaultBodyLimit::max(SELECTION_BODY_LIMIT)),
        )
        .route("/stats", get(stats))
        .route("/info", get(info))
        .route("/dups", get(dups))
        .route("/dups/similar", get(similar))
        .route("/ocr", get(ocr_list).post(ocr_start))
        .route("/ocr/languages", get(ocr_languages))
        .route("/ocr/scan-header", post(scan_header))
        .route("/ocr/scan-pdf", post(scan_pdf))
        .route("/ocr/cancel-waiting", post(ocr_cancel_waiting))
        .route("/ocr/{id}/cancel", post(ocr_cancel))
        .route(
            "/ingest",
            get(ingest_info)
                .post(ingest_upload)
                .layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route(
            "/ingest/check",
            post(ingest_check).layer(axum::extract::DefaultBodyLimit::max(CHECK_BODY_LIMIT)),
        )
        .route("/ingest/tag", post(ingest_tag))
        .route(
            "/scan",
            post(scan::desktop).layer(axum::extract::DefaultBodyLimit::max(2048)),
        )
        .route("/tailnet", get(tailnet_status))
        .route("/tailnet/codes", post(tailnet_code))
        .layer(middleware::from_fn_with_state(
            (app.clone(), side),
            require_session,
        ));
    // Entry points without a cookie. Scan credentials never buy a cookie.
    let api = match side {
        Side::Local => api.route("/session", post(session)),
        // Anyone on the tailnet may try a code: read no more than one needs.
        Side::Tailnet => api
            .route(
                "/scan/phone",
                post(scan::phone).layer(axum::extract::DefaultBodyLimit::max(1024)),
            )
            .route("/scan/page", post(scan::upload))
            .route(
                "/pair",
                post(pair).layer(axum::extract::DefaultBodyLimit::max(1024)),
            ),
    }
    .route(
        "/scan/close",
        post(scan::close).layer(axum::extract::DefaultBodyLimit::max(1024)),
    )
    .layer(middleware::from_fn_with_state(
        (app.clone(), side),
        require_same_origin_for_changes,
    ));
    Router::new()
        .nest("/api", api)
        .fallback(asset)
        .layer(axum::Extension(side))
        .layer(middleware::from_fn_with_state(
            (app.clone(), side),
            require_own_host,
        ))
        .with_state(app)
}

// ---------------------------------------------------------------------------
// Access control
// ---------------------------------------------------------------------------

/// A page from another site may reach this server through a host name it
/// controls that resolves to 127.0.0.1 (DNS rebinding); its requests then
/// carry that name. Answer only requests for a loopback name, or on the
/// tailnet's listener, for the machine's tailnet name.
async fn require_own_host(
    State((app, side)): State<(Shared, Side)>,
    req: Request,
    next: Next,
) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    let own = match (side, &app.tailnet) {
        (Side::Local, _) => is_loopback_host(host),
        (Side::Tailnet, Some(t)) => t.is_own_host(host),
        (Side::Tailnet, None) => false,
    };
    if own {
        next.run(req).await
    } else if side == Side::Local {
        error(
            StatusCode::FORBIDDEN,
            "castle serve only answers requests for localhost",
        )
    } else {
        error(
            StatusCode::FORBIDDEN,
            "castle serve only answers requests for its tailnet name",
        )
    }
}

/// Browsers send `Origin` with every request that can change something. One
/// from another page (another port of localhost, say) is refused, although
/// the session cookie and the JSON body already keep such pages out.
async fn require_same_origin_for_changes(
    State((app, side)): State<(Shared, Side)>,
    req: Request,
    next: Next,
) -> Response {
    let reads = [axum::http::Method::GET, axum::http::Method::HEAD].contains(req.method());
    let same = reads || {
        let origins: Vec<_> = req.headers().get_all(header::ORIGIN).iter().collect();
        match origins[..] {
            [] => true,
            // One, and readable: anything else is refused, not skipped.
            [origin] => match (origin.to_str(), side, &app.tailnet) {
                (Ok(origin), Side::Local, _) => {
                    let host = req
                        .headers()
                        .get(header::HOST)
                        .and_then(|h| h.to_str().ok());
                    host.is_some_and(|host| origin.eq_ignore_ascii_case(&format!("http://{host}")))
                }
                // Tailscale terminates TLS.
                (Ok(origin), Side::Tailnet, Some(t)) => t.is_own_origin(origin),
                _ => false,
            },
            _ => false,
        }
    };
    if same {
        next.run(req).await
    } else {
        error(
            StatusCode::FORBIDDEN,
            "changes are accepted only from castle's own page",
        )
    }
}

fn is_loopback_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    matches!(name, "localhost" | "127.0.0.1" | "::1")
}

async fn require_session(
    State((app, side)): State<(Shared, Side)>,
    req: Request,
    next: Next,
) -> Response {
    let (name, token, hint) = match (side, &app.tailnet) {
        (Side::Local, _) => (
            app.cookie.as_str(),
            app.session_secret(),
            "open the link that `castle serve` printed to sign in",
        ),
        (Side::Tailnet, Some(t)) => (
            t.cookie(),
            t.token(),
            "sign in with a code from a device that is signed in",
        ),
        (Side::Tailnet, None) => return error(StatusCode::NOT_FOUND, "not on the tailnet"),
    };
    // Any of them: another cookie of that name (another path's) must not
    // hide the right one.
    if cookies(req.headers(), name).any(|t| same(t.as_bytes(), token.as_bytes())) {
        next.run(req).await
    } else {
        error(StatusCode::UNAUTHORIZED, hint)
    }
}

#[derive(Deserialize)]
struct SessionRequest {
    token: String,
}

/// Trade the startup token for a session cookie. The cookie, unlike the
/// token in the link, is never visible to page scripts. Under `--service` it
/// holds the kept session secret, for 400 days: it outlives restarts (which
/// change the link) and quitting the browser.
async fn session(
    State(app): State<Shared>,
    axum::Json(req): axum::Json<SessionRequest>,
) -> Response {
    if !same(req.token.as_bytes(), app.token.as_bytes()) {
        return error(StatusCode::UNAUTHORIZED, "this link is not valid (anymore)");
    }
    let max_age = match app.kept_session {
        Some(_) => format!("; Max-Age={COOKIE_MAX_AGE}"),
        None => String::new(),
    };
    let cookie = format!(
        "{}={}; Path=/{max_age}; HttpOnly; SameSite=Strict",
        app.cookie,
        app.fresh_session_secret()
    );
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response()
}

#[derive(Deserialize)]
struct PairRequest {
    code: String,
}

/// How long a browser stays signed in to a service, or a device to the
/// tailnet: 400 days, the most browsers keep a cookie.
const COOKIE_MAX_AGE: u64 = 400 * 24 * 60 * 60;

/// Trade a one-time code for the tailnet's session cookie.
async fn pair(State(app): State<Shared>, axum::Json(req): axum::Json<PairRequest>) -> Response {
    let Some(t) = &app.tailnet else {
        return error(StatusCode::NOT_FOUND, "not on the tailnet");
    };
    if !t.redeem_code(&req.code) {
        return error(
            StatusCode::UNAUTHORIZED,
            "this code is not valid: it was used, has expired or was mistyped",
        );
    }
    let cookie = format!(
        "{}={}; Path=/; Max-Age={COOKIE_MAX_AGE}; HttpOnly; Secure; SameSite=Strict",
        t.cookie(),
        t.fresh_token()
    );
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response()
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
enum TailnetReply {
    /// `serve` runs without `--tailscale`.
    Off,
    #[serde(untagged)]
    On(tailscale::Status),
}

/// Whether the UI is on the tailnet, and its URL there.
async fn tailnet_status(State(app): State<Shared>) -> Response {
    no_store(match &app.tailnet {
        None => TailnetReply::Off,
        Some(t) => TailnetReply::On(t.status()),
    })
}

#[derive(Serialize)]
struct CodeReply {
    /// As typed: `ABCDE-FGHJK`.
    code: String,
    /// Opens the sign-in page with the code filled in, for a QR code.
    link: String,
    /// The tailnet URL, to type the code into.
    url: String,
    expires_in: u64,
}

/// A new one-time code for signing a device in on the tailnet.
async fn tailnet_code(State(app): State<Shared>) -> Result<Response, ApiError> {
    let t = app
        .tailnet
        .as_ref()
        .ok_or_else(|| not_found("castle serve runs without --tailscale"))?;
    let tailscale::Status::Serving { url } = t.status() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "castle is not on the tailnet yet",
        ));
    };
    let code = t
        .create_code()
        .map_err(|e| ApiError::new(StatusCode::TOO_MANY_REQUESTS, e))?;
    Ok(no_store(CodeReply {
        link: pairing_link(&url, &code),
        code: tailscale::display_code(&code),
        url,
        expires_in: tailscale::CODE_TTL.as_secs(),
    }))
}

/// The values of the cookies named `name`.
fn cookies<'a>(headers: &'a HeaderMap, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(move |(k, _)| *k == name)
        .map(|(_, v)| v)
}

/// Compare in time independent of where the inputs differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The token in the sign-in link: `CASTLE_WEB_TOKEN` for a plain `serve`
/// (in development), else new on every start. Never fixed for a service: a
/// leaked link must stop working at its next restart.
fn link_token(env: Option<String>, service: bool) -> Result<String> {
    match env {
        Some(t) if !t.is_empty() && !service => Ok(t),
        _ => random_token(),
    }
}

pub(crate) fn random_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Open the UI through a private redirect file, so the token does not show
/// up in the process list as an argument of the opener.
/// The page the browser is opened on: it goes on to `url` at once. It names
/// the configured color scheme, so it does not flash light before a dark UI;
/// a choice the browser stored applies only once the UI loads.
fn redirect_page(url: &str, theme: Theme) -> String {
    let scheme = match theme {
        Theme::System => "light dark",
        Theme::Light => "light",
        Theme::Dark => "dark",
    };
    format!(
        "<!doctype html><meta charset=utf-8><meta name=color-scheme content=\"{scheme}\">\
         <meta http-equiv=refresh content=\"0;url={url}\"><title>castle</title>"
    )
}

/// With `wait`, wait for the opener and fail if it does (as `castle open`).
pub fn open_browser(url: &str, theme: Theme, wait: bool) -> Result<()> {
    let dir = export::private_temp_dir()?;
    let page = dir.join("castle.html");
    let html = redirect_page(url, theme);
    crate::store::write_private(&page, html.as_bytes())?;
    let opener = export::default_opener();
    if !wait {
        let mut child = export::opener_command(&opener, &page)
            .spawn()
            .with_context(|| format!("running {opener}"))?;
        // Reaped off the server's way, so it leaves no zombie, and its
        // failure is still reported.
        std::thread::spawn(move || match child.wait() {
            Ok(status) if !status.success() => {
                say!("warning: {opener} could not open the browser ({status})");
            }
            Err(e) => say!("warning: waiting for {opener}: {e}"),
            Ok(_) => {}
        });
        return Ok(());
    }
    let status = export::run_opener(&opener, &page)?;
    if !status.success() {
        bail!("{opener} could not open the browser ({status})");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, e: impl std::fmt::Display) -> ApiError {
        ApiError {
            status,
            message: e.to_string(),
        }
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> ApiError {
        if e.is::<Busy>() {
            return ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "another castle command (an ingest or removal) is changing the store; \
                 try again when it has finished",
            );
        }
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        error(self.status, &self.message)
    }
}

fn error(status: StatusCode, message: &str) -> Response {
    #[derive(Serialize)]
    struct Body<'a> {
        error: &'a str,
    }
    (status, axum::Json(Body { error: message })).into_response()
}

/// Give a short write time to finish, but keep a page load responsive
/// during a long ingest. Called only on the blocking thread.
fn retry_read_lock<T>(
    remaining: &mut Duration,
    mut attempt: impl FnMut() -> Result<T>,
) -> Result<T> {
    loop {
        let start = Instant::now();
        match attempt() {
            Err(e) if e.is::<Busy>() && !remaining.is_zero() => {
                let delay = remaining.saturating_sub(start.elapsed());
                std::thread::sleep(delay.min(Duration::from_millis(10)));
                *remaining = remaining.saturating_sub(start.elapsed());
            }
            result => return result,
        }
    }
}

/// Run `f` on the index in a blocking thread, under the shared lock.
/// Only lock contention is retried. `f`'s errors are its own.
async fn with_index<T: Send + 'static>(
    app: &Shared,
    f: impl FnOnce(&Store, &Connection) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let root = app.root.clone();
    tokio::task::spawn_blocking(move || {
        let store = Store::open(&root)?;
        // Share the wait across locks. A successful rebuild can itself take
        // much longer than 500 ms, so only charge time spent on contention.
        let mut remaining = Duration::from_millis(500);
        let lock_shared = |wait: &mut Duration| retry_read_lock(wait, || store.try_lock_shared());
        let mut lock = lock_shared(&mut remaining)?;
        // Another process may have left the index needing a rebuild.
        if maintenance::rebuild_before_reading(&store)? {
            drop(lock);
            retry_read_lock(&mut remaining, || crate::rebuild_for_reading(&root, false))?;
            lock = lock_shared(&mut remaining)?;
        }
        let conn = crate::read_index(&store)?;
        let result = f(&store, &conn);
        drop(conn);
        drop(lock);
        result
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?
}

/// Run `f` on the index in a blocking thread, under the exclusive lock, to
/// change it. Readers hold the lock only briefly, so this waits a moment for
/// them, then fails with `Busy`.
async fn with_index_mut<T: Send + 'static>(
    app: &Shared,
    f: impl FnOnce(&Store, &mut Connection, &str) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let root = app.root.clone();
    let device = app.device.clone();
    tokio::task::spawn_blocking(move || {
        let store = Store::open_writable(&root)?;
        let mut tries = 0;
        let lock = loop {
            match store.try_lock_exclusive() {
                Ok(lock) => break lock,
                Err(e) if e.is::<Busy>() && tries < 20 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                // Any other castle command, a reader too, keeps a change out.
                Err(e) if e.is::<Busy>() => {
                    return Err(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "another castle command is using the store; try again when it \
                         has finished",
                    ));
                }
                Err(e) => return Err(e.into()),
            }
        };
        crate::rebuild_if_needed(&store)?;
        let mut conn = db::open(&store.index_path())?;
        let result = f(&store, &mut conn, &device);
        drop(conn);
        drop(lock);
        result
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?
}

fn bad_request(e: impl std::fmt::Display) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, e)
}

/// A hash prefix that matches no blob, or more than one.
fn not_found(e: impl std::fmt::Display) -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, e)
}

#[derive(Deserialize, Default)]
struct FindQuery {
    text: Option<String>,
    path: Option<String>,
    /// A glob a path must match as a whole (`--path-glob`).
    path_glob: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    mime: Option<String>,
    kind: Option<String>,
    /// Only blobs without indexed text.
    #[serde(default)]
    no_text: bool,
    after: Option<String>,
    before: Option<String>,
    /// Tags, separated by commas (which tags cannot contain): all must match.
    tags: Option<String>,
    /// `LAT,LON` or a place name
    near: Option<String>,
    /// km
    radius: Option<String>,
    /// `SOUTH,WEST,NORTH,EAST`: captured within this box.
    within: Option<String>,
    /// Only blobs with a location.
    #[serde(default)]
    located: bool,
    /// taken (the default), name, size, type or added
    sort: Option<String>,
    /// asc (the default) or desc
    order: Option<String>,
    limit: Option<usize>,
    /// `/timeline` only: year (the default), month, day, or `auto`: the
    /// finer of what the date range and the results' dates call for.
    unit: Option<String>,
    /// `/folders` only: the device to list; without one, the devices.
    device: Option<String>,
    /// `/folders` only: the folder to list, its exact bytes (ending in `/`)
    /// in hex; empty or none for the device's top.
    dir: Option<String>,
    /// `/folders` only: the first of the folder's files to list.
    offset: Option<usize>,
    /// `/folders/zip` only: older versions too.
    #[serde(default)]
    versions: bool,
    /// `/folders/zip` only: what the zip would hold, as JSON, not the zip.
    #[serde(default)]
    summary: bool,
}

impl FindQuery {
    fn into_args(self) -> Result<FindArgs, ApiError> {
        let given = |s: Option<String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let kind = given(self.kind);
        if let Some(k) = &kind
            && !KINDS.contains(&k.as_str())
        {
            return Err(bad_request(format!("unknown kind {k}")));
        }
        let near = given(self.near)
            .map(|s| query::parse_near(&s))
            .transpose()
            .map_err(bad_request)?;
        let within = given(self.within)
            .map(|s| query::parse_area(&s))
            .transpose()
            .map_err(bad_request)?;
        let path_glob = given(self.path_glob)
            .map(|g| query::PathGlob::new(&g))
            .transpose()
            .map_err(bad_request)?;
        let text = given(self.text);
        if self.no_text && text.is_some() {
            return Err(bad_request("text and no_text exclude each other"));
        }
        let radius = match given(self.radius) {
            Some(r) => query::parse_radius(&r).map_err(bad_request)?,
            None => 5.0,
        };
        let sort = match given(self.sort) {
            Some(s) => SortKey::from_str(&s, false)
                .map_err(|_| bad_request(format!("unknown sort {s}")))?,
            None => SortKey::default(),
        };
        let desc = match given(self.order).as_deref() {
            None | Some("asc") => false,
            Some("desc") => true,
            Some(o) => return Err(bad_request(format!("unknown order {o}"))),
        };
        Ok(FindArgs {
            filter: FilterArgs {
                text,
                no_text: self.no_text,
                path: given(self.path),
                artist: given(self.artist),
                album: given(self.album),
                path_glob,
                mime: given(self.mime),
                kind,
                after: given(self.after),
                before: given(self.before),
                tags: given(self.tags)
                    .map(|t| {
                        t.split(',')
                            .map(str::trim)
                            .filter(|t| !t.is_empty())
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default(),
                near,
                radius,
                within,
                located: self.located,
            },
            sort,
            desc,
            limit: Some(self.limit.unwrap_or(50).min(MAX_LIMIT)),
            ..Default::default()
        })
    }
}

async fn find(State(app): State<Shared>, Query(q): Query<FindQuery>) -> Result<Response, ApiError> {
    // Off the async threads: the first place name loads the gazetteer.
    let args = tokio::task::spawn_blocking(move || q.into_args())
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))??;
    let near_place = args
        .near
        .filter(|at| at.place.is_some())
        .map(|at| at.to_string());
    let reply = with_index(&app, move |_, conn| {
        // Errors here are nearly always the query's, such as FTS5 syntax.
        let (hits, truncated) =
            query::search(conn, &args).map_err(|e| bad_request(format!("{e:#}")))?;
        Ok(FindReply {
            hits,
            truncated,
            near_place,
        })
    })
    .await?;
    // Paths, dates and locations from the files: never kept by the browser.
    Ok(([(header::CACHE_CONTROL, NO_STORE)], axum::Json(reply)).into_response())
}

/// How the files a search finds spread over time: counts per year, month or
/// day, counted in the index. Takes the filters of `/find`; `sort`, `order`
/// and `limit` do not matter.
async fn timeline(
    State(app): State<Shared>,
    Query(mut q): Query<FindQuery>,
) -> Result<Response, ApiError> {
    // None: auto.
    let unit = match q.unit.take().as_deref().map(str::trim) {
        None | Some("") => Some(query::Unit::Year),
        Some("auto") => None,
        Some(u) => {
            Some(query::Unit::parse(u).ok_or_else(|| bad_request(format!("unknown unit {u}")))?)
        }
    };
    // They do not matter here, so a value `/find` would refuse is no error.
    (q.sort, q.order, q.limit) = (None, None, None);
    let args = tokio::task::spawn_blocking(move || q.into_args())
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))??;
    let reply = with_index(&app, move |_, conn| {
        match unit {
            Some(unit) => query::timeline(conn, &args, unit),
            None => query::timeline_auto(conn, &args),
        }
        .map_err(|e| bad_request(format!("{e:#}")))
    })
    .await?;
    // Counts of the user's files by date: never kept by the browser either.
    Ok(([(header::CACHE_CONTROL, NO_STORE)], axum::Json(reply)).into_response())
}

/// The Folders view: the devices (no `device`), or what is in one folder of a
/// device: subfolders with counts, a page of files with their versions. Takes
/// the filters of `/find`, applied to each path's current content; `path`
/// tests the path itself.
async fn folders(
    State(app): State<Shared>,
    Query(mut q): Query<FindQuery>,
) -> Result<Response, ApiError> {
    let device = q.device.take();
    let dir = match q.dir.take().as_deref().map(str::trim) {
        None | Some("") => Vec::new(),
        Some(h) => match source_path::from_hex(h) {
            Some(b) if b.ends_with(b"/") => b,
            _ => return Err(bad_request("dir must be lowercase hex bytes ending in /")),
        },
    };
    if device.is_none() && !dir.is_empty() {
        return Err(bad_request("dir needs a device"));
    }
    let offset = q.offset.take().unwrap_or(0);
    (q.sort, q.order, q.limit, q.unit) = (None, None, None, None);
    (q.versions, q.summary) = (false, false);
    let args = tokio::task::spawn_blocking(move || q.into_args())
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))??;
    let near_place = args
        .near
        .filter(|at| at.place.is_some())
        .map(|at| at.to_string());
    let reply = with_index(&app, move |_, conn| {
        let filter =
            folders::Filter::of(conn, args.filter).map_err(|e| bad_request(format!("{e:#}")))?;
        Ok(match device {
            None => serde_json::to_value(FoldersReply {
                devices: folders::devices(conn, &filter)?,
                near_place,
            }),
            Some(d) => serde_json::to_value(folders::list(conn, &d, &dir, &filter, offset)?),
        }
        .map_err(anyhow::Error::from)?)
    })
    .await?;
    // Paths and dates of the user's files: never kept by the browser.
    Ok(([(header::CACHE_CONTROL, NO_STORE)], axum::Json(reply)).into_response())
}

/// What a folder's zip would hold: `/folders/zip?summary=true`.
#[derive(Serialize)]
struct ZipSummary {
    /// The archive's file name.
    name: String,
    files: u64,
    bytes: u64,
    /// Paths left out because they lack a filename or contain `.` or `..` parts.
    skipped: u64,
}

/// A folder of the Folders view (`device`, and `dir` as `/folders` takes
/// it; none for the device's top) as a zip, as `export --folder` writes it:
/// each path's current content, with `versions` older ones too, of the paths
/// whose current content matches the filters of `/find`. With `summary`,
/// only what it would hold.
///
/// The plan is made under the shared lock, like any read; the zip is then
/// streamed without it, as `content` serves a file: blobs never change, so a
/// long download holds off no ingest. One removed meanwhile ends the download
/// with an error. The zip is written in a blocking thread into a small
/// channel feeding the response, so nothing is kept on disk and a browser
/// that goes away stops the thread at its next write.
async fn folder_zip(
    State(app): State<Shared>,
    Query(mut q): Query<FindQuery>,
) -> Result<Response, ApiError> {
    let device = q
        .device
        .take()
        .filter(|d| !d.is_empty())
        .ok_or_else(|| bad_request("a device is needed"))?;
    let dir = match q.dir.take().as_deref().map(str::trim) {
        None | Some("") => b"/".to_vec(),
        Some(h) => match source_path::from_hex(h) {
            Some(b)
                if b.starts_with(b"/")
                    && b.ends_with(b"/")
                    && !b.split(|&c| c == b'/').any(|p| p == b"." || p == b"..") =>
            {
                b
            }
            _ => {
                return Err(bad_request(
                    "dir must be lowercase hex bytes of an absolute folder, ending in /",
                ));
            }
        },
    };
    let (versions, summary) = (q.versions, q.summary);
    (q.sort, q.order, q.limit, q.unit, q.offset) = (None, None, None, None, None);
    (q.versions, q.summary) = (false, false);
    let args = tokio::task::spawn_blocking(move || q.into_args())
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))??;
    let (plan, root) = with_index(&app, move |_, conn| {
        let filter =
            folders::Filter::of(conn, args.filter).map_err(|e| bad_request(format!("{e:#}")))?;
        let root = folder_export::root_name(&device, &dir, true)?;
        let plan = folder_export::plan(conn, &device, &dir, &root, &filter, versions, true)?;
        Ok((plan, root))
    })
    .await?;
    // A folder name may be as long as a file name can be: shortened so the
    // `.zip` still fits.
    let name = String::from_utf8_lossy(&export::with_suffix(&root, b".zip", false)).into_owned();
    if summary {
        return Ok(no_store(ZipSummary {
            name,
            files: plan.files,
            bytes: plan.bytes,
            skipped: plan.skipped,
        }));
    }
    if plan.files == 0 {
        return Err(not_found("nothing in this folder matches"));
    }
    let (tx, rx) = tokio::sync::mpsc::channel(ZIP_CHUNKS);
    let store = Store::at(&app.root);
    tokio::task::spawn_blocking(move || {
        if let Err(e) = stream_zip(&store, &plan, &tx) {
            // The response has begun, so it can only be cut off.
            say!("a zip download failed: {e:#}");
            let _ = tx.blocking_send(Err(std::io::Error::other(format!("{e:#}"))));
        }
    });
    let h = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/zip"),
        ),
        (
            header::CONTENT_DISPOSITION,
            header_value(&content_disposition(false, &name)),
        ),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
        (header::CACHE_CONTROL, NO_STORE),
    ];
    Ok((h, Body::from_stream(ChunkStream(rx))).into_response())
}

/// Write `plan` as a zip into `tx`. A browser that went away is no error:
/// whatever failed then (a write into the closed channel, wherever in the
/// zip), there is no one to tell.
fn stream_zip(store: &Store, plan: &folder_export::Plan, tx: &ZipSender) -> Result<()> {
    let out = ChannelWriter {
        tx: tx.clone(),
        buf: Vec::with_capacity(ZIP_CHUNK),
    };
    let write = || {
        let out = folder_export::write_archive(store, plan, archive::Format::Zip, out, |_| {})?;
        Ok(std::io::Write::flush(&mut { out })?)
    };
    // A panic must cut the download off too, not end it as if complete.
    let result: Result<()> = std::panic::catch_unwind(std::panic::AssertUnwindSafe(write))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("writing the zip panicked")));
    match result {
        Err(_) if tx.is_closed() => Ok(()),
        r => r,
    }
}

/// A zip download's chunks in flight: at most this many, of this size.
const ZIP_CHUNKS: usize = 4;
const ZIP_CHUNK: usize = 64 * 1024;

type Chunk = std::io::Result<Vec<u8>>;
type ZipSender = tokio::sync::mpsc::Sender<Chunk>;

/// Writes into a channel, in chunks; fails with `BrokenPipe` once the
/// receiving end (the response) is gone.
struct ChannelWriter {
    tx: ZipSender,
    buf: Vec<u8>,
}

impl ChannelWriter {
    fn send(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::replace(&mut self.buf, Vec::with_capacity(ZIP_CHUNK));
        self.tx.blocking_send(Ok(chunk)).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "the browser went away")
        })
    }
}

impl std::io::Write for ChannelWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.buf.len() >= ZIP_CHUNK {
            self.send()?;
        }
        let n = data.len().min(ZIP_CHUNK - self.buf.len());
        self.buf.extend_from_slice(&data[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.send()
    }
}

/// The receiving end of a [`ChannelWriter`], as a response body.
struct ChunkStream(tokio::sync::mpsc::Receiver<Chunk>);

impl futures_core::Stream for ChunkStream {
    type Item = Chunk;
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Chunk>> {
        self.0.poll_recv(cx)
    }
}

/// A selection in the Folders view: rows ticked and unticked, and earlier
/// versions ticked by themselves.
#[derive(Deserialize)]
struct SelectionRequest {
    marks: Vec<MarkRequest>,
    #[serde(default)]
    versions: Vec<VersionRequest>,
    /// Only the counts, not the files.
    #[serde(default)]
    summary: bool,
}

#[derive(Deserialize)]
struct MarkRequest {
    device: String,
    /// Exact bytes in lowercase hex: empty for the whole device, ending in
    /// `/` for a folder, else a file.
    path: String,
    include: bool,
}

#[derive(Deserialize)]
struct VersionRequest {
    device: String,
    /// The file's exact bytes in lowercase hex.
    path: String,
    /// The version's whole hash.
    hash: String,
}

#[derive(Serialize)]
struct SelectionReply {
    /// Different contents: what an action changes.
    files: usize,
    /// Different paths selected.
    paths: usize,
    bytes: u64,
    /// The files, as `/find` lists them, unless `summary` or there are more
    /// than an action takes (`MAX_LIMIT`).
    #[serde(skip_serializing_if = "Option::is_none")]
    hits: Option<Vec<query::Hit>>,
    /// The files also ingested from paths outside the selection; with
    /// `hits` only (a lookup per file).
    #[serde(skip_serializing_if = "Option::is_none")]
    elsewhere: Option<ElsewhereReply>,
    /// The rows given that select nothing: dropping them changes nothing.
    unused: UnusedReply,
}

/// Positions in the request's `marks` and `versions`.
#[derive(Serialize)]
struct UnusedReply {
    marks: Vec<usize>,
    versions: Vec<usize>,
}

#[derive(Serialize)]
struct ElsewhereReply {
    files: usize,
    /// Their hashes, with `hits`.
    #[serde(skip_serializing_if = "Option::is_none")]
    hashes: Option<Vec<String>>,
    /// The devices of their other paths, the first of those paths, and how
    /// many there are.
    devices: Vec<String>,
    other_paths: Vec<folders::OtherPath>,
    other_path_count: usize,
}

/// What a selection in the Folders view holds: each different content once,
/// with the counts the toolbar and dialogs show. Takes the filters of `/find`
/// in the query, as `/folders` does: a folder selects the paths it lists.
/// Only reads: actions then take the hashes, as for files picked in a list.
async fn folder_selection(
    State(app): State<Shared>,
    Query(mut q): Query<FindQuery>,
    axum::Json(req): axum::Json<SelectionRequest>,
) -> Result<Response, ApiError> {
    if req.marks.len() + req.versions.len() > MAX_LIMIT {
        return Err(bad_request(format!(
            "at most {MAX_LIMIT} rows can be ticked or unticked"
        )));
    }
    let bytes = |h: &str| {
        source_path::from_hex(h).ok_or_else(|| bad_request(format!("{h}: not lowercase hex bytes")))
    };
    let mut marks = Vec::with_capacity(req.marks.len());
    for m in req.marks {
        marks.push(folders::Mark {
            path: bytes(&m.path)?,
            device: m.device,
            include: m.include,
        });
    }
    let mut versions = Vec::with_capacity(req.versions.len());
    for v in req.versions {
        if v.hash.len() != 64 || !v.hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad_request(format!("{}: not a whole hash", v.hash)));
        }
        versions.push(folders::VersionPick {
            path: bytes(&v.path)?,
            device: v.device,
            hash: v.hash.to_ascii_lowercase(),
        });
    }
    let summary = req.summary;
    (q.sort, q.order, q.limit, q.unit, q.offset) = (None, None, None, None, None);
    (q.device, q.dir, q.versions, q.summary) = (None, None, false, false);
    let args = tokio::task::spawn_blocking(move || q.into_args())
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))??;
    let reply = with_index(&app, move |_, conn| {
        let filter =
            folders::Filter::of(conn, args.filter).map_err(|e| bad_request(format!("{e:#}")))?;
        // The files only for the dialogs: not to count, nor more than an
        // action takes.
        let up_to = (!summary).then_some(MAX_LIMIT);
        let s = folders::select(conn, &filter, &marks, &versions, up_to)?;
        let hits = s
            .elsewhere
            .is_some()
            .then(|| query::hits_of(conn, &s.hashes))
            .transpose()?;
        let elsewhere = s.elsewhere.map(|e| ElsewhereReply {
            files: e.hashes.len(),
            hashes: hits.as_ref().map(|_| e.hashes),
            devices: e.devices,
            other_paths: e.other_paths,
            other_path_count: e.other_path_count,
        });
        Ok(SelectionReply {
            files: s.files,
            paths: s.paths,
            bytes: s.bytes,
            hits,
            elsewhere,
            unused: UnusedReply {
                marks: s.unused_marks,
                versions: s.unused_versions,
            },
        })
    })
    .await?;
    // Paths and tags of the user's files: never kept by the browser.
    Ok(no_store(reply))
}

#[derive(Serialize)]
struct FoldersReply {
    devices: Vec<folders::Device>,
    /// The place `near` named and its coordinates, when it was a name, as
    /// `/find` says.
    near_place: Option<String>,
}

async fn blob(
    State(app): State<Shared>,
    UrlPath(hash): UrlPath<String>,
) -> Result<Response, ApiError> {
    let reply = with_index(&app, move |store, conn| {
        let hash = db::resolve(conn, &hash).map_err(not_found)?;
        Ok(query::blob_reply(store, conn, &hash)?)
    })
    .await?;
    Ok(axum::Json(reply).into_response())
}

#[derive(Deserialize)]
struct TagsRequest {
    /// The blob's tags after the change: all of them.
    tags: Vec<String>,
}

/// Give a blob exactly these tags, in one write; replies with its details.
/// The whole set, not one change: a tag editor may make several at once.
async fn set_tags(
    State(app): State<Shared>,
    UrlPath(hash): UrlPath<String>,
    axum::Json(req): axum::Json<TagsRequest>,
) -> Result<Response, ApiError> {
    let reply = with_index_mut(&app, move |store, conn, device| {
        let hash = db::resolve(conn, &hash).map_err(not_found)?;
        let records = annotate::set_tags_records(conn, &hash, &req.tags).map_err(bad_request)?;
        annotate::record(store, conn, device, &records)?;
        Ok(query::blob_reply(store, conn, &hash)?)
    })
    .await?;
    Ok(axum::Json(reply).into_response())
}

/// Each field: absent leaves it as it is, null undoes its correction, a
/// value sets it.
#[derive(Deserialize)]
struct CorrectionRequest {
    #[serde(default, deserialize_with = "present")]
    taken_at: Option<Option<String>>,
    /// `LAT,LON` or a place name.
    #[serde(default, deserialize_with = "present")]
    location: Option<Option<String>>,
}

/// A field that is present, null or not: `Some(None)` for null.
fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Serialize)]
struct CorrectionReply {
    #[serde(flatten)]
    blob: BlobReply,
    /// The place a location name was taken to be, with its coordinates.
    place: Option<String>,
}

/// The corrections a request asks for, and the place a location name was
/// taken to be. Off the async threads: a place name loads the gazetteer.
async fn parse_corrections(
    taken_at: Option<Option<String>>,
    location: Option<Option<String>>,
) -> Result<(Vec<Correction>, Option<String>), ApiError> {
    tokio::task::spawn_blocking(move || {
        let mut changes = Vec::new();
        let mut place = None;
        let given = |s: String| Some(s.trim().to_string()).filter(|s| !s.is_empty());
        if let Some(t) = taken_at {
            let t = t
                .and_then(given)
                .map(|t| annotate::parse_taken(&t))
                .transpose();
            changes.push(Correction::TakenAt(t.map_err(bad_request)?));
        }
        if let Some(l) = location {
            let at = l
                .and_then(given)
                .map(|l| query::parse_near(&l))
                .transpose()
                .map_err(bad_request)?;
            place = at.filter(|at| at.place.is_some()).map(|at| at.to_string());
            changes.push(Correction::Location(at.map(|at| at.location())));
        }
        Ok::<_, ApiError>((changes, place))
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?
}

async fn correct(
    State(app): State<Shared>,
    UrlPath(hash): UrlPath<String>,
    axum::Json(req): axum::Json<CorrectionRequest>,
) -> Result<Response, ApiError> {
    let (changes, place) = parse_corrections(req.taken_at, req.location).await?;
    let blob = with_index_mut(&app, move |store, conn, device| {
        let hash = db::resolve(conn, &hash).map_err(not_found)?;
        let records = annotate::correct_records(conn, &hash, &changes)?;
        annotate::record(store, conn, device, &records)?;
        Ok(query::blob_reply(store, conn, &hash)?)
    })
    .await?;
    Ok(axum::Json(CorrectionReply { blob, place }).into_response())
}

/// One change to many files: tags added and removed, and corrections as
/// for one file (absent leaves a field, null undoes its correction).
#[derive(Deserialize)]
struct BatchRequest {
    /// Hashes or prefixes of them, as `find` lists them.
    hashes: Vec<String>,
    #[serde(default)]
    add_tags: Vec<String>,
    #[serde(default)]
    remove_tags: Vec<String>,
    #[serde(default, deserialize_with = "present")]
    taken_at: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    location: Option<Option<String>>,
}

#[derive(Serialize)]
struct BatchReply {
    /// Files found, of those named.
    files: usize,
    /// The full hashes of the files that changed. The others already were
    /// as asked.
    changed: Vec<String>,
    /// Records written to the log.
    records: usize,
    /// For each tag added or removed, the files that gained or lost it: what
    /// an undo changes back.
    tag_changes: Vec<TagChange>,
    /// The files that were not found, such as one removed meanwhile.
    errors: Vec<BatchError>,
    /// The place a location name was taken to be, with its coordinates.
    place: Option<String>,
}

#[derive(Serialize)]
struct TagChange {
    tag: String,
    added: bool,
    hashes: Vec<String>,
}

#[derive(Serialize)]
struct BatchError {
    hash: String,
    error: String,
}

/// Change many files in one write: one lock, one log sync. Files that are
/// not found are listed in the reply; the others change all the same.
async fn batch(
    State(app): State<Shared>,
    axum::Json(req): axum::Json<BatchRequest>,
) -> Result<Response, ApiError> {
    if req.hashes.is_empty() {
        return Err(bad_request("no files given"));
    }
    if req.hashes.len() > MAX_LIMIT {
        return Err(bad_request(format!(
            "at most {MAX_LIMIT} files can be changed at once"
        )));
    }
    if req.add_tags.len() + req.remove_tags.len() > MAX_BATCH_TAGS {
        return Err(bad_request(format!(
            "at most {MAX_BATCH_TAGS} tags can be added or removed at once"
        )));
    }
    let (corrections, place) = parse_corrections(req.taken_at, req.location).await?;
    // Checked before taking the lock: a bad request waits for nothing.
    let change = annotate::BatchChange::new(&req.add_tags, &req.remove_tags, corrections)
        .map_err(bad_request)?;
    if change.is_empty() {
        return Err(bad_request("nothing to change"));
    }
    let prefixes = req.hashes;
    let reply = with_index_mut(&app, move |store, conn, device| {
        let mut given = std::collections::HashSet::new();
        let mut seen = std::collections::HashSet::new();
        let mut hashes = Vec::new();
        let mut errors = Vec::new();
        for p in prefixes {
            // Each file and each error once.
            if !given.insert(p.to_ascii_lowercase()) {
                continue;
            }
            match db::resolve(conn, &p) {
                Ok(h) => {
                    if seen.insert(h.clone()) {
                        hashes.push(h);
                    }
                }
                Err(e) => errors.push(BatchError {
                    hash: p,
                    error: format!("{e:#}"),
                }),
            }
        }
        // Its errors are the store's, not the request's: checked above.
        let records = annotate::batch_records(conn, &hashes, &change)?;
        annotate::record(store, conn, device, &records)?;
        let touched: std::collections::HashSet<&str> = records.iter().map(|r| r.hash()).collect();
        let changed = hashes
            .iter()
            .filter(|h| touched.contains(h.as_str()))
            .cloned()
            .collect();
        let mut tag_changes: Vec<TagChange> = Vec::new();
        for r in &records {
            let (tag, added) = match r {
                Record::Tag { tag, .. } => (tag, true),
                Record::Untag { tag, .. } => (tag, false),
                _ => continue,
            };
            let hash = r.hash().to_string();
            match tag_changes
                .iter_mut()
                .find(|c| c.added == added && &c.tag == tag)
            {
                Some(c) => c.hashes.push(hash),
                None => tag_changes.push(TagChange {
                    tag: tag.clone(),
                    added,
                    hashes: vec![hash],
                }),
            }
        }
        Ok(BatchReply {
            files: hashes.len(),
            changed,
            records: records.len(),
            tag_changes,
            errors,
            place,
        })
    })
    .await?;
    Ok(axum::Json(reply).into_response())
}

/// Remove files from the store, as `castle remove --yes` does.
#[derive(Deserialize)]
struct RemoveRequest {
    /// Whole hashes, not prefixes: what is removed is exactly what the UI
    /// showed.
    hashes: Vec<String>,
    /// The number of different files the user confirmed removing: must be the
    /// number of different hashes given.
    confirm: usize,
}

#[derive(Serialize)]
struct RemoveReply {
    /// The hashes of the files removed.
    removed: Vec<String>,
    /// Their total size.
    bytes: i64,
    /// The files that were not found, such as one removed meanwhile.
    errors: Vec<BatchError>,
    /// Set if the log still has the removed files' history (source paths,
    /// tags), which `castle reindex` tries again to forget.
    warning: Option<String>,
}

/// Permanently remove files from the store: tombstones in the log, the
/// log's history of them forgotten, blobs and OCR text deleted (see
/// `maintenance::remove_resolved`). Refused unless `serve.allow_remove`.
/// Files no longer in the index are skipped and listed; the rest are
/// removed in one write.
async fn remove(
    State(app): State<Shared>,
    axum::Json(req): axum::Json<RemoveRequest>,
) -> Result<Response, ApiError> {
    if !app.allow_remove {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "removing files is turned off in the config (serve.allow_remove = false)",
        ));
    }
    if req.hashes.is_empty() {
        return Err(bad_request("no files given"));
    }
    if req.hashes.len() > MAX_LIMIT {
        return Err(bad_request(format!(
            "at most {MAX_LIMIT} files can be removed at once"
        )));
    }
    let mut hashes = Vec::new();
    for h in req.hashes {
        if h.len() != 64 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad_request(format!("{h}: not a whole hash")));
        }
        let h = h.to_ascii_lowercase();
        if !hashes.contains(&h) {
            hashes.push(h);
        }
    }
    if req.confirm != hashes.len() {
        return Err(bad_request(format!(
            "confirmed removing {} files, but {} were given; nothing was removed",
            req.confirm,
            hashes.len()
        )));
    }
    let ocr = Arc::clone(&app.ocr);
    let reply = with_index_mut(&app, move |store, conn, device| {
        let sizes = (|| -> Result<Vec<Option<i64>>> {
            let mut size = conn.prepare("SELECT size FROM blobs WHERE hash = ?1")?;
            let sizes = hashes
                .iter()
                .map(|h| size.query_row([h], |r| r.get(0)).optional());
            Ok(sizes.collect::<rusqlite::Result<_>>()?)
        })()?;
        let mut found = Vec::new();
        let mut errors = Vec::new();
        let mut bytes = 0;
        for (h, size) in hashes.into_iter().zip(sizes) {
            match size {
                Some(s) => {
                    bytes += s;
                    found.push(h);
                }
                None => errors.push(BatchError {
                    error: format!("no file {h} (removed meanwhile?)"),
                    hash: h,
                }),
            }
        }
        let mut warning = None;
        if !found.is_empty() {
            // Every one is in the index, so none needs the log's word.
            let logged = std::collections::HashSet::new();
            let removed = maintenance::remove_resolved(store, conn, &found, &logged, device);
            // After removing, so that jobs queued meanwhile go too, and only
            // for files that are gone: a removal failing before its
            // tombstones are logged leaves the files, and their jobs. A job
            // running cannot keep its result before this (the lock is held).
            // Only the files asked about are looked up, not the whole index;
            // if that fails, all their jobs go (better than names kept).
            let gone = (|| -> Result<std::collections::HashSet<String>> {
                let mut indexed = conn.prepare("SELECT 1 FROM blobs WHERE hash = ?1")?;
                let mut gone = std::collections::HashSet::new();
                for h in &found {
                    if !indexed.exists([h])? {
                        gone.insert(h.clone());
                    }
                }
                Ok(gone)
            })()
            .unwrap_or_else(|_| found.iter().cloned().collect());
            ocr.forget_hashes(&gone);
            let forgotten = removed
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
            say!(
                "removed {} file(s), {}, from the web UI",
                found.len(),
                query::human_bytes(bytes)
            );
            if let Err(e) = forgotten {
                let w = format!(
                    "the log still has the history of the removed files (source paths, \
                     tags): {e:#}. `castle reindex` tries again"
                );
                say!("warn: {w}");
                warning = Some(w);
            }
        }
        Ok(RemoveReply {
            removed: found,
            bytes,
            errors,
            warning,
        })
    })
    .await?;
    Ok(axum::Json(reply).into_response())
}

// ---------------------------------------------------------------------------
// Adding files (`web_ingest`)
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct IngestInfo {
    /// `ocr.on_ingest`: whether OCR of new scans starts ticked.
    ocr_on_ingest: bool,
    /// Bytes free on the store's filesystem, if known.
    free_bytes: Option<u64>,
}

/// What *Add files* starts with.
async fn ingest_info(State(app): State<Shared>) -> Result<Response, ApiError> {
    let root = app.root.clone();
    let free_bytes = tokio::task::spawn_blocking(move || web_ingest::free_bytes(&root))
        .await
        .ok()
        .flatten();
    Ok(no_store(IngestInfo {
        ocr_on_ingest: app.ocr_on_ingest,
        free_bytes,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckRequest {
    device: String,
    files: Vec<web_ingest::FileEntry>,
}

#[derive(Serialize)]
struct CheckReply {
    /// For each file: it need not be sent (`web_ingest::unchanged`).
    unchanged: Vec<bool>,
    /// For each file not to send, its content, to tag (`/api/ingest/tag`);
    /// null for the others.
    hashes: Vec<Option<String>>,
}

/// Which of the files picked need not be uploaded.
async fn ingest_check(
    State(app): State<Shared>,
    axum::Json(req): axum::Json<CheckRequest>,
) -> Result<Response, ApiError> {
    web_ingest::check_device(&req.device).map_err(bad_request)?;
    if req.files.len() > web_ingest::MAX_CHECK {
        return Err(bad_request(format!(
            "at most {} files can be checked at once",
            web_ingest::MAX_CHECK
        )));
    }
    for f in &req.files {
        web_ingest::source_path(&f.path).map_err(bad_request)?;
    }
    let hashes = with_index(&app, move |store, conn| {
        Ok(web_ingest::unchanged(store, conn, &req.device, &req.files)?)
    })
    .await?;
    Ok(no_store(CheckReply {
        unchanged: hashes.iter().map(Option::is_some).collect(),
        hashes,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TagUnchangedRequest {
    device: String,
    tags: Vec<String>,
    /// Content of files not sent, as unchanged (`CheckReply::hashes`).
    hashes: Vec<String>,
}

/// Tag the content of files *Add files* did not send, as unchanged, with
/// the run's tags: logged in the device's log, as `castle ingest --tag`
/// does, not the hostname's as other tags from the UI.
async fn ingest_tag(
    State(app): State<Shared>,
    axum::Json(req): axum::Json<TagUnchangedRequest>,
) -> Result<Response, ApiError> {
    let root = app.root.clone();
    let reply = tokio::task::spawn_blocking(move || {
        web_ingest::tag_unchanged(&root, &req.device, &req.tags, &req.hashes)
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?
    .map_err(ingest_failure)?;
    Ok(no_store(reply))
}

fn ingest_failure(f: web_ingest::Failure) -> ApiError {
    match f {
        web_ingest::Failure::Bad(e) => bad_request(format!("{e:#}")),
        web_ingest::Failure::Busy => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "another castle command is using the store; the files are sent again \
             when it has finished",
        ),
        web_ingest::Failure::Store(e) => {
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
        }
    }
}

#[derive(Serialize)]
struct UploadReply {
    /// For each file of the upload, in its order.
    files: Vec<web_ingest::FileReply>,
    /// What the run's tags did.
    tags: web_ingest::TagReply,
    /// OCR jobs queued for new scans, when asked for.
    ocr_queued: usize,
    /// Why new scans were not queued for OCR, if they were not.
    #[serde(skip_serializing_if = "Option::is_none")]
    ocr_error: Option<String>,
}

/// Receive an upload (see `web_ingest`). Its bytes go to a blocking thread
/// as they arrive, which copies them into the store.
async fn ingest_upload(
    State(app): State<Shared>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    // Not a type a form can send, as the JSON of other changes is not: a
    // page elsewhere cannot post here without asking first (CORS).
    let octets = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("application/octet-stream"));
    if !octets {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "an upload is sent as application/octet-stream",
        ));
    }
    let permit = app
        .uploads
        .clone()
        .acquire_owned()
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let root = app.root.clone();
    let work = tokio::task::spawn_blocking(move || {
        // Held until the copies are published or deleted, even if the
        // browser goes away and this request is dropped meanwhile.
        let _permit = permit;
        web_ingest::receive(
            &root,
            &mut ChannelReader {
                rx,
                chunk: axum::body::Bytes::new(),
            },
        )
    });
    let mut stream = body.into_data_stream();
    loop {
        let next =
            std::future::poll_fn(|cx| futures_core::Stream::poll_next(Pin::new(&mut stream), cx))
                .await;
        let sent = match next {
            None => break,
            Some(Ok(bytes)) => tx.send(Ok(bytes)).await,
            Some(Err(e)) => {
                let _ = tx.send(Err(std::io::Error::other(e))).await;
                break;
            }
        };
        // Done reading (or failed): the rest is not needed.
        if sent.is_err() {
            break;
        }
    }
    drop(tx);
    let received = work
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .map_err(ingest_failure)?;
    let (mut ocr_queued, mut ocr_error) = (0, None);
    if received.ocr && !received.without_text.is_empty() {
        let n = received.without_text.len();
        match queue_ocr(&app, received.without_text, None, false).await {
            Ok(reply) => {
                ocr_queued = reply.jobs.len();
                if let Some(e) = reply.errors.first() {
                    ocr_error = Some(format!(
                        "{} of {n} new scans were not queued for OCR: {}",
                        reply.errors.len(),
                        e.error
                    ));
                }
            }
            Err(e) => ocr_error = Some(e.message),
        }
    }
    Ok(no_store(UploadReply {
        files: received.files,
        tags: received.tags,
        ocr_queued,
        ocr_error,
    }))
}

/// A request body, chunk by chunk from the async side, read as a file is.
struct ChannelReader {
    rx: tokio::sync::mpsc::Receiver<std::io::Result<axum::body::Bytes>>,
    chunk: axum::body::Bytes,
}

impl std::io::Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.chunk.is_empty() {
            match self.rx.blocking_recv() {
                None => return Ok(0),
                Some(chunk) => self.chunk = chunk?,
            }
        }
        let n = buf.len().min(self.chunk.len());
        buf[..n].copy_from_slice(&self.chunk.split_to(n));
        Ok(n)
    }
}

// ---------------------------------------------------------------------------
// OCR jobs
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct OcrLanguages {
    /// Whether OCR can run: its tools are installed.
    available: bool,
    /// Why not, if it cannot.
    error: Option<String>,
    /// Languages tesseract has data for.
    languages: Vec<String>,
    /// Used when a request names none (`ocr.languages`), as `deu+eng`;
    /// only those installed, so maybe empty.
    default: String,
}

/// The languages tesseract has, asked once it answers: a failure (tesseract
/// not installed yet) is asked again next time.
async fn installed_langs(app: &Shared) -> Result<Vec<String>, String> {
    if let Some(l) = app.ocr_installed.get() {
        return Ok(l.clone());
    }
    let found =
        tokio::task::spawn_blocking(|| ocr::installed_languages().map_err(|e| format!("{e:#}")))
            .await
            .unwrap_or_else(|e| Err(e.to_string()))?;
    Ok(app.ocr_installed.get_or_init(|| found).clone())
}

#[derive(Deserialize)]
struct ScanLanguage {
    lang: String,
}

// Independent of the queue, store locks and upload permits. Bound even the
// body reads and keep the permit until a disconnected client's worker exits.
async fn scan_header(
    State(app): State<Shared>,
    Query(q): Query<ScanLanguage>,
    req: Request,
) -> Result<Response, ApiError> {
    static SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let unavailable = || ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Scan naming unavailable");
    let permit = SLOT.try_acquire().map_err(|_| unavailable())?;
    let installed = installed_langs(&app).await.map_err(|_| unavailable())?;
    let langs = ocr::check_langs(&q.lang, &installed, "scan languages").map_err(bad_request)?;
    let jpeg = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        axum::body::to_bytes(req.into_body(), 16 << 20),
    )
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| bad_request("Cannot read scan"))?;

    let guard = CancelOnDrop::default();
    let cancel = guard.0.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        ocr::scan_header(&jpeg, &langs, &cancel)
    })
    .await
    .ok()
    .flatten()
    .map(no_store)
    .ok_or_else(unavailable)
}

async fn ocr_languages(State(app): State<Shared>) -> Result<Response, ApiError> {
    let (languages, error) = match installed_langs(&app).await {
        Ok(l) => {
            let error = ocr::missing_tools().or_else(|| {
                l.is_empty()
                    .then(|| "tesseract has no language data installed".to_string())
            });
            (l, error)
        }
        Err(e) => (Vec::new(), Some(e)),
    };
    // Only languages it has: the UI starts with these picked.
    let default = app
        .ocr_langs
        .split('+')
        .filter(|l| languages.iter().any(|i| i == l))
        .collect::<Vec<_>>()
        .join("+");
    Ok(axum::Json(OcrLanguages {
        available: error.is_none(),
        error,
        languages,
        default,
    })
    .into_response())
}

#[derive(Serialize)]
struct OcrJobs {
    jobs: Vec<ocr_jobs::JobInfo>,
}

/// Jobs name files: like search results, never kept by the browser.
fn no_store(body: impl Serialize) -> Response {
    ([(header::CACHE_CONTROL, NO_STORE)], axum::Json(body)).into_response()
}

async fn ocr_list(State(app): State<Shared>) -> Result<Response, ApiError> {
    Ok(no_store(OcrJobs {
        jobs: app.ocr.list(),
    }))
}

#[derive(Deserialize)]
struct OcrRequest {
    /// Hashes or prefixes of them.
    hashes: Vec<String>,
    /// Tesseract languages, as `deu+eng`; else the default.
    lang: Option<String>,
    /// Photos are OCRed too: they were asked for, one by one or as picked.
    #[serde(default)]
    images: bool,
}

#[derive(Serialize)]
struct OcrReply {
    /// A job for each file queued, or one already queued or running for it.
    jobs: Vec<ocr_jobs::JobInfo>,
    /// The files not queued, and why.
    errors: Vec<BatchError>,
}

/// Queue OCR of files never OCRed. Replies at once; `GET /api/ocr` tells
/// how the jobs are doing.
async fn ocr_start(
    State(app): State<Shared>,
    axum::Json(req): axum::Json<OcrRequest>,
) -> Result<Response, ApiError> {
    if req.hashes.is_empty() {
        return Err(bad_request("no files given"));
    }
    if req.hashes.len() > MAX_LIMIT {
        return Err(bad_request(format!(
            "at most {MAX_LIMIT} files can be OCRed at once"
        )));
    }
    Ok(no_store(
        queue_ocr(&app, req.hashes, req.lang, req.images).await?,
    ))
}

async fn ocr_options(app: &Shared, lang: Option<String>) -> Result<ocr::Options, ApiError> {
    // Only languages tesseract has: the value goes to it as an argument.
    let installed = installed_langs(app).await.map_err(bad_request)?;
    let lang = lang.unwrap_or_else(|| app.ocr_langs.clone());
    let options = ocr::Options::with_installed(&lang, &installed, "the languages asked for")
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(options)
}

#[derive(Deserialize)]
struct SearchableRequest {
    lang: Option<String>,
}

async fn searchable(
    State(app): State<Shared>,
    UrlPath(hash): UrlPath<String>,
    axum::Json(req): axum::Json<SearchableRequest>,
) -> Result<Response, ApiError> {
    let options = ocr_options(&app, req.lang).await?;
    searchable_download(app, hash, options).await
}

#[derive(Default)]
struct CancelOnDrop(Arc<AtomicBool>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

type SearchablePermit = tokio::sync::OwnedMutexGuard<()>;

fn searchable_permit(app: &Shared) -> Result<SearchablePermit, ApiError> {
    app.searchable.clone().try_lock_owned().map_err(|_| {
        ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "Another searchable PDF is being prepared. Try again shortly.",
        )
    })
}

async fn scan_pdf(
    State(app): State<Shared>,
    Query(q): Query<ScanLanguage>,
    req: Request,
) -> Result<Response, ApiError> {
    let options = ocr_options(&app, Some(q.lang.replace(' ', "+"))).await?;
    scan_preview(app, req, options).await
}

async fn scan_preview(
    app: Shared,
    req: Request,
    options: ocr::Options,
) -> Result<Response, ApiError> {
    let permit = searchable_permit(&app)?;
    let limit = ocr::searchable::MAX_INPUT;
    let too_large = || ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "Scan exceeds 132 MiB");
    let length = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|h| h.to_str().ok()?.parse::<u64>().ok())
        .unwrap_or(0);
    if length > limit {
        return Err(too_large());
    }
    // A large scan on a mobile link can take minutes. Release the shared
    // export slot if the upload stops making progress.
    const IDLE: Duration = Duration::from_secs(30);
    let mut bytes = Vec::with_capacity(length as usize);
    let mut stream = req.into_body().into_data_stream();
    let mut deadline = tokio::time::Instant::now() + IDLE;
    loop {
        let next =
            std::future::poll_fn(|cx| futures_core::Stream::poll_next(Pin::new(&mut stream), cx));
        let chunk = tokio::time::timeout_at(deadline, next).await.map_err(|_| {
            ApiError::new(StatusCode::REQUEST_TIMEOUT, "Timed out receiving the scan")
        })?;
        let Some(chunk) = chunk else { break };
        let chunk = chunk.map_err(|_| bad_request("Incomplete scan"))?;
        if chunk.len() > limit as usize - bytes.len() {
            return Err(too_large());
        }
        if !chunk.is_empty() {
            bytes.extend_from_slice(&chunk);
            deadline = tokio::time::Instant::now() + IDLE;
        }
    }
    searchable_response(permit, move |cancel| {
        let (export, text) = options.searchable_scan(bytes, Some(cancel))?;
        Ok((export, Some(text)))
    })
    .await
}

async fn searchable_download(
    app: Shared,
    hash: String,
    options: ocr::Options,
) -> Result<Response, ApiError> {
    let permit = searchable_permit(&app)?;
    let path = with_index(&app, move |store, conn| {
        let hash = db::resolve(conn, &hash).map_err(not_found)?;
        let mime: Option<String> = conn
            .query_row("SELECT mime FROM blobs WHERE hash = ?1", [&hash], |r| {
                r.get(0)
            })
            .map_err(anyhow::Error::from)?;
        if mime.as_deref() != Some("application/pdf") {
            return Err(bad_request("Searchable export needs a scanned PDF"));
        }
        Ok(store.blob_path(&hash))
    })
    .await?;

    searchable_response(permit, move |cancel| {
        Ok((options.searchable(&path, Some(cancel))?, None))
    })
    .await
}

// Disconnects drop the handler. Signal the current tool, keeping the
// permit on the worker until even a cancelled export releases its pages.
async fn searchable_response(
    permit: SearchablePermit,
    work: impl FnOnce(&AtomicBool) -> Result<(ocr::searchable::Export, Option<String>)> + Send + 'static,
) -> Result<Response, ApiError> {
    let guard = CancelOnDrop::default();
    let cancel = guard.0.clone();
    let ((export, preview), permit) =
        tokio::task::spawn_blocking(move || work(&cancel).map(|result| (result, permit)))
            .await
            .map_err(|_| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Searchable export failed",
                )
            })?
            .map_err(|e| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, format!("{e:#}")))?;
    // A paused download can retain any chunk even after the body is
    // dropped. Keep the permit until all allocations have been released.
    struct Download<T> {
        bytes: T,
        _permit: Arc<SearchablePermit>,
    }
    impl<T: AsRef<[u8]>> AsRef<[u8]> for Download<T> {
        fn as_ref(&self) -> &[u8] {
            self.bytes.as_ref()
        }
    }
    let permit = Arc::new(permit);
    // A scan response prefixes the PDF with the UTF-8 preview. The browser
    // can slice the response Blob without decoding the PDF or using base64.
    let mut parts = Vec::new();
    let mut headers = HeaderMap::new();
    if let Some(text) = preview {
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        headers.insert("x-castle-preview-bytes", HeaderValue::from(text.len()));
        parts.push(Bytes::from_owner(Download {
            bytes: text.into_bytes(),
            _permit: permit.clone(),
        }));
    } else {
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/pdf"),
        );
        headers.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment; filename=\"searchable.pdf\""),
        );
    }
    parts.push(Bytes::from_owner(Download {
        bytes: export.original,
        _permit: permit.clone(),
    }));
    parts.push(Bytes::from_owner(Download {
        bytes: export.update,
        _permit: permit,
    }));
    let len = parts.iter().map(Bytes::len).sum::<usize>();
    let body = Body::from_stream(PdfParts(parts.into_iter()));
    let missing = export
        .empty_pages
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    headers.insert(header::CACHE_CONTROL, NO_STORE);
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("x-castle-empty-pages", header_value(&missing));
    Ok((headers, body).into_response())
}

struct PdfParts(std::vec::IntoIter<Bytes>);

impl futures_core::Stream for PdfParts {
    type Item = Result<Bytes, std::convert::Infallible>;

    fn poll_next(
        mut self: Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::task::Poll::Ready(self.0.next().map(Ok))
    }
}

/// Queue OCR of these files (hashes or prefixes of them) in `lang`, else
/// the default languages.
async fn queue_ocr(
    app: &Shared,
    prefixes: Vec<String>,
    lang: Option<String>,
    images: bool,
) -> Result<OcrReply, ApiError> {
    let options = ocr_options(app, lang).await?;
    let (targets, mut errors) = with_index(app, move |store, conn| {
        let mut seen = std::collections::HashSet::new();
        let mut targets = Vec::new();
        let mut errors = Vec::new();
        for p in prefixes {
            match ocr_jobs::check(store, conn, &p, images) {
                Ok(t) => {
                    if seen.insert(t.hash.clone()) {
                        targets.push(t);
                    }
                }
                Err(error) => {
                    if seen.insert(p.to_ascii_lowercase()) {
                        errors.push(BatchError { hash: p, error });
                    }
                }
            }
        }
        Ok((targets, errors))
    })
    .await?;
    let (jobs, refused) = app.ocr.submit(targets, Arc::new(options));
    errors.extend(
        refused
            .into_iter()
            .map(|(hash, error)| BatchError { hash, error }),
    );
    Ok(OcrReply { jobs, errors })
}

/// Cancel an OCR job: one waiting does not run, one running stops.
async fn ocr_cancel(
    State(app): State<Shared>,
    UrlPath(id): UrlPath<u64>,
) -> Result<Response, ApiError> {
    match app.ocr.cancel(id) {
        Some(job) => Ok(no_store(job)),
        None => Err(not_found(format!("no OCR job {id}"))),
    }
}

#[derive(Serialize)]
struct CancelledReply {
    cancelled: usize,
}

/// Cancel every OCR job waiting, in one request.
async fn ocr_cancel_waiting(State(app): State<Shared>) -> Result<Response, ApiError> {
    Ok(axum::Json(CancelledReply {
        cancelled: app.ocr.cancel_waiting(),
    })
    .into_response())
}

async fn tags(State(app): State<Shared>) -> Result<Response, ApiError> {
    let tags = with_index(&app, |_, conn| Ok(db::tag_counts(conn)?)).await?;
    Ok(axum::Json(tags).into_response())
}

#[derive(Deserialize)]
struct ContentQuery {
    /// Any value: serve as a download rather than for viewing.
    download: Option<String>,
}

/// The stored file, with range requests (for seeking in videos).
async fn content(
    State(app): State<Shared>,
    UrlPath(hash): UrlPath<String>,
    Query(q): Query<ContentQuery>,
    req: Request,
) -> Result<Response, ApiError> {
    let (path, mime, name) = with_index(&app, move |store, conn| {
        let hash = db::resolve(conn, &hash).map_err(not_found)?;
        let mime: Option<String> = conn
            .query_row("SELECT mime FROM blobs WHERE hash = ?1", [&hash], |r| {
                r.get(0)
            })
            .map_err(anyhow::Error::from)?;
        let (name, _) = export::export_name(store, conn, &hash)?;
        let name = name.to_string_lossy().into_owned();
        Ok((store.blob_path(&hash), mime, name))
    })
    .await?;
    // Blobs never change; one removed meanwhile is a 404 from here.
    let res = match tower_http::services::ServeFile::new(path)
        .oneshot(req)
        .await
    {
        Ok(res) => res,
        Err(never) => match never {},
    };
    let mut res = res.map(Body::new);
    if !(res.status().is_success() || res.status() == StatusCode::NOT_MODIFIED) {
        return Ok(res);
    }
    let viewable = mime.as_deref().filter(|m| is_viewable(m));
    let inline = viewable.is_some() && q.download.is_none();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        header_value(viewable.unwrap_or("application/octet-stream")),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        header_value(&content_disposition(inline, &name)),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, NO_STORE);
    // A stored file runs no scripts with this origin's rights. Chrome refuses
    // to show a sandboxed PDF; its viewer runs PDF scripts apart from the page.
    if viewable != Some("application/pdf") {
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(
                "sandbox; default-src 'none'; img-src 'self'; media-src 'self'",
            ),
        );
    }
    Ok(res)
}

/// A small JPEG preview of a photo or video; 404 for types without one. Needs the
/// full hash, and neither the index nor the store lock: the hash names the
/// blob and its bytes say its type. So previews keep coming while an ingest
/// holds the store, and a page of them opens no index.
async fn thumbnail(
    State(app): State<Shared>,
    UrlPath(hash): UrlPath<String>,
) -> Result<Response, ApiError> {
    if !crate::store::is_hash(&hash) {
        return Err(not_found("previews need the full hash"));
    }
    // Blobs are complete and read-only once they are in the store; one
    // removed meanwhile is a 404 below.
    let path = Store::at(&app.root).blob_path(&hash);

    // Owned and moved into the blocking task: a request cancelled while its
    // preview is made must not free a permit for another decode meanwhile.
    let permit = app
        .previews
        .clone()
        .acquire_owned()
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let jpeg = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        thumb::thumbnail(&path)
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?
    // A broken or too large file, or one removed meanwhile.
    .map_err(|e| not_found(format!("no preview: {e:#}")))?;
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg")),
            (header::CACHE_CONTROL, NO_STORE),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        Body::from(jpeg),
    )
        .into_response())
}

/// Stored files and their previews are never kept by the browser: a cached
/// copy would outlive `castle remove`.
const NO_STORE: HeaderValue = HeaderValue::from_static("no-store");

/// Types a browser shows without running anything from the file. Everything
/// else is a download, and SVG (which can hold scripts) is not an image here.
fn is_viewable(mime: &str) -> bool {
    let image = mime.starts_with("image/") && mime != "image/svg+xml";
    image || mime.starts_with("video/") || mime.starts_with("audio/") || mime == "application/pdf"
}

/// RFC 6266: an ASCII fallback for old clients plus the exact UTF-8 name.
fn content_disposition(inline: bool, name: &str) -> String {
    let fallback: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded: String = name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let kind = if inline { "inline" } else { "attachment" };
    format!("{kind}; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

fn header_value(s: &str) -> HeaderValue {
    HeaderValue::from_str(s)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"))
}

async fn stats(State(app): State<Shared>) -> Result<Response, ApiError> {
    let stats = with_index(&app, |_, conn| Ok(query::stats_of(conn)?)).await?;
    Ok(axum::Json(stats).into_response())
}

/// What this castle is and how it is set up, as `castle info --json`.
async fn info(State(app): State<Shared>) -> Result<Response, ApiError> {
    let setup = app.info.clone();
    // Looks at files, and asks tesseract and systemd (for a few seconds at
    // most): as things are now, not as this process found them at startup.
    let info = tokio::task::spawn_blocking(move || setup.gather())
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(axum::Json(info).into_response())
}

// Keep in sync with GROUPS_PER_PAGE in frontend/src/dups.ts.
const GROUPS_PER_PAGE: usize = 25;
const PHOTOS_PER_GROUP: usize = 40;

/// Wait asynchronously so disconnected waiters drop out. Once started,
/// the blocking worker owns the guard even if its request is cancelled.
async fn similar_page(
    app: &Shared,
    threshold: u32,
    offset: usize,
    group: impl Fn(query::PhotoRows, u32) -> query::PhotoGroups + Clone + Send + 'static,
) -> Result<query::SimilarPage, ApiError> {
    enum Lookup {
        Page(query::SimilarPage),
        Changed(query::PhotoRows),
    }

    let mut cache = app.similar.clone().lock_owned().await;
    // Retry one concurrent change. If photos keep changing, let the
    // browser retry instead of looping indefinitely during a long ingest.
    for attempt in 0..=2 {
        let cached = cache.clone();
        let lookup = with_index(app, move |_, conn| {
            let rows = query::phashes(conn)?;
            // Validate and read metadata under one lock. Even one removal
            // can break a chain, changing group membership and pagination.
            if let Some(groups) = cached.filter(|g| g.matches(&rows, threshold)) {
                return Ok(Lookup::Page(groups.page(
                    conn,
                    offset,
                    GROUPS_PER_PAGE,
                    PHOTOS_PER_GROUP,
                    1, // Only the first path is displayed.
                )?));
            }
            Ok(Lookup::Changed(rows))
        })
        .await?;
        let rows = match lookup {
            Lookup::Page(page) => return Ok(page),
            Lookup::Changed(_) if attempt == 2 => break,
            Lookup::Changed(rows) => rows,
        };
        let group = group.clone();
        cache = tokio::task::spawn_blocking(move || {
            *cache = Some(Arc::new(group(rows, threshold)));
            cache
        })
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    }
    Err(ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "Photos changed during grouping. Try again when the store has finished changing.",
    ))
}

#[derive(Deserialize)]
struct SimilarQuery {
    threshold: Option<u32>,
    offset: Option<usize>,
}

async fn similar(
    State(app): State<Shared>,
    Query(q): Query<SimilarQuery>,
) -> Result<Response, ApiError> {
    use crate::phash::{DEFAULT_THRESHOLD, MAX_THRESHOLD};
    let threshold = q.threshold.unwrap_or(DEFAULT_THRESHOLD);
    if threshold > MAX_THRESHOLD {
        return Err(bad_request(format!(
            "threshold must be between 0 and {MAX_THRESHOLD}"
        )));
    }
    let page = similar_page(
        &app,
        threshold,
        q.offset.unwrap_or(0),
        query::PhotoGroups::new,
    )
    .await?;
    Ok(axum::Json(page).into_response())
}

#[derive(Deserialize)]
struct DupsQuery {
    limit: Option<usize>,
}

async fn dups(State(app): State<Shared>, Query(q): Query<DupsQuery>) -> Result<Response, ApiError> {
    let limit = q.limit.unwrap_or(100).min(MAX_LIMIT);
    let dups = with_index(&app, move |_, conn| Ok(query::dups_of(conn, limit)?)).await?;
    Ok(axum::Json(dups).into_response())
}

// ---------------------------------------------------------------------------
// The UI
// ---------------------------------------------------------------------------

const APP_CSP: &str = "default-src 'self'; img-src 'self' data: blob:; media-src 'self'; \
     style-src 'self' 'unsafe-inline'; font-src 'self' data:; frame-src 'self'; \
     object-src 'none'; base-uri 'none'; frame-ancestors 'none'";

/// index.html names the default theme in this tag; `theme-init.js` reads it
/// before the first paint when the browser has no choice stored.
const THEME_META: &str = r#"<meta name="castle-theme" content="system" />"#;

/// index.html says in this tag which listener served it: on the tailnet, a
/// browser that is not signed in is asked for a one-time code.
const ACCESS_META: &str = r#"<meta name="castle-access" content="local" />"#;
const TAILNET_ACCESS_META: &str = r#"<meta name="castle-access" content="tailnet" />"#;

/// index.html says in this tag whether the UI may remove files
/// (`serve.allow_remove`); `/api/remove` checks it too.
const REMOVE_META: &str = r#"<meta name="castle-remove" content="on" />"#;
const NO_REMOVE_META: &str = r#"<meta name="castle-remove" content="off" />"#;

/// index.html with the configured default theme in its `castle-theme` tag.
fn with_theme(html: &[u8], theme: Theme) -> Vec<u8> {
    let html = String::from_utf8_lossy(html);
    let tag = format!(
        r#"<meta name="castle-theme" content="{}" />"#,
        theme.as_str()
    );
    html.replacen(THEME_META, &tag, 1).into_bytes()
}

async fn asset(
    State(app): State<Shared>,
    axum::Extension(side): axum::Extension<Side>,
    req: Request,
) -> Response {
    let path = req.uri().path().trim_start_matches('/');
    let (path, file) = match Assets::get(path) {
        Some(file) if !path.is_empty() => (path, file),
        // Any other path is the app, which routes on the client.
        _ => match Assets::get("index.html") {
            Some(file) => ("index.html", file),
            None => {
                return error(
                    StatusCode::NOT_FOUND,
                    "this castle was built without its UI",
                );
            }
        },
    };
    // Vite puts a content hash in every name under assets/.
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    (
        [
            (header::CONTENT_TYPE, header_value(file.metadata.mimetype())),
            (header::CACHE_CONTROL, HeaderValue::from_static(cache)),
            (
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(APP_CSP),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
            (
                header::REFERRER_POLICY,
                HeaderValue::from_static("no-referrer"),
            ),
        ],
        if path == "index.html" {
            let mut html = with_theme(&file.data, app.theme);
            if !app.allow_remove {
                html = String::from_utf8_lossy(&html)
                    .replacen(REMOVE_META, NO_REMOVE_META, 1)
                    .into_bytes();
            }
            Body::from(match side {
                Side::Local => html,
                Side::Tailnet => String::from_utf8_lossy(&html)
                    .replacen(ACCESS_META, TAILNET_ACCESS_META, 1)
                    .into_bytes(),
            })
        } else {
            Body::from(file.data)
        },
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;

    async fn call(app: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, String) {
        let res = app.clone().oneshot(req).await.unwrap();
        let (parts, body) = res.into_parts();
        let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        (
            parts.status,
            parts.headers,
            String::from_utf8_lossy(&body).into_owned(),
        )
    }

    #[tokio::test]
    async fn files_are_removed_from_the_ui_only_as_confirmed_and_allowed() {
        let (dir, store, mut conn) = crate::ingest::tests::setup("web-remove");
        crate::ingest::ingest(
            &store,
            &mut conn,
            &[dir.join("src")],
            &crate::ingest::tests::opts(),
        )
        .unwrap();
        let fox = crate::maintenance::tests::hash_of(&conn, "note.txt");
        let other = crate::maintenance::tests::hash_of(&conn, "other.txt");
        drop(conn);
        let app = |allow| {
            router(Arc::new(
                App::new(
                    store.root().to_path_buf(),
                    "web".into(),
                    "secret".into(),
                    "castle_session_1".into(),
                )
                .with_allow_remove(allow),
            ))
        };
        let post = |body: serde_json::Value, origin: &str| {
            Request::post("/api/remove")
                .header(header::HOST, "localhost:1")
                .header(header::COOKIE, "castle_session_1=secret")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ORIGIN, origin)
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let own = "http://localhost:1";
        let json = |body: &str| -> serde_json::Value { serde_json::from_str(body).unwrap() };
        let there = |h: &str| store.blob_path(h).exists();

        // Turned off: the page says so, and the server refuses.
        let off = app(false);
        let (_, _, body) = call(&off, get("/", None)).await;
        assert!(body.contains(NO_REMOVE_META), "{body}");
        let req = post(serde_json::json!({"hashes": [fox], "confirm": 1}), own);
        assert_eq!(call(&off, req).await.0, StatusCode::FORBIDDEN);
        assert!(there(&fox));

        let app = app(true);
        let (_, _, body) = call(&app, get("/", None)).await;
        assert!(body.contains(REMOVE_META), "{body}");
        // Same rules as the other changes: the UI's own page, signed in.
        let req = post(
            serde_json::json!({"hashes": [fox], "confirm": 1}),
            "http://evil.example",
        );
        assert_eq!(call(&app, req).await.0, StatusCode::FORBIDDEN);
        let req = Request::post("/api/remove")
            .header(header::HOST, "localhost:1")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(format!(r#"{{"hashes":["{fox}"],"confirm":1}}"#)))
            .unwrap();
        assert_eq!(call(&app, req).await.0, StatusCode::UNAUTHORIZED);

        // Requests that cannot be carried out remove nothing: no files, a
        // prefix, a count that is not what was confirmed, too many.
        for bad in [
            serde_json::json!({"hashes": [], "confirm": 0}),
            serde_json::json!({"hashes": [&fox[..12]], "confirm": 1}),
            serde_json::json!({"hashes": [fox], "confirm": 2}),
            serde_json::json!({"hashes": [fox, other], "confirm": 1}),
            serde_json::json!({"hashes": [fox]}),
            serde_json::json!({"hashes": vec![fox.clone(); MAX_LIMIT + 1], "confirm": 1}),
        ] {
            let (status, _, body) = call(&app, post(bad.clone(), own)).await;
            assert!(status.is_client_error(), "{bad}: {status} {body}");
        }
        assert!(there(&fox) && there(&other));

        // The same file twice counts once; one gone meanwhile is reported.
        let gone = "f".repeat(64);
        let req = post(
            serde_json::json!({"hashes": [fox, fox.to_uppercase(), gone], "confirm": 2}),
            own,
        );
        let (status, _, body) = call(&app, req).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply = json(&body);
        assert_eq!(reply["removed"], serde_json::json!([fox]));
        assert!(reply["bytes"].as_i64().unwrap() > 0);
        assert_eq!(reply["errors"][0]["hash"], gone);
        assert!(reply["warning"].is_null());
        assert!(!there(&fox) && there(&other));
        let log = std::fs::read_to_string(store.log_dir().join("web.jsonl")).unwrap();
        assert!(log.contains("\"remove\"") && log.contains(&fox), "{log}");
        let (status, _, _) = call(
            &app,
            get(
                &format!("/api/blobs/{fox}"),
                Some("castle_session_1=secret"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn index_names_the_configured_theme() {
        let app = |theme| {
            router(Arc::new(
                App::new(
                    PathBuf::from("/nonexistent"),
                    "test".into(),
                    "secret".into(),
                    "castle_session_1".into(),
                )
                .with_theme(theme),
            ))
        };
        // The built page carries the tag that is replaced, and the script
        // that reads it before the first paint.
        let (status, _, body) = call(&app(Theme::System), get("/", None)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains(THEME_META), "{body}");
        assert!(body.contains("/theme-init.js"), "{body}");
        assert!(body.contains("/favicon.svg"), "{body}");
        for theme in [Theme::Light, Theme::Dark] {
            let (_, _, body) = call(&app(theme), get("/stats", None)).await;
            let tag = format!(
                r#"<meta name="castle-theme" content="{}" />"#,
                theme.as_str()
            );
            assert!(body.contains(&tag), "{body}");
            assert!(!body.contains(THEME_META));
        }
        // The page `serve` opens the browser on names the scheme too.
        let page = redirect_page("http://127.0.0.1:1/#token=t", Theme::Dark);
        assert!(page.contains(r#"<meta name=color-scheme content="dark">"#));
        assert!(page.contains(r#"content="0;url=http://127.0.0.1:1/#token=t""#));
        assert!(redirect_page("u", Theme::System).contains(r#"content="light dark""#));
        let (status, headers, body) = call(&app(Theme::Dark), get("/theme-init.js", None)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("castle-theme"));
        assert!(
            headers[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .contains("javascript")
        );
        // The favicon the page links is served as SVG.
        let (status, headers, body) = call(&app(Theme::Dark), get("/favicon.svg", None)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("<svg"), "{body}");
        assert_eq!(headers[header::CONTENT_TYPE], "image/svg+xml");
    }

    /// The local and the tailnet router of one server.
    fn tailnet_apps() -> (Router, Router) {
        let app = Arc::new(
            App::new(
                PathBuf::from("/nonexistent"),
                "test".into(),
                "local-secret".into(),
                "castle_session_8001".into(),
            )
            .with_tailnet(Arc::new(Tailnet::serving_for_tests(
                "box.tail1.ts.net",
                8001,
                "tailnet-secret",
            ))),
        );
        (router(app.clone()), tailnet_router(app))
    }

    const TAILNET_HOST: &str = "box.tail1.ts.net:8001";

    fn tailnet_req(method: &str, uri: &str, cookie: Option<&str>, body: &str) -> Request<Body> {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, TAILNET_HOST)
            .header(header::CONTENT_TYPE, "application/json");
        if method != "GET" {
            b = b.header(header::ORIGIN, format!("https://{TAILNET_HOST}"));
        }
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        b.body(Body::from(body.to_string())).unwrap()
    }

    #[tokio::test]
    async fn scan_capabilities_and_delivery() {
        use serde_json::{Value, json};
        let (local, tailnet) = tailnet_apps();
        let desktop = |body: Value| {
            Request::post("/api/scan")
                .header(header::HOST, "127.0.0.1:8001")
                .header(header::COOKIE, "castle_session_8001=local-secret")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let phone = |body: Value| tailnet_req("POST", "/api/scan/phone", None, &body.to_string());
        let ok = async |app: &Router, req| {
            let (status, headers, data) = call(app, req).await;
            assert_eq!(status, StatusCode::OK, "{data}");
            assert_eq!(headers[header::CACHE_CONTROL], NO_STORE);
            assert!(!headers.contains_key(header::SET_COOKIE));
            serde_json::from_str::<Value>(&data).unwrap()
        };
        let open = || desktop(json!({"action":"open"}));
        let scan = ok(&local, open()).await;
        let other = ok(&local, open()).await;
        let owner = &scan["owner"];
        assert_eq!(scan["url"], "https://box.tail1.ts.net:8001");
        let claim = || phone(json!({"action":"claim","invite":scan["invite"]}));
        let mut cross = claim();
        cross
            .headers_mut()
            .insert(header::ORIGIN, "https://elsewhere.test".parse().unwrap());
        assert_eq!(call(&tailnet, cross).await.0, StatusCode::FORBIDDEN);
        let claimed = ok(&tailnet, claim()).await;
        assert_eq!(call(&tailnet, claim()).await.0, StatusCode::GONE);
        let token = claimed["token"].as_str().unwrap();
        let status = || phone(json!({"action":"poll","token":token}));
        assert_eq!(ok(&tailnet, status()).await["approved"], false);
        for secret in [token, scan["invite"].as_str().unwrap()] {
            let cookie = format!("__Host-castle_tailnet_8001={secret}");
            for (method, path) in [("GET", "/api/info"), ("POST", "/api/scan")] {
                let req = tailnet_req(method, path, Some(&cookie), "{}");
                assert_eq!(call(&tailnet, req).await.0, StatusCode::UNAUTHORIZED);
            }
        }
        let upload = |epoch, seq| {
            let mut req = tailnet_req("POST", "/api/scan/page", None, "ciphertext");
            req.headers_mut()
                .insert("x-scan-token", token.parse().unwrap());
            req.headers_mut()
                .insert("x-scan-epoch", format!("{epoch}").parse().unwrap());
            req.headers_mut()
                .insert("x-scan-seq", format!("{seq}").parse().unwrap());
            req
        };
        let poll = |approve: Value| {
            desktop(
                json!({"action":"poll","owner":owner,"epoch":1,"mode":"append","approve":approve}),
            )
        };
        assert_eq!(
            ok(&local, poll(Value::Null)).await["challenge"],
            claimed["challenge"]
        );
        assert_eq!(call(&tailnet, upload(1, 1)).await.0, StatusCode::CONFLICT);
        assert_eq!(call(&local, poll(json!("wrong"))).await.0, StatusCode::GONE);
        ok(&local, poll(claimed["challenge"].clone())).await;
        ok(&tailnet, upload(1, 1)).await;
        assert_eq!(call(&tailnet, upload(1, 1)).await.0, StatusCode::CONFLICT);
        let read = |id: &Value| desktop(json!({"action":"read","owner":id,"epoch":1,"seq":1}));
        assert_eq!(
            call(&local, read(&other["owner"])).await.0,
            StatusCode::GONE
        );
        assert_eq!(
            call(&local, read(&claimed["token"])).await.0,
            StatusCode::GONE
        );
        for _ in 0..2 {
            let (_, headers, body) = call(&local, read(owner)).await;
            assert_eq!(headers[header::CACHE_CONTROL], NO_STORE);
            assert_eq!(body, "ciphertext");
        }
        let ack = || {
            desktop(
                json!({"action":"poll","owner":owner,"epoch":1,"mode":"append","receipt":{"seq":1,"accepted":true}}),
            )
        };
        ok(&local, ack()).await;
        ok(
            &local,
            desktop(json!({"action":"poll","owner":owner,"epoch":1,"mode":"append","forget":1})),
        )
        .await;
        assert_eq!(ok(&tailnet, status()).await["forget"], 1);
        // Undo restores the same capture. The receipt remains final.
        ok(&local, ack()).await;
        let restored = ok(&tailnet, status()).await;
        assert_eq!(restored["forget"], 0);
        assert_eq!(restored["receipt"], json!({"seq":1,"accepted":true}));
        ok(&tailnet, upload(1, 2)).await;
        assert_eq!(ok(&local, ack()).await["pending"], 2);
        ok(
            &local,
            desktop(json!({"action":"poll","owner":owner,"epoch":2,"mode":"pause"})),
        )
        .await;
        assert_eq!(
            ok(&tailnet, status()).await["receipt"],
            json!({"seq":2,"accepted":false})
        );
        assert_eq!(call(&tailnet, upload(1, 3)).await.0, StatusCode::CONFLICT);
        // A desktop that was signed out can still end the pairing it has the
        // secret for.
        let close = |secret: &Value| {
            Request::post("/api/scan/close")
                .header(header::HOST, "127.0.0.1:8001")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"owner":secret}).to_string()))
                .unwrap()
        };
        for secret in [&claimed["token"], &claimed["challenge"]] {
            assert_eq!(call(&local, close(secret)).await.0, StatusCode::GONE);
        }
        ok(&tailnet, status()).await;
        ok(&local, close(owner)).await;
        assert_eq!(call(&tailnet, status()).await.0, StatusCode::GONE);
        assert_eq!(call(&tailnet, upload(1, 3)).await.0, StatusCode::GONE);
    }

    #[tokio::test]
    async fn tailnet_listener_signs_devices_in_with_one_time_codes() {
        let (local, tailnet) = tailnet_apps();
        let local_cookie = "castle_session_8001=local-secret";

        // The tailnet listener answers only for the tailnet name; the local
        // one only for loopback names.
        let (status, _, _) = call(&tailnet, get("/", None)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, _) = call(&local, tailnet_req("GET", "/", None, "")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Its page says where it is served, for the UI to ask for a code.
        let (status, _, body) = call(&tailnet, tailnet_req("GET", "/pair", None, "")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains(TAILNET_ACCESS_META), "{body}");
        let (_, _, body) = call(&local, get("/", None)).await;
        assert!(body.contains(ACCESS_META), "{body}");

        // Neither the local cookie nor the startup token sign in there.
        let (status, _, _) = call(
            &tailnet,
            tailnet_req("GET", "/api/stats", Some(local_cookie), ""),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let token = r#"{"token":"local-secret"}"#;
        let (status, _, _) = call(&tailnet, tailnet_req("POST", "/api/session", None, token)).await;
        assert_ne!(status, StatusCode::NO_CONTENT);
        // Nor can a browser without the cookie make codes.
        let (status, _, _) = call(
            &tailnet,
            tailnet_req("POST", "/api/tailnet/codes", None, ""),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // A browser signed in locally makes a code.
        let req = Request::post("/api/tailnet/codes")
            .header(header::HOST, "127.0.0.1:8001")
            .header(header::COOKIE, local_cookie)
            .body(Body::empty())
            .unwrap();
        let (status, _, body) = call(&local, req).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        let code = reply["code"].as_str().unwrap().to_string();
        assert_eq!(code.len(), 11, "grouped: {code}");
        assert_eq!(reply["url"], "https://box.tail1.ts.net:8001");
        assert_eq!(
            reply["link"],
            format!(
                "https://box.tail1.ts.net:8001/pair#code={}",
                code.replace('-', "")
            )
        );

        // From another origin, the code is refused, and not used up.
        let mut req = tailnet_req(
            "POST",
            "/api/pair",
            None,
            &format!(r#"{{"code":"{code}"}}"#),
        );
        req.headers_mut().insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        let (status, _, _) = call(&tailnet, req).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // The device trades it for a long-lived, secure cookie.
        let pair = |code: &str| {
            tailnet_req(
                "POST",
                "/api/pair",
                None,
                &format!(r#"{{"code":"{code}"}}"#),
            )
        };
        let (status, headers, _) = call(&tailnet, pair(&code)).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let set = headers[header::SET_COOKIE].to_str().unwrap();
        assert!(
            set.starts_with("__Host-castle_tailnet_8001=tailnet-secret;"),
            "{set}"
        );
        for part in ["HttpOnly", "Secure", "SameSite=Strict", "Max-Age=34560000"] {
            assert!(set.contains(part), "{set}");
        }
        // Once.
        let (status, _, _) = call(&tailnet, pair(&code)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let cookie = "__Host-castle_tailnet_8001=tailnet-secret";
        let (status, _, body) = call(
            &tailnet,
            tailnet_req("GET", "/api/tailnet", Some(cookie), ""),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            r#"{"state":"serving","url":"https://box.tail1.ts.net:8001"}"#
        );
        // The tailnet cookie does not sign in locally.
        let (status, _, _) = call(&local, get("/api/tailnet", Some(cookie))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // Changes must come from the https origin.
        let mut req = tailnet_req("POST", "/api/tailnet/codes", Some(cookie), "");
        req.headers_mut().insert(
            header::ORIGIN,
            HeaderValue::from_static("http://box.tail1.ts.net:8001"),
        );
        let (status, _, _) = call(&tailnet, req).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, _) = call(
            &tailnet,
            tailnet_req("POST", "/api/tailnet/codes", Some(cookie), ""),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // A cookie of the same name set for a narrower path, which browsers
        // send first, does not hide the right one.
        let shadowed = format!("__Host-castle_tailnet_8001=wrong; {cookie}");
        let (status, _, _) = call(
            &tailnet,
            tailnet_req("GET", "/api/tailnet", Some(&shadowed), ""),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // An Origin that can't be read, or two, is refused, not skipped.
        for origins in [
            vec![HeaderValue::from_bytes(b"https://\xff").unwrap()],
            vec![
                HeaderValue::from_static("https://box.tail1.ts.net:8001"),
                HeaderValue::from_static("https://evil.example"),
            ],
        ] {
            let mut req = tailnet_req("POST", "/api/tailnet/codes", Some(cookie), "");
            req.headers_mut().remove(header::ORIGIN);
            for o in origins {
                req.headers_mut().append(header::ORIGIN, o);
            }
            let (status, _, _) = call(&tailnet, req).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }

        // Far more than a code is refused before it is read.
        let big = format!(r#"{{"code":"{}"}}"#, "A".repeat(4096));
        let (status, _, _) = call(&tailnet, tailnet_req("POST", "/api/pair", None, &big)).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn without_tailscale_the_tailnet_is_off() {
        let base = || App::new("/nonexistent".into(), "test".into(), "s".into(), "c".into());
        let app = router(Arc::new(base()));
        let (status, _, body) = call(&app, get("/api/tailnet", Some("c=s"))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, r#"{"state":"off"}"#);
        let req = Request::post("/api/tailnet/codes")
            .header(header::HOST, "127.0.0.1:1")
            .header(header::COOKIE, "c=s")
            .body(Body::empty())
            .unwrap();
        let (status, _, _) = call(&app, req).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let open = || {
            Request::post("/api/scan")
                .header(header::HOST, "127.0.0.1:1")
                .header(header::COOKIE, "c=s")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"action":"open"}"#))
                .unwrap()
        };
        let (status, _, body) = call(&app, open()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains("Tailscale"));

        let starting = Tailnet::new(
            std::path::Path::new("/nonexistent"),
            8001,
            1,
            "token".into(),
        );
        let app = router(Arc::new(base().with_tailnet(Arc::new(starting))));
        let (status, _, body) = call(&app, open()).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(body.contains("Tailscale is starting"));
    }

    fn sign_in_req(token: &str) -> Request<Body> {
        Request::post("/api/session")
            .header(header::HOST, "127.0.0.1:8001")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(format!("{{\"token\":\"{token}\"}}")))
            .unwrap()
    }

    #[tokio::test]
    async fn a_service_keeps_browsers_signed_in_across_restarts() {
        let dir = crate::store::tests::temp_dir("web-kept-session");
        let file = crate::service::session_file(&dir);
        let secret = crate::secret::load(&file, false).unwrap();
        // A service as it starts: a new link token, the kept secret.
        let start = |token: &str| {
            let app = Arc::new(
                App::new(
                    PathBuf::from("/nonexistent"),
                    "test".into(),
                    token.into(),
                    "castle_session_8001".into(),
                )
                .with_kept_session(crate::secret::Kept::new(
                    file.clone(),
                    crate::secret::load(&file, false).unwrap(),
                )),
            );
            (router(app.clone()), app)
        };
        let (first, _) = start("link-one");

        // The link token buys a lasting cookie with the session secret.
        let (status, headers, _) = call(&first, sign_in_req("link-one")).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let set = headers[header::SET_COOKIE].to_str().unwrap();
        assert!(
            set.starts_with(&format!("castle_session_8001={secret};")),
            "{set}"
        );
        for part in ["HttpOnly", "SameSite=Strict", "Max-Age=34560000"] {
            assert!(set.contains(part), "{set}");
        }
        assert!(!set.contains("link-one"), "{set}");
        let cookie = format!("castle_session_8001={secret}");
        let (status, _, _) = call(&first, get("/api/tailnet", Some(&cookie))).await;
        assert_eq!(status, StatusCode::OK);
        // The link token itself is no session.
        let old = "castle_session_8001=link-one";
        let (status, _, _) = call(&first, get("/api/tailnet", Some(old))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Restarted: the old link no longer works, the cookie still does.
        let (second, app) = start("link-two");
        let (status, _, _) = call(&second, sign_in_req("link-one")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _, _) = call(&second, get("/api/tailnet", Some(&cookie))).await;
        assert_eq!(status, StatusCode::OK);

        // `castle service sign-out` rewrites the file: signed out, at once
        // once the running service reads it again.
        crate::service::sign_out(&dir).unwrap();
        app.kept_session.as_ref().unwrap().read_again();
        let (status, _, _) = call(&second, get("/api/tailnet", Some(&cookie))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // The link signs in again, with the new secret.
        let (status, headers, _) = call(&second, sign_in_req("link-two")).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let new = std::fs::read_to_string(&file).unwrap();
        assert_ne!(new, secret);
        let set = headers[header::SET_COOKIE].to_str().unwrap();
        assert!(
            set.starts_with(&format!("castle_session_8001={new};")),
            "{set}"
        );

        // Signing in right after a sign-out, before any request reads the
        // file again, gets the new secret, not the one just revoked.
        let (third, app) = start("link-three");
        let newer = crate::secret::load(&file, true).unwrap();
        let (status, headers, _) = call(&third, sign_in_req("link-three")).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let set = headers[header::SET_COOKIE].to_str().unwrap();
        assert!(
            set.starts_with(&format!("castle_session_8001={newer};")),
            "{set}"
        );
        drop(app);
    }

    #[test]
    fn only_a_plain_serve_takes_a_fixed_link_token() {
        assert_eq!(link_token(Some("dev".into()), false).unwrap(), "dev");
        let a = link_token(Some("dev".into()), true).unwrap();
        let b = link_token(Some("dev".into()), true).unwrap();
        assert!(a != "dev" && a != b && a.len() == 64);
        assert_eq!(link_token(Some(String::new()), false).unwrap().len(), 64);
        assert_eq!(link_token(None, false).unwrap().len(), 64);
    }

    #[tokio::test]
    async fn a_plain_serve_signs_in_with_its_startup_token() {
        let app = router(Arc::new(App::new(
            PathBuf::from("/nonexistent"),
            "test".into(),
            "startup".into(),
            "castle_session_8001".into(),
        )));
        let (status, headers, _) = call(&app, sign_in_req("startup")).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        // A session cookie: it ends with the browser, as before.
        assert_eq!(
            headers[header::SET_COOKIE],
            "castle_session_8001=startup; Path=/; HttpOnly; SameSite=Strict"
        );
        let c = Some("castle_session_8001=startup");
        let (status, _, _) = call(&app, get("/api/tailnet", c)).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn info_is_for_signed_in_browsers_on_both_listeners() {
        let (local, tailnet) = tailnet_apps();
        let local_cookie = "castle_session_8001=local-secret";
        let tailnet_cookie = "__Host-castle_tailnet_8001=tailnet-secret";

        let (status, _, _) = call(&local, get("/api/info", None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _, _) = call(&tailnet, tailnet_req("GET", "/api/info", None, "")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let req = tailnet_req("GET", "/api/info", Some(local_cookie), "");
        assert_eq!(call(&tailnet, req).await.0, StatusCode::UNAUTHORIZED);

        let (status, _, local_body) = call(&local, get("/api/info", Some(local_cookie))).await;
        assert_eq!(status, StatusCode::OK, "{local_body}");
        let req = tailnet_req("GET", "/api/info", Some(tailnet_cookie), "");
        let (status, _, tailnet_body) = call(&tailnet, req).await;
        assert_eq!(status, StatusCode::OK, "{tailnet_body}");

        for body in [local_body, tailnet_body] {
            let info: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(info["version"], env!("CARGO_PKG_VERSION"));
            assert_eq!(info["store"], "/nonexistent");
            assert_eq!(info["store_exists"], false);
            assert_eq!(info["index"], "/nonexistent/index.sqlite");
            // No config file was given to this app.
            assert_eq!(info["config"], serde_json::Value::Null);
            let tools = info["tools"].as_array().unwrap();
            assert_eq!(tools.len(), crate::config::TOOLS.len());
            let restic = tools.iter().find(|t| t["name"] == "restic").unwrap();
            assert_eq!(restic["package"], "restic");
            assert_eq!(restic["without"], "backups");
            for t in tools {
                assert_eq!(t["found"], t["path"].is_string(), "{t}");
            }
        }
    }

    fn get(uri: &str, cookie: Option<&str>) -> Request<Body> {
        let mut b = Request::get(uri).header(header::HOST, "127.0.0.1:1");
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        b.body(Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn folders_list_devices_folders_and_versions() {
        let (dir, store, mut conn) = crate::ingest::tests::setup("web-folders");
        let ingest = |conn: &mut Connection| {
            crate::ingest::ingest(
                &store,
                conn,
                &[dir.join("src")],
                &crate::ingest::tests::opts(),
            )
            .unwrap();
        };
        ingest(&mut conn);
        // other.txt gets a second version.
        std::fs::write(dir.join("src/b/other.txt"), "changed").unwrap();
        ingest(&mut conn);
        drop(conn);
        let app = router(Arc::new(App::new(
            store.root().to_path_buf(),
            "test".into(),
            "secret".into(),
            "castle_session_1".into(),
        )));
        let c = Some("castle_session_1=secret");
        let json = |body: &str| serde_json::from_str::<serde_json::Value>(body).unwrap();
        let ok = async |uri: &str| {
            let (status, headers, body) = call(&app, get(uri, c)).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            assert_eq!(headers[header::CACHE_CONTROL], NO_STORE);
            json(&body)
        };

        assert_eq!(
            call(&app, get("/api/folders", None)).await.0,
            StatusCode::UNAUTHORIZED
        );
        let devices = ok("/api/folders").await;
        assert_eq!(devices["devices"][0]["name"], "test", "{devices}");
        assert_eq!(devices["devices"][0]["files"], 3, "{devices}");

        // The top collapses down to the folder ingested.
        let top = ok("/api/folders?device=test").await;
        let src = &top["folders"][0];
        assert!(src["path"].as_str().unwrap().ends_with("/src/"), "{top}");
        let src_dir = src["dir"].as_str().unwrap().to_string();
        let inside = ok(&format!("/api/folders?device=test&dir={src_dir}")).await;
        let names: Vec<_> = inside["folders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["a", "b"], "{inside}");
        let b_dir = inside["folders"][1]["dir"].as_str().unwrap().to_string();
        let b = ok(&format!("/api/folders?device=test&dir={b_dir}")).await;
        assert_eq!(b["files"][1]["name"], "other.txt", "{b}");
        let versions = b["files"][1]["versions"].as_array().unwrap();
        assert_eq!(versions.len(), 2, "{b}");
        assert_eq!(versions[0]["size"], "changed".len(), "latest first: {b}");
        assert_eq!(versions[0]["mime"], "text/plain");
        assert_eq!(b["more_files"], 0);

        // Filters: by the current content, and the path itself.
        let fox = ok(&format!("/api/folders?device=test&dir={b_dir}&text=fox")).await;
        assert_eq!(fox["files"].as_array().unwrap().len(), 1, "{fox}");
        assert_eq!(fox["files"][0]["name"], "copy.txt");
        let old = ok(&format!("/api/folders?device=test&dir={b_dir}&text=else")).await;
        assert!(old["files"].as_array().unwrap().is_empty(), "{old}");
        let in_a = ok("/api/folders?path=/SRC/A/").await;
        assert_eq!(in_a["devices"][0]["files"], 1, "{in_a}");
        // So does a glob: copy.txt has note.txt's content, but not its path.
        let notes = ok("/api/folders?path_glob=*/NOTE.txt").await;
        assert_eq!(notes["devices"][0]["files"], 1, "{notes}");
        assert!(in_a["near_place"].is_null(), "{in_a}");
        let paris = ok("/api/folders?near=Paris,%20Texas").await;
        let place = paris["near_place"].as_str().unwrap();
        assert!(place.starts_with("Paris, Texas"), "{place}");

        for bad in [
            "/api/folders?device=test&dir=2F",
            "/api/folders?device=test&dir=2f61",
            "/api/folders?dir=2f",
            "/api/folders?device=test&text=AND",
            "/api/folders?path_glob=[a",
        ] {
            assert_eq!(
                call(&app, get(bad, c)).await.0,
                StatusCode::BAD_REQUEST,
                "{bad}"
            );
        }
    }

    #[tokio::test]
    async fn folder_selections_resolve_to_files() {
        let (dir, store, mut conn) = crate::ingest::tests::setup("web-folder-selection");
        crate::ingest::ingest(
            &store,
            &mut conn,
            &[dir.join("src")],
            &crate::ingest::tests::opts(),
        )
        .unwrap();
        drop(conn);
        let app = router(Arc::new(App::new(
            store.root().to_path_buf(),
            "test".into(),
            "secret".into(),
            "castle_session_1".into(),
        )));
        let c = Some("castle_session_1=secret");
        let json = |body: &str| serde_json::from_str::<serde_json::Value>(body).unwrap();
        let post = |uri: &str, body: serde_json::Value| {
            Request::post(uri)
                .header(header::HOST, "localhost:1")
                .header(header::COOKIE, "castle_session_1=secret")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ORIGIN, "http://localhost:1")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let top = json(&call(&app, get("/api/folders?device=test", c)).await.2);
        let src_dir = top["folders"][0]["dir"].as_str().unwrap().to_string();
        let src = json(
            &call(
                &app,
                get(&format!("/api/folders?device=test&dir={src_dir}"), c),
            )
            .await
            .2,
        );
        let b_dir = src["folders"][1]["dir"].as_str().unwrap().to_string();

        let b = serde_json::json!({"marks": [{"device": "test", "path": b_dir, "include": true}]});
        let (status, headers, body) = call(&app, post("/api/folders/selection", b.clone())).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(headers[header::CACHE_CONTROL], NO_STORE);
        let s = json(&body);
        // copy.txt's content is also a/note.txt's.
        assert_eq!(
            (s["files"].as_u64(), s["paths"].as_u64()),
            (Some(2), Some(2)),
            "{s}"
        );
        let e = &s["elsewhere"];
        assert_eq!(e["files"], 1, "{s}");
        assert_eq!(e["devices"], serde_json::json!(["test"]));
        let other = e["other_paths"][0]["path"].as_str().unwrap();
        assert!(other.ends_with("/src/a/note.txt"), "{s}");
        assert_eq!(e["other_path_count"], 1);
        let hits = s["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 2, "{s}");
        assert_eq!(e["hashes"].as_array().unwrap().len(), 1, "{s}");
        assert!(
            hits.iter()
                .all(|h| h["tags"].is_array() && h["mime"].is_string()),
            "{s}"
        );

        // Filters as the tree has them; counts only, without the files.
        let mut summary = b.clone();
        summary["summary"] = true.into();
        let s = json(
            &call(&app, post("/api/folders/selection?text=fox", summary))
                .await
                .2,
        );
        assert_eq!(s["files"], 1, "{s}");
        assert!(
            s.get("hits").is_none() && s.get("elsewhere").is_none(),
            "{s}"
        );

        // The whole device, a folder left out.
        let s = json(
            &call(
                &app,
                post(
                    "/api/folders/selection",
                    serde_json::json!({"marks": [
                        {"device": "test", "path": "", "include": true},
                        {"device": "test", "path": b_dir, "include": false},
                    ]}),
                ),
            )
            .await
            .2,
        );
        assert_eq!(s["files"], 1, "{s}");
        assert_eq!(s["elsewhere"]["files"], 1, "{s}");
        assert_eq!(
            s["unused"],
            serde_json::json!({"marks": [], "versions": []}),
            "{s}"
        );

        // Many rows with long paths: more than axum's default body limit.
        let long = source_path::to_hex(format!("/{}/", "x".repeat(150)).as_bytes());
        let many: Vec<_> = (0..MAX_LIMIT)
            .map(|_| serde_json::json!({"device": "test", "path": long, "include": true}))
            .collect();
        let many = serde_json::json!({"marks": many, "summary": true});
        assert!(many.to_string().len() > 2 << 20);
        let (status, _, body) = call(&app, post("/api/folders/selection", many)).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        for bad in [
            serde_json::json!({"marks": [{"device": "test", "path": "2F", "include": true}]}),
            serde_json::json!({"marks": [], "versions": [{"device": "test", "path": "2f", "hash": "ab"}]}),
            serde_json::json!({"marks": vec![
                serde_json::json!({"device": "test", "path": "", "include": true}); MAX_LIMIT + 1
            ]}),
        ] {
            let (status, _, body) = call(&app, post("/api/folders/selection", bad)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }
    }

    #[tokio::test]
    async fn folders_download_as_zip() {
        let (dir, store, mut conn) = crate::ingest::tests::setup("web-folder-zip");
        let ingest = |conn: &mut Connection| {
            crate::ingest::ingest(
                &store,
                conn,
                &[dir.join("src")],
                &crate::ingest::tests::opts(),
            )
            .unwrap();
        };
        ingest(&mut conn);
        // other.txt gets a second version.
        std::fs::write(dir.join("src/b/other.txt"), "changed").unwrap();
        ingest(&mut conn);
        drop(conn);
        let app = router(Arc::new(App::new(
            store.root().to_path_buf(),
            "test".into(),
            "secret".into(),
            "castle_session_1".into(),
        )));
        let c = Some("castle_session_1=secret");
        let src = source_path::raw(&std::fs::canonicalize(dir.join("src")).unwrap());
        let hex = |p: &[u8]| source_path::to_hex(&[p, b"/"].concat());
        let b_dir = hex(&[&src[..], b"/b"].concat());
        let zip = async |uri: &str| {
            let res = app.clone().oneshot(get(uri, c)).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK, "{uri}");
            let h = res.headers().clone();
            assert_eq!(h[header::CONTENT_TYPE], "application/zip");
            assert_eq!(h[header::CACHE_CONTROL], NO_STORE);
            assert!(h.get(header::CONTENT_LENGTH).is_none());
            assert!(h.get(header::ACCEPT_RANGES).is_none());
            let body = axum::body::to_bytes(res.into_body(), usize::MAX)
                .await
                .unwrap();
            let entries = crate::archive::tests::read_zip(&body);
            let entries: Vec<(String, String)> = entries
                .into_iter()
                .map(|(n, _, data, _, _)| (n, String::from_utf8(data).unwrap()))
                .collect();
            (h, entries)
        };
        let summary = async |uri: &str| {
            let (status, headers, body) = call(&app, get(uri, c)).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            assert_eq!(headers[header::CACHE_CONTROL], NO_STORE);
            serde_json::from_str::<serde_json::Value>(&body).unwrap()
        };

        assert_eq!(
            call(
                &app,
                get(&format!("/api/folders/zip?device=test&dir={b_dir}"), None)
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );

        // Current contents, rooted at the folder's own name.
        let (h, entries) = zip(&format!("/api/folders/zip?device=test&dir={b_dir}")).await;
        assert_eq!(
            h[header::CONTENT_DISPOSITION],
            "attachment; filename=\"b.zip\"; filename*=UTF-8''b.zip"
        );
        let want = |e: &[(&str, &str)]| -> Vec<(String, String)> {
            e.iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect()
        };
        assert_eq!(
            entries,
            want(&[
                ("b/", ""),
                ("b/copy.txt", "the quick brown fox"),
                ("b/other.txt", "changed"),
            ])
        );
        let s = summary(&format!(
            "/api/folders/zip?device=test&dir={b_dir}&summary=true"
        ))
        .await;
        assert_eq!(s["name"], "b.zip", "{s}");
        assert_eq!(s["files"], 2, "{s}");
        assert_eq!(s["bytes"], 19 + 7, "{s}");

        // All versions: older ones as -vN.
        let (_, entries) = zip(&format!(
            "/api/folders/zip?device=test&dir={b_dir}&versions=true"
        ))
        .await;
        assert_eq!(
            entries,
            want(&[
                ("b/", ""),
                ("b/copy.txt", "the quick brown fox"),
                ("b/other.txt", "changed"),
                ("b/other-v1.txt", "something else"),
            ])
        );
        let s = summary(&format!(
            "/api/folders/zip?device=test&dir={b_dir}&versions=true&summary=true"
        ))
        .await;
        assert_eq!(s["files"], 3, "{s}");

        // The search's filters, by each path's current content.
        let (_, entries) = zip(&format!(
            "/api/folders/zip?device=test&dir={b_dir}&text=fox"
        ))
        .await;
        assert_eq!(
            entries,
            want(&[("b/", ""), ("b/copy.txt", "the quick brown fox")])
        );
        let s = summary(&format!(
            "/api/folders/zip?device=test&dir={b_dir}&text=else&summary=true"
        ))
        .await;
        assert_eq!(s["files"], 0, "{s}");
        assert_eq!(
            call(
                &app,
                get(
                    &format!("/api/folders/zip?device=test&dir={b_dir}&text=else"),
                    c
                )
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );

        // The device's top: named after the device, the whole tree.
        let (h, entries) = zip("/api/folders/zip?device=test").await;
        assert!(
            h[header::CONTENT_DISPOSITION]
                .to_str()
                .unwrap()
                .contains("filename=\"test.zip\""),
            "{h:?}"
        );
        assert_eq!(entries.iter().filter(|e| !e.0.ends_with('/')).count(), 3);
        assert!(
            entries.iter().all(|e| e.0.starts_with("test/")),
            "{entries:?}"
        );

        for bad in [
            format!("/api/folders/zip?dir={b_dir}"),
            "/api/folders/zip?device=test&dir=2F".into(),
            "/api/folders/zip?device=test&dir=612f".into(),
            "/api/folders/zip?device=test&dir=2f2e2e2f".into(),
            "/api/folders/zip?device=test&text=AND".into(),
        ] {
            assert_eq!(
                call(&app, get(&bad, c)).await.0,
                StatusCode::BAD_REQUEST,
                "{bad}"
            );
        }

        // A blob gone once the download has begun (`castle remove`) cuts it
        // off: never a zip that looks complete.
        let other = crate::store::hash_file(&dir.join("src/b/other.txt")).unwrap();
        std::fs::remove_file(store.blob_path(&other)).unwrap();
        let res = app
            .clone()
            .oneshot(get(&format!("/api/folders/zip?device=test&dir={b_dir}"), c))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert!(
            axum::body::to_bytes(res.into_body(), usize::MAX)
                .await
                .is_err()
        );
    }

    #[test]
    fn a_browser_going_away_mid_zip_is_no_failure() {
        // Folders only: every write is the zip's own metadata, which reports
        // a closed channel as its own error, not as an `io::Error`.
        let entries = (0..3000)
            .map(|i| folder_export::Entry {
                path: format!("root/{i:0>100}").into_bytes(),
                mtime_ns: None,
                file: None,
            })
            .collect();
        let plan = folder_export::Plan {
            entries,
            ..Default::default()
        };
        let store = Store::at(std::path::Path::new("/nonexistent"));
        let (tx, rx) = tokio::sync::mpsc::channel(ZIP_CHUNKS);
        drop(rx);
        stream_zip(&store, &plan, &tx).unwrap();
    }

    #[test]
    fn a_zip_stops_when_the_browser_goes_away() {
        let (tx, rx) = tokio::sync::mpsc::channel(ZIP_CHUNKS);
        let mut w = ChannelWriter {
            tx,
            buf: Vec::new(),
        };
        std::io::Write::write_all(&mut w, &[0; ZIP_CHUNK * 2]).unwrap();
        drop(rx);
        let e = std::io::Write::write_all(&mut w, &[0; ZIP_CHUNK]).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe);
    }

    #[tokio::test]
    async fn similar_groups_require_sign_in_and_respect_threshold() {
        let (dir, store, mut conn) = crate::ingest::tests::setup("web-similar");
        crate::ingest::ingest(
            &store,
            &mut conn,
            &[dir.join("src")],
            &crate::ingest::tests::opts(),
        )
        .unwrap();
        for (name, bits) in [("note.txt", 0), ("other.txt", 255)] {
            let hash = crate::maintenance::tests::hash_of(&conn, name);
            conn.execute(
                "INSERT INTO phash VALUES (?, ?)",
                rusqlite::params![hash, bits],
            )
            .unwrap();
        }
        drop(conn);
        let app = router(Arc::new(App::new(
            store.root().to_path_buf(),
            "web".into(),
            "secret".into(),
            "castle_session_1".into(),
        )));
        let c = Some("castle_session_1=secret");
        assert_eq!(
            call(&app, get("/api/dups/similar", None)).await.0,
            StatusCode::UNAUTHORIZED
        );
        for (suffix, total) in [("", 1), ("?threshold=7", 0), ("?threshold=16", 1)] {
            let (status, _, body) = call(&app, get(&format!("/api/dups/similar{suffix}"), c)).await;
            assert_eq!(status, StatusCode::OK);
            let page: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(page["total"], total);
            if total == 1 {
                assert_eq!(page["groups"][0]["photos"][1]["distance"], 8);
            }
        }
        assert_eq!(
            call(&app, get("/api/dups/similar?threshold=17", c)).await.0,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn similar_pages_share_unlocked_grouping_until_the_inputs_change() {
        let (_dir, store, conn) = crate::ingest::tests::setup("web-similar-pages");
        // One oversized group followed by 25 pairs at threshold zero.
        for i in 0..92 {
            let hash = format!("{i:064x}");
            let bits = if i < 42 { 0 } else { 1 + (i - 42) / 2 };
            conn.execute(
                "INSERT INTO blobs(hash,size,kind,first_seen) VALUES (?,1,'image',1)",
                [&hash],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO phash VALUES (?,?)",
                rusqlite::params![hash, bits],
            )
            .unwrap();
            for device in ["a", "b"] {
                conn.execute(
                    "INSERT INTO provenance(device,path,raw,hash,size,first_at,last_at,last_seq)
                    VALUES (?1,?2,CAST(?2 AS BLOB),?2,1,1,1,1)",
                    [device, &hash],
                )
                .unwrap();
            }
        }
        drop(conn);
        let state = Arc::new(App::new(
            store.root().to_path_buf(),
            "web".into(),
            "secret".into(),
            "castle_session_1".into(),
        ));
        let root = state.root.clone();
        let page = similar_page(&state, 0, 0, move |rows, threshold| {
            let store = Store::open(&root).unwrap();
            let _writer = store
                .try_lock_exclusive()
                .expect("grouping must allow writes");
            // Remove a photo outside the preview limit while grouping.
            // A page built from the stale rows would still count it.
            let conn = db::open(&store.index_path()).unwrap();
            conn.execute("DELETE FROM blobs WHERE hash = ?", [format!("{:064x}", 41)])
                .unwrap();
            query::PhotoGroups::new(rows, threshold)
        })
        .await
        .ok()
        .unwrap();
        assert_eq!(page.groups[0].total, 41);
        // Metadata changes without invalidating the cached grouping.
        let hash = &page.groups[0].photos[0].hash;
        {
            let _writer = store.try_lock_exclusive().unwrap();
            let conn = db::open(&store.index_path()).unwrap();
            conn.execute(
                "INSERT INTO tags (hash, tag, tag_key) VALUES (?, 'Trip', 'trip')",
                [hash],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO corrections (hash, taken_at, lat, lon) VALUES (?, '2019-06', 0, 0)",
                [hash],
            )
            .unwrap();
        }
        let original = state.similar.lock().await.clone().unwrap();
        let app = router(state.clone());
        let c = Some("castle_session_1=secret");
        for (offset, expected) in [(0, 25), (25, 1)] {
            let (status, _, body) = call(
                &app,
                get(&format!("/api/dups/similar?threshold=0&offset={offset}"), c),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let page: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(page["total"], 26);
            let groups = page["groups"].as_array().unwrap();
            assert_eq!(groups.len(), expected);
            let first = &groups[0];
            assert_eq!(first["total"], if offset == 0 { 41 } else { 2 });
            assert_eq!(
                first["photos"].as_array().unwrap().len(),
                if offset == 0 { 40 } else { 2 }
            );
            let photo = &first["photos"][0];
            assert_eq!(photo["sources"].as_array().unwrap().len(), 1);
            assert_eq!(photo["path_count"], 2);
            assert_eq!(photo["has_location"], offset == 0);
            if offset == 0 {
                assert_eq!(photo["taken_at"], "2019-06");
                assert_eq!(photo["tags"], serde_json::json!(["Trip"]));
            }
            assert!(Arc::ptr_eq(
                &original,
                state.similar.lock().await.as_ref().unwrap()
            ));
        }
        {
            let _writer = store.try_lock_exclusive().unwrap();
            let conn = db::open(&store.index_path()).unwrap();
            conn.execute("DELETE FROM phash WHERE phash=25", [])
                .unwrap();
        }
        let (_, _, body) = call(&app, get("/api/dups/similar?threshold=0", c)).await;
        let page: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(page["total"], 25);

        // Continuous changes cannot leave a request regrouping forever.
        let root = state.root.clone();
        let result = similar_page(&state, 1, 0, move |rows, threshold| {
            let store = Store::open(&root).unwrap();
            let _writer = store.try_lock_exclusive().unwrap();
            let conn = db::open(&store.index_path()).unwrap();
            conn.execute("UPDATE phash SET phash = phash + 1", [])
                .unwrap();
            query::PhotoGroups::new(rows, threshold)
        })
        .await;
        assert_eq!(
            result.err().unwrap().status,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[tokio::test]
    async fn audio_filters_apply_to_web_search_and_folders() {
        let (dir, store, mut conn) = crate::ingest::tests::setup("web-audio");
        std::fs::write(dir.join("src/song.flac"), crate::audio::tests::flac()).unwrap();
        crate::ingest::ingest(
            &store,
            &mut conn,
            &[dir.join("src")],
            &crate::ingest::tests::opts(),
        )
        .unwrap();
        drop(conn);
        let app = router(Arc::new(App::new(
            store.root().to_path_buf(),
            "test".into(),
            "secret".into(),
            "castle_session_1".into(),
        )));
        let c = Some("castle_session_1=secret");
        for (params, expected) in [
            ("artist=bea&album=HAR&text=album:harbour", 1),
            ("artist=band&album=other", 0),
            ("artist=other&album=har", 0),
        ] {
            let (status, _, body) = call(&app, get(&format!("/api/find?{params}"), c)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(reply["hits"].as_array().unwrap().len(), expected, "{body}");
        }
        for params in ["artist=band", "album=har"] {
            let (status, _, body) = call(&app, get(&format!("/api/folders?{params}"), c)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(reply["devices"][0]["files"], 1, "{body}");
        }
    }

    #[test]
    fn rebuild_work_does_not_use_up_the_wait_for_the_next_lock() {
        let mut remaining = Duration::from_millis(20);
        retry_read_lock(&mut remaining, || {
            std::thread::sleep(Duration::from_millis(30));
            Ok(())
        })
        .unwrap();
        assert_eq!(remaining, Duration::from_millis(20));
        let mut attempts = [Err(Busy.into()), Ok(())].into_iter();
        retry_read_lock(&mut remaining, || attempts.next().unwrap()).unwrap();
    }

    #[test]
    fn read_lock_retries_only_while_busy_with_time_left() {
        let mut remaining = Duration::from_secs(5);
        let mut attempts = [Err(Busy.into()), Err(Busy.into()), Ok(42)].into_iter();
        assert_eq!(
            retry_read_lock(&mut remaining, || attempts.next().unwrap()).unwrap(),
            42
        );

        let mut calls = 0;
        let error = retry_read_lock::<()>(&mut remaining, || {
            calls += 1;
            bail!("cannot open lock")
        })
        .unwrap_err();
        assert_eq!(calls, 1);
        assert_eq!(error.to_string(), "cannot open lock");

        remaining = Duration::from_millis(1);
        let error = retry_read_lock::<()>(&mut remaining, || Err(Busy.into())).unwrap_err();
        assert!(error.is::<Busy>());
        assert!(remaining.is_zero());
    }

    #[tokio::test]
    async fn read_waits_for_a_short_write() {
        let (_dir, store, conn) = crate::ingest::tests::setup("web-read-lock");
        drop(conn);
        read_tags_after_release(&store, store.lock_exclusive().unwrap()).await;
    }

    #[tokio::test]
    async fn read_waits_for_a_reader_before_rebuilding() {
        let (dir, store, mut conn) = crate::ingest::tests::setup("web-rebuild-lock");
        // A missing index needs rebuilding only when the log has records.
        crate::ingest::ingest(
            &store,
            &mut conn,
            &[dir.join("src")],
            &crate::ingest::tests::opts(),
        )
        .unwrap();
        drop(conn);
        std::fs::remove_file(store.index_path()).unwrap();
        // Only the rebuild's exclusive lock conflicts with this reader.
        let reader = store.lock_shared().unwrap().unwrap();
        read_tags_after_release(&store, reader).await;
        assert!(store.index_path().exists());
    }

    async fn read_tags_after_release(store: &Store, held: crate::store::StoreLock) {
        let app = router(Arc::new(App::new(
            store.root().to_path_buf(),
            "web".into(),
            "secret".into(),
            "castle_session_1".into(),
        )));
        let read = call(&app, get("/api/tags", Some("castle_session_1=secret")));
        tokio::pin!(read);
        // Keep the same request in flight across the lock release.
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut read)
                .await
                .is_err()
        );
        drop(held);
        let (status, _, body) = read.await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    #[tokio::test]
    async fn signed_in_browsers_search_and_view() {
        let (dir, store, mut conn) = crate::ingest::tests::setup("web");
        image::RgbImage::from_pixel(800, 600, image::Rgb([200, 30, 30]))
            .save(dir.join("src/a/photo.png"))
            .unwrap();
        crate::ingest::ingest(
            &store,
            &mut conn,
            &[dir.join("src")],
            &crate::ingest::tests::opts(),
        )
        .unwrap();
        drop(conn);
        let app = router(Arc::new(App::new(
            store.root().to_path_buf(),
            "test".into(),
            "secret".into(),
            "castle_session_1".into(),
        )));

        // No session, wrong token, foreign host.
        assert_eq!(
            call(&app, get("/api/stats", None)).await.0,
            StatusCode::UNAUTHORIZED
        );
        let sign_in = |token: &str| {
            Request::post("/api/session")
                .header(header::HOST, "localhost:1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!("{{\"token\":\"{token}\"}}")))
                .unwrap()
        };
        assert_eq!(
            call(&app, sign_in("guess")).await.0,
            StatusCode::UNAUTHORIZED
        );
        let foreign = Request::get("/api/stats")
            .header(header::HOST, "evil.example:1")
            .header(header::COOKIE, "castle_session_1=secret")
            .body(Body::empty())
            .unwrap();
        assert_eq!(call(&app, foreign).await.0, StatusCode::FORBIDDEN);

        let (status, headers, _) = call(&app, sign_in("secret")).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let set = headers[header::SET_COOKIE].to_str().unwrap();
        assert!(set.starts_with("castle_session_1=secret;") && set.contains("HttpOnly"));
        let c = Some("castle_session_1=secret");

        let (status, _, body) = call(&app, get("/api/find?text=fox", c)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        let hits = reply["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["paths"].as_array().unwrap().len(), 2);
        assert!(hits[0]["first_seen"].as_i64().unwrap() > 0, "{body}");
        let hash = hits[0]["hash"].as_str().unwrap().to_string();

        let (status, _, body) = call(&app, get("/api/find?text=AND", c)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let (status, _, _) = call(&app, get("/api/find?kind=nonsense", c)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _, _) = call(&app, get("/api/find?text=fox&no_text=true", c)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _, body) = call(&app, get("/api/find?no_text=true", c)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        let hits = reply["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 1, "only the photo has no text: {body}");
        assert_eq!(hits[0]["mime"], "image/png");
        let (status, _, body) = call(&app, get("/api/find?sort=size&order=desc", c)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        let sizes: Vec<i64> = reply["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["size"].as_i64().unwrap())
            .collect();
        assert!(
            sizes.len() > 1 && sizes.is_sorted_by(|a, b| a >= b),
            "{sizes:?}"
        );
        // A glob matches a whole path: any of a file's paths.
        let (status, _, body) = call(&app, get("/api/find?path_glob=*/B/*.TXT", c)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(reply["hits"].as_array().unwrap().len(), 2, "{body}");
        let (_, _, body) = call(&app, get("/api/find?path_glob=*/b/*&path=note", c)).await;
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(reply["hits"].as_array().unwrap().len(), 1, "{body}");
        let (_, _, body) = call(&app, get("/api/find?path_glob=other.txt", c)).await;
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(reply["hits"].as_array().unwrap().is_empty(), "{body}");
        let (status, _, body) = call(&app, get("/api/find?path_glob=*.%7Btxt", c)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        // The web UI tells it by this start (`isGlobError`).
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        let message = reply["error"].as_str().unwrap();
        assert!(message.starts_with("error parsing glob '*.{txt'"), "{body}");
        assert!(message.contains("unclosed alternate group"), "{body}");
        // A place name says which place it was taken to be; coordinates don't.
        let (status, _, body) = call(&app, get("/api/find?near=Paris,%20Texas", c)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        let place = reply["near_place"].as_str().unwrap();
        assert!(
            place.starts_with("Paris, Texas, United States ("),
            "{place}"
        );
        let (_, _, body) = call(&app, get("/api/find?near=38.72,-9.14", c)).await;
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(reply["near_place"].is_null(), "{body}");
        // The map asks only for files with a location; these have none.
        let (status, _, body) = call(
            &app,
            get("/api/find?located=true&within=-90,-180,90,180", c),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(reply["hits"].as_array().unwrap().is_empty(), "{body}");
        for bad in [
            "sort=nonsense",
            "order=sideways",
            "near=Xyzzyville",
            "within=1,2,3",
            "within=10,0,0,10",
        ] {
            let (status, _, _) = call(&app, get(&format!("/api/find?{bad}"), c)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        }

        let (status, _, body) = call(&app, get(&format!("/api/blobs/{}", &hash[..8]), c)).await;
        assert_eq!(status, StatusCode::OK);
        let blob: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(blob["text"], "the quick brown fox");
        assert_eq!(blob["similar"], serde_json::json!([]), "not a photo");
        assert_eq!(
            call(&app, get("/api/blobs/ffffffff", c)).await.0,
            StatusCode::NOT_FOUND
        );

        // Text is not viewable: a sandboxed download, whatever it contains.
        let (status, headers, body) =
            call(&app, get(&format!("/api/blobs/{hash}/content"), c)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, "the quick brown fox");
        assert_eq!(headers[header::CONTENT_TYPE], "application/octet-stream");
        assert!(
            headers[header::CONTENT_DISPOSITION]
                .to_str()
                .unwrap()
                .starts_with("attachment")
        );
        assert!(
            headers[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .starts_with("sandbox")
        );
        assert_eq!(
            headers[header::CACHE_CONTROL],
            "no-store",
            "the browser keeps no copy of a stored file"
        );

        let (status, _, _) = call(&app, get(&format!("/api/blobs/{hash}/thumbnail"), c)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "text has no preview");
        let (status, _, _) = call(
            &app,
            get(&format!("/api/blobs/{}/thumbnail", &hash[..8]), c),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "previews need the full hash");
        let (status, _, body) = call(&app, get("/api/find?mime=image/png", c)).await;
        assert_eq!(status, StatusCode::OK);
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        let photo = reply["hits"][0]["hash"].as_str().unwrap().to_string();
        let res = app
            .clone()
            .oneshot(get(&format!("/api/blobs/{photo}/thumbnail"), c))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], "image/jpeg");
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
        assert!(res.headers().get(header::ETAG).is_none());
        let jpeg = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let preview = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((preview.width(), preview.height()), (320, 240));

        let (status, _, body) = call(&app, get("/api/dups", c)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains(&hash));

        // If the writer keeps the lock, the read still returns the busy response.
        let _exclusive = store.lock_exclusive().unwrap();
        let (status, _, body) = call(&app, get("/api/stats", c)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap()["error"],
            "another castle command (an ingest or removal) is changing the store; \
             try again when it has finished"
        );
        // Previews need no index, so they keep coming.
        let (status, _, _) = call(&app, get(&format!("/api/blobs/{photo}/thumbnail"), c)).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn tags_and_corrections_from_the_ui() {
        let (dir, store, mut conn) = crate::ingest::tests::setup("web-annotate");
        crate::ingest::ingest(
            &store,
            &mut conn,
            &[dir.join("src")],
            &crate::ingest::tests::opts(),
        )
        .unwrap();
        let hash = crate::maintenance::tests::hash_of(&conn, "other.txt");
        drop(conn);
        let app = router(Arc::new(App::new(
            store.root().to_path_buf(),
            "web".into(),
            "secret".into(),
            "castle_session_1".into(),
        )));
        let c = Some("castle_session_1=secret");
        let send = |method: &str, uri: &str, body: &str, origin: Option<&str>| {
            let mut b = Request::builder()
                .method(method)
                .uri(uri)
                .header(header::HOST, "localhost:1")
                .header(header::COOKIE, "castle_session_1=secret")
                .header(header::CONTENT_TYPE, "application/json");
            if let Some(o) = origin {
                b = b.header(header::ORIGIN, o);
            }
            b.body(Body::from(body.to_string())).unwrap()
        };
        let json = |body: &str| -> serde_json::Value { serde_json::from_str(body).unwrap() };
        let tags_uri = format!("/api/blobs/{}/tags", &hash[..8]);
        let own = Some("http://localhost:1");

        // Only the UI's own page may change anything.
        for origin in ["http://localhost:2", "http://evil.example", "null"] {
            let req = send("PUT", &tags_uri, r#"{"tags":["x"]}"#, Some(origin));
            assert_eq!(call(&app, req).await.0, StatusCode::FORBIDDEN, "{origin}");
        }
        let (status, _, body) =
            call(&app, send("PUT", &tags_uri, r#"{"tags":["a,b"]}"#, own)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

        // The whole selection at once, as a tag editor may make several
        // changes before it saves.
        let set = |tags: &str| send("PUT", &tags_uri, &format!(r#"{{"tags":{tags}}}"#), own);
        let (status, _, body) = call(&app, set(r#"[" Lisbon  2019 ", "Beach"]"#)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            json(&body)["tags"],
            serde_json::json!(["Beach", "Lisbon 2019"])
        );
        // One removed, one kept in another case, one added twice (case folded).
        let (status, _, body) = call(&app, set(r#"["lisbon 2019", "STRASSE", "Straße"]"#)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            json(&body)["tags"],
            serde_json::json!(["Lisbon 2019", "STRASSE"])
        );
        let (status, _, body) = call(&app, set(r#"["Lisbon 2019", "STRASSE"]"#)).await;
        assert_eq!(status, StatusCode::OK, "no change is fine: {body}");
        let (_, _, body) = call(&app, get("/api/find?tags=lisbon%202019,%20", c)).await;
        assert_eq!(json(&body)["hits"][0]["hash"], hash.as_str());
        assert_eq!(json(&body)["hits"][0]["tags"][0], "Lisbon 2019");
        let (_, _, body) = call(&app, get("/api/tags", c)).await;
        assert_eq!(
            json(&body),
            serde_json::json!([{"tag": "Lisbon 2019", "count": 1}, {"tag": "STRASSE", "count": 1}])
        );

        // Corrections: a place by name, a time, then the time undone.
        let uri = format!("/api/blobs/{hash}/corrections");
        let body = r#"{"taken_at":"1987-03-01 09:15","location":"Lisbon"}"#;
        let (status, _, body) = call(&app, send("POST", &uri, body, own)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply = json(&body);
        assert_eq!(reply["taken_at"], "1987-03-01T09:15:00");
        assert_eq!(reply["taken_source"], "corrected");
        assert_eq!(reply["location_corrected"], true);
        assert!(
            reply["place"].as_str().unwrap().starts_with("Lisbon"),
            "{body}"
        );
        // The map finds it now, with its coordinates.
        for q in ["located=true", "located=true&within=38,-10,39,-9"] {
            let (status, _, body) = call(&app, get(&format!("/api/find?{q}"), c)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let hits = &json(&body)["hits"];
            assert_eq!(hits.as_array().unwrap().len(), 1, "{q}: {body}");
            assert!(
                (hits[0]["lat"].as_f64().unwrap() - 38.72).abs() < 0.1,
                "{body}"
            );
            assert!(
                (hits[0]["lon"].as_f64().unwrap() + 9.14).abs() < 0.1,
                "{body}"
            );
        }
        let (status, _, body) = call(&app, send("POST", &uri, r#"{"taken_at":"soon"}"#, own)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let (_, _, body) = call(&app, send("POST", &uri, r#"{"taken_at":null}"#, own)).await;
        let reply = json(&body);
        assert!(reply["taken_at"].is_null(), "{body}");
        assert_eq!(reply["location_corrected"], true, "an absent field stays");

        let req = send("PUT", &tags_uri, r#"{"tags":[]}"#, None);
        let (status, _, body) = call(&app, req).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(json(&body)["tags"], serde_json::json!([]));

        // All of it is in the log, recorded as made by this server's device:
        // 2 tags, an untag and a tag, 3 corrections, 2 untags.
        let log = std::fs::read_to_string(store.log_dir().join("web.jsonl")).unwrap();
        assert_eq!(log.lines().count(), 9, "{log}");

        // While a reader holds the store for long, a change gives up with 503.
        let _shared = store.lock_exclusive().unwrap();
        let req = send("PUT", &tags_uri, r#"{"tags":["x"]}"#, own);
        assert_eq!(call(&app, req).await.0, StatusCode::SERVICE_UNAVAILABLE);
    }

    fn scan_request(lang: &str, body: Body) -> Request<Body> {
        Request::post(format!("/api/ocr/scan-pdf?lang={lang}"))
            .header(header::HOST, "localhost:1")
            .header(header::COOKIE, "castle_session_1=secret")
            .header(header::ORIGIN, "http://localhost:1")
            .header(header::CONTENT_TYPE, "application/pdf")
            .body(body)
            .unwrap()
    }

    fn blank_scan(count: u32) -> Body {
        use lopdf::{Document, Object, dictionary};
        let mut doc = Document::with_version("1.4");
        let tree = doc.new_object_id();
        let pages: Vec<Object> = (0..count)
            .map(|_| {
                doc.add_object(dictionary! {
                    "Type" => "Page", "Parent" => tree,
                    "MediaBox" => vec![0.into(),0.into(),300.into(),400.into()],
                })
                .into()
            })
            .collect();
        doc.objects.insert(
            tree,
            dictionary! {"Type" => "Pages", "Count" => count, "Kids" => pages}.into(),
        );
        let root = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => tree});
        doc.trailer.set("Root", root);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        Body::from(bytes)
    }

    #[tokio::test]
    async fn searchable_scan_requires_auth_languages_and_bounded_input() {
        let (dir, store, _) = crate::ingest::tests::setup("web-scan-pdf-checks");
        let app = router(Arc::new(App::new(
            store.root().to_path_buf(),
            "web".into(),
            "secret".into(),
            "castle_session_1".into(),
        )));
        let mut signed_out = scan_request("eng", Body::empty());
        signed_out.headers_mut().remove(header::COOKIE);
        assert_eq!(call(&app, signed_out).await.0, StatusCode::UNAUTHORIZED);
        let mut foreign = scan_request("eng", Body::empty());
        foreign.headers_mut().insert(
            header::ORIGIN,
            HeaderValue::from_static("http://elsewhere.example"),
        );
        assert_eq!(call(&app, foreign).await.0, StatusCode::FORBIDDEN);
        for lang in ["", "unknown", "eng%2Bunknown"] {
            assert_eq!(
                call(&app, scan_request(lang, Body::empty())).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        if ocr::tests::real().is_none() {
            return;
        }
        let mut large = scan_request("eng", Body::empty());
        large.headers_mut().insert(
            header::CONTENT_LENGTH,
            HeaderValue::from(ocr::searchable::MAX_INPUT + 1),
        );
        assert_eq!(call(&app, large).await.0, StatusCode::PAYLOAD_TOO_LARGE);
        for (pdf, why) in [
            (blank_scan(101), "100 pages"),
            (blank_scan(1), "No text recognized"),
        ] {
            let (status, _, message) = call(&app, scan_request("eng", pdf)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert!(message.contains(why), "{message}");
        }
        assert!(
            std::fs::read_dir(dir.join("store/tmp"))
                .unwrap()
                .next()
                .is_none()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn searchable_scan_times_out_only_when_stalled_and_releases_the_slot() {
        let app = Arc::new(App::new(
            "/nonexistent".into(),
            "web".into(),
            "secret".into(),
            "session".into(),
        ));
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let req = scan_request("eng", Body::from_stream(ChunkStream(rx)));
        let task = tokio::spawn(scan_preview(
            app.clone(),
            req,
            ocr::Options::for_tests("eng"),
        ));

        // Keep sending for longer than the old two-minute request deadline.
        // Reserving the only channel slot waits until each chunk is read.
        for _ in 0..7 {
            tx.send(Ok(vec![1; 1024])).await.unwrap();
            drop(tx.reserve().await.unwrap());
            tokio::time::sleep(Duration::from_secs(20)).await;
            assert!(app.searchable.try_lock().is_err());
        }
        // Empty frames do not count as progress. Ten seconds remain.
        tx.send(Ok(Vec::new())).await.unwrap();
        let error = tokio::time::timeout(Duration::from_secs(11), task)
            .await
            .expect("stalled scan still running")
            .unwrap()
            .unwrap_err();
        assert_eq!(error.status, StatusCode::REQUEST_TIMEOUT);
        assert!(tx.is_closed());
        assert!(app.searchable.try_lock().is_ok());
    }

    #[tokio::test]
    async fn searchable_scan_preview_is_transient_and_matches_ingest_and_reindex() {
        if ocr::tests::real().is_none() {
            return;
        }
        let (dir, store, conn) = crate::ingest::tests::setup("web-scan-pdf");
        let scan = std::fs::read(ocr::searchable::tests::mixed_scan(&dir.join("work"))).unwrap();
        let state = Arc::new(App::new(
            store.root().to_path_buf(),
            "web".into(),
            "secret".into(),
            "castle_session_1".into(),
        ));
        let app = router(state.clone());
        let files = || {
            walkdir::WalkDir::new(&*dir)
                .into_iter()
                .map(|e| {
                    let e = e.unwrap();
                    (e.path().to_owned(), e.metadata().unwrap().len())
                })
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let before = files();
        let response = app
            .clone()
            .oneshot(scan_request("eng", Body::from(scan.clone())))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        assert_eq!(headers[header::CACHE_CONTROL], NO_STORE);
        assert_eq!(headers["x-castle-empty-pages"], "3");
        let n: usize = headers["x-castle-preview-bytes"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            call(&app, scan_request("eng", Body::empty())).await.0,
            StatusCode::TOO_MANY_REQUESTS
        );
        assert!(state.searchable.try_lock().is_err());
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = std::str::from_utf8(&body[..n]).unwrap();
        let pages = text
            .split_terminator('\x0c')
            .map(str::trim)
            .collect::<Vec<_>>();
        assert_eq!(pages, ["Market Square", "Market Square", ""]);
        let pdf = &body[n..];
        assert!(pdf.starts_with(&scan) && pdf.len() > scan.len());
        assert_eq!(files(), before);
        assert_eq!(
            crate::ingest::tests::count(&conn, "SELECT count(*) FROM blobs"),
            0
        );
        let hash = blake3::hash(pdf).to_hex().to_string();
        let manifest = serde_json::json!({"device":"web","scan":"pdf","ocr":true,
            "files":[{"path":"/Scans/Market.pdf", "size":pdf.len()}]});
        let mut upload = format!("{manifest}\n").into_bytes();
        upload.extend_from_slice(pdf);
        let req = Request::post("/api/ingest")
            .header(header::HOST, "localhost:1")
            .header(header::COOKIE, "castle_session_1=secret")
            .header(header::ORIGIN, "http://localhost:1")
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .body(Body::from(upload))
            .unwrap();
        let (status, _, reply) = call(&app, req).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["files"][0]["status"], "stored");
        assert_eq!(reply["ocr_queued"], 0);
        assert!(state.ocr.list().is_empty());
        assert!(store.has(&hash));
        let check = |conn: &Connection| {
            assert!(!store.ocr_path(&hash).exists());
            let indexed: String = conn
                .query_row(
                    "SELECT body FROM text_fts WHERE text_fts MATCH 'Market'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(indexed, text);
        };
        check(&conn);
        drop(conn);
        maintenance::reindex(&store, None).unwrap();
        check(&db::open(&store.index_path()).unwrap());
    }

    // Exercise the actual HTTP disconnect. Hyper drops the handler future,
    // but spawn_blocking would keep the tool and export slot alive on its own.
    #[tokio::test]
    async fn disconnect_stops_searchable_ocr_and_releases_the_slot() {
        if crate::ocr::tests::real().is_none() {
            return;
        }
        let (dir, store, mut conn) = crate::ingest::tests::setup("web-searchable-cancel");
        let bytes = crate::tools::tests::scanned_pdf(&dir.join("work"), "Town Square").unwrap();
        std::fs::write(dir.join("src/map.pdf"), bytes).unwrap();
        crate::ingest::ingest(
            &store,
            &mut conn,
            &[dir.join("src")],
            &crate::ingest::tests::opts(),
        )
        .unwrap();
        let hash = crate::maintenance::tests::hash_of(&conn, "map.pdf");
        let app = Arc::new(App::new(
            store.root().to_path_buf(),
            "web".into(),
            "secret".into(),
            "session".into(),
        ));
        let slot = app.searchable.clone();
        let started = dir.join("started");
        let options = crate::ocr::tests::with_script(
            &dir,
            &format!("touch '{}'\nexec sleep 15", started.display()),
        );
        let preview = Router::new().route(
            "/",
            post({
                let app = app.clone();
                let options = options.clone();
                move |req| scan_preview(app, req, options)
            }),
        );
        let download =
            Router::new().route("/", post(move || searchable_download(app, hash, options)));
        let pdf = std::fs::read(dir.join("src/map.pdf")).unwrap();
        for (route, body) in [(preview, pdf), (download, Vec::new())] {
            use tokio::io::AsyncWriteExt;
            use tokio::time::{Duration, sleep, timeout};
            let listener = bind_exactly(0).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move { axum::serve(listener, route).await.unwrap() });
            let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
            socket
                .write_all(
                    format!(
                        "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            socket.write_all(&body).await.unwrap();
            timeout(Duration::from_secs(10), async {
                while !started.is_file() {
                    sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("OCR did not start");
            assert!(slot.try_lock().is_err());
            drop(socket);
            let _guard = timeout(Duration::from_secs(3), slot.lock())
                .await
                .expect("export worker still running after disconnect");
            server.abort();
            std::fs::remove_file(&started).unwrap();
        }
    }

    #[tokio::test]
    async fn searchable_download_is_private_and_leaves_saved_ocr_alone() {
        if crate::ocr::tests::real().is_none() {
            return;
        }
        let (dir, store, mut conn) = crate::ingest::tests::setup("web-searchable");
        let bytes = crate::tools::tests::scanned_pdf(&dir.join("work"), "Town Square").unwrap();
        std::fs::write(dir.join("src/map.pdf"), &bytes).unwrap();
        crate::ingest::ingest(
            &store,
            &mut conn,
            &[dir.join("src")],
            &crate::ingest::tests::opts(),
        )
        .unwrap();
        let hash = crate::maintenance::tests::hash_of(&conn, "map.pdf");
        let note = crate::maintenance::tests::hash_of(&conn, "note.txt");
        let app = router(Arc::new(App::new(
            store.root().to_path_buf(),
            "web".into(),
            "secret".into(),
            "castle_session_1".into(),
        )));
        let request = |hash: &str, lang: &str, origin: &str| {
            Request::post(format!("/api/blobs/{hash}/searchable"))
                .header(header::HOST, "localhost:1")
                .header(header::COOKIE, "castle_session_1=secret")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ORIGIN, origin)
                .body(Body::from(serde_json::json!({"lang":lang}).to_string()))
                .unwrap()
        };
        let own = "http://localhost:1";
        assert_eq!(
            call(&app, request(&hash, "eng", "http://elsewhere.example"))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(&app, request(&hash, "unknown_lang", own)).await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            call(&app, request(&note, "eng", own)).await.0,
            StatusCode::BAD_REQUEST
        );

        for kept in [None, Some("Already saved")] {
            if let Some(text) = kept {
                store.write_ocr(&hash, text).unwrap();
            }
            let response = app
                .clone()
                .oneshot(request(&hash, "eng", own))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::CACHE_CONTROL], NO_STORE);
            assert_eq!(response.headers()[header::CONTENT_TYPE], "application/pdf");
            assert!(
                response.headers()[header::CONTENT_DISPOSITION]
                    .to_str()
                    .unwrap()
                    .starts_with("attachment")
            );
            let busy = request(&hash, "eng", own);
            assert_eq!(call(&app, busy).await.0, StatusCode::TOO_MANY_REQUESTS);
            let len = response.headers()[header::CONTENT_LENGTH].clone();
            let mut parts = response.into_body().into_data_stream();
            let mut next = |cx: &mut std::task::Context<'_>| {
                futures_core::Stream::poll_next(Pin::new(&mut parts), cx)
            };
            let original = std::future::poll_fn(&mut next).await.unwrap().unwrap();
            let update = std::future::poll_fn(&mut next).await.unwrap().unwrap();
            assert!(std::future::poll_fn(next).await.is_none());
            assert_eq!(original, bytes);
            assert!(!update.is_empty());
            assert_eq!(len, HeaderValue::from(original.len() + update.len()));
            drop(original);
            let busy = request(&hash, "eng", own);
            assert_eq!(call(&app, busy).await.0, StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(store.read_ocr(&hash).as_deref(), kept);
            assert_eq!(
                crate::store::hash_file(&store.blob_path(&hash)).unwrap(),
                hash
            );
            assert!(!db::has_text(&conn, &hash).unwrap());
        }
    }

    #[tokio::test]
    async fn scan_header_is_private_bounded_and_transient() {
        let (_dir, store, _conn) = crate::ingest::tests::setup("web-scan-header");
        let state = App::new(
            store.root().to_path_buf(),
            "web".into(),
            "secret".into(),
            "castle_session_1".into(),
        );
        // Exercise validation even on systems without Tesseract.
        state.ocr_installed.set(vec!["eng".into()]).unwrap();
        let app = router(Arc::new(state));
        let post = |lang: &str, body: Body| {
            Request::post(format!("/api/ocr/scan-header?lang={lang}"))
                .header(header::HOST, "localhost:1")
                .header(header::COOKIE, "castle_session_1=secret")
                .header(header::ORIGIN, "http://localhost:1")
                .header(header::CONTENT_TYPE, "image/jpeg")
                .body(body)
                .unwrap()
        };
        let mut signed_out = post("eng", Body::empty());
        signed_out.headers_mut().remove(header::COOKIE);
        assert_eq!(call(&app, signed_out).await.0, StatusCode::UNAUTHORIZED);
        let mut foreign = post("eng", Body::empty());
        foreign.headers_mut().insert(
            header::ORIGIN,
            HeaderValue::from_static("http://evil.example"),
        );
        assert_eq!(call(&app, foreign).await.0, StatusCode::FORBIDDEN);
        for lang in ["", "unknown"] {
            assert_eq!(
                call(&app, post(lang, Body::empty())).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            call(&app, post("eng", Body::from("not jpeg"))).await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );

        let blank = |width, height| {
            let mut jpeg = std::io::Cursor::new(Vec::new());
            image::GrayImage::from_pixel(width, height, image::Luma([255]))
                .write_to(&mut jpeg, image::ImageFormat::Jpeg)
                .unwrap();
            Body::from(jpeg.into_inner())
        };
        if !ocr::installed_languages().is_ok_and(|langs| langs.iter().any(|l| l == "eng")) {
            return;
        }
        for oversized in [blank(4001, 100), blank(100, 1601)] {
            assert_eq!(
                call(&app, post("eng", oversized)).await.0,
                StatusCode::SERVICE_UNAVAILABLE
            );
        }
        let (status, headers, body) = call(&app, post("eng", blank(400, 200))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(headers[header::CACHE_CONTROL], NO_STORE);
        assert_eq!(body, "[]");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ocr_jobs_from_the_ui() {
        if crate::ocr::tests::real().is_none() {
            return;
        }
        let (dir, store, mut conn) = crate::ingest::tests::setup("web-ocr");
        let work = dir.join("work");
        let scan = crate::tools::tests::scanned_pdf(&work, "Hofgut").unwrap();
        std::fs::write(dir.join("src/scan.pdf"), scan).unwrap();
        let png = crate::tools::tests::scanned_png(&work, "Pachtvertrag").unwrap();
        std::fs::write(dir.join("src/photo.png"), png).unwrap();
        let opts = crate::ingest::tests::opts();
        crate::ingest::ingest(&store, &mut conn, &[dir.join("src")], &opts).unwrap();
        let hash = |p: &str| crate::maintenance::tests::hash_of(&conn, p);
        let (scan, photo, note) = (hash("scan.pdf"), hash("photo.png"), hash("note.txt"));
        drop(conn);
        let app = router(Arc::new(
            App::new(
                store.root().to_path_buf(),
                "web".into(),
                "secret".into(),
                "castle_session_1".into(),
            )
            .with_ocr("eng".into(), 2, false),
        ));
        let c = Some("castle_session_1=secret");
        let post = |uri: &str, body: serde_json::Value, origin: &str| {
            Request::post(uri)
                .header(header::HOST, "localhost:1")
                .header(header::COOKIE, "castle_session_1=secret")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ORIGIN, origin)
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let own = "http://localhost:1";
        let json = |body: &str| -> serde_json::Value { serde_json::from_str(body).unwrap() };
        let start = |body: serde_json::Value| post("/api/ocr", body, own);

        let (status, _, body) = call(&app, get("/api/ocr/languages", c)).await;
        assert_eq!(status, StatusCode::OK);
        let langs = json(&body);
        assert_eq!(langs["available"], true, "{body}");
        assert_eq!(langs["default"], "eng");
        assert!(
            langs["languages"]
                .as_array()
                .unwrap()
                .contains(&"eng".into())
        );

        // Same rules as other changes: signed in, from the UI's own page.
        let req = post(
            "/api/ocr",
            serde_json::json!({"hashes": [scan]}),
            "http://evil.example",
        );
        assert_eq!(call(&app, req).await.0, StatusCode::FORBIDDEN);
        let req = Request::post("/api/ocr")
            .header(header::HOST, "localhost:1")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::json!({"hashes": [scan]}).to_string(),
            ))
            .unwrap();
        assert_eq!(call(&app, req).await.0, StatusCode::UNAUTHORIZED);

        // Only languages tesseract has.
        for lang in ["xx_nope", "eng+", "-l", "eng --tessdata-dir /tmp", ""] {
            let req = start(serde_json::json!({"hashes": [scan], "lang": lang}));
            let (status, _, body) = call(&app, req).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{lang}: {body}");
        }
        let (_, headers, body) = call(&app, get("/api/ocr", c)).await;
        assert_eq!(headers[header::CACHE_CONTROL], NO_STORE, "jobs name files");
        assert!(json(&body)["jobs"].as_array().unwrap().is_empty());
        for hashes in [
            serde_json::json!([]),
            serde_json::json!(vec!["ab"; MAX_LIMIT + 1]),
        ] {
            let (status, _, body) = call(&app, start(serde_json::json!({"hashes": hashes}))).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }
        // While another command changes the store, nothing is queued.
        {
            let _exclusive = store.lock_exclusive().unwrap();
            let req = start(serde_json::json!({"hashes": [scan]}));
            assert_eq!(call(&app, req).await.0, StatusCode::SERVICE_UNAVAILABLE);
        }

        // Many at once: the scan is queued; the photo only when photos are
        // asked for; a text file never.
        let req = start(serde_json::json!({"hashes": [scan, photo, note, "ffff"]}));
        let (status, _, body) = call(&app, req).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply = json(&body);
        assert_eq!(reply["jobs"].as_array().unwrap().len(), 1, "{body}");
        assert_eq!(reply["jobs"][0]["hash"], scan);
        assert_eq!(reply["jobs"][0]["lang"], "eng");
        let errors = reply["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 3, "{body}");
        assert_eq!(errors[0]["hash"], photo);
        assert_eq!(errors[0]["error"], crate::ocr_jobs::PHOTO_NOT_ASKED);

        let req = start(serde_json::json!({"hashes": [photo], "images": true}));
        let (_, _, body) = call(&app, req).await;
        assert_eq!(json(&body)["jobs"].as_array().unwrap().len(), 1, "{body}");

        // The requests returned at once; the jobs finish in the background.
        let started = std::time::Instant::now();
        loop {
            let (_, _, body) = call(&app, get("/api/ocr", c)).await;
            let jobs = json(&body)["jobs"].as_array().unwrap().clone();
            if jobs.iter().all(|j| j["status"] == "done") {
                break;
            }
            assert!(
                jobs.iter().all(|j| ["queued", "running", "done"].contains(&j["status"].as_str().unwrap())),
                "{body}"
            );
            assert!(started.elapsed().as_secs() < 120, "{body}");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        for word in ["Hofgut", "Pachtvertrag"] {
            let (_, _, body) = call(&app, get(&format!("/api/find?text={word}"), c)).await;
            assert_eq!(
                json(&body)["hits"].as_array().unwrap().len(),
                1,
                "{word}: {body}"
            );
        }
        let (_, _, body) = call(&app, get(&format!("/api/blobs/{photo}"), c)).await;
        let blob = json(&body);
        assert_eq!(blob["ocr"]["kept"], true, "{body}");
        assert_eq!(blob["ocr"]["source"], "image");
        assert!(blob["text"].as_str().unwrap().contains("Pachtvertrag"));
        let (_, _, body) = call(&app, get(&format!("/api/blobs/{note}"), c)).await;
        assert!(json(&body)["ocr"].is_null());

        // Never twice.
        let req = start(serde_json::json!({"hashes": [scan, photo], "images": true}));
        let (_, _, body) = call(&app, req).await;
        let reply = json(&body);
        assert!(reply["jobs"].as_array().unwrap().is_empty(), "{body}");
        assert!(
            reply["errors"][0]["error"]
                .as_str()
                .unwrap()
                .contains("already OCRed")
        );

        let req = post("/api/ocr/999/cancel", serde_json::json!({}), own);
        assert_eq!(call(&app, req).await.0, StatusCode::NOT_FOUND);
        let req = post("/api/ocr/cancel-waiting", serde_json::json!({}), own);
        let (status, _, body) = call(&app, req).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body)["cancelled"], 0);

        // The default languages offered are only those installed.
        let other = router(Arc::new(
            App::new(
                store.root().to_path_buf(),
                "web".into(),
                "secret".into(),
                "castle_session_1".into(),
            )
            .with_ocr("xx_nope+eng".into(), 1, false),
        ));
        let (_, _, body) = call(&other, get("/api/ocr/languages", c)).await;
        assert_eq!(json(&body)["default"], "eng", "{body}");
        // The index is as `reindex` builds it.
        let conn = db::open(&store.index_path()).unwrap();
        let before = crate::maintenance::tests::snapshot(&conn);
        drop(conn);
        crate::maintenance::reindex(&store, None).unwrap();
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(before, crate::maintenance::tests::snapshot(&conn));
    }

    #[tokio::test]
    async fn timeline_of_the_results() {
        let (dir, store, mut conn) = crate::ingest::tests::setup("timeline");
        // Each file's capture time, corrected; `undated.txt` has none.
        let times = [
            ("late.txt", "2019-12-31 23:30-05:00"),
            ("eve.txt", "2019-12-31 23:59"),
            ("new.txt", "2020-01-01 00:15+14:00"),
            ("leap.txt", "2020-02-29"),
            ("year.txt", "2020"),
        ];
        for (name, _) in times {
            std::fs::write(dir.join("src/a").join(name), name).unwrap();
        }
        std::fs::write(dir.join("src/a/undated.txt"), "no date").unwrap();
        crate::ingest::ingest(
            &store,
            &mut conn,
            &[dir.join("src")],
            &crate::ingest::tests::opts(),
        )
        .unwrap();
        let hashes: Vec<String> = times
            .iter()
            .map(|(name, _)| crate::maintenance::tests::hash_of(&conn, name))
            .collect();
        drop(conn);
        let app = router(Arc::new(App::new(
            store.root().to_path_buf(),
            "web".into(),
            "secret".into(),
            "castle_session_1".into(),
        )));
        let c = Some("castle_session_1=secret");
        for (hash, (_, taken)) in hashes.iter().zip(times) {
            let req = Request::post(format!("/api/blobs/{hash}/corrections"))
                .header(header::HOST, "localhost:1")
                .header(header::ORIGIN, "http://localhost:1")
                .header(header::COOKIE, "castle_session_1=secret")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"taken_at":"{taken}"}}"#)))
                .unwrap();
            let (status, _, body) = call(&app, req).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        let timeline = async |q: &str| {
            let (status, headers, body) = call(&app, get(&format!("/api/timeline?{q}"), c)).await;
            assert_eq!(status, StatusCode::OK, "{q}: {body}");
            assert_eq!(headers[header::CACHE_CONTROL], NO_STORE);
            serde_json::from_str::<serde_json::Value>(&body).unwrap()
        };
        let bucket =
            |period: &str, count: u64| serde_json::json!({"period": period, "count": count});

        // Periods by the local time each file was taken at, whatever its
        // offset: as --after and --before compare them.
        let t = timeline("").await;
        assert_eq!(t["unit"], "year");
        assert_eq!(
            t["buckets"],
            serde_json::json!([bucket("2019", 2), bucket("2020", 3)])
        );
        // note.txt and copy.txt are one file; other.txt and undated.txt.
        assert_eq!(t["undated"], 3);
        assert_eq!(t["imprecise"], 0);

        let t = timeline("unit=month&after=2020&before=2021").await;
        assert_eq!(
            t["buckets"],
            serde_json::json!([bucket("2020-01", 1), bucket("2020-02", 1)])
        );
        assert_eq!((&t["undated"], &t["imprecise"]), (&0.into(), &1.into()));
        let t = timeline("unit=day&after=2019-12-31&before=2020-01-02").await;
        assert_eq!(
            t["buckets"],
            serde_json::json!([bucket("2019-12-31", 2), bucket("2020-01-01", 1)])
        );
        // Auto: the finer of what the range and the results' dates call for.
        // Both files of 31 December 2019, in a range of 20 years: months.
        let t = timeline("unit=auto&after=2000&before=2020").await;
        assert_eq!(t["unit"], "month");
        assert_eq!(t["buckets"], serde_json::json!([bucket("2019-12", 2)]));
        // In a range of a day: its days, as with no auto.
        let t = timeline("unit=auto&after=2019-12-31&before=2020").await;
        assert_eq!(t["unit"], "day");
        assert_eq!(t["buckets"], serde_json::json!([bucket("2019-12-31", 2)]));
        // Two days in two months: days.
        let t = timeline("unit=auto&after=2019-12-31&before=2020-01-02").await;
        assert_eq!(t["unit"], "day");
        // The files dated to a day span two months: days. The one dated
        // only to 2020 is counted apart.
        let t = timeline("unit=auto").await;
        assert_eq!(t["unit"], "day");
        assert_eq!(t["imprecise"], 1);
        // Only the one dated to 2020: years.
        let t = timeline("unit=auto&after=2020-03").await;
        assert_eq!(t["unit"], "year");
        assert_eq!(t["buckets"], serde_json::json!([bucket("2020", 1)]));
        // One file of one day, in a range of a month (a click on a month's
        // bar) or of two: days, as without auto, so a click or a drag
        // always narrows the timeline.
        let t = timeline("unit=auto&after=2020-02&before=2020-03").await;
        assert_eq!(t["unit"], "day");
        assert_eq!(t["buckets"], serde_json::json!([bucket("2020-02-29", 1)]));
        let t = timeline("unit=auto&after=2020-02&before=2020-04").await;
        assert_eq!(t["unit"], "day");
        // In a range of more than two months: months.
        let t = timeline("unit=auto&after=2020-02&before=2020-05").await;
        assert_eq!(t["unit"], "month");
        // No dated file: years.
        let t = timeline("unit=auto&text=fox").await;
        assert_eq!(t["unit"], "year");
        // The map's: only files with a location, which none of these has.
        let t = timeline("located=true").await;
        assert_eq!(t["buckets"], serde_json::json!([]));
        assert_eq!((&t["undated"], &t["imprecise"]), (&0.into(), &0.into()));
        // The other filters apply as in /find; sort, order and limit do not matter.
        let t = timeline("text=fox&limit=1&sort=bogus&order=newest").await;
        assert_eq!(t["buckets"], serde_json::json!([]));
        assert_eq!(t["undated"], 1);

        let (status, _, _) = call(&app, get("/api/timeline?unit=week", c)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _, _) = call(&app, get("/api/timeline?kind=nonsense", c)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _, _) = call(&app, get("/api/timeline", None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn files_added_from_the_ui() {
        let (_dir, store, conn) = crate::ingest::tests::setup("web-add");
        drop(conn);
        let app = router(Arc::new(App::new(
            store.root().to_path_buf(),
            "host".into(),
            "secret".into(),
            "castle_session_1".into(),
        )));
        let own = "http://localhost:1";
        let post = |uri: &str, content_type: &str, body: Vec<u8>, origin: &str| {
            Request::post(uri)
                .header(header::HOST, "localhost:1")
                .header(header::COOKIE, "castle_session_1=secret")
                .header(header::CONTENT_TYPE, content_type)
                .header(header::ORIGIN, origin)
                .body(Body::from(body))
                .unwrap()
        };
        let upload = |files: &[(&str, &[u8])]| {
            let manifest = serde_json::json!({
                "device": "phone",
                "files": files.iter().map(|(p, c)| serde_json::json!(
                    {"path": p, "size": c.len(), "modified": 1_700_000_000_000_i64}
                )).collect::<Vec<_>>(),
            });
            let mut body = manifest.to_string().into_bytes();
            body.push(b'\n');
            for (_, c) in files {
                body.extend_from_slice(c);
            }
            body
        };
        let json = |body: &str| -> serde_json::Value { serde_json::from_str(body).unwrap() };
        let check = serde_json::json!({"device": "phone", "files": [
            {"path": "/Notes/a.txt", "size": 5, "modified": 1_700_000_000_000_i64}]})
        .to_string()
        .into_bytes();

        let (status, _, body) =
            call(&app, get("/api/ingest", Some("castle_session_1=secret"))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(json(&body)["ocr_on_ingest"], false);

        // Only from the UI's own page.
        let body = upload(&[("/Notes/a.txt", b"hello")]);
        let req = post(
            "/api/ingest",
            "application/octet-stream",
            body.clone(),
            "http://evil.example",
        );
        assert_eq!(call(&app, req).await.0, StatusCode::FORBIDDEN);

        let req = post("/api/ingest/check", "application/json", check.clone(), own);
        let (status, _, reply) = call(&app, req).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(json(&reply)["unchanged"], serde_json::json!([false]));

        // Not as a form could send it.
        let req = post("/api/ingest", "text/plain", body.clone(), own);
        assert_eq!(call(&app, req).await.0, StatusCode::UNSUPPORTED_MEDIA_TYPE);

        let req = post("/api/ingest", "application/octet-stream", body, own);
        let (status, _, reply) = call(&app, req).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(json(&reply)["files"][0]["status"], "stored");
        assert!(store.log_dir().join("phone.jsonl").is_file());

        let stored = json(&reply)["files"][0]["hash"].clone();
        let req = post("/api/ingest/check", "application/json", check, own);
        let (_, _, reply) = call(&app, req).await;
        assert_eq!(json(&reply)["unchanged"], serde_json::json!([true]));
        assert_eq!(json(&reply)["hashes"], serde_json::json!([stored]));

        // Not sent, as unchanged: tagged in the device's log, with the
        // store's spelling once it has the tag.
        let tag = |tags: serde_json::Value| {
            serde_json::json!({"device": "phone", "tags": tags, "hashes": [stored]})
                .to_string()
                .into_bytes()
        };
        let req = post(
            "/api/ingest/tag",
            "application/json",
            tag(serde_json::json!(["Lisbon trip"])),
            own,
        );
        let (status, _, reply) = call(&app, req).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(json(&reply)["tagged"], serde_json::json!([stored]));
        let req = post(
            "/api/ingest/tag",
            "application/json",
            tag(serde_json::json!(["lisbon TRIP"])),
            own,
        );
        let (_, _, reply) = call(&app, req).await;
        let reply = json(&reply);
        assert_eq!(reply["tags"], serde_json::json!(["Lisbon trip"]));
        assert_eq!(reply["already_tagged"], serde_json::json!([stored]));
        let phone_log = std::fs::read_to_string(store.log_dir().join("phone.jsonl")).unwrap();
        assert!(phone_log.lines().last().unwrap().contains(r#""op":"tag""#));
        assert!(!store.log_dir().join("host.jsonl").exists());
        let req = post(
            "/api/ingest/tag",
            "application/json",
            tag(serde_json::json!(["a,b"])),
            own,
        );
        assert_eq!(call(&app, req).await.0, StatusCode::BAD_REQUEST);
        let req = post(
            "/api/ingest/tag",
            "application/json",
            tag(serde_json::json!(["x"])),
            "http://evil.example",
        );
        assert_eq!(call(&app, req).await.0, StatusCode::FORBIDDEN);

        // Bigger than one chunk of a body, and a file the store has.
        let big = vec![7u8; 3 << 20];
        let body = upload(&[("/Video/big.bin", &big), ("/Notes/copy.txt", b"hello")]);
        let req = post("/api/ingest", "application/octet-stream", body, own);
        let (status, _, reply) = call(&app, req).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        let reply = json(&reply);
        assert_eq!(reply["files"][0]["status"], "stored");
        assert_eq!(reply["files"][1]["status"], "known");
        let hash = reply["files"][0]["hash"].as_str().unwrap();
        assert_eq!(std::fs::read(store.blob_path(hash)).unwrap(), big);

        // With tags: in the store's spelling, refused if bad.
        let tagged = |tags: serde_json::Value| {
            let mut body = serde_json::json!({
                "device": "phone",
                "tags": tags,
                "files": [{"path": "/Notes/tagged.txt", "size": 6, "modified": 1_i64}],
            })
            .to_string()
            .into_bytes();
            body.push(b'\n');
            body.extend_from_slice(b"tagged");
            body
        };
        let req = post(
            "/api/ingest",
            "application/octet-stream",
            tagged(serde_json::json!(["LISBON trip", "family"])),
            own,
        );
        let (status, _, reply) = call(&app, req).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        let reply = json(&reply);
        assert_eq!(reply["files"][0]["status"], "stored");
        assert_eq!(
            reply["tags"]["tags"],
            serde_json::json!(["Lisbon trip", "family"])
        );
        assert_eq!(
            reply["tags"]["tagged"],
            serde_json::json!([reply["files"][0]["hash"]])
        );
        assert_eq!(reply["tags"]["already_tagged"], serde_json::json!([]));
        let req = post(
            "/api/ingest",
            "application/octet-stream",
            tagged(serde_json::json!(["a,b"])),
            own,
        );
        assert_eq!(call(&app, req).await.0, StatusCode::BAD_REQUEST);

        // A relative path, or a busy store.
        let req = post(
            "/api/ingest",
            "application/octet-stream",
            upload(&[("a.txt", b"x")]),
            own,
        );
        assert_eq!(call(&app, req).await.0, StatusCode::BAD_REQUEST);
        let lock = store.lock_exclusive().unwrap();
        let req = post(
            "/api/ingest",
            "application/octet-stream",
            upload(&[("/b.txt", b"y")]),
            own,
        );
        assert_eq!(call(&app, req).await.0, StatusCode::SERVICE_UNAVAILABLE);
        drop(lock);
    }

    #[tokio::test]
    async fn batch_changes_from_the_ui() {
        let (dir, store, mut conn) = crate::ingest::tests::setup("web-batch");
        crate::ingest::ingest(
            &store,
            &mut conn,
            &[dir.join("src")],
            &crate::ingest::tests::opts(),
        )
        .unwrap();
        let fox = crate::maintenance::tests::hash_of(&conn, "note.txt");
        let other = crate::maintenance::tests::hash_of(&conn, "other.txt");
        drop(conn);
        let app = router(Arc::new(App::new(
            store.root().to_path_buf(),
            "web".into(),
            "secret".into(),
            "castle_session_1".into(),
        )));
        let c = Some("castle_session_1=secret");
        let post = |body: serde_json::Value, origin: &str| {
            Request::post("/api/batch")
                .header(header::HOST, "localhost:1")
                .header(header::COOKIE, "castle_session_1=secret")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ORIGIN, origin)
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let own = "http://localhost:1";
        let json = |body: &str| -> serde_json::Value { serde_json::from_str(body).unwrap() };
        let log_lines = || {
            std::fs::read_to_string(store.log_dir().join("web.jsonl"))
                .map_or(0, |l| l.lines().count())
        };

        // Same rules as the other changes: the UI's own page, signed in.
        let req = post(
            serde_json::json!({"hashes": [fox], "add_tags": ["x"]}),
            "http://evil.example",
        );
        assert_eq!(call(&app, req).await.0, StatusCode::FORBIDDEN);
        let req = Request::post("/api/batch")
            .header(header::HOST, "localhost:1")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"hashes":[],"add_tags":["x"]}"#))
            .unwrap();
        assert_eq!(call(&app, req).await.0, StatusCode::UNAUTHORIZED);

        // Requests that cannot be carried out change nothing.
        for bad in [
            serde_json::json!({"hashes": [], "add_tags": ["x"]}),
            serde_json::json!({"hashes": [fox]}),
            serde_json::json!({"hashes": [fox], "add_tags": ["a,b"]}),
            serde_json::json!({"hashes": [fox], "add_tags": ["X"], "remove_tags": ["x"]}),
            serde_json::json!({"hashes": [fox], "taken_at": "soon"}),
            serde_json::json!({"hashes": [fox], "location": "Xyzzyville"}),
            serde_json::json!({"hashes": [fox], "remove_tags": ["a,b"]}),
            serde_json::json!({"hashes": vec![fox.clone(); MAX_LIMIT + 1], "add_tags": ["x"]}),
            serde_json::json!({
                "hashes": [fox],
                "add_tags": (0..=MAX_BATCH_TAGS).map(|i| format!("t{i}")).collect::<Vec<_>>(),
            }),
        ] {
            let (status, _, body) = call(&app, post(bad.clone(), own)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
        }
        assert_eq!(log_lines(), 0);

        // No file found: nothing written, each error once.
        let req = post(
            serde_json::json!({"hashes": ["ffffffff", "eeeeeeee", "FFFFFFFF"], "add_tags": ["x"]}),
            own,
        );
        let (status, _, body) = call(&app, req).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply = json(&body);
        assert_eq!(
            (reply["files"].as_i64(), reply["records"].as_i64()),
            (Some(0), Some(0))
        );
        assert_eq!(reply["errors"].as_array().unwrap().len(), 2, "{body}");
        assert_eq!(log_lines(), 0);

        // Two tags for both files, named twice; a file that is not there.
        let req = post(
            serde_json::json!({
                "hashes": [fox, &other[..8], fox, "ffffffff"],
                "add_tags": ["Beach", " Lisbon  2019 ", "beach"],
            }),
            own,
        );
        let (status, _, body) = call(&app, req).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply = json(&body);
        assert_eq!(reply["files"], 2);
        assert_eq!(reply["records"], 4);
        assert_eq!(reply["changed"], serde_json::json!([fox, other]));
        assert_eq!(
            reply["tag_changes"],
            serde_json::json!([
                {"tag": "Beach", "added": true, "hashes": [fox, other]},
                {"tag": "Lisbon 2019", "added": true, "hashes": [fox, other]},
            ])
        );
        assert_eq!(reply["errors"][0]["hash"], "ffffffff");
        assert!(reply["errors"][0]["error"].as_str().unwrap() != "");
        assert_eq!(log_lines(), 4);
        let (_, _, body) = call(&app, get("/api/tags", c)).await;
        assert_eq!(
            json(&body),
            serde_json::json!([{"tag": "Beach", "count": 2}, {"tag": "Lisbon 2019", "count": 2}])
        );

        // Files that already are as asked do not change.
        let req = post(
            serde_json::json!({"hashes": [fox, other], "add_tags": ["BEACH"], "remove_tags": ["nope"]}),
            own,
        );
        let (_, _, body) = call(&app, req).await;
        let reply = json(&body);
        assert_eq!(reply["records"], 0, "{body}");
        assert_eq!(reply["changed"], serde_json::json!([]));

        // A tag removed and a correction, together; undone again.
        let req = post(
            serde_json::json!({
                "hashes": [other],
                "remove_tags": ["beach"],
                "taken_at": "1987-03-01",
                "location": "Lisbon",
            }),
            own,
        );
        let (status, _, body) = call(&app, req).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply = json(&body);
        assert_eq!(reply["records"], 3);
        assert_eq!(
            reply["tag_changes"],
            serde_json::json!([{"tag": "Beach", "added": false, "hashes": [other]}])
        );
        assert!(reply["place"].as_str().unwrap().starts_with("Lisbon"));
        let (_, _, body) = call(&app, get(&format!("/api/blobs/{other}"), c)).await;
        let blob = json(&body);
        assert_eq!(blob["tags"], serde_json::json!(["Lisbon 2019"]));
        assert_eq!(blob["taken_at"], "1987-03-01");
        assert_eq!(blob["location_corrected"], true);
        let req = post(
            serde_json::json!({"hashes": [fox, other], "taken_at": null, "location": null}),
            own,
        );
        let (_, _, body) = call(&app, req).await;
        let reply = json(&body);
        assert_eq!(reply["changed"], serde_json::json!([other]), "{body}");
        let (_, _, body) = call(&app, get(&format!("/api/blobs/{other}"), c)).await;
        assert!(json(&body)["taken_at"].is_null());
        assert_eq!(log_lines(), 9);

        // Only the files that lack a tag gain it, in the store's spelling:
        // what an undo takes back.
        let req = post(
            serde_json::json!({"hashes": [fox], "add_tags": ["SEA"]}),
            own,
        );
        assert_eq!(call(&app, req).await.0, StatusCode::OK);
        let req = post(
            serde_json::json!({"hashes": [fox, other], "add_tags": ["sea"]}),
            own,
        );
        let (_, _, body) = call(&app, req).await;
        assert_eq!(
            json(&body)["tag_changes"],
            serde_json::json!([{"tag": "SEA", "added": true, "hashes": [other]}])
        );
        // A correction that stays, to be found again after a rebuild.
        let req = post(
            serde_json::json!({"hashes": [fox], "taken_at": "2001-02-03 04:05"}),
            own,
        );
        assert_eq!(call(&app, req).await.0, StatusCode::OK);

        // While another command holds the store, a batch gives up with 503.
        {
            let _exclusive = store.lock_exclusive().unwrap();
            let req = post(serde_json::json!({"hashes": [fox], "add_tags": ["y"]}), own);
            assert_eq!(call(&app, req).await.0, StatusCode::SERVICE_UNAVAILABLE);
        }

        // All in the log: a rebuilt index has the same tags.
        let store = Store::open_writable(store.root()).unwrap();
        crate::maintenance::reindex(&store, None).unwrap();
        let conn = db::open(&store.index_path()).unwrap();
        assert_eq!(db::tags_of(&conn, &other).unwrap(), ["Lisbon 2019", "SEA"]);
        assert_eq!(
            db::tags_of(&conn, &fox).unwrap(),
            ["Beach", "Lisbon 2019", "SEA"]
        );
        assert_eq!(
            db::annotations_of(&conn, &fox).unwrap().taken_at.as_deref(),
            Some("2001-02-03T04:05:00")
        );
    }

    #[test]
    fn loopback_hosts() {
        for ok in [
            "localhost",
            "localhost:8001",
            "127.0.0.1:1",
            "[::1]:8001",
            "[::1]",
        ] {
            assert!(is_loopback_host(ok), "{ok}");
        }
        for bad in [
            "",
            "evil.example:8001",
            "localhost.evil.example",
            "127.0.0.2",
            "[::2]:1",
        ] {
            assert!(!is_loopback_host(bad), "{bad}");
        }
    }

    #[test]
    fn cookies_and_tokens() {
        let mut h = HeaderMap::new();
        h.append(
            header::COOKIE,
            HeaderValue::from_static("a=1; castle_session_1=tok"),
        );
        h.append(
            header::COOKIE,
            HeaderValue::from_static("castle_session_1=x"),
        );
        let all = |name| cookies(&h, name).collect::<Vec<_>>();
        assert_eq!(all("castle_session_1"), ["tok", "x"]);
        assert!(all("castle_session_2").is_empty());
        assert!(same(b"tok", b"tok"));
        assert!(!same(b"tok", b"tak"));
        assert!(!same(b"tok", b"toke"));
        assert_eq!(random_token().unwrap().len(), 64);
    }

    #[test]
    fn only_inert_types_are_viewable() {
        assert!(is_viewable("image/jpeg"));
        assert!(is_viewable("application/pdf"));
        assert!(is_viewable("video/mp4"));
        assert!(!is_viewable("image/svg+xml"));
        assert!(!is_viewable("text/html"));
        assert!(!is_viewable("application/xhtml+xml"));
    }

    #[test]
    fn disposition_names() {
        assert_eq!(
            content_disposition(true, "a b.jpg"),
            "inline; filename=\"a b.jpg\"; filename*=UTF-8''a%20b.jpg"
        );
        assert_eq!(
            content_disposition(false, "Über \"x\".pdf"),
            "attachment; filename=\"_ber _x_.pdf\"; filename*=UTF-8''%C3%9Cber%20%22x%22.pdf"
        );
    }
}
