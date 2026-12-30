import type {CameraState} from './link';

// Keeps the phone awake from its first live frame until pairing ends. The
// desktop pauses the camera to review and save. Sleeping then would suspend
// this tab and end pairing, so only a broken camera or release() lets go.
export class ScreenAwake {
  private active?: boolean;
  private lock?: WakeLockSentinel;
  private requesting = false;
  private again = false;

  constructor(
    private api: WakeLock | undefined = navigator.wakeLock,
    private page: Document = document,
  ) {}

  camera(state: CameraState) {
    // A restart or hidden tab says nothing new, but the frame that follows
    // is another chance to replace a lock the browser refused or took back.
    if (state === 'starting' || state === 'paused') {
      if (this.active) this.again = true;
      return;
    }
    if (state === 'error') return this.release();
    if (this.active && !this.again) return;
    if (!this.active) {
      // Browsers drop the lock with a hidden tab. Some may also want a tap.
      this.page.addEventListener('visibilitychange', this.acquire);
      this.page.addEventListener('click', this.acquire);
    }
    this.active = true;
    this.again = false;
    void this.acquire();
  }

  release() {
    this.active = false;
    this.again = false;
    this.page.removeEventListener('visibilitychange', this.acquire);
    this.page.removeEventListener('click', this.acquire);
    void this.lock?.release().catch(() => {});
    this.lock = undefined;
  }

  private acquire = async () => {
    if (!this.api || !this.active || this.page.visibilityState !== 'visible') return;
    if (this.requesting || (this.lock && !this.lock.released)) return;
    this.requesting = true;
    const hidden = new AbortController();
    this.page.addEventListener('visibilitychange', () => hidden.abort(), {signal: hidden.signal});
    try {
      const lock = await this.api.request('screen');
      if (this.active) this.lock = lock;
      else void lock.release().catch(() => {});
    } catch {
      // Refused, e.g. to save power. The phone's own auto-lock applies.
    }
    this.requesting = false;
    // The tab was hidden and may be back before the request settled.
    if (hidden.signal.aborted) void this.acquire();
    else hidden.abort();
  };
}
