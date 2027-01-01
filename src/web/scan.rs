//! One slot per paired phone. The phone can put ciphertext in the slot and see
//! receipts. Only the desktop can read it, and only the two tabs have the
//! key. No store operations, temporary files or credentials in request URLs.
//!
//! An approved pairing lasts until either end closes it or a new one needs its
//! place. Both ends can sleep meanwhile.

use std::sync::Mutex;
use std::time::Duration;

use axum::body::Bytes;
use serde_json::json;
use tokio::sync::watch;
use tokio::time::Instant;

use super::*;

const INVITE: Duration = Duration::from_secs(120);
const IDLE: Duration = Duration::from_secs(30);
const OFFLINE: Duration = Duration::from_secs(6);
const HOLD: Duration = Duration::from_secs(2);
const MAX_PAGE: usize = 16 * 1024 * 1024;
const MAX_SCANS: usize = 4;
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
    started: Instant,
    expires: Instant, // Only until approval.
    camera: Option<Camera>,
    capture: Option<Capture>,
    last_capture: u32,
    desktop_seen: Instant,
    used: Instant, // When a desktop with an open scanner last asked.
    phone_seen: Option<Instant>,
    // Changing capture mode invalidates even an upload still being read.
    epoch: u32,
    mode: Mode,
    // Increases when a scanner closes. Tells its scan from the next one, even
    // for an end that never heard of the gap.
    round: u32,
    pending: Option<Bytes>,
    // Gave up on a pending page. The desktop may still have read it before, so
    // its receipt counts. Otherwise the phone sends the page again.
    dropped: bool,
    // Wake stalled body readers when this slot changes or the scan drops.
    slot: watch::Sender<()>,
    // Status can change without invalidating an upload (e.g. Undo).
    changed: watch::Sender<()>,
    receipt: Receipt,
    // Superseded polls can arrive after a newer Undo in the same epoch.
    desktop_poll: Option<u32>,
    // Suppress comparison with a removed capture until Undo restores it.
    forget: u32,
    // The switch outlives capture epochs.
    auto: AutoSwitch,
    guidance: Option<Guidance>,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Mode {
    Pause,
    Append,
    Single,
    // No open scanner uses the phone.
    Away,
}

