// Serial status requests. Both tabs can retry a lost response. The phone
// keeps one sealed frame until it sees the desktop receipt for that number.
export type Mode = 'pause' | 'single' | 'append';
export type Receipt = {seq: number; accepted: boolean};
export type Status = {approved: boolean; connected: boolean; seconds: number};
export const PHONE = '/api/scan/phone';
export const DESKTOP = '/api/scan';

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
