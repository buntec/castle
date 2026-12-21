import type {Raster} from './geometry';
import type {Edits} from './pages';

function paperLevel(hist: Uint32Array, channel: number, samples: number) {
  let n = samples * 0.2;
  let level = 255;
  while (hist[channel * 256 + level] < n) n -= hist[channel * 256 + level--];
  return level;
}

// Sample the whole page first. Judge ink relative to the light falling on
// the sheet, so warm indoor lighting doesn't disqualify the paper itself.
function paperWhite({width, height, data}: Raster) {
  const hist = new Uint32Array(3 * 256);
  const step = Math.ceil(Math.max(width, height) / 256);
  let samples = 0;
  for (let y = 0; y < height; y += step) {
    for (let x = 0; x < width; x += step) {
      const p = 4 * (y * width + x);
      const high = Math.max(data[p], data[p + 1], data[p + 2]);
      const low = Math.min(data[p], data[p + 1], data[p + 2]);
      if (!data[p + 3] || high < 85 || low < high * 0.45) continue;
      for (let k = 0; k < 3; k++) hist[k * 256 + data[p + k]]++;
      samples++;
    }
  }
  return [0, 1, 2].map((k) => paperLevel(hist, k, samples));
}

function adjacent(cell: number, cols: number, rows: number) {
  const neighbours: number[] = [];
  if (cell >= cols) neighbours.push(cell - cols);
  if (cell < cols * (rows - 1)) neighbours.push(cell + cols);
  if (cell % cols) neighbours.push(cell - 1);
  if (cell % cols < cols - 1) neighbours.push(cell + 1);
  return neighbours;
}

// A muted stamp or filled box can cover whole tiles. Keep broad areas of
// paper connected through gradual lighting changes, and fill isolated
// patches from their surroundings just like saturated ink.
function paperRegions(grid: Float32Array, cols: number, rows: number, samples: number[]) {
  const seen = new Uint8Array(cols * rows);
  const paper: number[] = [];
  const patches: number[] = [];
  for (const start of samples) {
    if (seen[start]) continue;
    seen[start] = 1;
    const region = [start];
    for (let i = 0; i < region.length; i++) {
      const cell = region[i];
      for (const next of adjacent(cell, cols, rows)) {
        if (seen[next] || !grid[3 * next]) continue;
        let change = 0;
        for (let k = 0; k < 3; k++) {
          change = Math.max(change, Math.abs(grid[3 * next + k] - grid[3 * cell + k]));
        }
        if (change > 32) continue;
        seen[next] = 1;
        region.push(next);
      }
    }
    // Keep narrow shadows spanning the width or height of the page.
    const spans =
      (region.some((c) => c < cols) && region.some((c) => c >= cols * (rows - 1))) ||
      (region.some((c) => c % cols === 0) && region.some((c) => c % cols === cols - 1));
    if (spans || region.length >= samples.length * 0.15) paper.push(...region);
    else patches.push(...region);
  }
  if (!paper.length) return samples;
  for (const cell of patches) grid.fill(0, 3 * cell, 3 * cell + 3);
  return paper;
}

// Estimate paper from the light part of each tile, ignoring dark ink and
// isolated highlights. Smoothly interpolate between tile centres to avoid seams.
function paperGrid(image: Raster) {
  const {width, height, data} = image;
  const [red, green, blue] = paperWhite(image);
  const tile = Math.max(24, Math.ceil(Math.max(width, height) / 36));
  const cols = Math.ceil(width / tile),
    rows = Math.ceil(height / tile);
  const grid = new Float32Array(cols * rows * 3);
  const hist = new Uint32Array(3 * 256);
  const candidates: number[] = [];
  for (let y = 0; y < rows; y++) {
    for (let x = 0; x < cols; x++) {
      const left = Math.floor((x * width) / cols),
        right = Math.floor(((x + 1) * width) / cols);
      const top = Math.floor((y * height) / rows),
        bottom = Math.floor(((y + 1) * height) / rows);
      hist.fill(0);
      let samples = 0;
      for (let j = top; j < bottom; j++) {
        for (let i = left; i < right; i++) {
          const p = 4 * (j * width + i);
          // Exclude deskew padding, dark ink and saturated stamps.
          if (!data[p + 3] || Math.max(data[p], data[p + 1], data[p + 2]) < 85) continue;
          const r = data[p] / red,
            g = data[p + 1] / green,
            b = data[p + 2] / blue;
          if (Math.min(r, g, b) < Math.max(r, g, b) * 0.55) continue;
          for (let k = 0; k < 3; k++) hist[k * 256 + data[p + k]]++;
          samples++;
        }
      }
      if (samples < (right - left) * (bottom - top) * 0.05) continue;
      const cell = y * cols + x;
      candidates.push(cell);
      for (let k = 0; k < 3; k++) {
        grid[cell * 3 + k] = paperLevel(hist, k, samples);
      }
    }
  }
  // Extend the nearest paper estimates into empty tiles so interpolation
  // doesn't cast shadows or coloured halos back onto the page.
  const known = paperRegions(grid, cols, rows, candidates);
  if (!known.length) grid.fill(245);
  for (let i = 0; i < known.length; i++) {
    const cell = known[i];
    for (const next of adjacent(cell, cols, rows)) {
      if (grid[3 * next] !== 0) continue;
      for (let k = 0; k < 3; k++) grid[3 * next + k] = grid[3 * cell + k];
      known.push(next);
    }
  }
  return {cols, rows, grid};
}

