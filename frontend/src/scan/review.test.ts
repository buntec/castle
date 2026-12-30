import {expect, test} from 'bun:test';
import {frame} from './geometry';
import type {Detection} from './detection';
import {insertionLimit, MAX_ORIGINAL_BYTES, MAX_PAGES, type Page} from './pages';
import {
  addCapture,
  applyToAll,
  deletePage,
  editPage,
  lastReceived,
  movePage,
  preferredPreset,
  resetEdits,
  toneFilter,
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

test('undoing an append keeps a surviving selection and otherwise returns to the camera', () => {
  const captured = addCapture(initial, page('d'), null);
  expect(undo(captured, b.id).editing).toBe(b.id);
  expect(undo(captured, 'd').editing).toBeNull();
  expect(undo(captured).editing).toBeNull();
  expect(undo(deletePage(captured, b.id), a.id).editing).toBe(b.id);
});

test('reset and equivalent explicit defaults do not invalidate the preview or add undo steps', () => {
  expect(editPage(initial, a, resetEdits(a))).toBe(initial);
  const defaults = {
    ...a.edits,
    corners: frame({width: 900, height: 640}),
    autoRotate: true,
    deskew: true,
  };
  expect(editPage(initial, a, defaults)).toBe(initial);
  const manual = editPage(initial, a, {...defaults, autoRotate: false});
  expect(manual.history.length).toBe(1);
  const reset = editPage(manual, manual.pages[0], resetEdits(a));
  expect(reset.history.length).toBe(2);
  expect(undo(reset).review.pages[0].edits.autoRotate).toBe(false);
});

test('tone feedback is relative to completed edits and clears on final render or preset change', () => {
  const completed = {...b.edits, brightness: 50, contrast: -50};
  const next = {...completed, brightness: -50, contrast: 50};
  expect(toneFilter(completed, next)).toBe('contrast(2) brightness(0.5)');
  expect(toneFilter(next, next)).toBe(undefined);
  expect(toneFilter(completed, {...next, preset: 'original'})).toBe(undefined);
  expect(toneFilter(completed, {...next, preset: 'grayscale'})).toBe(undefined);
});

test('warn before insertion when there is no room even for a one-byte capture', () => {
  const pages = Array.from({length: MAX_PAGES}, (_, i) => page(String(i)));
  expect(insertionLimit(pages)?.includes('100-page')).toBe(true);
  expect(insertionLimit(pages.slice(1))).toBeNull();
  expect(insertionLimit([page('full', MAX_ORIGINAL_BYTES)])?.includes('128 MiB')).toBe(true);
  expect(insertionLimit([page('almost', MAX_ORIGINAL_BYTES - 1)])).toBeNull();
});

test('undo restores the previous duplicate check only for capture and tracked deletion', () => {
  const sheet = {captureId: b.id} as Detection & {captureId: string};
  const removed = deletePage(initial, b.id, sheet);
  expect(undo(removed).previousSheet).toBe(sheet);
  expect(undo(deletePage(initial, c.id, sheet)).previousSheet).toBe(undefined);
  expect(undo(movePage(initial, b.id, 0)).previousSheet).toBe(undefined);
  const retake = addCapture(initial, page('d'), {id: b.id, placement: 'retake'}, sheet);
  expect(undo(retake).previousSheet).toBe(sheet);
  expect(undo(addCapture(initial, page('d'), null, null)).previousSheet).toBeNull();
});

test('the last received capture follows undo, delete, retakes and reordering', () => {
  const received = ['c', 'a', 'x'];
  expect(lastReceived(received, initial.pages)).toBe(a);
  expect(lastReceived(received, movePage(initial, a.id, 2).pages)).toBe(a);
  const deleted = deletePage(initial, a.id);
  expect(lastReceived(received, deleted.pages)).toBe(c);
  expect(lastReceived(received, undo(deleted).review.pages)).toBe(a);
  const x = page('x');
  const retaken = addCapture(initial, x, {id: a.id, placement: 'retake'});
  expect(lastReceived(received, retaken.pages)).toBe(x);
  expect(lastReceived(received, undo(retaken).review.pages)).toBe(a);
  // Webcam pages and saved documents leave nothing to show.
  expect(lastReceived(received, [b])).toBe(undefined);
  expect(lastReceived(received, [])).toBe(undefined);
});
