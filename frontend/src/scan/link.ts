import type {HintCode} from './hints';
import type {Page} from './pages';

// Both tabs can retry a lost response. The phone keeps one sealed frame
// until it sees the desktop receipt for that number.
export type Mode = 'pause' | 'single' | 'append';
export type Receipt = {seq: number; accepted: boolean};
export type Status = {approved: boolean; connected: boolean; seconds: number};
export const PHONE = '/api/scan/phone';
export const DESKTOP = '/api/scan';
const RETRY_MS = 700;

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
      state.mode !== 'pause' &&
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
export type AutoChange = Auto & {id: number};

// The desktop and the phone each have an Auto capture switch for the same
// state. Both show their own change at once and resend it until the relay has
// it. The relay keeps the latest by its own clock and both adopt that.
export class AutoSwitch {
  private id = 0;
  private offset = -Infinity;
  state: Auto = {on: false, pause: null, at: 0};
  change?: AutoChange;

  // Give the reason when Auto pauses by itself. Send that even if it is off
  // here, as the other end may have just turned it on.
  set(on: boolean, pause: Pause | null = null, now = performance.now()) {
    // Never older than the state it replaces, however coarse the clock.
    const at = Math.max(this.state.at, Math.floor(now + this.offset));
    this.change = {id: ++this.id, on, pause, at};
    this.state = pause && !this.state.on ? {...this.state, at} : {on, pause, at};
  }

  // `sent` is the change the poll carried. A newer one is still on its way.
  // Returns whether Auto paused by itself since the last reply.
  receive(
    {auto, clock}: {auto: Auto; clock: number},
    sent?: AutoChange,
    now = performance.now(),
  ) {
    this.offset = clock - now;
    if (sent !== this.change) return false;
    const {on} = this.state;
    this.change = undefined;
    this.state = auto;
    return on && !auto.on && !!auto.pause;
  }
}

const GUIDANCE_MS = 500;
type Guidance = {epoch: number; version: number; hint: HintCode | null};

// Live guidance can change several times a second. Send a change at most
// every 500 ms, and none if it has gone back by then. Every poll repeats the
// current hint in case one was lost.
export class GuidanceReport {
  private version = 0;
  private sent?: Guidance;
  private at = -Infinity;
  private timer?: ReturnType<typeof setTimeout>;
  private current?: Guidance;

  constructor(private send: () => void) {}

  report(epoch: number, hint: HintCode | null) {
    if (this.current?.epoch === epoch && this.current.hint === hint) return;
    const back = this.sent?.epoch === epoch && this.sent.hint === hint;
    this.current = back ? this.sent : {epoch, hint, version: ++this.version};
    this.timer ??= setTimeout(
      () => {
        this.timer = undefined;
        if (this.current && this.current !== this.sent) this.send();
      },
      Math.max(0, this.at + GUIDANCE_MS - performance.now()),
    );
  }

  // The hint for a poll that is about to start.
  take() {
    if (this.current !== this.sent) this.at = performance.now();
    this.sent = this.current;
    return this.current;
  }

  reset() {
    clearTimeout(this.timer);
    this.timer = this.current = this.sent = undefined;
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
  const busy = ['capturing', 'sending', 'retrying'].includes(camera.state);
  if (busy && camera.page > received) return camera.shot;
  // The relay can know of a shot before the phone reports starting it.
  if (capture || (pending ?? 0) > received) return camera.shot + 1;
}

export type Intent = {epoch: number; mode: Mode};
type Pending = {pending: number | null; connected: boolean};

export function nextRead(state: Pending, intent: Intent, current: Intent, receipt?: Receipt) {
  if (!state.connected || intent.mode === 'pause' || intent.epoch !== current.epoch) return null;
  return state.pending && state.pending > (receipt?.seq ?? 0) ? state.pending : null;
}

// One read can span many status polls. A lost response leaves the slot
// readable. A lost acknowledgement resends the receipt without reapplying it.
export class Receiver {
  private reading?: AbortController;
  receipt?: Receipt;
  last?: {id: string; seq: number};

  // Stop tracking a saved page for Undo before it leaves review. Keep
  // the receipt and any removal of a different page across documents.
  saved(pages: Page[]) {
    if (pages.some((page) => page.id === this.last?.id)) this.last = undefined;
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

export async function request(path: string, data: object, signal?: AbortSignal) {
  const res = await fetch(path, {
    method: 'POST',
    headers: {'Content-Type': 'application/json'},
    body: JSON.stringify(data),
    credentials: path === DESKTOP ? 'same-origin' : 'omit',
    cache: 'no-store',
    redirect: 'error',
    keepalive: !signal,
    signal,
  });
  if (res.status === 503 && 'action' in data && data.action === 'open') {
    const {error} = await res.json();
    throw new Ended(error);
  }
  if (res.status === 404)
    throw new Ended(
      'Localhost alone can’t reach your phone. Run castle serve --tailscale and join the same tailnet on the phone.',
    );
  if (res.status === 429)
    throw new Ended('Too many scans. Close another scan or try again in 30 seconds.');
  if (res.status === 401) throw new Ended('Signed out. Sign in again to pair.');
  if (res.status >= 400 && res.status < 500)
    throw new Ended('Pairing ended or code already used. Get a new QR code on the desktop.');
  if (!res.ok) throw new Error();
  return res;
}

export function closeLink(path: string, credentials: object) {
  void request(path, {action: 'close', ...credentials}).catch(() => {});
}

// Stop locally after 30 seconds without a reply. Only the relay knows
// whether a receipt renewed the session while a poll was in flight.
export function watch<T extends Status>(
  poll: (signal: AbortSignal, seen?: T) => Promise<T>,
  offline: () => void,
  end: (message: string) => void,
) {
  let current: AbortController | undefined;
  let stopped = false;
  let seen: T | undefined;
  let timer: ReturnType<typeof setTimeout>;
  let retry: ReturnType<typeof setTimeout>;
  let deadline: ReturnType<typeof setTimeout>;
  function stop() {
    stopped = true;
    current?.abort();
    clearTimeout(timer);
    clearTimeout(retry);
    clearTimeout(deadline);
  }
  function resetTimeout() {
    clearTimeout(deadline);
    deadline = setTimeout(() => {
      stop();
      end('Connection expired. Get a new QR code on the desktop.');
    }, 30000);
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
      resetTimeout();
      // Renew a held poll immediately, but bound the rate of short replies.
      timer = setTimeout(refresh, Math.max(0, 100 - (performance.now() - started)));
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
      if (!stopped) timer = setTimeout(refresh, RETRY_MS);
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
  resetTimeout();
  void refresh();
  return {stop, refresh, retryTransfer};
}
