//! One slot per scan. The phone can put ciphertext in the slot and see
//! receipts. Only the desktop can read it, and only the two tabs have the
//! key. No store operations, temporary files or credentials in request URLs.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use serde_json::json;

use super::*;

const INVITE: Duration = Duration::from_secs(120);
const SESSION: Duration = Duration::from_secs(1800);
const IDLE: Duration = Duration::from_secs(30);
const OFFLINE: Duration = Duration::from_secs(6);
const MAX_PAGE: usize = 16 * 1024 * 1024;
static UPLOADS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

#[derive(Default)]
pub(super) struct Scans(Mutex<Vec<Scan>>);

struct Scan {
    owner: String,
    side: Side,
    invite: Option<String>,
    phone: Option<String>,
    challenge: Option<String>,
    approved: bool,
    expires: Instant,
    desktop_seen: Instant,
    phone_seen: Option<Instant>,
    // Changing capture mode invalidates even an upload still being read.
    epoch: u32,
    mode: Mode,
    pending: Option<Bytes>,
    // Wake stalled body readers when this slot changes or the scan drops.
    slot: tokio::sync::watch::Sender<()>,
    receipt: Receipt,
    // Suppress the last comparison while its page is absent from review.
    forget: u32,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Mode {
    Pause,
    Append,
    Single,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
pub(super) struct Receipt {
    seq: u32,
    accepted: bool,
}

impl Scan {
    fn live(&self, now: Instant) -> bool {
        now < self.expires
            && now - self.desktop_seen < IDLE
            && self.phone_seen.is_none_or(|seen| now - seen < IDLE)
    }

    fn finish(&mut self, accepted: bool) {
        self.pending = None;
        self.receipt = Receipt {
            seq: self.receipt.seq + 1,
            accepted,
        };
    }

    fn can_send(&self, epoch: u32, seq: u32) -> bool {
        self.approved
            && self.mode != Mode::Pause
            && self.epoch == epoch
            && self.pending.is_none()
            && seq == self.receipt.seq + 1
    }
}

fn gone() -> ApiError {
    ApiError::new(StatusCode::GONE, "scan ended")
}

fn matches(secret: &str, presented: &str) -> bool {
    same(secret.as_bytes(), presented.as_bytes())
}

/// Release pending frames even if both tabs disappear without sending Close.
pub(super) async fn reap(app: std::sync::Weak<App>) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let Some(app) = app.upgrade() else { break };
        drop(app.scans.active());
    }
}

