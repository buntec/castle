import {expect, test} from 'bun:test';
import {boundary, distance, grayscale, type Corners} from './boundary';
import {analyze, detect, type Detection} from './detection';
import {
  announceStatus,
  cancelAutomatic,
  Guide,
  guidanceCode,
  hintColors,
  searching,
  stateColors,
  unsaid,
  waiting,
  type Guidance,
} from './guidance';
import {hints, type HintCode} from './hints';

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

test('pausing Auto on Undo preserves a simultaneous manual exposure or countdown', () => {
  const page = detect(frame())!;
  expect(cancelAutomatic(page)).toBeNull();
  expect(cancelAutomatic(null)).toBeNull();
  expect(cancelAutomatic(0)).toBe(0);
  expect(cancelAutomatic(3)).toBe(3);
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
  const shortened = scene(portrait);
  for (let y = 100; y < 150; y++) {
    shortened.data.fill(220, (y * shortened.width + 142) * 4, (y * shortened.width + 230) * 4);
  }
  const updated = detect(frame(shortened))!;
  expect(hold(guide, updated, 2600).capture).toBe(true);
  expect(guide.accepts(updated, updated, 3400)).toBe(true);
  guide.last = updated;
  const blank = scene(portrait);
  blank.data.fill(72);
  const {page: missing, clear} = analyze({frame: frame(blank), last: updated});
  expect(missing).toBeNull();
  expect(clear).toBe(true);
  for (let t = 3600; t <= 4200; t += 200) guide.update(missing, clear, t);
  expect(hold(guide, updated, 4400).capture).toBe(true);
});

test('dark frames after a camera restart do not count as removing the last sheet', () => {
  const guide = new Guide();
  const page = detect(frame())!;
  guide.last = page;
  guide.restart(1000);
  for (let t = 1000; t < 2400; t += 200) guide.update(null, true, t);
  expect(hold(guide, page, 2400).capture).toBe(false);
  guide.restart(5000);
  for (let t = 5000; t <= 7200; t += 200) guide.update(null, true, t);
  expect(hold(guide, page, 7400).capture).toBe(true);
});

// A camera that hasn't settled its focus and exposure yet.
function unsettled(source: ReturnType<typeof frame>) {
  const {width: w, height: h, data} = source.sample;
  const soft = new Uint8ClampedArray(data);
  for (let y = 1; y < h - 1; y++) {
    for (let x = 1; x < w - 1; x++) {
      let sum = 0;
      for (const dy of [-1, 0, 1])
        for (const dx of [-1, 0, 1])
          sum += data[((y + dy) * w + x + dx) * 4] * (2 - Math.abs(dy)) * (2 - Math.abs(dx));
      soft.fill((sum / 16) * 1.3, (y * w + x) * 4, (y * w + x) * 4 + 3);
    }
  }
  return {...source, sample: {...source.sample, data: soft}};
}

test('a camera that is still settling does not make the last sheet look new', () => {
  const guide = new Guide();
  const page = detect(statementFrame(1))!;
  const blurred = detect(unsettled(statementFrame(1)))!;
  guide.last = page;
  // Without a restart, this view passes for another sheet.
  expect(hold(guide, blurred).capture).toBe(true);
  guide.restart(2000);
  for (let t = 2000; t < 3500; t += 100) {
    const {hint, capture} = guide.update(blurred, false, t);
    expect([hint, capture]).toEqual(['Hold still', false]);
  }
  expect(hold(guide, page, 3500).capture).toBe(false);
  // A different sheet only has to wait until then.
  const other = detect(statementFrame(5))!;
  guide.restart(5000);
  for (let t = 5000; t < 6500; t += 100) expect(guide.update(other, false, t).capture).toBe(false);
  expect(hold(guide, other, 6500).capture).toBe(true);
  // The first sheet doesn't wait.
  guide.last = null;
  guide.restart(8000);
  expect(hold(guide, page, 8000).capture).toBe(true);
});

test('the desktop gets a code for each kind of guidance and none before the first look', () => {
  const page = {...detect(frame())!, hint: '' as const, warn: false};
  const ready = {state: 'Ready', hint: '', page, capture: true} as const;
  expect(guidanceCode(waiting)).toBeNull();
  expect(guidanceCode(searching)).toBe('edges');
  expect(guidanceCode(ready)).toBe('ready');
  expect(guidanceCode({...ready, page: {...page, warn: true}})).toBe('small');
  expect(guidanceCode({...ready, hint: 'Remove or replace the page'})).toBe('replace');
  expect(guidanceCode({...ready, state: 'Adjust', hint: 'Hold still'})).toBe('still');
});

