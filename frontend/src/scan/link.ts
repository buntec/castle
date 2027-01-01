import type {HintCode} from './hints';
import type {Page} from './pages';

// Both tabs can retry a lost response. The phone keeps one sealed frame
// until it sees the desktop receipt for that number.
// Away: no open scanner uses the phone.
export type Mode = 'pause' | 'single' | 'append' | 'away';
export type Receipt = {seq: number; accepted: boolean};
// An approved pairing has no seconds left to count down.
export type Status = {approved: boolean; connected: boolean; seconds: number | null};
export const PHONE = '/api/scan/phone';
export const DESKTOP = '/api/scan';
const RETRY_MS = 700;
const SLOW_RETRY_MS = 5000;
const UNPAIR_RETRY_MS = 30000;
export const CONTACT_MS = 30000;

export type CameraState =
  | 'starting'
  | 'paused'
  | 'error'
  | 'ready'
  | 'failed'
  | 'capturing'
  | 'sending'
  | 'retrying';
export type CameraReport = {
  epoch: number;
  version: number;
  state: CameraState;
  shot: number; // Counts shots across epochs, including cancelled ones.
  page: number; // The number this shot's page has, or the next one will get.
};
export type CaptureRequest = {id: number; version: number; expires: number};

// A shutter belongs to the connection, not the keyed viewfinder. Each ready
// interval gets a new version, even after a brief interruption or a local
// shot that finishes before the desktop sees the busy state.
export class PhoneShutter {
  private version = 0;
  private last = 0;
  private shot = 0;
  private shoot?: () => void;
  private failedEpoch?: number;
  camera?: CameraReport;

  reset() {
    this.camera = undefined;
    this.shoot = undefined;
    this.failedEpoch = undefined;
  }

  sendFailed(epoch: number) {
    if (this.camera?.epoch === epoch) this.failedEpoch = epoch;
  }

  hasSendFailure(epoch: number) {
    return this.failedEpoch === epoch;
  }

  report(epoch: number, state: CameraState, shoot: () => void, page: number) {
    // A new exposure supersedes a seal failure even if Auto rejects the
    // frame before it reaches the sender. A restart also ends that attempt.
    if (this.camera?.epoch !== epoch || (state !== 'ready' && state !== 'sending'))
      this.failedEpoch = undefined;
    if (state === 'ready' && this.hasSendFailure(epoch)) state = 'failed';
    this.shoot = shoot;
    if (this.camera?.epoch === epoch && this.camera.state === state) return false;
    if (state === 'capturing') this.shot++;
    this.camera = {epoch, state, version: ++this.version, shot: this.shot, page};
    return true;
  }

  receive(
    state: Intent & {capture: CaptureRequest | null; clock: number; pending: boolean},
    elapsed: number,
  ) {
    const {capture} = state;
    if (!capture || capture.id <= this.last) return;
    this.last = capture.id;
    // Include the whole poll round trip as an upper bound on reply age.
    // Neither device's wall clock needs to agree with the relay.
    if (
      !state.pending &&
      captures(state.mode) &&
      this.camera?.epoch === state.epoch &&
      this.camera.version === capture.version &&
      (this.camera.state === 'ready' || this.camera.state === 'failed') &&
      state.clock + elapsed < capture.expires
    ) {
      this.shoot?.();
    }
  }
}

export type Pause = 'removed' | 'declined' | 'cancelled' | 'outline' | 'failed';
export type Auto = {on: boolean; pause: Pause | null; at: number};
export type AutoChange = Auto & {id: number; round: number};

// The desktop and the phone each have an Auto capture switch for the same
// state. Both show their own change at once and resend it until the relay has
// it. The relay keeps the latest by its own clock and both adopt that.
export class AutoSwitch {
  private id = 0;
  private round = 0;
  // Relay time minus ours lies between these. A reply left the relay after we
  // asked and before it arrived. The best bounds come from different replies.
  private least = -Infinity;
  private most = Infinity;
  state: Auto = {on: false, pause: null, at: 0};
  changes: AutoChange[] = [];

  // The next scan starts with the switch off. A change from the last one that
  // the relay never got must not switch it on.
  enter(round: number) {
    if (round === this.round) return;
    this.round = round;
    this.state = {on: false, pause: null, at: 0};
    this.changes = [];
  }

