import {expect, test} from 'bun:test';
import {
  contain,
  editableCorners,
  frame,
  inverse,
  layout,
  project,
  rectify,
  validCorners,
  warp,
  type Corners,
  type Raster,
} from './geometry';
import {enhance} from './enhance';
import {orientation} from './orientation';
import {MAX_PIXELS, type Edits} from './pages';
import {processImage} from './process';
import {renderPage} from './render';

const defaults: Edits = {
  preset: 'document',
  corners: null,
  rotation: 0,
  contrast: 0,
  brightness: 0,
};

function paper(width: number, height: number): Raster {
  return {width, height, data: new Uint8ClampedArray(width * height * 4).fill(255)};
}

function pixel(image: Raster, x: number, y: number) {
  const i = 4 * (y * image.width + x);
  return Array.from(image.data.slice(i, i + 3));
}

test('contain handles letterboxing and mirror only at display time', () => {
  const source = {width: 1600, height: 900};
  const view = {width: 400, height: 600};
  for (const mirror of [true, false]) {
    const matrix = contain(source, view, mirror);
    const point = {x: 120, y: 150};
    const display = project(matrix, point);
    expect(display).toEqual({x: mirror ? 370 : 30, y: 225});
    expect(project(inverse(matrix), display)).toEqual(point);
  }
});

test('keystone and quarter turns use the same editable full-resolution coordinates', () => {
  const source = {width: 3840, height: 2160};
  const corners: Corners = [
    {x: 300, y: 50},
    {x: 3500, y: 200},
    {x: 3200, y: 2000},
    {x: 50, y: 2100},
  ];
  const page = rectify(source, corners);
  expect(page.width).toBe(Math.round(Math.hypot(3200, 150)));
  for (const turn of [0, 1, 2, 3]) {
    const target = layout(page, turn * 90);
    const output = frame(target);
    for (let i = 0; i < 4; i++) {
      const original = project(target.toSource, output[(i + turn) % 4]);
      expect(Math.hypot(original.x - corners[i].x, original.y - corners[i].y)).toBeLessThanOrEqual(
        1e-6,
      );
    }
  }
  const tilted = layout(page, -7.3);
  for (const corner of corners) {
    const p = project(inverse(tilted.toSource), corner);
    expect(p.x >= 0 && p.x <= tilted.width && p.y >= 0 && p.y <= tilted.height).toBe(true);
  }
  const large = layout(rectify({width: 4000, height: 4000}, null), 10);
  expect(large.width * large.height).toBeLessThanOrEqual(MAX_PIXELS);
});

test('bad crops cannot fold the page or sample outside the frame', () => {
  const source = paper(120, 80);
  const [a, b, c, d] = frame(source);
  for (const corners of [
    [a, c, b, d],
    [a, b, a, d],
    [a, b, {x: 5, y: 5}, d],
    [a, b, {x: 130, y: 80}, d],
  ] as Corners[]) {
    expect(validCorners(source, corners)).toBe(false);
  }
});

test('warp maps pixel centres including the last row, without scaling away fine strokes', () => {
  const source = paper(2000, 400);
  source.data.set([33, 55, 99], 4 * (399 * 2000 + 1999));
  const page = rectify(source, null);
  const turned = warp(source, layout(page, 90));
  expect([turned.width, turned.height]).toEqual([400, 2000]);
  expect(pixel(turned, 0, 1999)).toEqual([33, 55, 99]);
  const crop = rectify(source, [
    {x: 100, y: 100},
    {x: 2000, y: 100},
    {x: 2000, y: 400},
    {x: 100, y: 400},
  ]);
  expect(pixel(warp(source, layout(crop, 0)), 1899, 299)).toEqual([33, 55, 99]);
});

// Synthetic text with one-pixel stems, varied line lengths and ascenders.
function statement() {
  const source = paper(520, 390);
  for (let line = 0; line < 14; line++) {
    const baseline = 30 + line * 24;
    for (let i = 0; i < 63 - ((line * 13) % 23); i++) {
      const left = 25 + i * 7 + (line % 3);
      for (let y = 0; y < ((i + line) % 4 === 0 ? 12 : 8); y++) {
        for (const x of y === 0 || y === 7 ? [0, 1, 2, 3, 4] : [0, 4]) {
          source.data.set([36, 36, 36], 4 * ((baseline - y) * source.width + left + x));
        }
      }
    }
  }
  return source;
}

