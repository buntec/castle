import {expect, test} from 'bun:test';
import type {Edits, Page} from './pages';
import {encodePages, placement, type EncodedPage} from './pdf';
import type {Rendered} from './render';
import {placeAt, refit, scrollTo, sheetLayout, sheets} from './sheets';

function page(edits: Partial<Edits> = {}): Page {
  return {
    id: 'a',
    width: 1200,
    height: 900,
    thumbnail: 'unused',
    original: new Blob(['a'], {type: 'image/jpeg'}),
    edits: {corners: null, rotation: 0, preset: 'document', brightness: 0, contrast: 0, ...edits},
  };
}
const image = (width: number, height: number): EncodedPage => ({width, height, blob: new Blob()});

test('pages show as they are encoded, and keep their shape while encoded again', () => {
  const pages = [page(), page(), page()];
  const first = image(600, 800);
  const shown = sheets(pages, [first], [{width: 1, height: 1}, image(500, 700)]);
  expect(shown[0]).toEqual({image: first, size: first});
  expect([shown[1].image, shown[1].size.width]).toEqual([undefined, 500]);
  expect(shown[2]).toEqual({image: undefined, size: {width: 1200, height: 900}});
});

test('a page not encoded yet takes its shape from the crop and a manual turn', () => {
  const corners: Edits['corners'] = [
    {x: 100, y: 50},
    {x: 700, y: 50},
    {x: 700, y: 850},
    {x: 100, y: 850},
  ];
  const size = (edits: Partial<Edits>) => sheets([page(edits)], [], [])[0].size;
  expect(size({corners})).toEqual({width: 600, height: 800});
  expect(size({corners, rotation: 90})).toEqual({width: 800, height: 600});
  expect(size({corners, rotation: 90, preset: 'original'})).toEqual({width: 1200, height: 900});
  const crossed: Edits['corners'] = [corners[2], corners[1], corners[0], corners[3]];
  expect(size({corners: crossed})).toEqual({width: 1200, height: 900});
});

test('sheets have the margins and orientation of the PDF for every paper', () => {
  for (const size of [image(600, 900), image(900, 600)]) {
    for (const paper of ['Auto', 'A4', 'Letter', 'Legal'] as const) {
      const {w, h, x, left, bottom} = placement(size, paper);
      const sheet = sheetLayout(size, paper);
      expect(sheet.aspect).toBe(w / h);
      expect(sheet.aspect > 1).toBe(size.width > size.height);
      const part = (percent: string) => parseFloat(percent) / 100;
      expect(Math.abs(part(sheet.image.width) * w - x) < 1e-6).toBe(true);
      expect(Math.abs(part(sheet.image.left) * w - left) < 1e-6).toBe(true);
      expect(Math.abs(part(sheet.image.bottom) * h - bottom) < 1e-6).toBe(true);
    }
  }
});

test('the page being read stays in place when every page changes size', () => {
  const column = (height: number) => [0, 1, 2].map((i) => ({top: 16 + i * (height + 16), height}));
  const small = column(700);
  expect(placeAt(small, 0, 760, 16)).toEqual({page: 0, offset: 0});
  // Scrolled to the top of the second page, then a quarter into it.
  expect(placeAt(small, 716, 760, 16)).toEqual({page: 1, offset: 0});
  const place = placeAt(small, 716 + 175, 760, 16);
  expect(place).toEqual({page: 1, offset: 0.25});
  expect(scrollTo(column(1400), place, 16)).toBe(1416 + 350);
  expect(scrollTo(small, place, 16)).toBe(716 + 175);
  // Past the last page, before the first and without any.
  expect(placeAt(small, 9999, 760, 16).page).toBe(2);
  expect(scrollTo(small, {page: 9, offset: 0}, 16)).toBe(small[2].top - 16);
  expect(scrollTo(small, {page: 0, offset: -1}, 16)).toBe(0);
  expect(scrollTo([], {page: 0, offset: 0}, 16)).toBe(0);
  expect(placeAt([], 0, 760, 16).offset).toBe(0);
});

test('among short pages the one at the top is being read, until it is mostly gone', () => {
  const short = [0, 1, 2, 3].map((i) => ({top: 16 + i * 244, height: 228}));
  expect(placeAt(short, 244, 700, 16)).toEqual({page: 1, offset: 0});
  expect(placeAt(short, 244 + 57, 700, 16)).toEqual({page: 1, offset: 0.25});
  expect(placeAt(short, 244 + 171, 700, 16).page).toBe(2);
  // A tall page stays until the next one starts in the upper half.
  const tall = [0, 1].map((i) => ({top: 16 + i * 1016, height: 1000}));
  expect(placeAt(tall, 600, 700, 16).page).toBe(0);
  expect(placeAt(tall, 800, 700, 16).page).toBe(1);
});

test('another fit starts at the top of the page only if its size changes', () => {
  const place = {page: 1, offset: 0.25};
  const boxes = [700, 228].map((height) => ({top: 0, height}));
  expect(refit(place, boxes, [{top: 0, height: 900}, boxes[1]])).toBe(place);
  expect(refit(place, boxes, [boxes[0], {top: 0, height: 400}])).toEqual({page: 1, offset: 0});
});

test('encoding hands over each page before the next, and none after it stops', async () => {
  const controller = new AbortController();
  const events: string[] = [];
  let count = 0;
  const encoding = encodePages(
    [page(), page(), page()],
    'High',
    controller.signal,
    ({width}) => events.push(`encoded ${width}`),
    async (request) => {
      count++;
      events.push(`render ${count}`);
      if (count === 3) controller.abort();
      return {blob: request.original, width: count, height: 1, rotation: 0, skew: 0} as Rendered;
    },
  );
  await expect(encoding).rejects.toThrow();
  expect(events).toEqual(['render 1', 'encoded 1', 'render 2', 'encoded 2', 'render 3']);
});
