import {boundary, distance, grayscale, type Corners, type Sample} from './boundary';

export type Frame = {sample: Sample; width: number; height: number};

export function sampleFrame(
  canvas: HTMLCanvasElement,
  source: HTMLVideoElement | HTMLCanvasElement,
  width: number,
  height: number,
): Frame {
  const scale = Math.min(1, 448 / Math.max(width, height));
  const w = Math.max(1, Math.round(width * scale));
  const h = Math.max(1, Math.round(height * scale));
  if (canvas.width !== w) canvas.width = w;
  if (canvas.height !== h) canvas.height = h;
  const ctx = canvas.getContext('2d', {willReadFrequently: true})!;
  ctx.imageSmoothingQuality = 'high';
  ctx.drawImage(source, 0, 0, w, h);
  return {sample: ctx.getImageData(0, 0, w, h), width, height};
}

// Recheck the actual exposure. Even a fresh live outline can be stale by
// the time the shutter fires. Analysis failure must leave manual shots usable.
export function inspectCapture(canvas: HTMLCanvasElement) {
  const small = document.createElement('canvas');
  try {
    return detect(sampleFrame(small, canvas, canvas.width, canvas.height));
  } catch {
    return null;
  } finally {
    small.width = small.height = 0;
  }
}

// Sample between pixel centres to keep fine print stable under small shifts.
function interpolate(gray: Uint8Array, w: number, x: number, y: number) {
  const k = Math.floor(y) * w + Math.floor(x);
  const dx = x - Math.floor(x);
  const dy = y - Math.floor(y);
  return (
    (1 - dy) * ((1 - dx) * gray[k] + dx * gray[k + 1]) +
    dy * ((1 - dx) * gray[k + w] + dx * gray[k + w + 1])
  );
}

// Compare print in page-relative cells, ignoring the margins where people
// hold the sheet. Local contrast survives exposure changes better than RGB.
export const grid = 32;
const samples = 8;

function inspect(gray: Uint8Array, w: number, [a, b, c, d]: Corners) {
  // Map the unit square into the detected page by perspective projection.
  // Linear interpolation along opposite edges shifts the print when the
  // sheet tilts. Solve for the denominator using the far corner c.
  const bx = b.x - c.x,
    by = b.y - c.y;
  const dx = d.x - c.x,
    dy = d.y - c.y;
  const ex = a.x - b.x + c.x - d.x,
    ey = a.y - b.y + c.y - d.y;
  const det = bx * dy - by * dx;
  const g = (ex * dy - ey * dx) / det;
  const h = (ey * bx - ex * by) / det;
  const ink: number[] = [];
  const means: number[] = [];
  let light = 0;
  let highlights = 0;
  let sharp = 0;
  for (let row = 0; row < grid; row++) {
    for (let col = 0; col < grid; col++) {
      let sum = 0;
      let peak = 0;
      let clipped = 0;
      for (let j = 0; j < samples; j++) {
        const v = 0.1 + (0.8 * (row + (j + 0.5) / samples)) / grid;
        const left = a.x + v * ((1 + h) * d.x - a.x);
        const top = a.y + v * ((1 + h) * d.y - a.y);
        for (let i = 0; i < samples; i++) {
          const u = 0.1 + (0.8 * (col + (i + 0.5) / samples)) / grid;
          const z = 1 + g * u + h * v;
          const x = (left + u * ((1 + g) * b.x - a.x)) / z;
          const y = (top + u * ((1 + g) * b.y - a.y)) / z;
          const k = Math.floor(y) * w + Math.floor(x);
          const value = gray[k];
          sum += interpolate(gray, w, x - 0.5, y - 0.5);
          peak = Math.max(peak, value);
          if (value >= 250) clipped++;
          if (Math.abs(value - gray[k + 1]) + Math.abs(value - gray[k + w]) > 55) sharp++;
        }
      }
      light += peak;
      if (clipped > samples * samples * 0.8) highlights++;
      const mean = sum / (samples * samples);
      ink.push((peak - mean) / Math.max(peak, 1));
      means.push(mean);
    }
  }
  light /= ink.length;
  // Uniformly white paper is common. Look for a localized blown-out patch.
  const glare = highlights >= 21 && light < 245;
  return {ink, means, light, glare, focused: sharp >= 110};
}

// Subtract the row and column means so matching text baselines and
// illumination gradients don't hide differences in the words themselves.
// Limit any single cell's contribution (e.g. a finger at one edge).
function detail(means: number[], light: number) {
  const rows = new Float32Array(grid);
  const cols = new Float32Array(grid);
  let average = 0;
  means.forEach((v, i) => {
    rows[Math.floor(i / grid)] += v / grid;
    cols[i % grid] += v / grid;
    average += v / means.length;
  });
  return means.map((v, i) => {
    const value = (v + average - rows[Math.floor(i / grid)] - cols[i % grid]) / Math.max(light, 1);
    return Math.min(0.04, Math.max(-0.04, value));
  });
}

export type Detection = NonNullable<ReturnType<typeof detect>>;

export function detect({sample, width, height}: Frame) {
  const {width: w, height: h} = sample;
  const gray = grayscale(sample);
  const points = boundary(gray, w, h);
  if (!points) return null;
  const corners = points.map(({x, y}) => ({x: (x * width) / w, y: (y * height) / h})) as Corners;
  const {ink, means, light, glare, focused} = inspect(gray, w, points);
  // Use the shorter opposing edge as a conservative estimate of detail
  // available across the entire page after perspective correction.
  const [top, right, bottom, left] = corners.map((p, i) => distance(p, corners[(i + 1) % 4]));
  const across = Math.round(Math.min(top, bottom));
  const down = Math.round(Math.min(left, right));
  const margin = Math.min(width, height) * 0.035;
  let hint = '';
  if (corners.some(({x, y}) => Math.min(x, y, width - x, height - y) < margin)) {
    hint = 'Move back to leave room around the edges';
  } else if (across < 0.65 * Math.max(top, bottom) || down < 0.65 * Math.max(left, right)) {
    hint = 'Face the page toward the camera';
  } else if (across * down < width * height * 0.16) {
    hint = 'Move closer';
  } else if (light < 115) {
    hint = 'Add more light';
  } else if (glare) {
    hint = 'Tilt away from glare';
  } else if (!focused) {
    hint = 'Check focus and text contrast';
  }
  const warn = !!hint || Math.min(across, down) < 1000;
  return {
    width,
    height,
    corners,
    across,
    down,
    ink,
    detail: detail(means, light),
    light,
    hint,
    warn,
  };
}

// Losing a line to a finger or a bad frame isn't removal. Look for the
// paper itself to disappear from most of its previous location.
export function analyze({frame, last}: {frame: Frame; last: Detection | null}) {
  const page = detect(frame);
  if (page || !last) return {page, clear: false};
  const {sample} = frame;
  const points = last.corners.map(({x, y}) => ({
    x: (x * sample.width) / last.width,
    y: (y * sample.height) / last.height,
  })) as Corners;
  // A dark hand can lower average brightness while most of the paper
  // is still visible. Require dimming across most of the previous area.
  const {light, means} = inspect(grayscale(sample), sample.width, points);
  const threshold = last.light * 0.8;
  const dim = means.filter((v) => v < threshold).length;
  return {page, clear: light < threshold && dim > means.length * 0.6};
}
