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

// Compare print in page-relative cells, ignoring the margins where people
// hold the sheet. Local contrast survives exposure changes better than RGB.
export const grid = 12;

function inspect(gray: Uint8Array, w: number, [a, b, c, d]: Corners) {
  const ink: number[] = [];
  let light = 0;
  let highlights = 0;
  let sharp = 0;
  for (let row = 0; row < grid; row++) {
    for (let col = 0; col < grid; col++) {
      let sum = 0;
      let peak = 0;
      let clipped = 0;
      for (let j = 0; j < 10; j++) {
        const v = 0.1 + (0.8 * (row + (j + 0.5) / 10)) / grid;
        const left = a.x + v * (d.x - a.x);
        const top = a.y + v * (d.y - a.y);
        for (let i = 0; i < 10; i++) {
          const u = 0.1 + (0.8 * (col + (i + 0.5) / 10)) / grid;
          const x = left + u * (b.x + v * (c.x - b.x) - left);
          const y = top + u * (b.y + v * (c.y - b.y) - top);
          const k = Math.floor(y) * w + Math.floor(x);
          const value = gray[k];
          sum += value;
          peak = Math.max(peak, value);
          if (value >= 250) clipped++;
          if (Math.abs(value - gray[k + 1]) + Math.abs(value - gray[k + w]) > 55) sharp++;
        }
      }
      light += peak;
      if (clipped > 80) highlights++;
      ink.push((peak - sum / 100) / Math.max(peak, 1));
    }
  }
  light /= ink.length;
  // Uniformly white paper is common. Look for a localized blown-out patch.
  const glare = highlights >= 3 && light < 245;
  return {ink, light, glare, focused: sharp >= 24};
}

export type Detection = NonNullable<ReturnType<typeof detect>>;

export function detect({sample, width, height}: Frame) {
  const {width: w, height: h} = sample;
  const gray = grayscale(sample);
  const points = boundary(gray, w, h);
  if (!points) return null;
  const corners = points.map(({x, y}) => ({x: (x * width) / w, y: (y * height) / h})) as Corners;
  const {ink, light, glare, focused} = inspect(gray, w, points);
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
  return {width, height, corners, across, down, ink, light, hint, warn};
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
  const {light} = inspect(grayscale(sample), sample.width, points);
  return {page, clear: light < last.light * 0.8};
}
