import type {Raster} from './geometry';
import type {Edits} from './pages';

// Look for text baselines in the rectified sample. Project dark strokes
// onto rows at candidate slopes. A sharp row profile indicates aligned text.
export function orientation({width, height, data}: Raster) {
  const unchanged = {rotation: 0 as Edits['rotation'], skew: 0};
  const gray = new Uint8Array(width * height);
  for (let i = 0; i < gray.length; i++) {
    gray[i] = (data[4 * i] + 2 * data[4 * i + 1] + data[4 * i + 2]) >> 2;
  }
  const xs = new Uint16Array(gray.length);
  const ys = new Uint16Array(gray.length);
  let count = 0;
  const r = 5;
  for (let y = r; y < height - r; y++) {
    for (let x = r; x < width - r; x++) {
      const i = y * width + x;
      const paper = Math.max(gray[i - r], gray[i + r], gray[i - r * width], gray[i + r * width]);
      if (gray[i] < paper * 0.74 && paper > 90) {
        xs[count] = x;
        ys[count++] = y;
      }
    }
  }
  if (count < 100 || count > gray.length * 0.35) return unchanged;

  const pad = Math.ceil(Math.max(width, height) * 0.2);
  const bins = new Float64Array(Math.max(width, height) + 2 * pad);
  function measure(vertical: boolean, degrees: number) {
    const slope = Math.tan((degrees * Math.PI) / 180);
    bins.fill(0);
    const step = Math.max(1, Math.ceil(count / 80000));
    for (let i = 0; i < count; i += step) {
      // Vertical text is first turned 90 degrees clockwise.
      const row = vertical ? xs[i] - slope * ys[i] : ys[i] + slope * xs[i];
      const index = Math.floor(row);
      const fraction = row - index;
      bins[index + pad] += 1 - fraction;
      bins[index + pad + 1] += fraction;
    }
    let top = 0,
      bottom = 0,
      peak = 0;
    for (let i = 2; i < bins.length; i++) {
      const change = bins[i] - bins[i - 2];
      const energy = change * change;
      if (change > 0) top += energy;
      else bottom += energy;
      peak = Math.max(peak, energy);
    }
    return {degrees, score: top + bottom, top, bottom, peak};
  }
  function best(vertical: boolean) {
    let winner = measure(vertical, 0);
    for (let d = -10; d <= 10; d += 0.5) {
      const candidate = measure(vertical, d);
      if (candidate.score > winner.score) winner = candidate;
    }
    const coarse = winner.degrees;
    for (let i = -4; i <= 4; i++) {
      const candidate = measure(vertical, coarse + i / 10);
      if (candidate.score > winner.score) winner = candidate;
    }
    return winner;
  }
  const across = best(false),
    down = best(true);
  const vertical = down.score > across.score;
  const line = vertical ? down : across;
  // Ignore weak evidence, a single strong edge, or equally strong grid axes.
  if (line.score < 6 * line.peak || line.score < 1.4 * Math.min(across.score, down.score)) {
    return unchanged;
  }
  // In mixed-case Latin text more strokes end at the baseline than start
  // at the x-height (ascenders are more common than descenders).
  // With weak baseline evidence, look for a consistent left margin.
  // Measure the spread of both margins, ignoring isolated marks.
  let inverted = line.top > line.bottom;
  if (Math.abs(line.top - line.bottom) < 0.12 * line.score) {
    const first = new Float64Array(bins.length).fill(Infinity);
    const last = new Float64Array(bins.length).fill(-Infinity);
    const slope = Math.tan((line.degrees * Math.PI) / 180);
    for (let i = 0; i < count; i++) {
      const along = vertical ? -ys[i] : xs[i];
      const row = Math.round((vertical ? xs[i] : ys[i]) + slope * along) + pad;
      first[row] = Math.min(first[row], along);
      last[row] = Math.max(last[row], along);
    }
    const starts: number[] = [],
      ends: number[] = [];
    for (let i = 0; i < bins.length; i++) {
      if (!Number.isFinite(first[i])) continue;
      let start = first[i],
        end = last[i];
      while (Number.isFinite(first[++i])) {
        start = Math.min(start, first[i]);
        end = Math.max(end, last[i]);
      }
      if (end - start > Math.min(width, height) * 0.15) {
        starts.push(start);
        ends.push(end);
      }
    }
    function spread(values: number[]) {
      values.sort((a, b) => a - b);
      return values[Math.floor(values.length * 0.9)] - values[Math.floor(values.length * 0.1)];
    }
    const left = spread(starts),
      right = spread(ends);
    if (starts.length >= 4 && left > right * 2 + 5) inverted = true;
    else if (starts.length >= 4 && right > left * 2 + 5) inverted = false;
    else inverted = line.top > line.bottom * 1.12;
  }
  const rotation: Edits['rotation'] = vertical ? (inverted ? 270 : 90) : inverted ? 180 : 0;
  return {rotation, skew: line.degrees};
}
