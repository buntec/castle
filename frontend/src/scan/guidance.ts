import {distance} from './boundary';
import {grid, type Detection} from './detection';
import {hintCode, hints, type Hint, type HintCode} from './hints';

export type Guidance = {
  state: 'Searching' | 'Adjust' | 'Ready';
  hint: Hint | '';
  page: Detection | null;
  capture: boolean;
};

// Manual requests are countdowns, including zero for an immediate shot.
// Pausing Auto must only discard a request made by the detector.
export function cancelAutomatic(request: Detection | number | null) {
  return typeof request === 'number' ? request : null;
}

export const searching: Guidance = {
  state: 'Searching',
  hint: hints.edges,
  page: null,
  capture: false,
};
// Nothing to say before the first look, e.g. after each shot.
export const waiting: Guidance = {...searching, hint: ''};

export const stateColors: Record<Guidance['state'], string> = {
  Searching: 'var(--color-text-secondary)',
  Adjust: 'var(--color-text-warning)',
  Ready: 'var(--color-text-success)',
};
const {Searching, Adjust, Ready} = stateColors;
const problem = 'var(--color-text-error)';

// The desktop only gets the code. Live guidance takes the color of the state in
// which the phone shows it. After a rejected shot, the phone can briefly show
// `edges` as Adjust. The code can't tell, so it stays gray here.
export const hintColors: Record<HintCode, string> = {
  edges: Searching,
  manual: Searching,
  still: Adjust,
  back: Adjust,
  face: Adjust,
  closer: Adjust,
  light: Adjust,
  glare: Adjust,
  focus: Adjust,
  ready: Ready,
  small: Ready,
  replace: Ready,
  denied: problem,
  missing: problem,
  interrupted: problem,
  insecure: problem,
  unsupported: problem,
};

// What a paired phone tells the desktop.
export function guidanceCode({state, hint, page}: Guidance): HintCode | null {
  if (hint) return hintCode(hint);
  if (state !== 'Ready') return null;
  return page?.warn ? 'small' : 'ready';
}

function changed(a: Detection, b: Detection) {
  // A camera rotation can change which corner starts the grid.
  for (let turn = 0; turn < 4; turn++) {
    if (!different(a, b, turn)) return false;
  }
  return true;
}

function rotated(i: number, turn: number) {
  if (turn % 2) i = (grid - 1 - (i % grid)) * grid + Math.floor(i / grid);
  return turn >= 2 ? grid * grid - 1 - i : i;
}

function different(a: Detection, b: Detection, turn = 0) {
  // Average neighbouring cells for the layout test. A slight change in
  // pose can move a high-contrast stroke from one cell into the next.
  const side = grid / 2;
  const blocks = new Float32Array(side * side);
  let count = 0;
  const rows = new Set<number>();
  const cols = new Set<number>();
  let aa = 0,
    bb = 0,
    ab = 0;
  for (let i = 0; i < a.ink.length; i++) {
    const j = rotated(i, turn);
    const x = a.detail[i];
    const y = b.detail[j];
    aa += x * x;
    bb += y * y;
    ab += x * y;
    const block = Math.floor(i / (grid * 2)) * side + Math.floor((i % grid) / 2);
    blocks[block] += (a.ink[i] - b.ink[j]) / 4;
  }
  for (let i = 0; i < blocks.length; i++) {
    if (Math.abs(blocks[i]) < 0.1) continue;
    rows.add(Math.floor(i / side));
    cols.add(i % side);
    count++;
  }
  // Detect large changes in layout even on a sparsely printed sheet.
  if (count >= 18 && rows.size >= 4 && cols.size >= 5) return true;
  // For similar layouts require weak correlation across the interior
  // and enough detail on both sheets to distinguish print from noise.
  return Math.min(aa, bb) > a.detail.length * 0.008 ** 2 && ab < 0.24 * Math.sqrt(aa * bb);
}

function steady(a: Detection, b: Detection) {
  return (
    a.width === b.width &&
    a.height === b.height &&
    a.corners.every((p, i) => distance(p, b.corners[i]) < Math.min(a.width, a.height) * 0.022) &&
    Math.abs(a.light - b.light) < 15 &&
    !different(a, b)
  );
}

// Keep the last successful capture across pauses, camera restarts and
// manual shots. Only consecutive fresh samples count toward either dwell.
export class Guide {
  last: (Detection & {captureId?: string}) | null = null;
  private anchor: Detection | null = null;
  private since = 0;
  private eligible = false;
  private absent: number | null = null;
  private previous = 0;
  // A rejected exposure restarts the live worker. Preserve its hint and
  // cooldown across that reset, then require a fresh steady interval.
  private retryUntil = 0;
  private retryHint: Hint | '' = '';
  private settled = 0;

  reset() {
    this.anchor = null;
    this.absent = null;
  }

  // A restarted camera delivers dark, bright or blurred frames while it
  // adjusts. The last sheet can look removed or replaced in them, and Auto
  // would capture it again.
  restart(now: number) {
    this.reset();
    this.settled = now + 1500;
  }

  accepts(request: Detection, shot: Detection | null, now: number) {
    if (!shot) this.retryHint = searching.hint;
    else if (shot.hint) this.retryHint = shot.hint;
    else if (!steady(request, shot)) this.retryHint = hints.still;
    else if (this.last && !changed(this.last, shot)) this.retryHint = hints.replace;
    else return true;
    this.retryUntil = now + 2500;
    return false;
  }

  update(page: Detection | null, clear: boolean, now: number): Guidance {
    if (now - this.previous > 500) this.reset();
    this.previous = now;
    if (!page) {
      this.anchor = null;
      if (!clear || now < this.settled) this.absent = null;
      else if (this.absent === null) this.absent = now;
      else if (now - this.absent >= 600) this.last = null;
      return searching;
    }
    this.absent = null;
    const hint = page.hint || (now < this.retryUntil ? this.retryHint : '');
    if (hint) {
      this.anchor = null;
      return {state: 'Adjust', hint, page, capture: false};
    }
    const capture = !this.last || changed(this.last, page);
    if (this.last && capture && now < this.settled) {
      this.anchor = null;
      return {state: 'Adjust', hint: hints.still, page, capture: false};
    }
    if (!this.anchor || this.eligible !== capture || !steady(this.anchor, page)) {
      this.eligible = capture;
      this.anchor = page;
      this.since = now;
    }
    if (now - this.since < 800) {
      return {state: 'Adjust', hint: hints.still, page, capture: false};
    }
    return {state: 'Ready', hint: capture ? '' : hints.replace, page, capture};
  }
}

// React cancels the pending hint whenever the text changes. Capture feedback,
// the manual countdown and camera errors take priority over live guidance.
export function announceStatus(text: string, immediate: boolean, announce: (text: string) => void) {
  if (immediate) {
    announce(text);
    return;
  }
  const timer = setTimeout(() => announce(text), 1000);
  return () => clearTimeout(timer);
}

// Take what is ready and hasn't been said since it appeared. An outcome that
// is gone from the screen is news if it happens again.
export function unsaid(said: Set<string>, shown: string[], ready: string[]) {
  for (const text of said) if (!shown.includes(text)) said.delete(text);
  const fresh = ready.filter((text) => text && !said.has(text));
  for (const text of fresh) said.add(text);
  return fresh.join(' · ');
}