  // Give the reason when Auto pauses by itself. Send that even if it is off
  // here, as the other end may have just turned it on. A slow connection
  // leaves the order of the two uncertain. Let the pause win then, as the
  // sheet in view could be captured twice.
  set(on: boolean, pause: Pause | null = null, now = performance.now()) {
    const time = pause ? Math.ceil(now + this.most) : Math.floor(now + this.least);
    // Always newer than the state it replaces, however coarse the clock.
    const at = Math.max(this.state.at + 1, Number.isFinite(time) ? time : 0);
    const change = {id: ++this.id, round: this.round, on, pause, at};
    // The relay needs an unsent enable to know that a pause ended it.
    this.changes = pause ? [...this.changes, change] : [change];
    this.state = pause && !this.state.on ? {...this.state, at} : {on, pause, at};
  }

  // `sent` are the changes this poll carried, `asked` is when it started.
  receive(
    {auto, clock}: {auto: Auto; clock: number},
    sent: AutoChange[],
    asked: number,
    now = performance.now(),
  ) {
    // The relay rounds down to milliseconds.
    const least = clock - now;
    const most = clock + 1 - asked;
    this.least = Math.max(this.least, least);
    this.most = Math.min(this.most, most);
    // Our clock has drifted or stood still since. Start over.
    if (this.least > this.most) [this.least, this.most] = [least, most];
    const last = sent.at(-1)?.id ?? 0;
    this.changes = this.changes.filter(({id}) => id > last);
    // A newer change is still on its way.
    if (!this.changes.length) this.state = auto;
  }
}

const GUIDANCE_MS = 500;
export type Guidance = {camera: number; version: number; hint: HintCode | null};

// Live guidance can change several times a second. Send a change at most
// every 500 ms, whichever poll takes it, and none if it has gone back by
// then. Each camera version starts without a hint. The caller asks for an
// immediate reply to a poll with guidance. No other change interrupts it, so
// that polls also complete on a slow connection.
export class GuidanceReport {
  private version = 0;
  private at = -Infinity;
  private timer?: ReturnType<typeof setTimeout>;
  private current?: {camera: number; hint: HintCode | null};
  private sent?: Guidance;
  private pending?: Guidance; // Sent, but without a reply.

  constructor(private send: () => void) {}

  report(camera: number, hint: HintCode | null) {
    if (this.current?.camera === camera && this.current.hint === hint) return;
    if (this.pending?.camera !== camera) this.pending = undefined;
    this.current = {camera, hint};
    this.schedule();
  }

  // The guidance for a poll that is about to start, if any. Repeats the last
  // one if its poll failed or was interrupted.
  take() {
    if (this.current && this.changed() && this.wait() <= 0) {
      this.at = performance.now();
      this.sent = this.pending = {...this.current, version: ++this.version};
    }
    this.schedule();
    return this.pending;
  }

  // The poll that carried this has a reply.
  done(guidance?: Guidance) {
    if (!guidance || guidance !== this.pending) return;
    this.pending = undefined;
    this.schedule();
  }

  reset() {
    clearTimeout(this.timer);
    this.current = this.sent = this.pending = undefined;
  }

  private changed() {
    const {current, sent} = this;
    return !!current && current.hint !== (sent?.camera === current.camera ? sent.hint : null);
  }

  private wait() {
    return this.at + GUIDANCE_MS - performance.now();
  }

  private schedule() {
    clearTimeout(this.timer);
    if (this.pending || !this.changed()) return;
    this.timer = setTimeout(
      () => {
        // The clock can be coarser than the timer.
        this.at = -Infinity;
        this.send();
      },
      Math.max(0, this.wait()),
    );
  }
}

// An outcome on the desktop is old news once the phone starts another shot,
// stops or loses contact. Only the change counts, not each poll repeating it,
// so an Undo made while the phone is paused or away still shows.
type PhoneView = {connected: boolean; camera: Pick<CameraReport, 'version' | 'state'> | null};
export function movedOn(before: PhoneView | undefined, now: PhoneView) {
  if (!now.connected) return !!before?.connected;
  if (!now.camera || now.camera.version === before?.camera?.version) return false;
  return ['capturing', 'paused', 'error', 'failed'].includes(now.camera.state);
}