test('automatic upright and residual deskew work together in every quadrant', () => {
  const source = statement();
  for (const turn of [0, 90, 180, 270]) {
    const tilted = warp(source, layout(rectify(source, null), turn + 3.5));
    const result = processImage(tilted, defaults);
    expect(result.rotation).toBe((360 - turn) % 360);
    expect(Math.abs(result.skew + 3.5)).toBeLessThanOrEqual(0.2);
    expect(orientation(result.image)).toEqual({rotation: 0, skew: 0});
  }
  expect(orientation(paper(520, 390))).toEqual({rotation: 0, skew: 0});
});

test('manual overrides are absolute and Original bypasses even a saved crop and rotation', async () => {
  const source = statement();
  const upsideDown = warp(source, layout(rectify(source, null), 180));
  const edits: Edits = {...defaults, autoRotate: false, deskew: false};
  expect(processImage(upsideDown, edits).rotation).toBe(0);
  expect(processImage(upsideDown, {...edits, rotation: 90}).rotation).toBe(90);
  const untouched: Edits = {
    ...defaults,
    preset: 'original',
    rotation: 270,
    brightness: 40,
    contrast: -20,
    corners: frame({width: 70, height: 70}),
  };
  expect(processImage(source, untouched).image).toBe(source);
  const original = new Blob(['original bytes']);
  const result = await renderPage(
    {...source, original, edits: untouched},
    new AbortController().signal,
  );
  expect(result.blob).toBe(original);
});

test('Document flattens a cool shadow gradient, keeps stamps and leaves the source intact', () => {
  const source = paper(720, 240);
  for (let y = 0; y < 240; y++) {
    for (let x = 0; x < 720; x++) {
      const intensity = 115 + x / 6;
      source.data.set([intensity * 0.85, intensity * 0.95, intensity], 4 * (y * 720 + x));
    }
  }
  for (let x = 10; x < 700; x++) {
    source.data.set([160, 24, 30], 4 * (80 * 720 + x));
    source.data.set([22, 50, 160], 4 * (90 * 720 + x));
  }
  const before = source.data.slice();
  const {image} = processImage(source, {...defaults, autoRotate: false, deskew: false});
  const colour = processImage(source, {
    ...defaults,
    preset: 'colour',
    autoRotate: false,
    deskew: false,
  }).image;
  for (const x of [20, 180, 310, 680]) {
    expect(Math.min(...pixel(image, x, 40)) >= 245).toBe(true);
    for (const preset of [image, colour]) {
      const red = pixel(preset, x, 80),
        blue = pixel(preset, x, 90);
      expect(red[0] - red[2] > 75 && blue[2] - blue[0] > 75).toBe(true);
    }
  }
  expect(pixel(colour, 20, 40)[0] < pixel(image, 20, 40)[0]).toBe(true);
  expect(source.data).toEqual(before);
});

test('adaptive threshold resolves faint one-pixel print on both sides of a shadow', () => {
  const source = paper(240, 120);
  for (let y = 0; y < 120; y++) {
    for (let x = 0; x < 240; x++) {
      const value = (x < 120 ? 130 : 240) * (y === 60 ? 0.78 : 1);
      source.data.set([value, value, value], 4 * (y * 240 + x));
    }
  }
  const options = {...defaults, autoRotate: false, deskew: false};
  const bw = processImage(source, {...options, preset: 'bw'}).image;
  const gray = processImage(source, {...options, preset: 'grayscale'}).image;
  for (const x of [25, 185]) {
    expect(pixel(bw, x, 60)).toEqual([0, 0, 0]);
    expect(pixel(bw, x, 61)).toEqual([255, 255, 255]);
    const [r, g, b] = pixel(gray, x, 60);
    expect(r === g && g === b && r > 0 && r < 220).toBe(true);
  }
  expect(bw.data.every((v) => v === 0 || v === 255)).toBe(true);
});

test('solid stamps and deskew padding do not discolour neighbouring paper', () => {
  const source = paper(720, 480);
  for (let i = 0; i < source.data.length; i += 4) source.data.set([125, 140, 150], i);
  for (let y = 140; y < 260; y++) {
    for (let x = 120; x < 300; x++) source.data.set([200, 10, 20], 4 * (y * 720 + x));
  }
  const target = layout(rectify(source, null), 7);
  const rotated = warp(source, target);
  enhance(rotated, defaults);
  let minimum = 255;
  for (let y = 0; y < rotated.height; y++) {
    for (let x = 0; x < rotated.width; x++) {
      const p = project(target.toSource, {x: x + 0.5, y: y + 0.5});
      if (p.x > 117 && p.x < 303 && p.y > 137 && p.y < 263) continue;
      const i = 4 * (y * rotated.width + x);
      for (let k = 0; k < 4; k++) minimum = Math.min(minimum, rotated.data[i + k]);
    }
  }
  expect(minimum >= 245).toBe(true);
});

