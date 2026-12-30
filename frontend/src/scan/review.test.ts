import {expect, test} from 'bun:test';
import {frame} from './geometry';
import type {Detection} from './detection';
import {insertionLimit, MAX_ORIGINAL_BYTES, MAX_PAGES} from './pages';
import {
  addCapture,
  applyToAll,
  deletePage,
  documents,
  dropPlace,
  editPage,
  lastReceived,
  movePage,
  preferredPreset,
  removeDocument,
  resetEdits,
  stepPage,
  toggleBoundary,
  toggleNext,
  toneFilter,
  undo,
  type Review,
  type ScanPage,
} from './review';

function page(id: string, bytes = 1, document = 'A'): ScanPage {
  const detectedCorners = frame({width: 900, height: 640});
  return {
    id,
    document,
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
  const target: ScanPage = {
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
  expect(lastReceived(received, retaken.pages)?.id).toBe('x');
  expect(lastReceived(received, undo(retaken).review.pages)).toBe(a);
  // Webcam pages and saved documents leave nothing to show.
  expect(lastReceived(received, [b])).toBe(undefined);
  expect(lastReceived(received, [])).toBe(undefined);
});

// "ab c" is a document with pages a and b, then one with page c.
function scan(layout: string): Review {
  const pages = layout
    .split(' ')
    .flatMap((ids, i) => [...ids].map((id) => page(id, 1, String(i))));
  return {pages, history: []};
}
function layout({pages}: Review) {
  const runs = documents(pages);
  // The invariant: no document appears twice.
  expect(new Set(runs.map(({id}) => id)).size).toBe(runs.length);
  return runs.map(({pages}) => pages.map(({id}) => id).join('')).join(' ');
}

test('captures join the last document until the next one is requested', () => {
  let review: Review = {pages: [], history: []};
  expect(toggleNext(review).next).toBe(false);
  review = addCapture(review, page('a'), null);
  review = addCapture(review, page('b'), null);
  expect(layout(review)).toBe('ab');
  // Requesting twice before a capture cancels it.
  review = addCapture(toggleNext(toggleNext(review)), page('c'), null);
  expect(layout(review)).toBe('abc');
  review = addCapture(toggleNext(review), page('d'), null);
  expect(review.next).toBe(false);
  expect(layout(review)).toBe('abc d');
  expect(layout(addCapture(review, page('e'), null))).toBe('abc de');
});

test('a shot already under way stays in the document before a requested boundary', () => {
  const early = {starts: false};
  let review = addCapture(toggleNext(scan('a')), page('b'), null, undefined, early);
  expect(layout(review)).toBe('ab');
  expect(review.next).toBe(true);
  // Undoing it repeats that page, not the boundary after it.
  expect(undo(review).review.next).toBe(false);
  review = addCapture(review, page('c'), null);
  expect(layout(review)).toBe('ab c');
});

test('a request during a shot leaves the one that shot uses alone', () => {
  let review = toggleNext(toggleNext(scan('a')), true);
  for (const id of ['b', 'c']) review = addCapture(review, page(id), null, undefined, {starts: true});
  expect(layout(review)).toBe('a b c');
  expect(review.next).toBe(true);
  expect(undo(review).review.next).toBe(true);
  // The very first page starts a document anyway.
  const first = addCapture({pages: [], history: []}, page('a'), null, undefined, {starts: true});
  expect(layout(first)).toBe('a');
});

test('undoing the first page of a document lets its retry start the document again', () => {
  const started = addCapture(toggleNext(scan('ab')), page('c'), null);
  const undone = undo(started).review;
  expect(layout(undone)).toBe('ab');
  expect(undone.next).toBe(true);
  expect(layout(addCapture(undone, page('d'), null))).toBe('ab d');
  // Undoing an edit leaves a request made after it alone.
  const [a] = undone.pages;
  const edited = editPage(scan('ab'), a, a.edits);
  const deleted = deletePage(edited, 'b');
  expect(undo(toggleNext(deleted)).review.next).toBe(true);
  // Nothing is left to follow after deleting or undoing every page.
  expect(deletePage(toggleNext(scan('a')), 'a').next).toBe(false);
  const only = addCapture({pages: [], history: []}, page('a'), null);
  expect(undo(toggleNext(only)).review.next).toBe(false);
});

test('inserted and retaken pages take the document of the page they refer to', () => {
  const review = toggleNext(scan('ab cd'));
  for (const [id, placement, expected] of [
    ['b', 'after', 'abx cd'],
    ['c', 'before', 'ab xcd'],
    ['c', 'retake', 'ab xd'],
    ['b', 'retake', 'ax cd'],
  ] as const) {
    const changed = addCapture(review, page('x'), {id, placement});
    expect(layout(changed)).toBe(expected);
    // The requested boundary still waits for a page at the end.
    expect(changed.next).toBe(true);
    expect(undo(changed).review).toEqual(review);
  }
  expect(layout(addCapture(scan('a b c'), page('x'), {id: 'b', placement: 'retake'}))).toBe(
    'a x c',
  );
});

test('stepping crosses a boundary without changing the page order', () => {
  const step = (from: string, id: string, by: -1 | 1) => layout(stepPage(scan(from), id, by));
  expect(step('abc de', 'c', 1)).toBe('ab cde');
  expect(step('ab cde', 'c', -1)).toBe('abc de');
  expect(step('ab cde', 'c', 1)).toBe('ab dce');
  expect(step('a b c', 'b', 1)).toBe('a bc');
  expect(step('a b c', 'b', -1)).toBe('ab c');
  const review = scan('ab c');
  expect(stepPage(review, 'a', -1)).toBe(review);
  expect(stepPage(review, 'c', 1)).toBe(review);
  const moved = stepPage(review, 'b', 1);
  expect(undo(moved).review.pages).toBe(review.pages);
  expect(undo(moved).editing).toBe('b');
});

test('a dragged page joins the document it is dropped in, at either edge', () => {
  const drop = (from: string, id: string, over: string, after: boolean) => {
    const review = scan(from);
    const index = review.pages.findIndex((page) => page.id === over);
    const {to, document} = dropPlace(review.pages, id, index, after);
    return layout(movePage(review, id, to, document));
  };
  expect(drop('abc de', 'c', 'd', false)).toBe('ab cde');
  expect(drop('abc de', 'c', 'd', true)).toBe('ab dce');
  expect(drop('abc de', 'd', 'c', true)).toBe('abcd e');
  expect(drop('abc de', 'd', 'c', false)).toBe('abdc e');
  expect(drop('abc de', 'a', 'e', true)).toBe('bc dea');
  expect(drop('abc de', 'e', 'a', false)).toBe('eabc d');
  expect(drop('a b', 'a', 'b', true)).toBe('ba');
  // Within a document either side takes the slot, as with a single document.
  expect(drop('abc', 'a', 'c', false)).toBe('bca');
  expect(drop('abc', 'c', 'a', true)).toBe('cab');
  const review = scan('abc de');
  expect(movePage(review, 'a', 0)).toBe(review);
  // A move that would tear a document apart is refused.
  expect(movePage(review, 'a', 4, review.pages[0].document)).toBe(review);
});

test('splitting and merging reverse each other and are single undo steps', () => {
  const review = scan('abcd ef');
  const split = toggleBoundary(review, 'c');
  expect(layout(split)).toBe('ab cd ef');
  expect(layout(toggleBoundary(split, 'c'))).toBe('abcd ef');
  expect(layout(toggleBoundary(split, 'e'))).toBe('ab cdef');
  expect(undo(split).review.pages).toBe(review.pages);
  // Stay on the open page.
  expect(undo(split, 'e').editing).toBe('e');
  expect(toggleBoundary(review, 'a')).toBe(review);
  // Edits still reach a page whose document changed, and cover the scan.
  const [, , c] = split.pages;
  const edited = editPage(split, c, {...c.edits, preset: 'bw'});
  const all = applyToAll(edited, edited.pages[2]);
  expect(all.pages.every((page) => page.edits.preset === 'bw')).toBe(true);
  expect(layout(all)).toBe('ab cd ef');
});

test('saving documents one by one frees their space and all undo history', () => {
  const half = MAX_ORIGINAL_BYTES / 2;
  let review: Review = {pages: [page('a', half, '1'), page('b', half, '2')], history: []};
  expect(insertionLimit(review.pages)?.includes('128 MiB')).toBe(true);
  review = removeDocument(toggleBoundary(toggleBoundary(review, 'b'), 'b'), '1');
  // Splitting gave the second document a new ID, not the first.
  expect(layout(review)).toBe('b');
  expect(review.history).toEqual([]);
  expect(insertionLimit(review.pages)).toBeNull();
  // A retake of the last saved page must not bring the old one back.
  review = addCapture(scan('a b'), page('x'), {id: 'a', placement: 'retake'});
  review = removeDocument(toggleNext(review), documents(review.pages)[0].id);
  expect(review.history).toEqual([]);
  expect(layout(addCapture(review, page('c'), null))).toBe('b c');
  expect(removeDocument(toggleNext(scan('a')), '0').next).toBe(false);
});

test('any sequence of changes and undos keeps each document in one piece', () => {
  // A small seeded generator keeps failures reproducible.
  let seed = 7;
  const random = (n: number) => {
    seed = (seed * 48271) % 2147483647;
    return seed % n;
  };
  let review: Review = {pages: [], history: []};
  for (let i = 0; i < 3000; i++) {
    const {pages} = review;
    const pick = pages[random(Math.max(1, pages.length))];
    const id = pick?.id;
    const action = random(pages.length > 12 ? 9 : 7);
    if (action === 0 || !pick) {
      const early = random(3) ? undefined : {starts: !random(2)};
      review = addCapture(review, page('p' + i), null, null, early);
    } else if (action === 1) review = toggleNext(review);
    else if (action === 2) {
      const placement = (['before', 'after', 'retake'] as const)[random(3)];
      review = addCapture(review, page('p' + i), {id, placement});
    } else if (action === 3) review = stepPage(review, id, random(2) ? 1 : -1);
    else if (action === 4) {
      const {to, document} = dropPlace(pages, id, random(pages.length), !random(2));
      review = movePage(review, id, to, document);
    } else if (action === 5) review = toggleBoundary(review, id);
    else if (action === 6 && review.history.length) review = undo(review).review;
    else if (action === 7) review = deletePage(review, id);
    else if (action === 8) review = removeDocument(review, documents(pages)[0].id);
    layout(review);
    expect(new Set(review.pages.map((page) => page.id)).size).toBe(review.pages.length);
    if (!review.pages.length) expect(!!review.next).toBe(false);
  }
});