// The shot whose page is still to come. The phone reports sending until it
// sees the receipt, so its state alone can't tell. A page number can't tell
// either: a new shot reuses the number of a cancelled one.
export function shotUnderway(
  {
    camera,
    capture,
    pending,
  }: {camera: CameraReport | null; capture: number | null; pending: number | null},
  receipt?: Receipt,
) {
  if (!camera) return;
  const received = receipt?.seq ?? 0;
  if (exposing(camera) && camera.page > received) return camera.shot;
  // The relay can know of a shot before the phone reports starting it.
  if (capture || (pending ?? 0) > received) return camera.shot + 1;
}

function exposing({state}: CameraReport) {
  return ['capturing', 'sending', 'retrying'].includes(state);
}

// The shot to come once the phone knows that the last page has arrived. Its
// report can even predate the shot of that page.
export function nextShot(camera: CameraReport, receipt?: Receipt) {
  const behind = !exposing(camera) && camera.page <= (receipt?.seq ?? 0);
  return camera.shot + (behind ? 2 : 1);
}

export type Intent = {epoch: number; mode: Mode};
export const captures = (mode: Mode) => mode === 'append' || mode === 'single';
type Pending = {pending: number | null; connected: boolean};

export function nextRead(state: Pending, intent: Intent, current: Intent, receipt?: Receipt) {
  if (!state.connected || !captures(intent.mode) || intent.epoch !== current.epoch) return null;
  return state.pending && state.pending > (receipt?.seq ?? 0) ? state.pending : null;
}

// One read can span many status polls. A lost response leaves the slot
// readable. A lost acknowledgement resends the receipt without reapplying it.
export class Receiver {
  private reading?: AbortController;
  receipt?: Receipt;
  last?: {id: string; seq: number};
  // The last capture, if the scan ended without it.
  discarded?: number;

  // Stop tracking a saved page for Undo before it leaves review. Keep
  // the receipt and any removal of a different page across documents.
  saved(pages: Page[]) {
    if (pages.some((page) => page.id === this.last?.id)) this.last = undefined;
  }

  // A new scan knows nothing of this one, except that the phone must not take
  // a capture removed from it for restored. Saved pages are no longer tracked.
  leave() {
    this.cancel();
    this.discarded = this.last?.seq ?? this.discarded;
    this.last = undefined;
  }

  cancel() {
    this.reading?.abort();
    this.reading = undefined;
  }

  async receive(
    seq: number,
    read: (signal: AbortSignal) => Promise<Page | null>,
    accept: (page: Page) => void,
  ) {
    if (this.reading) return;
    const controller = new AbortController();
    this.reading = controller;
    try {
      const signal = AbortSignal.any([controller.signal, AbortSignal.timeout(300000)]);
      const page = await read(signal);
      signal.throwIfAborted();
      this.receipt = {seq, accepted: false};
      if (!page) return 'Phone image unreadable. Try a lower resolution.';
      try {
        accept(page);
        this.receipt = {seq, accepted: true};
        this.last = {id: page.id, seq};
        this.discarded = undefined;
        return `Received capture ${seq}`;
      } catch (error) {
        return (error as Error).message;
      }
    } catch {
      if (!controller.signal.aborted) return 'Retrying page transfer…';
    } finally {
      if (this.reading === controller) this.reading = undefined;
    }
  }
}

export function shotAction(
  shot: {epoch: number; seq: number},
  state: {epoch: number; receipt: Receipt; pending: boolean},
  retrySeq?: number,
) {
  const acknowledged = state.receipt.seq === shot.seq;
  // A successful one-shot returns directly to review in the same poll.
  if (acknowledged && state.receipt.accepted) return 'accepted';
  if (state.epoch !== shot.epoch) return 'cancelled';
  if (acknowledged) return 'declined';
  return !state.pending && retrySeq === shot.seq ? 'retry' : 'wait';
}

export class Ended extends Error {}

function post(path: string, data: object, signal?: AbortSignal, keepalive = !signal) {
  return fetch(path, {
    method: 'POST',
    headers: {'Content-Type': 'application/json'},
    body: JSON.stringify(data),
    credentials: path === DESKTOP ? 'same-origin' : 'omit',
    cache: 'no-store',
    redirect: 'error',
    keepalive,
    signal,
  });
}