test('each hint has its color on the desktop', () => {
  const colors: Record<string, HintCode[]> = {
    success: ['ready', 'small', 'replace'],
    warning: ['still', 'back', 'face', 'closer', 'light', 'glare', 'focus'],
    secondary: ['edges', 'manual'],
    error: ['denied', 'missing', 'interrupted', 'insecure', 'unsupported'],
  };
  expect(Object.values(colors).flat().sort()).toEqual((Object.keys(hints) as HintCode[]).sort());
  for (const [color, codes] of Object.entries(colors))
    for (const code of codes) expect(hintColors[code]).toBe(`var(--color-text-${color})`);
});

test('live guidance has the same color on the desktop as on the phone', () => {
  const seen = new Set<HintCode>();
  const check = (guidance: Guidance) => {
    const code = guidanceCode(guidance)!;
    seen.add(code);
    expect([code, hintColors[code]]).toEqual([code, stateColors[guidance.state]]);
  };
  const page = {...detect(frame())!, hint: '' as const, warn: false};
  check(new Guide().update(null, true, 0));
  for (const code of ['back', 'face', 'closer', 'light', 'glare', 'focus'] as const)
    check(new Guide().update({...page, hint: hints[code]}, false, 0));
  const guide = new Guide();
  check(guide.update(page, false, 0));
  check(hold(guide, page));
  check(hold(new Guide(), {...page, warn: true}));
  guide.last = page;
  check(hold(guide, page));
  check({...searching, hint: hints.manual}); // As useGuidance fails.
  expect(seen.size).toBe(12);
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

test('a rejected exposure explains the problem and delays another automatic attempt', () => {
  const guide = new Guide();
  const page = detect(frame())!;
  expect(hold(guide, page).capture).toBe(true);
  expect(guide.accepts(page, {...page, hint: 'Add more light'}, 810)).toBe(false);
  guide.reset();
  for (let t = 900; t < 3300; t += 200) {
    const status = guide.update(page, false, t);
    expect(status.hint).toBe('Add more light');
    expect(status.capture).toBe(false);
  }
  expect(hold(guide, page, 3400).capture).toBe(true);
  expect(guide.accepts(page, detect(frame(scene(landscape))), 4200)).toBe(false);
  expect(guide.update(page, false, 4400).hint).toBe('Hold still');
  expect(guide.accepts(page, null, 7000)).toBe(false);
});

// Two pages of numbers with identical line lengths, spacing and margins.
// Render tiny 3 × 5 glyphs directly so Bun needs no browser or font files.
function statementFrame(seed: number, shift = 0, cover = 0) {
  const digits = [
    0o75557, 0o26227, 0o71747, 0o71717, 0o55711, 0o74717, 0o74757, 0o71111, 0o75757, 0o75717,
  ];
  const width = 448;
  const height = 252;
  const data = new Uint8ClampedArray(width * height * 4).fill(50);
  for (let y = 22; y < 230; y++) {
    const start = (y * width + 150 + shift) * 4;
    data.fill(230, start, start + 148 * 4);
  }
  for (let y = 40; y < 210; y += 8) {
    for (let x = 164; x < 284; x += 4) {
      seed = (seed * 16807) % 2147483647;
      const glyph = digits[Math.floor((seed / 2147483647) * 10)];
      for (let i = 0; i < 15; i++) {
        if (!(glyph & (1 << i))) continue;
        const k = ((y + 4 - Math.floor(i / 3)) * width + x + shift + 2 - (i % 3)) * 4;
        data.fill(120, k, k + 3);
      }
    }
  }
  if (cover) {
    for (let y = 0; y < 125; y++) {
      for (let x = 150; x < 298; x++) {
        if (Math.hypot(x - 224, y + 37) < cover)
          data.fill(50, (y * width + x) * 4, (y * width + x) * 4 + 3);
      }
    }
  }
  return frame({width, height, data});
}

function statement(seed: number, shift = 0) {
  return detect(statementFrame(seed, shift))!;
}

test('a curved obstruction across the top cannot substitute for a page edge', () => {
  for (const radius of [80, 90, 100, 120, 130, 140, 148]) {
    const page = detect(statementFrame(1, 0, radius));
    expect(page === null || !!page.hint).toBe(true);
  }
});

test('a second statement with new text in the same layout needs no removal', () => {
  const guide = new Guide();
  guide.last = statement(1);
  expect(hold(guide, statement(1, 15)).capture).toBe(false);
  for (let seed = 2; seed <= 7; seed++) {
    const next = statement(seed, 15);
    expect(hold(guide, next, seed * 1000).capture).toBe(true);
    expect(guide.accepts(next, next, seed * 1000 + 800)).toBe(true);
  }
  expect(guide.accepts(statement(2, 15), guide.last, 7900)).toBe(false);
});

test('only stable guidance is announced and capture feedback is immediate', async () => {
  const messages: string[] = [];
  const speak = (value: string) => messages.push(value);
  const cancel = announceStatus('Adjust · Hold still', false, speak);
  expect(messages).toEqual([]);
  cancel!();
  announceStatus('Captured page 1', true, speak);
  expect(messages).toEqual(['Captured page 1']);
  await new Promise<void>((resolve) => {
    announceStatus('Ready', false, (text) => {
      speak(text);
      resolve();
    });
  });
  expect(messages).toEqual(['Captured page 1', 'Ready']);
});

test('each outcome is said once while it stays on screen', () => {
  const said = new Set<string>();
  const say = (shown: string[], ready = shown) => unsaid(said, shown, ready);
  // Both arrive during a shot and wait for it to end.
  expect(say(['Received 1', 'No outline'], [])).toBe('');
  expect(say(['Received 1', 'No outline'])).toBe('Received 1 · No outline');
  // The next page replaces the first outcome. The other still shows.
  expect(say(['No outline'], [])).toBe('');
  expect(say(['Received 2', 'No outline'])).toBe('Received 2');
  // Clearing one doesn't bring back the other.
  expect(say(['Received 2'])).toBe('');
  expect(say(['Received 2', 'No outline'])).toBe('No outline');
  expect(say([''])).toBe('');
  expect(say(['Received 2'])).toBe('Received 2');
});

// Render a sheet with repeated high-contrast rows. Shorten its top edge
// by the given fraction and project the print with the same perspective.
function patternedSheet(tilt: number, degrees: number) {
  const width = 448;
  const height = 336;
  const data = new Uint8ClampedArray(width * height * 4);
  const angle = (degrees * Math.PI) / 180;
  for (let i = 0; i < width * height; i++) {
    const x = (i % width) - width / 2;
    const y = Math.floor(i / width) - height / 2;
    const v = Math.sin(angle) * x + Math.cos(angle) * y + 118;
    const scale = 1 - tilt + (tilt * v) / 236;
    const across = (Math.cos(angle) * x - Math.sin(angle) * y) / scale;
    const down = v / scale - 118;
    if (Math.abs(across) >= 79 || Math.abs(down) >= 118) continue;
    const print =
      Math.abs(across) < 65 &&
      Math.abs(down) < 94 &&
      (down + 200) % 9 < 2 &&
      (across + 100) % 25 < 21;
    data.fill(print ? 48 : 215, i * 4, i * 4 + 3);
  }
  return detect(frame({width, height, data}))!;
}

test('small rotations of high-contrast rows do not change the layout', () => {
  const guide = new Guide();
  guide.last = patternedSheet(0, 0);
  for (const angle of [1, 3, 7, 12, 33]) {
    const page = patternedSheet(0, angle);
    expect(page.hint).toBe('');
    expect(guide.accepts(page, page, 0)).toBe(false);
  }
});

test('tilting a captured sheet does not turn the print into a new page', () => {
  const guide = new Guide();
  guide.last = patternedSheet(0, 0);
  for (const tilt of [0.12, 0.18, 0.24]) {
    const page = patternedSheet(tilt, 0);
    for (const [i, p] of page.corners.entries()) {
      const q = page.corners[(i + 1) % 4];
      const r = page.corners[(i + 2) % 4];
      expect(p.x >= 0 && p.x <= page.width && p.y >= 0 && p.y <= page.height).toBe(true);
      expect((q.x - p.x) * (r.y - p.y) > (q.y - p.y) * (r.x - p.x)).toBe(true);
    }
    expect(page.hint).toBe('');
    expect(guide.accepts(page, page, 0)).toBe(false);
  }
});

test('a dark obstruction over part of the sheet does not count as removal', () => {
  const last = statement(1);
  const result = analyze({frame: statementFrame(1, 0, 148), last});
  expect(result.page).toBeNull();
  expect(result.clear).toBe(false);
});