test('small noise is smoothed while print edges gain contrast', () => {
  const source = paper(80, 60);
  for (let y = 0; y < 60; y++) {
    for (let x = 0; x < 80; x++) {
      const value = x === 21 ? 120 : 200 + ((x + y) % 2 ? -3 : 3);
      source.data.set([value, value, value], 4 * (y * 80 + x));
    }
  }
  enhance(source, {...defaults, preset: 'colour'});
  const noise = Math.abs(pixel(source, 10, 30)[0] - pixel(source, 11, 30)[0]);
  expect(noise < 4).toBe(true);
  expect(pixel(source, 20, 30)[0] - pixel(source, 21, 30)[0] > 90).toBe(true);
});

test('rounding past several frame edges keeps the crop editable without changing the detection', () => {
  const source = {width: 640, height: 480};
  const detected: Corners = [
    {x: -0.5, y: 25},
    {x: 600, y: -0.2},
    {x: 640.4, y: 455},
    {x: 20, y: 480.5},
  ];
  const expected: Corners = [
    {x: 0, y: 25},
    {x: 600, y: 0},
    {x: 640, y: 455},
    {x: 20, y: 480},
  ];
  expect(editableCorners(source, detected)).toEqual(expected);
  expect(rectify(source, detected)).toEqual(rectify(source, expected));
  expect(detected[0].x).toBe(-0.5);
  const [a, b, c, d] = detected;
  expect(editableCorners(source, [a, c, b, d])).toEqual(frame(source));
  expect(editableCorners(source, [a, b, c, {x: -1, y: 25}])).toEqual(frame(source));
});

test('warm indoor light and mixed lighting balance to paper while saturated stamps stay red', () => {
  for (const warm of [
    [235, 205, 150],
    [230, 200, 160],
    [200, 170, 120],
    [220, 200, 170],
  ]) {
    for (const mixed of [false, true]) {
      const source = paper(360, 192);
      for (let y = 0; y < source.height; y++) {
        for (let x = 0; x < source.width; x++) {
          const stamp = y >= 96 && y < 168 && x >= 120 && x < 192;
          const t = mixed ? x / source.width : 0;
          const colour = stamp ? [192, 22, 16] : warm.map((v) => v + (245 - v) * t);
          source.data.set(colour, 4 * (y * source.width + x));
        }
      }
      const {image} = processImage(source, {...defaults, autoRotate: false, deskew: false});
      for (const x of [24, 90, 180, 255, 335]) {
        const rgb = pixel(image, x, 40);
        expect(Math.min(...rgb) >= 245 && Math.max(...rgb) - Math.min(...rgb) < 10).toBe(true);
      }
      const [r, g, b] = pixel(image, 155, 130);
      expect(r > 170 && Math.max(g, b) < 55).toBe(true);
    }
  }
});

test('broad muted ink and grey blocks cannot become their own paper white', () => {
  for (const ink of [
    [205, 130, 130],
    [120, 155, 200],
    [170, 180, 220],
    [130, 130, 130],
  ]) {
    const source = paper(480, 360);
    for (let y = 120; y < 240; y++) {
      for (let x = 120; x < 240; x++) source.data.set(ink, 4 * (y * 480 + x));
    }
    const {image} = processImage(source, {...defaults, autoRotate: false, deskew: false});
    const centre = pixel(image, 180, 180);
    expect(Math.min(...centre) < 190).toBe(true);
    expect(Math.max(...centre) - Math.min(...centre) >= Math.max(...ink) - Math.min(...ink)).toBe(
      true,
    );
    expect(pixel(image, 112, 180)).toEqual([255, 255, 255]);
  }
});

test('a narrow shadow spanning the page still contributes to paper white', () => {
  const source = paper(480, 360);
  for (let y = 0; y < 360; y++) {
    for (let x = 0; x < 48; x++) source.data.set([130, 130, 130], 4 * (y * 480 + x));
  }
  enhance(source, defaults);
  expect(pixel(source, 12, 180)).toEqual([255, 255, 255]);
});