impl Mode {
    fn captures(self) -> bool {
        matches!(self, Mode::Append | Mode::Single)
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq)]
pub(super) struct Receipt {
    seq: u32,
    accepted: bool,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum CameraState {
    Starting,
    Ready,
    Paused,
    Error,
    Capturing,
    Sending,
    // An upload failed and the phone is sending the page again.
    Retrying,
    Failed,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
pub(super) struct Camera {
    epoch: u32,
    // Increases on every transition, even within a single capture epoch.
    version: u32,
    state: CameraState,
    // The shot and its page number, so the desktop can tell a late report
    // about a page it has from the next shot.
    shot: u32,
    page: u32,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
pub(super) struct Capture {
    id: u32,
    version: u32,
    // Milliseconds on the relay's clock. Retries cannot extend the deadline.
    expires: u64,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
enum Pause {
    Removed,
    Declined,
    Cancelled,
    Outline,
    Failed,
}

/// The Auto capture switch, shown on both ends.
#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Debug)]
pub(super) struct Auto {
    on: bool,
    // Why Auto capture switched itself off. None if a user did.
    pause: Option<Pause>,
    // When, in milliseconds on the relay's clock.
    at: u64,
}

#[derive(Clone, Copy, Deserialize)]
pub(super) struct AutoChange {
    id: u32,
    round: u32,
    #[serde(flatten)]
    to: Auto,
}

#[derive(Default)]
struct AutoSwitch {
    state: Auto,
    // A pause that found the switch off, and the time of the change before.
    // The other end may have turned it on in between, unheard of here.
    latent: Option<(u64, Pause)>,
    // Each end numbers its own changes.
    desktop: u32,
    phone: u32,
}

impl AutoSwitch {
    // The latest change wins, whichever request arrives first. Clients stamp
    // a pause with the latest time it can have been and anything else with
    // the earliest, so the pause wins if their order is uncertain.
    fn change(&mut self, end: End, change: AutoChange, clock: u64) {
        let AutoChange { id, to, .. } = change;
        let last = match end {
            End::Desktop => &mut self.desktop,
            End::Phone => &mut self.phone,
        };
        // A retry must not undo a newer change from the other end.
        if id <= *last {
            return;
        }
        *last = id;
        let state = &mut self.state;
        // A client can overestimate this clock, but a change made after
        // seeing this state stays newer than it.
        let at = to.at.min(clock.max(state.at + 1));
        if at < state.at || (at == state.at && to.pause.is_none()) {
            // Tell the end that turned it on why it is off again.
            if to.on
                && let Some((since, pause)) = self.latent
                && at > since
            {
                state.pause = Some(pause);
                self.latent = None;
            }
            return;
        }
        match to.pause {
            Some(pause) if !state.on => {
                let since = self.latent.map_or(state.at, |(since, _)| since);
                self.latent = Some((since, pause));
                state.at = at;
            }
            pause => {
                self.latent = None;
                *state = Auto {
                    on: to.on && pause.is_none(),
                    pause,
                    at,
                };
            }
        }
    }
}

#[derive(Clone, Copy)]
enum End {
    Desktop,
    Phone,
}

// The only guidance a phone can send. `hints.ts` has the text.
#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
enum Hint {
    Edges,
    Back,
    Face,
    Closer,
    Light,
    Glare,
    Focus,
    Still,
    Replace,
    Ready,
    Small,
    Manual,
    Denied,
    Missing,
    Interrupted,
    Insecure,
    Unsupported,
}

// Belongs to one version of the camera, but has its own number. The camera's
// guards the shutter.
#[derive(Clone, Copy, Deserialize)]
pub(super) struct Guidance {
    camera: u32,
    version: u32,
    hint: Option<Hint>,
}

// Clients echo the last status as `seen`. Only compare fields visible to
// that side, excluding the remaining lifetime returned alongside them.
#[derive(Deserialize, Serialize, PartialEq)]
pub(super) struct DesktopStatus {
    challenge: Option<String>,
    approved: bool,
    connected: bool,
    pending: Option<u32>,
    camera: Option<Camera>,
    capture: Option<u32>,
    auto: Auto,
    hint: Option<Hint>,
}

#[derive(Deserialize, Serialize, PartialEq)]
pub(super) struct PhoneStatus {
    approved: bool,
    connected: bool,
    mode: Mode,
    epoch: u32,
    round: u32,
    receipt: Receipt,
    forget: u32,
    pending: bool,
    capture: Option<Capture>,
    auto: Auto,
}

#[derive(Serialize)]
struct Reply<T> {
    #[serde(flatten)]
    status: T,
    seconds: Option<u64>, // Left to approve the phone.
    clock: u64,
}

impl Scan {
    fn clock(&self, now: Instant) -> u64 {
        (now - self.started).as_millis() as u64
    }

    fn active_capture(&self, now: Instant) -> Option<Capture> {
        self.capture.filter(|c| self.clock(now) < c.expires)
    }

    fn request_capture(&mut self, capture: Capture, now: Instant) {
        if capture.id <= self.last_capture {
            return;
        }
        self.last_capture = capture.id;
        if self.approved
            && self.mode.captures()
            && self.pending.is_none()
            && self.active_capture(now).is_none()
            && self.phone_connected(now)
            && self.camera.is_some_and(|camera| {
                matches!(camera.state, CameraState::Ready | CameraState::Failed)
                    && camera.version == capture.version
            })
            && capture.expires > self.clock(now)
        {
            // A browser with a coarse timer can overestimate elapsed time
            // since the last reply. Cap the deadline on first acceptance.
            self.capture = Some(Capture {
                expires: capture.expires.min(self.clock(now) + 4000),
                ..capture
            });
        }
    }

    fn change_auto(&mut self, end: End, changes: Option<Vec<AutoChange>>, now: Instant) {
        if self.approved {
            // A change made in the last scan must not switch this one.
            for change in changes.unwrap_or_default() {
                if change.round == self.round {
                    self.auto.change(end, change, self.clock(now));
                }
            }
        }
    }

    fn desktop_status(&self, now: Instant) -> DesktopStatus {
        DesktopStatus {
            challenge: self.challenge.clone(),
            camera: self.camera,
            capture: self.active_capture(now).map(|c| c.id),
            approved: self.approved,
            connected: self.phone_connected(now),
            pending: self.pending.as_ref().map(|_| self.receipt.seq + 1),
            auto: self.auto.state,
            hint: self
                .guidance
                .filter(|g| self.camera.is_some_and(|c| c.version == g.camera))
                .and_then(|g| g.hint),
        }
    }

    fn phone_status(&self, now: Instant) -> PhoneStatus {
        PhoneStatus {
            approved: self.approved,
            connected: self.desktop_connected(now),
            mode: self.mode,
            epoch: self.epoch,
            round: self.round,
            receipt: self.receipt,
            forget: self.forget,
            pending: self.pending.is_some(),
            capture: self.active_capture(now),
            auto: self.auto.state,
        }
    }

    fn phone_connected(&self, now: Instant) -> bool {
        self.phone_seen.is_some_and(|seen| now - seen < OFFLINE)
    }

    fn desktop_connected(&self, now: Instant) -> bool {
        now - self.desktop_seen < OFFLINE
    }

    fn live(&self, now: Instant) -> bool {
        self.approved
            || (now < self.expires
                && now - self.desktop_seen < IDLE
                && self.phone_seen.is_none_or(|seen| now - seen < IDLE))
    }

    // A new pairing may take the place of this one.
    fn replaceable(&self, now: Instant) -> bool {
        self.approved
            && !(self.mode != Mode::Away
                && self.desktop_connected(now)
                && self.phone_connected(now))
    }

    fn drop_undelivered(&mut self, now: Instant) {
        if now - self.desktop_seen >= IDLE && self.pending.take().is_some() {
            self.dropped = true;
            self.changed.send_replace(());
        }
    }

    fn undelivered(&self) -> bool {
        self.pending.is_some() || self.dropped
    }

    fn finish(&mut self, accepted: bool) {
        self.pending = None;
        self.dropped = false;
        self.receipt = Receipt {
            seq: self.receipt.seq + 1,
            accepted,
        };
    }

    fn can_send(&self, epoch: u32, seq: u32) -> bool {
        self.approved
            && self.mode.captures()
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
        scans.retain_mut(|s| {
            s.drop_undelivered(now);
            s.live(now)
        });
        scans
    }

    // The command and heartbeat have already been applied once. On every
    // wake, re-check liveness and the current view without refreshing either
    // timestamp. Compare and subscribe under the same lock to avoid a gap.
    async fn status<T: PartialEq + Serialize>(
        &self,
        find: impl Fn(&[Scan]) -> Result<usize, ApiError>,
        view: fn(&Scan, Instant) -> T,
        seen: Option<T>,
    ) -> Result<Response, ApiError> {
        let until = Instant::now() + HOLD;
        loop {
            let (mut changed, wake) = {
                let scans = self.active();
                let scan = &scans[find(&scans)?];
                let now = Instant::now();
                let status = view(scan, now);
                if seen.as_ref() != Some(&status) || now >= until {
                    return Ok(no_store(Reply {
                        status,
                        seconds: (!scan.approved).then(|| (scan.expires - now).as_secs()),
                        clock: scan.clock(now),
                    }));
                }
                // Contact can lapse without any further traffic.
                let mut wake = until;
                if !scan.approved {
                    wake = wake.min(scan.expires);
                }
                if let Some(capture) = scan.active_capture(now) {
                    wake = wake.min(scan.started + Duration::from_millis(capture.expires));
                }
                for last in [Some(scan.desktop_seen), scan.phone_seen]
                    .into_iter()
                    .flatten()
                {
                    for lapse in [last + OFFLINE, last + IDLE] {
                        if lapse > now {
                            wake = wake.min(lapse);
                        }
                    }
                }
                (scan.changed.subscribe(), wake)
            };
            let _ = tokio::time::timeout_at(wake, changed.changed()).await;
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub(super) enum Desktop {
    Open,
    Poll {
        owner: String,
        poll: Option<u32>,
        approve: Option<String>,
        epoch: u32,
        mode: Mode,
        #[serde(default)]
        round: u32,
        receipt: Option<Receipt>,
        forget: Option<u32>,
        capture: Option<Capture>,
        auto: Option<Vec<AutoChange>>,
        seen: Option<DesktopStatus>,
    },
    Read {
        owner: String,
        epoch: u32,
        seq: u32,
    },
}

fn desktop_index(scans: &[Scan], side: Side, owner: &str) -> Result<usize, ApiError> {
    scans
        .iter()
        .position(|s| s.side == side && matches(&s.owner, owner))
        .ok_or_else(gone)
}

pub(super) async fn desktop(
    State(app): State<Shared>,
    axum::Extension(side): axum::Extension<Side>,
    axum::Json(command): axum::Json<Desktop>,
) -> Result<Response, ApiError> {
    match command {
        Desktop::Open => {
            let mut scans = app.scans.active();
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
            let owner = random_token()?;
            let invite = random_token()?;
            let now = Instant::now();
            if scans.len() >= MAX_SCANS {
                let (oldest, _) = scans
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.replaceable(now))
                    .min_by_key(|(_, s)| s.used)
                    .ok_or_else(|| {
                        ApiError::new(StatusCode::TOO_MANY_REQUESTS, "too many scans")
                    })?;
                scans.swap_remove(oldest);
            }
            scans.push(Scan {
                owner: owner.clone(),
                side,
                invite: Some(invite.clone()),
                phone: None,
                challenge: None,
                approved: false,
                started: now,
                expires: now + INVITE,
                camera: None,
                capture: None,
                last_capture: 0,
                desktop_seen: now,
                used: now,
                phone_seen: None,
                epoch: 0,
                mode: Mode::Pause,
                round: 0,
                pending: None,
                dropped: false,
                slot: watch::Sender::new(()),
                changed: watch::Sender::new(()),
                receipt: Receipt::default(),
                desktop_poll: None,
                forget: 0,
                auto: AutoSwitch::default(),
                guidance: None,
            });
            Ok(no_store(
                json!({ "owner": owner, "invite": invite, "url": url }),
            ))
        }
        Desktop::Read { owner, epoch, seq } => {
            let mut scans = app.scans.active();
            let index = desktop_index(&scans, side, &owner)?;
            let scan = &mut scans[index];
            let now = Instant::now();
            if !scan.desktop_connected(now) {
                scan.changed.send_replace(());
            }
            scan.desktop_seen = now;
            if epoch != scan.epoch || seq != scan.receipt.seq + 1 {
                return Err(gone());
            }
            let bytes = scan.pending.clone().ok_or_else(gone)?;
            Ok(([(header::CACHE_CONTROL, NO_STORE)], bytes).into_response())
        }
        Desktop::Poll {
            poll,
            approve,
            mode,
            epoch,
            round,
            receipt,
            forget,
            capture,
            auto,
            owner,
            seen,
        } => {
            let find = |scans: &[Scan]| desktop_index(scans, side, &owner);
            {
                let mut scans = app.scans.active();
                let index = find(&scans)?;
                let scan = &mut scans[index];
                let now = Instant::now();
                let before = scan.phone_status(now);
                scan.desktop_seen = now;
                if let Some(code) = approve
                    && !scan.approved
                {
                    if !scan.phone_connected(now) || scan.challenge.as_ref() != Some(&code) {
                        return Err(gone());
                    }
                    scan.approved = true;
                }
                if scan.undelivered()
                    && let Some(r) = receipt
                    && r.seq == scan.receipt.seq + 1
                {
                    scan.finish(r.accepted);
                }
                // Each scan starts with Auto capture off. Every poll says which
                // one it is, as the one that closed the scanner can get lost.
                if round > scan.round {
                    scan.round = round;
                    scan.auto.state = Auto::default();
                    scan.auto.latent = None;
                }
                // Numbered and timed by itself, so any poll can carry it.
                scan.change_auto(End::Desktop, auto, now);
                // Accept unnumbered clients until the first numbered poll.
                if epoch >= scan.epoch && (scan.desktop_poll.is_none() || poll > scan.desktop_poll)
                {
                    if let Some(capture) = capture
                        && poll.is_some()
                        && epoch == scan.epoch
                    {
                        scan.request_capture(capture, now);
                    }
                    scan.desktop_poll = poll;
                    scan.forget = forget
                        .filter(|seq| *seq <= scan.receipt.seq)
                        .unwrap_or_default();
                }
                if epoch > scan.epoch {
                    if scan.undelivered() {
                        scan.finish(false);
                    }
                    scan.slot.send_replace(());
                    scan.camera = None;
                    scan.capture = None;
                    scan.epoch = epoch;
                    scan.mode = mode;
                }
                if scan.mode != Mode::Away {
                    scan.used = now;
                }
                if scan.phone_status(now) != before {
                    scan.changed.send_replace(());
                }
            }
            app.scans.status(find, Scan::desktop_status, seen).await
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Close {
    owner: String,
}

/// End a pairing from the desktop. Needs no login, as the phone must also hear
/// of it if the desktop was signed out.
pub(super) async fn close(
    State(app): State<Shared>,
    axum::Extension(side): axum::Extension<Side>,
    axum::Json(Close { owner }): axum::Json<Close>,
) -> Result<Response, ApiError> {
    let mut scans = app.scans.active();
    let index = desktop_index(&scans, side, &owner)?;
    scans.swap_remove(index);
    Ok(no_store(()))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub(super) enum Phone {
    Claim {
        invite: String,
    },
    Poll {
        token: String,
        camera: Option<Camera>,
        guidance: Option<Guidance>,
        auto: Option<Vec<AutoChange>>,
        seen: Option<PhoneStatus>,
    },
    Close {
        token: String,
    },
}

pub(super) async fn phone(
    State(app): State<Shared>,
    axum::Json(command): axum::Json<Phone>,
) -> Result<Response, ApiError> {
    match command {
        Phone::Claim { invite } => {
            let mut scans = app.scans.active();
            let scan = scans
                .iter_mut()
                .find(|s| s.invite.as_ref().is_some_and(|i| matches(i, &invite)))
                .ok_or_else(gone)?;
            let token = random_token()?;
            let challenge = random_token()?[..6].to_ascii_uppercase();
            scan.invite = None;
            scan.phone = Some(token.clone());
            scan.phone_seen = Some(Instant::now());
            scan.challenge = Some(challenge.clone());
            scan.changed.send_replace(());
            Ok(no_store(json!({"token":token, "challenge":challenge})))
        }
        Phone::Poll {
            token,
            camera,
            guidance,
            auto,
            seen,
        } => {
            let find = |scans: &[Scan]| phone_index(scans, &token);
            {
                let mut scans = app.scans.active();
                let index = find(&scans)?;
                let scan = &mut scans[index];
                let now = Instant::now();
                let before = scan.desktop_status(now);
                scan.phone_seen = Some(now);
                if let Some(camera) = camera
                    && scan.approved
                    && camera.epoch == scan.epoch
                    && scan.camera.is_none_or(|old| camera.version > old.version)
                {
                    scan.camera = Some(camera);
                    scan.capture = None;
                }
                if let Some(guidance) = guidance
                    && scan.approved
                    && scan
                        .guidance
                        .is_none_or(|old| guidance.version > old.version)
                {
                    scan.guidance = Some(guidance);
                }
                scan.change_auto(End::Phone, auto, now);
                if scan.desktop_status(now) != before {
                    scan.changed.send_replace(());
                }
            }
            app.scans.status(find, Scan::phone_status, seen).await
        }
        Phone::Close { token } => {
            let mut scans = app.scans.active();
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
    scans[index].capture = None;
    scans[index].pending = Some(bytes.into());
    scans[index].dropped = false;
    scans[index].slot.send_replace(());
    scans[index].changed.send_replace(());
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

    use serde_json::Value;

    async fn desk(app: &Shared, body: Value) -> Result<Value, ApiError> {
        let reply = desktop(
            State(app.clone()),
            axum::Extension(Side::Local),
            axum::Json(serde_json::from_value(body).unwrap()),
        )
        .await?;
        Ok(json_body(reply).await)
    }

    async fn mobile(app: &Shared, body: Value) -> Result<Value, ApiError> {
        let reply = phone(
            State(app.clone()),
            axum::Json(serde_json::from_value(body).unwrap()),
        )
        .await?;
        Ok(json_body(reply).await)
    }

    async fn json_body(reply: Response) -> Value {
        let bytes = axum::body::to_bytes(reply.into_body(), 2048).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn hang_up(app: &Shared, owner: &Value) {
        let owner = owner.as_str().unwrap().into();
        let _ = close(
            State(app.clone()),
            axum::Extension(Side::Local),
            axum::Json(Close { owner }),
        )
        .await
        .unwrap();
    }

    async fn send(app: &Shared, token: &Value, epoch: u32, seq: u32) -> Result<(), ApiError> {
        let request = Request::post("/api/scan/page")
            .header("x-scan-token", token.as_str().unwrap())
            .header("x-scan-epoch", epoch)
            .header("x-scan-seq", seq)
            .body(Body::from("page"))
            .unwrap();
        upload(State(app.clone()), request).await.map(drop)
    }

    // Poll once to verify the request is waiting before changing the scan.
    async fn held<F: Future>(poll: F) -> Pin<Box<F>> {
        let mut poll = Box::pin(poll);
        tokio::select! {
            biased;
            _ = &mut poll => panic!("status returned immediately"),
            _ = std::future::ready(()) => poll,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn claim_approval_upload_and_receipt_wake_without_a_poll_interval() {
        let app = app();
        let open = desk(&app, json!({"action":"open"})).await.unwrap();
        let desktop = |seen: &Value| {
            json!({
                "action":"poll", "owner":open["owner"], "epoch":1, "mode":"append", "seen":seen
            })
        };
        let first = desk(&app, desktop(&Value::Null)).await.unwrap();
        let waiting = held(desk(&app, desktop(&first))).await;
        let start = Instant::now();
        let claim = mobile(&app, json!({"action":"claim","invite":open["invite"]}))
            .await
            .unwrap();
        let requested = waiting.await.unwrap();
        assert_eq!(requested["challenge"], claim["challenge"]);

        let phone = |seen: &Value| {
            mobile(
                &app,
                json!({
                    "action":"poll", "token":claim["token"], "seen":seen
                }),
            )
        };
        let first = phone(&Value::Null).await.unwrap();
        let waiting = held(phone(&first)).await;
        let mut approve = desktop(&requested);
        approve["approve"] = claim["challenge"].clone();
        let ready = desk(&app, approve).await.unwrap();
        let approved = waiting.await.unwrap();
        assert_eq!(approved["approved"], true);

        let waiting = held(desk(&app, desktop(&ready))).await;
        send(&app, &claim["token"], 1, 1).await.unwrap();
        let pending = waiting.await.unwrap();
        assert_eq!(pending["pending"], 1);
        // The upload landed *between* phone polls. Echoing the older view
        // must see the new slot immediately, even if a reply was lost.
        let sent = phone(&approved).await.unwrap();
        assert_eq!(sent["pending"], true);
        let waiting = held(phone(&sent)).await;
        let mut ack = desktop(&pending);
        ack["receipt"] = json!({"seq":1,"accepted":true});
        let received = desk(&app, ack).await.unwrap();
        assert_eq!(received["pending"], Value::Null);
        let confirmed = waiting.await.unwrap();
        assert_eq!(confirmed["receipt"], json!({"seq":1,"accepted":true}));
        assert_eq!(desk(&app, desktop(&pending)).await.unwrap(), received);
        assert_eq!(Instant::now(), start);
    }

    #[tokio::test(start_paused = true)]
    async fn only_an_approved_pairing_outlives_the_invitation_and_lost_contact() {
        const DAY: Duration = Duration::from_secs(24 * 60 * 60);
        // Both ends keep polling, but nobody approves.
        let app = app();
        let open = desk(&app, json!({"action":"open"})).await.unwrap();
        let claim = mobile(&app, json!({"action":"claim","invite":open["invite"]}))
            .await
            .unwrap();
        let poll = json!({"action":"poll","owner":open["owner"],"epoch":1,"mode":"append"});
        let phone = || mobile(&app, json!({"action":"poll","token":claim["token"]}));
        for left in (1..INVITE.as_secs()).rev() {
            tokio::time::advance(Duration::from_secs(1)).await;
            assert_eq!(desk(&app, poll.clone()).await.unwrap()["seconds"], left);
            assert_eq!(phone().await.unwrap()["seconds"], left);
        }
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(phone().await.unwrap_err().status, StatusCode::GONE);

        let (owner, token) = paired(&app).await;
        let desktop = |seen: &Value| {
            desk(
                &app,
                json!({"action":"poll","owner":owner,"epoch":1,"mode":"append","seen":seen}),
            )
        };
        let phone = |seen: &Value| mobile(&app, json!({"action":"poll","token":token,"seen":seen}));
        // Each end returns after the other, and both, were gone for days.
        for _ in 0..2 {
            tokio::time::advance(DAY).await;
            let state = desktop(&Value::Null).await.unwrap();
            assert_eq!(state["approved"], true);
            assert_eq!(state["connected"], false);
            assert_eq!(state["seconds"], Value::Null);
            // A lapse long ago must not wake a held poll over and over.
            let start = Instant::now();
            desktop(&state).await.unwrap();
            assert_eq!(Instant::now() - start, HOLD);
            assert_eq!(phone(&Value::Null).await.unwrap()["connected"], true);
            assert_eq!(desktop(&Value::Null).await.unwrap()["connected"], true);

            tokio::time::advance(DAY).await;
            let state = phone(&Value::Null).await.unwrap();
            assert_eq!(state["connected"], false);
            assert_eq!(state["seconds"], Value::Null);
            let start = Instant::now();
            phone(&state).await.unwrap();
            assert_eq!(Instant::now() - start, HOLD);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_phone_without_an_open_scanner_cannot_send_or_be_asked_to() {
        let app = app();
        let (owner, token) = paired(&app).await;
        let number = std::cell::Cell::new(1);
        let desktop = |epoch: u32, mode: &str, more: Value| {
            number.set(number.get() + 1);
            let mut poll = json!({
                "action":"poll", "owner":owner, "epoch":epoch, "mode":mode, "poll":number.get()
            });
            for (key, value) in more.as_object().unwrap() {
                poll[key] = value.clone();
            }
            desk(&app, poll)
        };
        let phone = |epoch: u32, auto: Value, seen: &Value| {
            mobile(
                &app,
                json!({
                    "action":"poll", "token":token, "auto":auto, "seen":seen,
                    "camera":{"epoch":epoch, "version":epoch, "state":"ready", "shot":0, "page":1}
                }),
            )
        };
        let none = &Value::Null;
        let change =
            |id: u32, round: u32, at: u64| json!([{"id":id, "round":round, "on":true, "at":at}]);
        let shutter =
            |id: u32, epoch: u32| json!({"capture":{"id":id,"version":epoch,"expires":9000}});
        tokio::time::advance(Duration::from_secs(1)).await;
        let state = phone(1, change(1, 0, 900), none).await.unwrap();
        assert_eq!(state["auto"]["on"], true);
        send(&app, &token, 1, 1).await.unwrap();

        // The phone hears of it at once. The page in between is declined.
        let state = phone(1, Value::Null, none).await.unwrap();
        let waiting = held(phone(1, Value::Null, &state)).await;
        desktop(2, "away", json!({"round":2})).await.unwrap();
        let state = waiting.await.unwrap();
        assert_eq!(state["mode"], "away");
        assert_eq!(state["auto"]["on"], false);
        assert_eq!(state["receipt"], json!({"seq":1,"accepted":false}));
        for epoch in [1, 2] {
            let refused = send(&app, &token, epoch, 2).await.unwrap_err();
            assert_eq!(refused.status, StatusCode::CONFLICT);
        }
        phone(2, Value::Null, none).await.unwrap();
        let state = desktop(2, "away", shutter(1, 2)).await.unwrap();
        assert_eq!(state["capture"], none.clone());

        // The phone turned Auto capture on again before it heard.
        phone(2, change(2, 0, 1000), none).await.unwrap();
        let seen = phone(2, Value::Null, none).await.unwrap();
        let waiting = held(phone(2, Value::Null, &seen)).await;
        desktop(3, "append", json!({"round":2})).await.unwrap();
        let state = waiting.await.unwrap();
        assert_eq!(state["mode"], "append");
        assert_eq!(state["auto"]["on"], false);
        phone(3, Value::Null, none).await.unwrap();
        let state = desktop(3, "append", shutter(2, 3)).await.unwrap();
        assert_eq!(state["capture"], 2);
        send(&app, &token, 3, 2).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn auto_capture_ends_with_its_scan_even_if_the_relay_missed_the_gap() {
        let app = app();
        let (owner, token) = paired(&app).await;
        let desktop = |epoch: u32, round: u32, auto: Value| {
            desk(
                &app,
                json!({
                    "action":"poll", "owner":owner, "epoch":epoch, "mode":"append",
                    "round":round, "auto":auto
                }),
            )
        };
        let phone = |auto: Value| mobile(&app, json!({"action":"poll","token":token,"auto":auto}));
        let set = |id: u32, round: u32, on: bool, pause: Value| json!([{"id":id, "round":round, "on":on, "pause":pause, "at":1000 * id}]);
        let none = Value::Null;
        tokio::time::advance(Duration::from_secs(60)).await;
        let state = phone(set(1, 0, true, none.clone())).await.unwrap();
        assert_eq!(state["auto"]["on"], true);
        // The scanner closed in epoch 2 and opened again. Only this poll arrives.
        let state = desktop(3, 2, none.clone()).await.unwrap();
        assert_eq!(state["auto"], json!({"on":false,"pause":null,"at":0}));
        // The phone switched it on before it heard, however late that arrives.
        let state = phone(set(2, 0, true, none.clone())).await.unwrap();
        assert_eq!(
            (&state["round"], &state["mode"]),
            (&json!(2), &json!("append"))
        );
        assert_eq!(state["auto"]["on"], false);
        // A late poll from the last scan changes nothing either.
        let state = desktop(1, 0, set(1, 0, true, none.clone())).await.unwrap();
        assert_eq!(state["auto"]["on"], false);
        // Nor is a shot lost with that scan a reason to pause this one.
        phone(set(3, 0, false, json!("cancelled"))).await.unwrap();
        let state = desktop(3, 2, set(2, 2, true, none.clone())).await.unwrap();
        assert_eq!(state["auto"]["on"], true);
        // A change can come with the poll that opens the scanner.
        let state = desktop(5, 4, set(3, 4, true, none)).await.unwrap();
        assert_eq!(state["auto"]["on"], true);
    }

    #[tokio::test(start_paused = true)]
    async fn an_undelivered_page_is_dropped_but_its_receipt_still_counts() {
        let app = app();
        let (owner, token) = paired(&app).await;
        let desktop = |epoch: u32, seq: u32| {
            desk(
                &app,
                json!({
                    "action":"poll", "owner":owner, "epoch":epoch, "mode":"append",
                    "receipt":{"seq":seq, "accepted":true}
                }),
            )
        };
        let phone = || mobile(&app, json!({"action":"poll","token":token}));
        let sleep = async |pending| {
            send(&app, &token, 1, pending).await.unwrap();
            tokio::time::advance(IDLE - Duration::from_secs(1)).await;
            assert_eq!(phone().await.unwrap()["pending"], true);
            tokio::time::advance(Duration::from_secs(1)).await;
            let state = phone().await.unwrap();
            assert_eq!(state["pending"], false);
            assert_eq!(state["receipt"]["seq"], pending - 1);
        };
        // The desktop never saw the page. The phone sends it again.
        sleep(1).await;
        assert_eq!(desktop(1, 0).await.unwrap()["pending"], Value::Null);
        send(&app, &token, 1, 1).await.unwrap();
        assert_eq!(desktop(1, 0).await.unwrap()["pending"], 1);
        desktop(1, 1).await.unwrap();
        // It fell asleep with the page, before it could say so.
        sleep(2).await;
        desktop(1, 2).await.unwrap();
        let received = json!({"seq":2,"accepted":true});
        assert_eq!(phone().await.unwrap()["receipt"], received);
        // That holds if it moved on meanwhile. The next page needs a new number,
        // or the same receipt would count for it.
        sleep(3).await;
        desktop(2, 3).await.unwrap();
        let received = json!({"seq":3,"accepted":true});
        assert_eq!(phone().await.unwrap()["receipt"], received);
        send(&app, &token, 2, 4).await.unwrap();
        assert_eq!(desktop(2, 3).await.unwrap()["pending"], 4);
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_pairing_replaces_the_one_unused_for_longest() {
        let app = app();
        let poll = async |(owner, token): &(Value, Value), epoch: u32, mode: &str| {
            desk(
                &app,
                json!({"action":"poll","owner":owner,"epoch":epoch,"mode":mode}),
            )
            .await
            .unwrap();
            mobile(&app, json!({"action":"poll","token":token}))
                .await
                .unwrap();
        };
        let open = || desk(&app, json!({"action":"open"}));
        let alive = |(owner, _): &(Value, Value)| {
            let owner = owner.as_str().unwrap();
            app.scans.active().iter().any(|s| s.owner == owner)
        };
        let second = Duration::from_secs(1);
        let in_use = paired(&app).await;
        let crashed = paired(&app).await;
        tokio::time::advance(second).await;
        let away = paired(&app).await;
        tokio::time::advance(second).await;
        let asleep = paired(&app).await;
        tokio::time::advance(OFFLINE).await;
        // Going on in the background doesn't count as use.
        poll(&away, 2, "away").await;
        let desktop = json!({"action":"poll","owner":asleep.0,"epoch":1,"mode":"append"});
        desk(&app, desktop).await.unwrap();

        for replaced in [&crashed, &away, &asleep] {
            poll(&in_use, 1, "append").await;
            assert!(alive(replaced));
            open().await.unwrap();
            assert!(!alive(replaced));
            assert_eq!(app.scans.active().len(), MAX_SCANS);
        }
        // Nor does review. The rest are invitations.
        poll(&in_use, 2, "pause").await;
        let error = open().await.unwrap_err();
        assert_eq!(error.status, StatusCode::TOO_MANY_REQUESTS);
        assert!(alive(&in_use));
        // Out of contact for a moment.
        tokio::time::advance(OFFLINE).await;
        open().await.unwrap();
        assert!(!alive(&in_use));
    }

    #[tokio::test(start_paused = true)]
    async fn shutter_requires_approval_owner_and_a_current_ready_camera() {
        let app = app();
        let open = desk(&app, json!({"action":"open"})).await.unwrap();
        let claim = mobile(&app, json!({"action":"claim","invite":open["invite"]}))
            .await
            .unwrap();
        let poll = |number, epoch, capture: Value| {
            json!({
                "action":"poll", "owner":open["owner"], "epoch":epoch, "mode":"single",
                "poll":number, "capture":capture
            })
        };
        let phone = |version, state: &str, seen: &Value| {
            mobile(
                &app,
                json!({
                    "action":"poll", "token":claim["token"], "seen":seen,
                    "camera":{"epoch":1, "version":version, "state":state, "shot":1, "page":1}
                }),
            )
        };
        let command = |id, version| json!({"id":id,"version":version,"expires":4000});
        desk(&app, poll(1, 1, Value::Null)).await.unwrap();
        phone(1, "ready", &Value::Null).await.unwrap();
        let first = desk(&app, poll(2, 1, command(1, 1))).await.unwrap();
        assert_eq!(first["capture"], Value::Null);
        assert_eq!(first["camera"], Value::Null);

        let mut approve = poll(3, 1, Value::Null);
        approve["approve"] = claim["challenge"].clone();
        let approved = desk(&app, approve).await.unwrap();
        let mut listen = poll(4, 1, Value::Null);
        listen["seen"] = approved;
        let waiting = held(desk(&app, listen)).await;
        let start = Instant::now();
        phone(1, "ready", &Value::Null).await.unwrap();
        assert_eq!(waiting.await.unwrap()["camera"]["state"], "ready");

        let mut wrong = poll(5, 1, command(2, 1));
        wrong["owner"] = claim["token"].clone();
        assert_eq!(
            desk(&app, wrong).await.unwrap_err().status,
            StatusCode::GONE
        );
        // Superseded desktop polls, even with a new command, have no effect.
        desk(&app, poll(3, 1, command(2, 1))).await.unwrap();
        let ready = phone(1, "ready", &Value::Null).await.unwrap();
        assert_eq!(ready["capture"], Value::Null);
        let waiting = held(phone(1, "ready", &ready)).await;
        let active = desk(&app, poll(5, 1, command(3, 1))).await.unwrap();
        assert_eq!(active["capture"], 3);
        assert_eq!(waiting.await.unwrap()["capture"], command(3, 1));
        assert_eq!(Instant::now(), start);

        // A second command cannot replace the first or wait behind it.
        let busy = desk(&app, poll(6, 1, command(4, 1))).await.unwrap();
        assert_eq!(busy["capture"], 3);
        phone(2, "capturing", &Value::Null).await.unwrap();
        phone(1, "ready", &Value::Null).await.unwrap();
        let busy = desk(&app, poll(7, 1, command(5, 1))).await.unwrap();
        assert_eq!(busy["camera"]["state"], "capturing");
        assert_eq!(busy["capture"], Value::Null);
        phone(3, "retrying", &Value::Null).await.unwrap();
        let busy = desk(&app, poll(8, 1, command(6, 3))).await.unwrap();
        assert_eq!(busy["camera"]["state"], "retrying");
        assert_eq!(busy["capture"], Value::Null);
        phone(4, "ready", &Value::Null).await.unwrap();
        for (n, capture) in [(9, command(4, 4)), (10, command(7, 1))] {
            assert_eq!(
                desk(&app, poll(n, 1, capture)).await.unwrap()["capture"],
                Value::Null
            );
        }
        assert_eq!(
            desk(&app, poll(11, 1, command(8, 4))).await.unwrap()["capture"],
            8
        );
        let next = desk(&app, poll(12, 2, Value::Null)).await.unwrap();
        assert_eq!(next["capture"], Value::Null);
        assert_eq!(next["camera"], Value::Null);
        phone(5, "ready", &Value::Null).await.unwrap();
        let stale = desk(&app, poll(13, 1, command(9, 5))).await.unwrap();
        assert_eq!(stale["camera"], Value::Null);
        assert_eq!(stale["capture"], Value::Null);
    }

    #[tokio::test(start_paused = true)]
    async fn shutter_expires_during_a_hold_and_a_retry_cannot_renew_it() {
        let app = app();
        let open = desk(&app, json!({"action":"open"})).await.unwrap();
        {
            let mut scans = app.scans.active();
            let scan = &mut scans[0];
            scan.phone_seen = Some(Instant::now());
            scan.phone = Some("phone".into());
            scan.approved = true;
            scan.mode = Mode::Append;
            scan.camera = Some(Camera {
                epoch: 0,
                version: 1,
                state: CameraState::Ready,
                shot: 0,
                page: 1,
            });
        }
        let poll = |number, id, expires, seen: &Value| {
            desk(
                &app,
                json!({
                    "action":"poll", "owner":open["owner"], "epoch":0, "mode":"append",
                    "poll":number, "seen":seen, "capture":{"id":id,"version":1,"expires":expires}
                }),
            )
        };
        let active = poll(1, 1, 1000, &Value::Null).await.unwrap();
        assert_eq!(active["capture"], 1);
        let expired = poll(2, 1, 4000, &active).await.unwrap();
        assert_eq!(expired["clock"], 1000);
        assert_eq!(expired["capture"], Value::Null);
        assert_eq!(
            poll(3, 1, 4000, &Value::Null).await.unwrap()["capture"],
            Value::Null
        );
        assert_eq!(
            poll(4, 2, 1000, &Value::Null).await.unwrap()["capture"],
            Value::Null
        );
        let state = mobile(&app, json!({"action":"poll","token":"phone"}))
            .await
            .unwrap();
        assert_eq!(state["capture"], Value::Null);

        // The desktop rounded up by 100 ms. Deliver the shot, but let
        // neither the estimate nor a retry extend the four-second limit.
        assert_eq!(poll(5, 3, 5100, &Value::Null).await.unwrap()["capture"], 3);
        let state = mobile(&app, json!({"action":"poll","token":"phone"}))
            .await
            .unwrap();
        assert_eq!(state["capture"]["expires"], 5000);
        tokio::time::advance(Duration::from_secs(4)).await;
        assert_eq!(
            poll(6, 3, 5100, &Value::Null).await.unwrap()["capture"],
            Value::Null
        );
    }

    /// Two approved ends of a scan in append mode.
    async fn paired(app: &Shared) -> (Value, Value) {
        let open = desk(app, json!({"action":"open"})).await.unwrap();
        let claim = mobile(app, json!({"action":"claim","invite":open["invite"]}))
            .await
            .unwrap();
        desk(
            app,
            json!({
                "action":"poll", "owner":open["owner"], "approve":claim["challenge"],
                "epoch":1, "mode":"append", "poll":1
            }),
        )
        .await
        .unwrap();
        (open["owner"].clone(), claim["token"].clone())
    }

    #[tokio::test(start_paused = true)]
    async fn auto_capture_follows_the_latest_change_from_either_end() {
        let app = app();
        let (owner, token) = paired(&app).await;
        let desktop = |auto: Value, epoch: u32, seen: &Value| {
            let mode = if epoch == 2 { "pause" } else { "append" };
            desk(
                &app,
                json!({
                    "action":"poll", "owner":owner, "epoch":epoch, "mode":mode,
                    "auto":auto, "seen":seen
                }),
            )
        };
        let phone = |auto: Value, seen: &Value| {
            mobile(
                &app,
                json!({"action":"poll", "token":token, "auto":auto, "seen":seen}),
            )
        };
        let set = |id: u32, on: bool, at: u64| json!([{"id":id, "round":0, "on":on, "at":at}]);
        let auto = |on: bool, at: u64| json!({"on":on, "pause":null, "at":at});
        let none = &Value::Null;
        tokio::time::advance(Duration::from_secs(1)).await;

        // Each end hears of the other's change without waiting for a poll.
        let state = phone(Value::Null, none).await.unwrap();
        assert_eq!(state["auto"], auto(false, 0));
        let waiting = held(phone(Value::Null, &state)).await;
        let on = desktop(set(1, true, 900), 1, none).await.unwrap();
        assert_eq!(on["auto"], auto(true, 900));
        assert_eq!(waiting.await.unwrap()["auto"], on["auto"]);
        let waiting = held(desktop(Value::Null, 1, &on)).await;
        phone(set(1, false, 950), none).await.unwrap();
        assert_eq!(waiting.await.unwrap()["auto"], auto(false, 950));

        // A lost reply repeats the desktop's change. The phone's stands.
        let state = desktop(set(1, true, 900), 1, none).await.unwrap();
        assert_eq!(state["auto"], auto(false, 950));
        // An older change that arrives late loses, even if it is new here.
        phone(set(2, true, 980), none).await.unwrap();
        let state = desktop(set(2, false, 970), 1, none).await.unwrap();
        assert_eq!(state["auto"], auto(true, 980));
        // An estimate ahead of this clock can't outrank what follows.
        let state = desktop(set(3, false, 1100), 1, none).await.unwrap();
        assert_eq!(state["auto"], auto(false, 1000));
        let state = phone(set(3, true, 1001), none).await.unwrap();
        assert_eq!(state["auto"], auto(true, 1001));
        // A repeat of it doesn't count again once the clock has caught up.
        tokio::time::advance(Duration::from_secs(1)).await;
        let state = desktop(set(3, false, 1100), 1, none).await.unwrap();
        assert_eq!(state["auto"], auto(true, 1001));

        // Review and Save change the epoch, not the switch.
        for epoch in [2, 3] {
            let state = desktop(Value::Null, epoch, none).await.unwrap();
            assert_eq!(state["auto"], auto(true, 1001));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn auto_capture_needs_approval() {
        let app = app();
        let open = desk(&app, json!({"action":"open"})).await.unwrap();
        let claim = mobile(&app, json!({"action":"claim","invite":open["invite"]}))
            .await
            .unwrap();
        let on = json!({
            "action":"poll", "token":claim["token"], "auto":[{"id":1, "round":0, "on":true, "at":1}]
        });
        let state = mobile(&app, on.clone()).await.unwrap();
        assert_eq!(state["auto"]["on"], false);
        app.scans.active()[0].approved = true;
        let state = mobile(&app, on).await.unwrap();
        assert_eq!(state["auto"]["on"], true);
    }

    fn auto_change(id: u32, on: bool, pause: Option<Pause>, at: u64) -> AutoChange {
        AutoChange {
            id,
            round: 0,
            to: Auto { on, pause, at },
        }
    }

    #[test]
    fn auto_capture_says_why_it_paused_in_either_order() {
        let on = |id, at| (End::Desktop, auto_change(id, true, None, at));
        let paused = |id, pause, at| (End::Phone, auto_change(id, false, Some(pause), at));
        let run = |changes: &[(End, AutoChange)]| {
            let mut auto = AutoSwitch::default();
            for &(end, change) in changes {
                auto.change(end, change, 1000);
            }
            auto.state
        };
        let off = |pause, at| Auto {
            on: false,
            pause,
            at,
        };
        let (enable, outline) = (on(1, 20), paused(1, Pause::Outline, 30));
        let expected = off(Some(Pause::Outline), 30);
        assert_eq!(run(&[enable, outline]), expected);
        assert_eq!(run(&[outline, enable]), expected);
        // A tie goes to the pause in both orders.
        let tie = paused(1, Pause::Outline, 20);
        assert_eq!(run(&[enable, tie]), off(Some(Pause::Outline), 20));
        assert_eq!(run(&[tie, enable]), off(Some(Pause::Outline), 20));

        // It was off already and nobody turned it on.
        assert_eq!(run(&[outline]), off(None, 30));
        // Turned on, but off again by hand before the pause.
        let user = (End::Phone, auto_change(1, false, None, 25));
        let late = paused(2, Pause::Outline, 30);
        assert_eq!(run(&[user, late, enable]), off(None, 30));
        // Turned on between two pauses.
        let second = paused(2, Pause::Failed, 40);
        let enable = on(1, 35);
        assert_eq!(
            run(&[outline, second, enable]),
            off(Some(Pause::Failed), 40)
        );
        // The first reason stays while it is off.
        let enable = on(1, 20);
        assert_eq!(
            run(&[enable, outline, second]),
            off(Some(Pause::Outline), 40)
        );
        // Turned on again after seeing the pause, however coarse its clock.
        let again = on(2, 31);
        let state = run(&[enable, outline, again]);
        assert_eq!((state.on, state.pause), (true, None));
    }

    #[tokio::test(start_paused = true)]
    async fn guidance_is_a_known_code_for_this_camera_and_leaves_the_shutter_alone() {
        let app = app();
        let (owner, token) = paired(&app).await;
        let desktop = |epoch: u32, capture: Value, seen: &Value| {
            desk(
                &app,
                json!({
                    "action":"poll", "owner":owner, "epoch":epoch, "mode":"append",
                    "poll":epoch + 1, "capture":capture, "seen":seen
                }),
            )
        };
        let phone = |epoch: u32, camera: u32, version: u32, hint: Value| {
            mobile(
                &app,
                json!({
                    "action":"poll", "token":token,
                    "camera":{
                        "epoch":epoch, "version":camera, "state":"ready", "shot":0, "page":1
                    },
                    "guidance":{"camera":camera, "version":version, "hint":hint}
                }),
            )
        };
        let none = &Value::Null;
        phone(1, 1, 1, json!("still")).await.unwrap();
        let shutter = json!({"id":1, "version":1, "expires":4000});
        let state = desktop(1, shutter, none).await.unwrap();
        assert_eq!(state["hint"], "still");
        assert_eq!(state["capture"], 1);
        let waiting = held(desktop(1, Value::Null, &state)).await;
        phone(1, 1, 2, json!("ready")).await.unwrap();
        let state = waiting.await.unwrap();
        assert_eq!(state["hint"], "ready");
        assert_eq!(state["capture"], 1);
        // A superseded poll arrives late.
        phone(1, 1, 1, json!("still")).await.unwrap();
        let state = desktop(1, Value::Null, none).await.unwrap();
        assert_eq!(state["hint"], "ready");
        phone(1, 1, 3, Value::Null).await.unwrap();
        let state = desktop(1, Value::Null, none).await.unwrap();
        assert_eq!(state["hint"], Value::Null);

        // A shot or restart ends it, also if the last hint only arrives then.
        phone(1, 1, 4, json!("replace")).await.unwrap();
        for late in [4, 5] {
            phone(1, 2, late, json!("still")).await.unwrap();
            let camera = json!({"epoch":1, "version":3, "state":"ready", "shot":0, "page":1});
            let state = json!({"action":"poll", "token":token, "camera":camera});
            mobile(&app, state).await.unwrap();
            let state = desktop(1, Value::Null, none).await.unwrap();
            assert_eq!(state["hint"], Value::Null);
        }
        phone(1, 3, 6, json!("closer")).await.unwrap();
        let state = desktop(1, Value::Null, none).await.unwrap();
        assert_eq!(state["hint"], "closer");

        // Guidance from before review says nothing about the next view.
        desktop(2, Value::Null, none).await.unwrap();
        phone(1, 3, 7, json!("ready")).await.unwrap();
        let state = desktop(2, Value::Null, none).await.unwrap();
        assert_eq!(state["hint"], Value::Null);
        phone(2, 4, 8, json!("replace")).await.unwrap();
        let state = desktop(2, Value::Null, none).await.unwrap();
        assert_eq!(state["hint"], "replace");

        for hint in ["Hold still", "<b>still</b>", ""] {
            let poll = json!({
                "action":"poll", "token":token,
                "guidance":{"camera":4, "version":9, "hint":hint}
            });
            assert!(serde_json::from_value::<Phone>(poll).is_err());
        }
    }

    #[test]
    fn every_hint_has_a_code_and_a_text() {
        let codes: Vec<_> = include_str!("../../frontend/src/scan/hints.ts")
            .lines()
            .filter_map(|line| line.strip_prefix("  ")?.split_once(": '"))
            .map(|(code, _)| code)
            .collect();
        assert_eq!(codes.len(), 17);
        for code in codes {
            let hint: Hint = serde_json::from_value(json!(code)).unwrap();
            assert_eq!(serde_json::to_value(hint).unwrap(), code);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn late_desktop_poll_refreshes_contact_without_reversing_undo() {
        let app = app();
        let open = desk(&app, json!({"action":"open"})).await.unwrap();
        let claim = mobile(&app, json!({"action":"claim","invite":open["invite"]}))
            .await
            .unwrap();
        app.scans.active()[0].receipt.seq = 5;
        let poll = |number, forget: Option<u32>, seen: &Value| {
            desk(
                &app,
                json!({
                    "action":"poll", "owner":open["owner"], "epoch":1, "mode":"append",
                    "poll":number, "forget":forget, "seen":seen
                }),
            )
        };
        let phone = || mobile(&app, json!({"action":"poll","token":claim["token"]}));
        let state = poll(1, None, &Value::Null).await.unwrap();
        let _undo = held(poll(3, Some(5), &state)).await;
        assert_eq!(phone().await.unwrap()["forget"], 5);

        tokio::time::advance(Duration::from_millis(100)).await;
        poll(2, None, &Value::Null).await.unwrap();
        assert_eq!(app.scans.active()[0].desktop_seen, Instant::now());
        assert_eq!(phone().await.unwrap()["forget"], 5);

        poll(4, None, &Value::Null).await.unwrap();
        poll(3, Some(5), &Value::Null).await.unwrap();
        assert_eq!(phone().await.unwrap()["forget"], 0);
    }

    #[tokio::test(start_paused = true)]
    async fn hold_does_not_refresh_contact_and_offline_and_return_wake_the_peer() {
        let app = app();
        let open = desk(&app, json!({"action":"open"})).await.unwrap();
        let claim = mobile(&app, json!({"action":"claim","invite":open["invite"]}))
            .await
            .unwrap();
        let desktop = |seen: &Value| {
            desk(
                &app,
                json!({
                    "action":"poll", "owner":open["owner"], "epoch":1, "mode":"append", "seen":seen
                }),
            )
        };
        let first = desktop(&Value::Null).await.unwrap();
        let start = Instant::now();
        let second = desktop(&first).await.unwrap();
        assert_eq!(Instant::now() - start, HOLD);
        assert_eq!(second["seconds"], (INVITE - HOLD).as_secs());
        assert_eq!(app.scans.active()[0].desktop_seen, start);

        tokio::time::advance(OFFLINE - HOLD - Duration::from_secs(1)).await;
        let offline = desktop(&second).await.unwrap();
        assert_eq!(offline["connected"], false);
        assert_eq!(Instant::now() - start, OFFLINE);
        let waiting = held(desktop(&offline)).await;
        mobile(&app, json!({"action":"poll","token":claim["token"]}))
            .await
            .unwrap();
        assert_eq!(waiting.await.unwrap()["connected"], true);
        assert_eq!(Instant::now() - start, OFFLINE);
    }

    #[tokio::test(start_paused = true)]
    async fn held_phone_poll_ends_on_close_or_expiry() {
        for reason in ["close", "expired", "idle"] {
            let app = app();
            let open = desk(&app, json!({"action":"open"})).await.unwrap();
            let claim = mobile(&app, json!({"action":"claim","invite":open["invite"]}))
                .await
                .unwrap();
            let start = Instant::now();
            let left = Duration::from_secs(1);
            match reason {
                "expired" => app.scans.active()[0].expires = start + left,
                "idle" => app.scans.active()[0].desktop_seen = start + left - IDLE,
                _ => (),
            }
            let poll = |seen: Value| {
                mobile(
                    &app,
                    json!({
                        "action":"poll", "token":claim["token"], "seen":seen
                    }),
                )
            };
            let state = poll(Value::Null).await.unwrap();
            let waiting = held(poll(state)).await;
            if reason == "close" {
                hang_up(&app, &open["owner"]).await;
            }
            assert_eq!(waiting.await.unwrap_err().status, StatusCode::GONE);
            assert_eq!(
                Instant::now() - start,
                if reason == "close" {
                    Duration::ZERO
                } else {
                    left
                }
            );
            assert!(app.scans.active().is_empty());
        }
    }

    #[tokio::test]
    async fn forget_preserves_a_stalled_upload_but_close_interrupts_it() {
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
            scan.receipt.seq = 1;
            scan.owner.clone()
        };
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        tx.send(Ok(vec![1; 1024])).await.unwrap();
        let request = Request::post("/api/scan/page")
            .header("x-scan-token", "phone")
            .header("x-scan-epoch", "0")
            .header("x-scan-seq", "2")
            .body(Body::from_stream(ChunkStream(rx)))
            .unwrap();
        let task = tokio::spawn(upload(State(app.clone()), request));
        // Wait for the first chunk to be buffered and leave the body open.
        let slot = tx.reserve().await.unwrap();
        desk(
            &app,
            json!({
                "action":"poll", "owner":owner, "epoch":0, "mode":"append", "forget":1
            }),
        )
        .await
        .unwrap();
        assert_eq!(app.scans.active()[0].forget, 1);
        assert!(!task.is_finished());
        slot.send(Ok(vec![2; 1024]));
        let _slot = tx.reserve().await.unwrap();
        hang_up(&app, &json!(owner)).await;
        let error = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("still holding the upload buffer")
            .unwrap()
            .unwrap_err();
        assert_eq!(error.status, StatusCode::GONE);
        assert!(tx.is_closed());
    }

    #[tokio::test(start_paused = true)]
    async fn unapproved_ends_time_out_and_the_phone_can_unpair() {
        let app = app();
        for reason in ["phone idle", "desktop idle", "expiry"] {
            let open = desk(&app, json!({"action":"open"})).await.unwrap();
            let claim = mobile(&app, json!({"action":"claim","invite":open["invite"]}))
                .await
                .unwrap();
            {
                let mut scans = app.scans.active();
                let now = Instant::now();
                match reason {
                    "phone idle" => scans[0].phone_seen = Some(now - IDLE),
                    "desktop idle" => scans[0].desktop_seen = now - IDLE,
                    _ => scans[0].expires = now,
                }
            }
            let poll = json!({"action":"poll","token":claim["token"]});
            assert!(mobile(&app, poll).await.is_err(), "{reason}");
            assert!(app.scans.active().is_empty());
        }
        let (owner, token) = paired(&app).await;
        send(&app, &token, 1, 1).await.unwrap();
        mobile(&app, json!({"action":"close","token":token}))
            .await
            .unwrap();
        let poll = json!({"action":"poll","owner":owner,"epoch":1,"mode":"append"});
        assert_eq!(desk(&app, poll).await.unwrap_err().status, StatusCode::GONE);
        assert!(app.scans.active().is_empty());
    }
}
