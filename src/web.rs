//! `castle serve`: a web UI on localhost for searching and viewing the store.
//!
//! The UI (`frontend/`, built into `frontend/dist` by `build.rs`) is embedded
//! in the binary. It talks to a small read-only JSON API under `/api`.
//!
//! The store is private, so is the server: it listens on 127.0.0.1 only,
//! answers only requests addressed to a loopback host name (no DNS
//! rebinding), and serves the API only to a browser that has presented the
//! random token printed at startup, which it exchanges for a cookie. Stored
//! files are served sandboxed and, unless they are media a browser shows
//! without running anything, as downloads.
//!
//! Every request that reads the index takes the shared store lock just long
//! enough to do so, without waiting for it: while an ingest or removal holds
//! the store, the API answers 503 and the UI says so. Photo previews read
//! only the blob, which needs no lock.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::Router;
use axum::body::Body;
use axum::extract::{Path as UrlPath, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use clap::ValueEnum;
use rusqlite::Connection;
use rust_embed::Embed;
use serde::{Deserialize, Serialize};
use tower::ServiceExt;

use crate::query::{self, FindArgs, SortKey};
use crate::store::{Busy, Store};
use crate::{db, export, maintenance, thumb};

#[derive(Embed)]
#[folder = "frontend/dist"]
struct Assets;

/// Tried first when no `--port` is given; a free port is used if it is taken.
const DEFAULT_PORT: u16 = 8071;
/// Characters of extracted text sent with a blob's details.
const TEXT_CHARS: usize = 20_000;
const MAX_LIMIT: usize = 10_000;
const KINDS: [&str; 7] = [
    "image", "video", "audio", "document", "text", "archive", "other",
];

pub struct Options {
    pub port: Option<u16>,
    /// Open the UI in the default browser.
    pub open: bool,
}

struct App {
    root: PathBuf,
    token: String,
    /// Includes the port: cookies are shared between ports of one host.
    cookie: String,
    /// Previews are made one per core at a time; a page asks for many at once.
    previews: Arc<tokio::sync::Semaphore>,
}

impl App {
    fn new(root: PathBuf, token: String, cookie: String) -> App {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        App {
            root,
            token,
            cookie,
            previews: Arc::new(tokio::sync::Semaphore::new(cores)),
        }
    }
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

    let token = match std::env::var("CASTLE_WEB_TOKEN") {
        Ok(t) if !t.is_empty() => t,
        _ => random_token()?,
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let listener = bind(opts.port).await?;
        let port = listener.local_addr()?.port();
        let app = Arc::new(App::new(
            root.clone(),
            token,
            format!("castle_session_{port}"),
        ));
        let url = format!("http://127.0.0.1:{port}/#token={}", app.token);
        eprintln!("serving {} at", root.display());
        println!("{url}");
        eprintln!("(the link signs this browser in; press Ctrl-C to stop)");
        if opts.open
            && let Err(e) = open_browser(&url)
        {
            eprintln!("warning: could not open a browser: {e:#}");
        }
        axum::serve(listener, router(app))
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await
            .context("serving")
    })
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

fn router(app: Shared) -> Router {
    let api = Router::new()
        .route("/find", get(find))
        .route("/blobs/{hash}", get(blob))
        .route("/blobs/{hash}/content", get(content))
        .route("/blobs/{hash}/thumbnail", get(thumbnail))
        .route("/stats", get(stats))
        .route("/dups", get(dups))
        .layer(middleware::from_fn_with_state(app.clone(), require_session))
        // The one API route a browser without the cookie may use.
        .route("/session", post(session));
    Router::new()
        .nest("/api", api)
        .fallback(asset)
        .layer(middleware::from_fn(require_loopback_host))
        .with_state(app)
}

// ---------------------------------------------------------------------------
// Access control
// ---------------------------------------------------------------------------

/// A page from another site may reach this server through a host name it
/// controls that resolves to 127.0.0.1 (DNS rebinding); its requests then
/// carry that name. Answer only requests for a loopback name.
async fn require_loopback_host(req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    if is_loopback_host(host) {
        next.run(req).await
    } else {
        error(
            StatusCode::FORBIDDEN,
            "castle serve only answers requests for localhost",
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

async fn require_session(State(app): State<Shared>, req: Request, next: Next) -> Response {
    let presented = cookie(req.headers(), &app.cookie);
    if presented.is_some_and(|t| same(t.as_bytes(), app.token.as_bytes())) {
        next.run(req).await
    } else {
        error(
            StatusCode::UNAUTHORIZED,
            "open the link that `castle serve` printed to sign in",
        )
    }
}

#[derive(Deserialize)]
struct SessionRequest {
    token: String,
}

/// Trade the startup token for a session cookie. The cookie, unlike the
/// token in the link, is never visible to page scripts.
async fn session(
    State(app): State<Shared>,
    axum::Json(req): axum::Json<SessionRequest>,
) -> Response {
    if !same(req.token.as_bytes(), app.token.as_bytes()) {
        return error(StatusCode::UNAUTHORIZED, "this link is not valid (anymore)");
    }
    let cookie = format!(
        "{}={}; Path=/; HttpOnly; SameSite=Strict",
        app.cookie, app.token
    );
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response()
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

/// Compare in time independent of where the inputs differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn random_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Open the UI through a private redirect file, so the token does not show
/// up in the process list as an argument of the opener.
fn open_browser(url: &str) -> Result<()> {
    let dir = export::private_temp_dir()?;
    let page = dir.join("castle.html");
    let html = format!(
        "<!doctype html><meta charset=utf-8><meta http-equiv=refresh content=\"0;url={url}\">\
         <title>castle</title>"
    );
    crate::store::write_private(&page, html.as_bytes())?;
    let opener = export::default_opener();
    std::process::Command::new(&opener)
        .arg(&page)
        .spawn()
        .with_context(|| format!("running {opener}"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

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

/// Run `f` on the index in a blocking thread, under the shared lock, failing
/// with `Busy` instead of waiting for it. `f`'s errors are its own.
async fn with_index<T: Send + 'static>(
    app: &Shared,
    f: impl FnOnce(&Store, &Connection) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let root = app.root.clone();
    tokio::task::spawn_blocking(move || {
        let store = Store::open(&root)?;
        let mut lock = store.try_lock_shared()?;
        // Another process may have left the index needing a rebuild.
        if maintenance::rebuild_before_reading(&store)? {
            drop(lock);
            crate::rebuild_for_reading(&root, false)?;
            lock = store.try_lock_shared()?;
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
    mime: Option<String>,
    kind: Option<String>,
    /// Only blobs without indexed text.
    #[serde(default)]
    no_text: bool,
    after: Option<String>,
    before: Option<String>,
    /// `LAT,LON` or a place name
    near: Option<String>,
    /// km
    radius: Option<String>,
    /// taken (the default), name, size, type or added
    sort: Option<String>,
    /// asc (the default) or desc
    order: Option<String>,
    limit: Option<usize>,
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
            text,
            no_text: self.no_text,
            path: given(self.path),
            mime: given(self.mime),
            kind,
            after: given(self.after),
            before: given(self.before),
            near,
            radius,
            sort,
            desc,
            limit: Some(self.limit.unwrap_or(50).min(MAX_LIMIT)),
            ..Default::default()
        })
    }
}

#[derive(Serialize)]
struct FindReply {
    hits: Vec<query::Hit>,
    /// More blobs matched than `limit`.
    truncated: bool,
    /// The place `near` named and its coordinates, when it was a name.
    near_place: Option<String>,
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
    Ok(axum::Json(reply).into_response())
}

#[derive(Serialize)]
struct BlobReply {
    #[serde(flatten)]
    info: query::BlobInfo,
    /// The name `castle export` would give it.
    name: String,
}

async fn blob(
    State(app): State<Shared>,
    UrlPath(hash): UrlPath<String>,
) -> Result<Response, ApiError> {
    let reply = with_index(&app, move |store, conn| {
        let hash = db::resolve(conn, &hash).map_err(not_found)?;
        let info = query::blob_info(conn, &hash, TEXT_CHARS)?;
        let (name, _) = export::export_name(store, conn, &hash)?;
        Ok(BlobReply { info, name })
    })
    .await?;
    Ok(axum::Json(reply).into_response())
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

/// A small JPEG preview of a photo; 404 for types without one. Needs the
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

async fn asset(req: Request) -> Response {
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
        Body::from(file.data),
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

    fn get(uri: &str, cookie: Option<&str>) -> Request<Body> {
        let mut b = Request::get(uri).header(header::HOST, "127.0.0.1:1");
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        b.body(Body::empty()).unwrap()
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
        for bad in ["sort=nonsense", "order=sideways", "near=Xyzzyville"] {
            let (status, _, _) = call(&app, get(&format!("/api/find?{bad}"), c)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        }

        let (status, _, body) = call(&app, get(&format!("/api/blobs/{}", &hash[..8]), c)).await;
        assert_eq!(status, StatusCode::OK);
        let blob: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(blob["text"], "the quick brown fox");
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

        // While another process changes the store, the API says so at once.
        let _exclusive = store.lock_exclusive().unwrap();
        let (status, _, _) = call(&app, get("/api/stats", c)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        // Previews need no index, so they keep coming.
        let (status, _, _) = call(&app, get(&format!("/api/blobs/{photo}/thumbnail"), c)).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[test]
    fn loopback_hosts() {
        for ok in [
            "localhost",
            "localhost:8071",
            "127.0.0.1:1",
            "[::1]:8071",
            "[::1]",
        ] {
            assert!(is_loopback_host(ok), "{ok}");
        }
        for bad in [
            "",
            "evil.example:8071",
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
        assert_eq!(cookie(&h, "castle_session_1"), Some("tok"));
        assert_eq!(cookie(&h, "castle_session_2"), None);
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
