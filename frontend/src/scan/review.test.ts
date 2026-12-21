import {expect, test} from 'bun:test';
import {frame} from './geometry';
import {MAX_ORIGINAL_BYTES, type Page} from './pages';
import {
  addCapture,
  applyToAll,
  deletePage,
  editPage,
  movePage,
  preferredPreset,
  resetEdits,
  undo,
  type Review,
} from './review';

function page(id: string, bytes = 1): Page {
  const detectedCorners = frame({width: 900, height: 640});
  return {
    id,
    width: 960,
    height: 720,
    thumbnail: id,
    original: {size: bytes} as Blob,
    detectedCorners,
    edits: {corners: detectedCorners, rotation: 0, brightness: 0, contrast: 0, preset: 'document'},
  };
}

const a = page('a');
const b = page('b');
const c = page('c');
const initial: Review = {pages: [a, b, c], history: []};

test('moving a page preserves the rendering input and rejects stale edits after replacement', () => {
  const moved = movePage(initial, b.id, 0);
  expect(moved.pages[0]).toBe(b);
  expect(moved.pages[1]).toBe(a);
  expect(movePage(moved, b.id, -1)).toBe(moved);
  const edited = editPage(moved, b, {...b.edits, rotation: 90});
  expect(edited.pages[0].edits.rotation).toBe(90);
  expect(editPage(edited, b, b.edits)).toBe(edited);
  const retaken = addCapture(edited, page('replacement'), {id: b.id, placement: 'retake'});
  expect(retaken.pages.map((p) => p.id)).toEqual(['replacement', 'a', 'c']);
  expect(editPage(retaken, edited.pages[0], b.edits)).toBe(retaken);
  expect(undo(retaken).review.pages[0]).toBe(edited.pages[0]);
  expect(undo(moved).editing).toBe('b');
  expect(undo(moved).review.pages).toBe(initial.pages);
});

test('insertions target an ID at either end or in the middle, even after reorder', () => {
  const review = movePage(initial, c.id, 0);
  for (const [id, placement, expected] of [
    ['c', 'before', 'dcab'],
    ['a', 'after', 'cadb'],
    ['b', 'after', 'cabd'],
  ] as const) {
    const inserted = addCapture(review, page('d'), {id, placement});
    expect(inserted.pages.map((p) => p.id).join('')).toBe(expected);
    expect(undo(inserted).editing).toBe(id);
    expect(undo(inserted).review.pages).toBe(review.pages);
  }
  expect(() => addCapture(review, page('d'), {id: 'gone', placement: 'retake'})).toThrow();
});

test('apply to all is one edit and leaves each page’s geometry intact', () => {
  const tone = {preset: 'grayscale', brightness: 30, contrast: -20} as const;
  const source = {...a, edits: {...a.edits, ...tone}};
  const target: Page = {
    ...b,
    edits: {...b.edits, rotation: 180, autoRotate: false, deskew: false, corners: frame(b)},
  };
  const changed = applyToAll({pages: [source, target, c], history: []}, source);
  expect(changed.pages[0]).toBe(source);
  expect(changed.pages[1].edits).toEqual({...target.edits, ...tone});
  expect(changed.pages[2].edits).toEqual({...c.edits, ...tone});
  expect(resetEdits(changed.pages[1])).toEqual(b.edits);
  expect(undo(changed).review.pages[1]).toBe(target);
  expect(undo(changed).review.pages[2]).toBe(c);
});

test('slider motion makes one undo step and shares the original', () => {
  let review = initial;
  const drag = Symbol();
  for (let i = 1; i <= 100; i++) {
    review = editPage(review, b, {...b.edits, brightness: i}, drag);
  }
  expect(review.pages[1].edits.brightness).toBe(100);
  expect(review.pages[1].original).toBe(b.original);
  expect(undo(review).review.pages[1]).toBe(b);
});

test('deleted originals are recoverable only within the shared history budget', () => {
  const big = page('big', MAX_ORIGINAL_BYTES - 1);
  const full: Review = {pages: [big, a], history: []};
  const changed = editPage(full, big, {...big.edits, rotation: 90});
  const removed = deletePage(changed, big.id);
  expect(undo(removed).review.pages[0]).toBe(changed.pages[0]);
  const appended = addCapture(removed, b, null);
  expect(appended.history.length).toBe(1);
  expect(undo(appended).review.pages).toEqual([a]);
  expect(addCapture(full, b, {id: 'big', placement: 'retake'}).history.length).toBe(0);
  expect(() =>
    addCapture(full, page('huge', MAX_ORIGINAL_BYTES), {id: 'big', placement: 'retake'}),
  ).toThrow();
  expect(full.pages[0]).toBe(big);
});

test('retaking at 100 pages uses the same slot and history stays bounded', () => {
  let review: Review = {pages: Array.from({length: 100}, (_, i) => page(String(i))), history: []};
  expect(() => addCapture(review, a, {id: '20', placement: 'before'})).toThrow();
  for (let i = 0; i < 50; i++) {
    review = addCapture(review, page('new' + i), {id: review.pages[20].id, placement: 'retake'});
  }
  expect(review.pages.length).toBe(100);
  expect(review.history.length).toBe(40);
  expect(undo(review).review.pages[20].id).toBe('new48');
});

test('only known preset names can override Document', () => {
  expect(preferredPreset('bw')).toBe('bw');
  expect(preferredPreset('original')).toBe('original');
  expect(preferredPreset(null)).toBe('document');
  expect(preferredPreset('invalid')).toBe('document');
});