export async function request(path: string, data: object, signal?: AbortSignal) {
  const res = await post(path, data, signal);
  // A proxy can refuse a request while Castle still has the pairing. Only a login
  // that ended, a pairing that is gone or a Castle that no longer understands this
  // page ends one.
  const paired = 'action' in data && (data.action === 'poll' || data.action === 'read');
  if (paired && !res.ok && ![401, 410, 422].includes(res.status)) throw new Error();
  if (res.status === 503 && 'action' in data && data.action === 'open') {
    const {error} = await res.json();
    throw new Ended(error);
  }
  if (res.status === 404)
    throw new Ended(
      'Localhost alone can’t reach your phone. Run castle serve --tailscale and join the same tailnet on the phone.',
    );
  if (res.status === 429)
    throw new Ended('All four scan slots are in use. Close or unpair another scan, then try again.');
  if (res.status === 401) throw new Ended('Signed out. Sign in again to pair.');
  if (res.status >= 400 && res.status < 500)
    throw new Ended('Pairing ended or code already used. Get a new QR code on the desktop.');
  if (!res.ok) throw new Error();
  return res;
}

// The other end waits forever unless the relay hears of this. Try again until it
// does, as long as this page stays. On leaving the page, only the first try counts.
async function unpair(path: string, data: object) {
  for (let wait = RETRY_MS; ; wait = Math.min(wait * 2, UNPAIR_RETRY_MS)) {
    const res = await post(path, data, AbortSignal.timeout(6000), true).catch(() => undefined);
    if (res?.ok || res?.status === 410) return;
    await new Promise((resolve) => setTimeout(resolve, wait));
  }
}

// Neither needs a login, so a desktop that was signed out can also unpair.
export function unpairDesktop(owner: string) {
  void unpair(`${DESKTOP}/close`, {owner});
}
export function unpairPhone(token: string) {
  void unpair(PHONE, {action: 'close', token});
}

// Only the relay knows whether a pairing expired or was approved meanwhile, as a
// reply can get lost and either device can sleep. Keep asking until it says so.
// `pace` is how long to wait between polls that nobody is waiting for.
export function watch<T extends Status>(
  poll: (signal: AbortSignal, seen?: T) => Promise<T>,
  offline: () => void,
  end: (message: string) => void,
  pace: () => number = () => 0,
  page: Document | undefined = globalThis.document,
) {
  let current: AbortController | undefined;
  let stopped = false;
  let seen: T | undefined;
  let failing: number | undefined; // Since when.
  let timer: ReturnType<typeof setTimeout>;
  let retry: ReturnType<typeof setTimeout>;
  function stop() {
    stopped = true;
    current?.abort();
    clearTimeout(timer);
    clearTimeout(retry);
    page?.removeEventListener('visibilitychange', wake);
  }
  // Timers and requests from before the tab was hidden may be dead or late.
  function wake() {
    if (page?.visibilityState !== 'visible') return;
    failing = undefined;
    void refresh({fresh: true});
  }
  // An intent change supersedes even a held request. Ignore late replies
  // and errors from the previous request, including a racing disconnect.
  async function refresh({fresh = false} = {}) {
    if (stopped) return;
    clearTimeout(timer);
    current?.abort();
    if (fresh) seen = undefined;
    const controller = new AbortController();
    current = controller;
    const started = performance.now();
    try {
      const state = await poll(
        AbortSignal.any([controller.signal, AbortSignal.timeout(6000)]),
        seen,
      );
      if (controller.signal.aborted) return;
      seen = state;
      failing = undefined;
      // Renew a held poll immediately, but bound the rate of short replies.
      const wait = Math.max(pace(), 100 - (performance.now() - started), 0);
      timer = setTimeout(refresh, wait);
    } catch (error) {
      if (controller.signal.aborted) return;
      if (error instanceof Ended) {
        stop();
        end(error.message);
        return;
      }
      seen = undefined;
      clearTimeout(retry);
      offline();
      failing ??= started;
      const wait = performance.now() - failing < CONTACT_MS ? RETRY_MS : SLOW_RETRY_MS;
      if (!stopped) timer = setTimeout(refresh, Math.max(pace(), wait));
    }
  }
  // A failed transfer may leave the relay unchanged. Keep listening for a
  // receipt or cancellation during backoff, then ask for an unheld reply.
  function retryTransfer(needed: () => boolean) {
    if (stopped) return;
    clearTimeout(retry);
    retry = setTimeout(() => {
      if (needed()) void refresh({fresh: true});
    }, RETRY_MS);
  }
  page?.addEventListener('visibilitychange', wake);
  void refresh();
  return {stop, refresh, retryTransfer};
}
