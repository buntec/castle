import {expect, test} from 'bun:test';
import {boundary, distance, grayscale, type Corners} from './boundary';
import {analyze, detect, type Detection} from './detection';
import {Guide} from './guidance';

const portrait: Corners = [
  {x: 132, y: 16},
  {x: 302, y: 47},
  {x: 265, y: 256},
  {x: 93, y: 225},
];
const landscape: Corners = [
  {x: 56, y: 77},
  {x: 312, y: 14},
  {x: 365, y: 193},
  {x: 88, y: 257},
];

function scene(points: Corners, hand = false) {
  const width = 420;
  const height = 270;
  const data = new Uint8ClampedArray(width * height * 4);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const page = points.every((p, i) => {
        const q = points[(i + 1) % 4];
        return (q.x - p.x) * (y - p.y) >= (q.y - p.y) * (x - p.x);
      });
      let level = 51;
      if (page) {
        level = 204 + x / 12;
        if (x > 142 && x < 253 && y > 66 && y < 206 && y % 10 < 2) level = 40;
      }
      if (hand && Math.hypot(x - 85, y - 166) < 36) level = 149;
      level += ((x * 17 + y * 23) % 9) - 4;
      data.fill(level, (y * width + x) * 4, (y * width + x) * 4 + 3);
    }
  }
  return {data, width, height};
}

test('locate tilted sheets with noise, text and partial occlusion', () => {
  for (const points of [portrait, landscape]) {
    for (const hand of [false, true]) {
      const frame = scene(points, hand);
      const detected = boundary(grayscale(frame), frame.width, frame.height);
      expect(detected !== null).toBe(true);
      points.forEach((p, i) => expect(distance(p, detected![i])).toBeLessThanOrEqual(5));
    }
  }
});

function frame(sample = scene(portrait), scale = 7) {
  return {sample, width: sample.width * scale, height: sample.height * scale};
}

function hold(guide: Guide, page: Detection, start = 0) {
  for (let i = 0; i < 4; i++)
    expect(guide.update(page, false, start + 200 * i).capture).toBe(false);
  return guide.update(page, false, start + 800);
}

test('quality and OCR warnings use the sheet in original pixels', () => {
  const page = detect(frame())!;
  expect(page.hint).toBe('');
  expect(page.warn).toBe(false);
  expect(page.across < page.down).toBe(true);
  expect(distance(page.corners[0], {x: 132 * 7, y: 16 * 7})).toBeLessThanOrEqual(20);
  const small = detect(frame(scene(landscape), 2))!;
  expect(small.warn).toBe(true);
  expect(small.across > small.down).toBe(true);
  const dark = scene(portrait);
  dark.data = dark.data.map((value) => value * 0.42);
  expect(detect(frame(dark))!.hint).toBe('Add more light');
  const glare = scene(portrait);
  for (let y = 75; y < 130; y++)
    glare.data.fill(255, (y * glare.width + 145) * 4, (y * glare.width + 204) * 4);
  expect(detect(frame(glare))!.hint).toBe('Tilt away from glare');
  const blurred = scene(portrait);
  blurred.data = blurred.data.map((_, i, source) => {
    let sum = 0;
    for (let j = -4; j <= 4; j++) sum += source[i + 4 * blurred.width * j] ?? 0;
    return sum / 9;
  });
  expect(detect(frame(blurred))!.hint).toBe('Check focus and text contrast');
  const nearEdge = portrait.map(({x, y}) => ({x, y: y - 10})) as Corners;
  expect(detect(frame(scene(nearEdge)))!.hint).toBe('Move back to leave room around the edges');
});

test('motion, missing samples, quality and pauses restart the steady interval', () => {
  const guide = new Guide();
  const page = detect(frame())!;
  const moved = detect(frame(scene(landscape)))!;
  for (let i = 0; i < 10; i++) {
    expect(guide.update(i % 2 ? page : moved, false, i * 200).hint).toBe('Hold still');
  }
  expect(guide.update(page, false, 2500).capture).toBe(false);
  guide.update({...page, hint: 'Add more light'}, false, 2700);
  guide.update(page, false, 2900);
  guide.update(page, false, 3300);
  guide.reset();
  expect(hold(guide, page, 3700).capture).toBe(true);
});

test('hands, brief loss and pauses do not rearm, changed print or sustained removal does', () => {
  const guide = new Guide();
  const page = detect(frame())!;
  guide.last = page;
  guide.reset();
  const hand = detect(frame(scene(portrait, true)))!;
  expect(hold(guide, hand).capture).toBe(false);
  // The sheet remains bright even if a hand hides an entire edge.
  const covered = scene(portrait);
  for (let y = 0; y < covered.height; y++) {
    covered.data.fill(150, y * covered.width * 4, (y * covered.width + 142) * 4);
  }
  expect(analyze({frame: frame(covered), last: page}).clear).toBe(false);
  guide.update(null, true, 1000);
  guide.update(null, true, 1200);
  guide.update(null, false, 1400);
  expect(hold(guide, page, 1600).capture).toBe(false);
  const similar = scene(portrait);
  for (let y = 100; y < 150; y++) {
    similar.data.fill(220, (y * similar.width + 142) * 4, (y * similar.width + 230) * 4);
  }
  const updated = detect(frame(similar))!;
  expect(hold(guide, updated, 2600).capture).toBe(true);
  expect(guide.accepts(updated, updated)).toBe(true);
  expect(guide.accepts(updated, page)).toBe(false);
  expect(guide.accepts(updated, null)).toBe(false);
  guide.last = updated;
  const blank = scene(portrait);
  blank.data.fill(72);
  const {page: missing, clear} = analyze({frame: frame(blank), last: updated});
  expect(missing).toBeNull();
  expect(clear).toBe(true);
  for (let t = 3600; t <= 4200; t += 200) guide.update(missing, clear, t);
  expect(hold(guide, updated, 4400).capture).toBe(true);
});

test('rotating the camera with the same sheet in view does not capture again', () => {
  const guide = new Guide();
  const sample = scene(landscape);
  guide.last = detect(frame(sample));
  const {width, height, data} = sample;
  const rotated = new Uint8ClampedArray(data.length);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const index = 4 * (x * height + height - 1 - y);
      rotated.fill(data[4 * (y * width + x)], index, index + 3);
    }
  }
  const page = detect(frame({width: height, height: width, data: rotated}))!;
  const status = hold(guide, page);
  expect(status.state).toBe('Ready');
  expect(status.capture).toBe(false);
});
