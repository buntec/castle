import type {Edits, Point} from './pages';

export type Corners = NonNullable<Edits['corners']>;
export type Sample = Pick<ImageData, 'width' | 'height' | 'data'>;

export function grayscale({data, width, height}: Sample) {
  const gray = new Uint8Array(width * height);
  for (let i = 0; i < gray.length; i++) {
    const j = i * 4;
    gray[i] = (data[j] + 2 * data[j + 1] + data[j + 2]) >> 2;
  }
  return gray;
}

export const distance = (a: Point, b: Point) => Math.hypot(a.x - b.x, a.y - b.y);

type Line = Point & {offset: number; angle: number};

// Directed Hough transform. Vote for lines with their normal pointing into
// the lighter side. A hand can hide part of an edge without breaking the line.
const bins = 180;
const normals = Array.from({length: bins}, (_, i) => ({
  x: Math.cos((2 * Math.PI * i) / bins),
  y: Math.sin((2 * Math.PI * i) / bins),
}));

function lines(gray: Uint8Array, w: number, h: number) {
  const radius = Math.ceil(Math.hypot(w, h));
  const stride = 2 * radius + 1;
  const votes = new Uint32Array(bins * stride);
  for (let y = 5; y < h - 5; y++) {
    for (let x = 5, i = y * w + x; x < w - 5; x++, i++) {
      let dx = 0;
      let dy = 0;
      for (let k = -2; k <= 2; k++) {
        dx += gray[i + k * w + 2] - gray[i + k * w - 2];
        dy += gray[i + k + 2 * w] - gray[i + k - 2 * w];
      }
      if (Math.abs(dx) + Math.abs(dy) < 120) continue;
      // A narrow ink stroke returns to paper brightness on both sides.
      const step = Math.abs(dx) > Math.abs(dy) ? 5 : 5 * w;
      if (Math.abs(gray[i + step] - gray[i - step]) < 18) continue;
      const angle = Math.round((Math.atan2(dy, dx) * bins) / (2 * Math.PI));
      for (let k = -8; k <= 8; k++) {
        const a = (angle + k + bins) % bins;
        const n = normals[a];
        const offset = Math.round(n.x * (x + 0.5) + n.y * (y + 0.5));
        votes[a * stride + radius + offset]++;
      }
    }
  }
  // Smooth across the gradient's width and suppress nearby peaks.
  const peaks: number[] = [];
  const score = (i: number) => votes[i - 1] + votes[i] + votes[i + 1];
  for (let i = 2; i < votes.length - 2; i++) {
    if (
      votes[i] &&
      score(i) > Math.min(w, h) * 0.45 &&
      score(i) >= score(i - 1) &&
      score(i) > score(i + 1)
    )
      peaks.push(i);
  }
  peaks.sort((a, b) => score(b) - score(a));
  const result: Line[] = [];
  for (const peak of peaks) {
    const angle = Math.floor(peak / stride);
    const offset = (peak % stride) - radius;
    const n = normals[angle];
    if (
      result.some(
        (l) =>
          l.x * n.x + l.y * n.y > 0.99 &&
          Math.abs(offset - l.offset - ((n.x - l.x) * w + (n.y - l.y) * h) / 2) < 9,
      )
    )
      continue;
    result.push({...n, offset, angle});
    if (result.length === 20) break;
  }
  return result.sort((a, b) => a.angle - b.angle);
}

function intersect(a: Line, b: Line): Point {
  const d = a.x * b.y - b.x * a.y;
  return {
    x: (a.offset * b.y - b.offset * a.y) / d,
    y: (a.x * b.offset - b.x * a.offset) / d,
  };
}

// Reject text rules and accidental intersections. Require sustained contrast
// across each side, measured away from the corners and in the expected direction.
function support(gray: Uint8Array, w: number, a: Point, b: Point, normal: Point, fitted = false) {
  let count = 0,
    first = 0,
    last = 0;
  for (let i = 1; i < 24; i++) {
    const x = a.x + ((b.x - a.x) * i) / 24;
    const y = a.y + ((b.y - a.y) * i) / 24;
    const at = (d: number) => gray[Math.floor(y + d * normal.y) * w + Math.floor(x + d * normal.x)];
    // The initial line can be off by several pixels. After fitting, require
    // a sustained transition near both ends so a curved obstruction and
    // isolated ink strokes can't masquerade as the edge of the sheet.
    const contrast = fitted
      ? Math.max(at(1), at(2), at(3)) - Math.max(at(-1), at(-2), at(-3), at(-4))
      : at(4) - at(-4);
    if (contrast > 20) {
      count++;
      if (i <= 6) first++;
      if (i >= 18) last++;
    }
  }
  if (fitted && (first < 2 || last < 2)) return 0;
  return count / 23;
}

