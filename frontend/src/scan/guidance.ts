import {distance} from './boundary';
import {grid, type Detection} from './detection';

export type Guidance = {
  state: 'Searching' | 'Adjust' | 'Ready';
  hint: string;
  page: Detection | null;
  capture: boolean;
};

export const searching: Guidance = {
  state: 'Searching',
  hint: 'Show all four edges against a darker background',
  page: null,
  capture: false,
};

function changed(a: Detection, b: Detection) {
  // A camera rotation can change which corner starts the grid.
  if (!different(a.ink, b.ink) || !different(a.ink, [...b.ink].reverse())) return false;
  const rotated = quarterTurn(b.ink);
  return different(a.ink, rotated) && different(a.ink, rotated.reverse());
}

function quarterTurn(ink: number[]) {
  return ink.map((_, i) => ink[(grid - 1 - (i % grid)) * grid + Math.floor(i / grid)]);
}

// A different grip or a shadow usually changes a few neighbouring cells.
// Require changes in print across multiple parts of the sheet.
function different(a: number[], b: number[]) {
  let count = 0;
  const rows = new Set<number>();
  const cols = new Set<number>();
  for (let i = 0; i < a.length; i++) {
    if (Math.abs(a[i] - b[i]) < 0.1) continue;
    rows.add(Math.floor(i / grid));
    cols.add(i % grid);
    count++;
  }
  return count >= 10 && rows.size >= 3 && cols.size >= 4;
}

function steady(a: Detection, b: Detection) {
  return (
    a.width === b.width &&
    a.height === b.height &&
    a.corners.every((p, i) => distance(p, b.corners[i]) < Math.min(a.width, a.height) * 0.022) &&
    Math.abs(a.light - b.light) < 15 &&
    !different(a.ink, b.ink)
  );
}

// Keep the last successful capture across pauses, camera restarts and
// manual shots. Only consecutive fresh samples count toward either dwell.
export class Guide {
  last: Detection | null = null;
  private anchor: Detection | null = null;
  private since = 0;
  private eligible = false;
  private absent: number | null = null;
  private previous = 0;

  reset() {
    this.anchor = null;
    this.absent = null;
  }

  accepts(request: Detection, shot: Detection | null) {
    return (
      shot !== null &&
      !shot.hint &&
      steady(request, shot) &&
      (!this.last || changed(this.last, shot))
    );
  }

  update(page: Detection | null, clear: boolean, now: number): Guidance {
    if (now - this.previous > 500) this.reset();
    this.previous = now;
    if (!page) {
      this.anchor = null;
      if (!clear) this.absent = null;
      else if (this.absent === null) this.absent = now;
      else if (now - this.absent >= 600) this.last = null;
      return searching;
    }
    this.absent = null;
    if (page.hint) {
      this.anchor = null;
      return {state: 'Adjust', hint: page.hint, page, capture: false};
    }
    const capture = !this.last || changed(this.last, page);
    if (!this.anchor || this.eligible !== capture || !steady(this.anchor, page)) {
      this.eligible = capture;
      this.anchor = page;
      this.since = now;
    }
    if (now - this.since < 800) {
      return {state: 'Adjust', hint: 'Hold still', page, capture: false};
    }
    return {state: 'Ready', hint: capture ? '' : 'Remove or replace the page', page, capture};
  }
}