impl Scans {
    fn active(&self) -> std::sync::MutexGuard<'_, Vec<Scan>> {
        let mut scans = self.0.lock().unwrap();
        let now = Instant::now();
        scans.retain(|s| s.live(now));
        scans
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub(super) enum Desktop {
    Open,
    Poll {
        owner: String,
        approve: Option<String>,
        epoch: u32,
        mode: Mode,
        receipt: Option<Receipt>,
        forget: Option<u32>,
    },
    Read {
        owner: String,
        epoch: u32,
        seq: u32,
    },
    Close {
        owner: String,
    },
}

pub(super) async fn desktop(
    State(app): State<Shared>,
    axum::Extension(side): axum::Extension<Side>,
    axum::Json(command): axum::Json<Desktop>,
) -> Result<Response, ApiError> {
    let mut scans = app.scans.active();
    let owner = match &command {
        Desktop::Open => {
            let url = match app.tailnet.as_ref().map(|t| t.status()) {
                None => return Err(not_found("phone scanning needs Castle over Tailscale")),
                Some(tailscale::Status::Starting) => {
                    return Err(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Tailscale is starting. Try again shortly.",
                    ));
                }
                Some(tailscale::Status::Error { message }) => {
                    return Err(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        format!("Tailscale unavailable. {message}"),
                    ));
                }
                Some(tailscale::Status::Serving { url }) => url,
            };
            if scans.len() >= 4 {
                return Err(ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "too many scans",
                ));
            }
            let owner = random_token()?;
            let invite = random_token()?;
            let now = Instant::now();
            scans.push(Scan {
                owner: owner.clone(),
                side,
                invite: Some(invite.clone()),
                phone: None,
                challenge: None,
                approved: false,
                expires: now + INVITE,
                desktop_seen: now,
                phone_seen: None,
                epoch: 0,
                mode: Mode::Pause,
                pending: None,
                slot: tokio::sync::watch::Sender::new(()),
                receipt: Receipt::default(),
                forget: 0,
            });
            return Ok(no_store(
                json!({ "owner": owner, "invite": invite, "url": url }),
            ));
        }
        Desktop::Poll { owner, .. } | Desktop::Read { owner, .. } | Desktop::Close { owner } => {
            owner
        }
    };
    let index = scans
        .iter()
        .position(|s| s.side == side && matches(&s.owner, owner))
        .ok_or_else(gone)?;
    let scan = &mut scans[index];
    let now = Instant::now();
    scan.desktop_seen = now;
    match command {
        Desktop::Open => unreachable!(),
        Desktop::Close { .. } => {
            scans.swap_remove(index);
            Ok(no_store(()))
        }
        Desktop::Read { epoch, seq, .. } => {
            if epoch != scan.epoch || seq != scan.receipt.seq + 1 {
                return Err(gone());
            }
            let bytes = scan.pending.clone().ok_or_else(gone)?;
            Ok(([(header::CACHE_CONTROL, NO_STORE)], bytes).into_response())
        }
        Desktop::Poll {
            approve,
            mode,
            epoch,
            receipt,
            forget,
            ..
        } => {
            let connected = scan.phone_seen.is_some_and(|seen| now - seen < OFFLINE);
            if let Some(code) = approve
                && !scan.approved
            {
                if !connected || scan.challenge.as_ref() != Some(&code) {
                    return Err(gone());
                }
                scan.approved = true;
                scan.expires = now + SESSION;
            }
            if scan.pending.is_some()
                && let Some(r) = receipt
                && r.seq == scan.receipt.seq + 1
            {
                scan.finish(r.accepted);
            }
            if epoch >= scan.epoch {
                scan.forget = forget
                    .filter(|seq| *seq <= scan.receipt.seq)
                    .unwrap_or_default();
            }
            if epoch > scan.epoch {
                if scan.pending.is_some() {
                    scan.finish(false);
                }
                scan.slot.send_replace(());
                scan.epoch = epoch;
                scan.mode = mode;
            }
            Ok(no_store(json!({
                "challenge":scan.challenge, "approved":scan.approved, "connected":connected,
                "seconds":(scan.expires-now).as_secs(),
                "pending":scan.pending.as_ref().map(|_| scan.receipt.seq + 1)
            })))
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub(super) enum Phone {
    Claim { invite: String },
    Poll { token: String },
    Close { token: String },
}

pub(super) async fn phone(
    State(app): State<Shared>,
    axum::Json(command): axum::Json<Phone>,
) -> Result<Response, ApiError> {
    let mut scans = app.scans.active();
    let now = Instant::now();
    match command {
        Phone::Claim { invite } => {
            let scan = scans
                .iter_mut()
                .find(|s| s.invite.as_ref().is_some_and(|i| matches(i, &invite)))
                .ok_or_else(gone)?;
            let token = random_token()?;
            let challenge = random_token()?[..6].to_ascii_uppercase();
            scan.invite = None;
            scan.phone = Some(token.clone());
            scan.phone_seen = Some(now);
            scan.challenge = Some(challenge.clone());
            Ok(no_store(json!({"token":token, "challenge":challenge})))
        }
        Phone::Poll { token } => {
            let index = phone_index(&scans, &token)?;
            let scan = &mut scans[index];
            scan.phone_seen = Some(now);
            Ok(no_store(json!({
                "approved":scan.approved, "connected":now - scan.desktop_seen < OFFLINE,
                "mode":scan.mode, "epoch":scan.epoch, "receipt":scan.receipt,
                "forget":scan.forget, "pending":scan.pending.is_some(), "seconds":(scan.expires-now).as_secs()
            })))
        }
        Phone::Close { token } => {
            let index = phone_index(&scans, &token)?;
            scans.swap_remove(index);
            Ok(no_store(()))
        }
    }
}

fn phone_index(scans: &[Scan], token: &str) -> Result<usize, ApiError> {
    scans
        .iter()
        .position(|s| s.phone.as_ref().is_some_and(|t| matches(t, token)))
        .ok_or_else(gone)
}

pub(super) async fn upload(State(app): State<Shared>, req: Request) -> Result<Response, ApiError> {
    let (parts, body) = req.into_parts();
    let field = |name: &str| {
        parts
            .headers
            .get(name)
            .and_then(|h| h.to_str().ok())
            .ok_or_else(gone)
    };
    let token = field("x-scan-token")?;
    let epoch = field("x-scan-epoch")?.parse().map_err(|_| gone())?;
    let seq = field("x-scan-seq")?.parse().map_err(|_| gone())?;
    let check = |scans: &[Scan]| {
        let index = phone_index(scans, token)?;
        if !scans[index].can_send(epoch, seq) {
            return Err(ApiError::new(StatusCode::CONFLICT, "check scan status"));
        }
        Ok(index)
    };
    let mut slot = {
        let scans = app.scans.active();
        scans[check(&scans)?].slot.subscribe()
    };
    let _permit = UPLOADS
        .try_acquire()
        .map_err(|_| ApiError::new(StatusCode::TOO_MANY_REQUESTS, "busy"))?;
    // Bound inactivity, not total duration. The two independent heartbeats
    // must continue, and cancellation invalidates even a trickling upload.
    let mut stream = body.into_data_stream();
    let mut bytes = Vec::new();
    loop {
        let next =
            std::future::poll_fn(|cx| futures_core::Stream::poll_next(Pin::new(&mut stream), cx));
        let chunk = tokio::select! {
            changed = slot.changed() => {
                changed.map_err(|_| gone())?;
                return Err(ApiError::new(StatusCode::CONFLICT, "check scan status"));
            }
            result = tokio::time::timeout(IDLE, next) =>
                result.map_err(|_| ApiError::new(StatusCode::REQUEST_TIMEOUT, "upload stalled"))?,
        };
        let Some(chunk) = chunk else { break };
        let chunk = chunk.map_err(|_| bad_request("incomplete page"))?;
        if chunk.len() > MAX_PAGE - bytes.len() {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "page too large",
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    let mut scans = app.scans.active();
    let index = check(&scans)?;
    scans[index].pending = Some(bytes.into());
    scans[index].slot.send_replace(());
    Ok(no_store(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> Shared {
        Arc::new(
            App::new(
                "/nonexistent".into(),
                "test".into(),
                "secret".into(),
                "cookie".into(),
            )
            .with_tailnet(Arc::new(Tailnet::serving_for_tests(
                "box.tail1.ts.net",
                8001,
                "token",
            ))),
        )
    }

    #[tokio::test]
    async fn closing_scan_interrupts_a_stalled_upload() {
        let app = app();
        let _ = desktop(
            State(app.clone()),
            axum::Extension(Side::Local),
            axum::Json(Desktop::Open),
        )
        .await
        .unwrap();
        let owner = {
            let mut scans = app.scans.active();
            let scan = &mut scans[0];
            scan.approved = true;
            scan.phone = Some("phone".into());
            scan.mode = Mode::Append;
            scan.owner.clone()
        };
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        tx.send(Ok(vec![1; 1024])).await.unwrap();
        let request = Request::post("/api/scan/page")
            .header("x-scan-token", "phone")
            .header("x-scan-epoch", "0")
            .header("x-scan-seq", "1")
            .body(Body::from_stream(ChunkStream(rx)))
            .unwrap();
        let task = tokio::spawn(upload(State(app.clone()), request));
        // Wait for the first chunk to be buffered and leave the body open.
        let _slot = tx.reserve().await.unwrap();
        let _ = desktop(
            State(app),
            axum::Extension(Side::Local),
            axum::Json(Desktop::Close { owner }),
        )
        .await
        .unwrap();
        let error = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("still holding the upload buffer")
            .unwrap()
            .unwrap_err();
        assert_eq!(error.status, StatusCode::GONE);
        assert!(tx.is_closed());
    }

    #[tokio::test]
    async fn expire_even_with_pending_frame_and_revoke_from_phone() {
        let app = app();
        for reason in ["phone idle", "desktop idle", "expiry", "disconnect"] {
            let _ = desktop(
                State(app.clone()),
                axum::Extension(Side::Local),
                axum::Json(Desktop::Open),
            )
            .await
            .unwrap();
            let invite = app.scans.active()[0].invite.clone().unwrap();
            let _ = phone(State(app.clone()), axum::Json(Phone::Claim { invite }))
                .await
                .unwrap();
            let token = {
                let mut scans = app.scans.active();
                let scan = &mut scans[0];
                scan.approved = true;
                scan.pending = Some(Bytes::from_static(b"pending"));
                let now = Instant::now();
                match reason {
                    "phone idle" => scan.phone_seen = Some(now - IDLE),
                    "desktop idle" => scan.desktop_seen = now - IDLE,
                    "expiry" => scan.expires = now,
                    _ => (),
                }
                scan.phone.clone().unwrap()
            };
            if reason == "disconnect" {
                let _ = phone(
                    State(app.clone()),
                    axum::Json(Phone::Close {
                        token: token.clone(),
                    }),
                )
                .await
                .unwrap();
            }
            assert!(
                phone(State(app.clone()), axum::Json(Phone::Poll { token }))
                    .await
                    .is_err()
            );
            assert!(app.scans.active().is_empty());
        }
    }
}