export function enhance(image: Raster, edits: Edits) {
  const {width, height, data} = image;
  const {preset, brightness, contrast} = edits;
  if (preset === 'original') return;
  const {grid, cols, rows} = paperGrid(image);
  const document = preset !== 'colour';
  const mono = preset === 'grayscale' || preset === 'bw';
  const gain = (document ? 1.18 : 1) * 2 ** (contrast / 100);
  const luma = new Uint8ClampedArray(width * height);
  for (let y = 0; y < height; y++) {
    const v = Math.max(0, Math.min(rows - 1, ((y + 0.5) * rows) / height - 0.5));
    const iy = Math.floor(v),
      dy = v - iy;
    const next = iy + 1 < rows ? cols * 3 : 0;
    for (let x = 0; x < width; x++) {
      const u = Math.max(0, Math.min(cols - 1, ((x + 0.5) * cols) / width - 0.5));
      const ix = Math.floor(u),
        dx = u - ix;
      const a = (iy * cols + ix) * 3;
      const b = ix + 1 < cols ? a + 3 : a;
      const i = (y * width + x) * 4;
      if (!data[i + 3]) {
        data[i + 3] = luma[i / 4] = 255;
        continue;
      }
      for (let k = 0; k < 3; k++) {
        const paper =
          (1 - dy) * ((1 - dx) * grid[a + k] + dx * grid[b + k]) +
          dy * ((1 - dx) * grid[a + next + k] + dx * grid[b + next + k]);
        const value = data[i + k];
        const balanced = document ? (value * 237) / paper : value * (0.6 + (0.4 * 245) / paper);
        data[i + k] = (balanced - 128) * gain + 128 + brightness * 1.28;
      }
      luma[i / 4] = data[i] * 0.299 + data[i + 1] * 0.587 + data[i + 2] * 0.114;
    }
  }

  // Smooth small deviations in flat areas. Sharpen only clear edges, using
  // a single luminance correction to avoid coloured fringes on fine print.
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const i = y * width + x;
      const neighbours =
        (luma[x ? i - 1 : i] +
          luma[x + 1 < width ? i + 1 : i] +
          luma[y ? i - width : i] +
          luma[y + 1 < height ? i + width : i]) /
        4;
      const delta = luma[i] - neighbours;
      const change =
        Math.abs(delta) < 12
          ? -delta * 0.65
          : Math.max(-24, Math.min(24, delta * (document ? 0.42 : 0.18)));
      for (let k = 0; k < 3; k++) data[i * 4 + k] = (mono ? luma[i] : data[i * 4 + k]) + change;
    }
  }
  if (preset === 'bw') threshold(image, luma);
}

// Sliding box mean, with a floor to keep solid ink black. Reuse the
// luminance buffer for sharpened values so thresholding is order independent.
function threshold({width, height, data}: Raster, gray: Uint8ClampedArray) {
  for (let i = 0; i < gray.length; i++) gray[i] = data[i * 4];
  const r = Math.max(8, Math.round(Math.max(width, height) / 100));
  const sums = new Uint32Array(width);
  for (let y = -r; y < height; y++) {
    for (let x = 0; x < width; x++) {
      if (y + r < height) sums[x] += gray[(y + r) * width + x];
      if (y > r) sums[x] -= gray[(y - r - 1) * width + x];
    }
    if (y < 0) continue;
    const h = Math.min(y + r + 1, height) - Math.max(y - r, 0);
    let sum = 0;
    for (let x = -r; x < width; x++) {
      if (x + r < width) sum += sums[x + r];
      if (x > r) sum -= sums[x - r - 1];
      if (x < 0) continue;
      const w = Math.min(x + r + 1, width) - Math.max(x - r, 0);
      const i = 4 * (y * width + x);
      const level = Math.max(115, (sum / (w * h)) * 0.91);
      data[i] = data[i + 1] = data[i + 2] = data[i] < level ? 0 : 255;
    }
  }
}