// Sorted inward normals give clockwise sides. Allow perspective but
// require all four angles to be between 50 and 130 degrees.
function* quadrilaterals(candidates: Line[]) {
  const plausible = (angle: number) => angle >= 25 && angle <= 65;
  for (const a of candidates) {
    for (const b of candidates) {
      if (!plausible(b.angle - a.angle)) continue;
      for (const c of candidates) {
        if (!plausible(c.angle - b.angle)) continue;
        for (const d of candidates) {
          if (plausible(d.angle - c.angle) && plausible(bins + a.angle - d.angle)) {
            yield [a, b, c, d];
          }
        }
      }
    }
  }
}

// Hough bins are two degrees wide. Fit a line through nearby transitions
// to avoid turning a small rotation into spurious perspective distortion.
function refine(gray: Uint8Array, w: number, a: Point, b: Point, n: Line) {
  const length = distance(a, b);
  let count = 0,
    sumT = 0,
    sumD = 0,
    sumTT = 0,
    sumTD = 0;
  for (let i = 1; i < 48; i++) {
    const t = (length * i) / 48;
    const x = a.x + n.y * t;
    const y = a.y - n.x * t;
    const at = (d: number) => gray[Math.floor(y + d * n.y) * w + Math.floor(x + d * n.x)];
    const contrast = at(4) - at(-4);
    if (contrast <= 20) continue;
    // Locate the transition by its gradient centroid along the normal.
    let d = 0;
    for (let k = -4; k < 4; k++) d += ((k + 0.5) * (at(k + 1) - at(k))) / contrast;
    if (Math.abs(d) > 4) continue;
    count++;
    sumT += t;
    sumD += d;
    sumTT += t * t;
    sumTD += t * d;
  }
  if (count < 24) return n;
  // Least squares for the perpendicular displacement d at distance t.
  const slope = (count * sumTD - sumT * sumD) / (count * sumTT - sumT * sumT);
  const x = n.x - slope * n.y;
  const y = n.y + slope * n.x;
  return {x, y, offset: x * a.x + y * a.y + (sumD - slope * sumT) / count, angle: n.angle};
}

export function boundary(gray: Uint8Array, w: number, h: number): Corners | null {
  // Contrast probes extend four sample pixels to either side of the edge.
  const inside = (p: Point) => p.x >= 4 && p.y >= 4 && p.x < w - 4 && p.y < h - 4;
  let best: Corners | null = null;
  let score = 0;
  for (const sides of quadrilaterals(lines(gray, w, h))) {
    const points = sides.map((s, i) => intersect(sides[(i + 3) % 4], s));
    if (!points.every(inside)) continue;
    let area = 0;
    let weakest = 1;
    for (let i = 0; i < 4; i++) {
      const p = points[i];
      const q = points[(i + 1) % 4];
      const n = sides[i];
      // Signed length rejects reversed edges (self-intersections) too.
      if ((q.x - p.x) * n.y - (q.y - p.y) * n.x < Math.min(w, h) * 0.18) {
        weakest = 0;
        break;
      }
      area += (p.x * q.y - p.y * q.x) / 2;
      weakest = Math.min(weakest, support(gray, w, p, q, n));
      if (weakest < 0.5) break;
    }
    if (weakest < 0.5 || area < w * h * 0.06 || area * weakest <= score) continue;
    score = area * weakest;
    // The edge whose inward normal points most nearly down is the top.
    const top = Math.max(...sides.map((l) => l.y));
    const first = sides.findIndex((s) => s.y === top);
    const fitted = sides.map((n, i) => refine(gray, w, points[i], points[(i + 1) % 4], n));
    const refined = fitted.map((s, i) => intersect(fitted[(i + 3) % 4], s));
    // Keep the original fit if a corner moved outside the search strip
    // or the fit lost the convex clockwise order needed for projection.
    const valid = refined.every((p, i) => {
      const q = refined[(i + 1) % 4];
      const r = refined[(i + 2) % 4];
      return (
        inside(p) &&
        distance(p, points[i]) < 4 &&
        (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x) > 0
      );
    });
    const corners = valid ? refined : points;
    best = [...corners.slice(first), ...corners.slice(0, first)] as Corners;
  }
  if (!best) return null;
  for (let i = 0; i < 4; i++) {
    const a = best[i],
      b = best[(i + 1) % 4];
    const length = distance(a, b);
    const normal = {x: (a.y - b.y) / length, y: (b.x - a.x) / length};
    if (support(gray, w, a, b, normal, true) < 0.58) return null;
  }
  return best;
}
