import type {Page} from './pages';

// Serial status requests. Both tabs can retry a lost response. The phone
// keeps one sealed frame until it sees the desktop receipt for that number.
export type Mode = 'pause' | 'single' | 'append';
export type Receipt = {seq: number; accepted: boolean};
export type Status = {approved: boolean; connected: boolean; seconds: number};
export const PHONE = '/api/scan/phone';
export const DESKTOP = '/api/scan';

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
) {
  const acknowledged = state.receipt.seq === shot.seq;
  // A successful one-shot returns directly to review in the same poll.
  if (acknowledged && state.receipt.accepted) return 'accepted';
  if (state.epoch !== shot.epoch) return 'cancelled';
  if (acknowledged) return 'declined';
  return state.pending ? 'wait' : 'retry';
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

// A local deadline also stops a camera on a network partition. The server
// separately enforces both idle and absolute expiry for every operation.
export function watch(
  poll: (signal: AbortSignal) => Promise<number>,
  offline: () => void,
  end: (message: string) => void,
) {
  const controller = new AbortController();
  const {signal} = controller;
  let timer: number;
  let deadline: number;
  function stop() {
    controller.abort();
    clearTimeout(timer);
    clearTimeout(deadline);
  }
  function expire(seconds: number) {
    clearTimeout(deadline);
    deadline = window.setTimeout(
      () => {
        stop();
        end('Connection expired. Get a new QR code on the desktop.');
      },
      Math.min(30, seconds + 1) * 1000,
    );
  }
  async function tick() {
    try {
      const left = await poll(AbortSignal.any([signal, AbortSignal.timeout(6000)]));
      if (!signal.aborted) expire(left);
    } catch (error) {
      if (signal.aborted) return;
      if (error instanceof Ended) {
        stop();
        end(error.message);
        return;
      }
      offline();
    }
    if (!signal.aborted) timer = window.setTimeout(tick, 700);
  }
  expire(30);
  void tick();
  return stop;
}
