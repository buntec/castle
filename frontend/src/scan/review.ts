import type {Guide} from './guidance';
import {insertPage, MAX_ORIGINAL_BYTES, type Edits, type Page} from './pages';

export const PRESET_KEY = 'castle-scan-preset';
export const presets = [
  {value: 'original', label: 'Original'},
  {value: 'colour', label: 'Colour'},
  {value: 'document', label: 'Document'},
  {value: 'grayscale', label: 'Grayscale'},
  {value: 'bw', label: 'Black & white'},
] satisfies {value: Edits['preset']; label: string}[];

export function preferredPreset(value: string | null) {
  return presets.find((option) => option.value === value)?.value ?? 'document';
}

export type Placement = 'before' | 'after' | 'retake';
export type Target = {id: string; placement: Placement};
type Change = {
  group?: symbol;
  // Only undoing a capture or deleting the tracked sheet changes the guide.
  // Undefined leaves it alone. Null restores a camera with no previous sheet.
  previousSheet?: Guide['last'];
};
type Snapshot = Change & {pages: Page[]; focus: string | null};
export type Review = {pages: Page[]; history: Snapshot[]};

// Snapshots share immutable pages, thumbnails and blobs. Drop the oldest
// history first when keeping a deleted or replaced frame would cost space.
function record(review: Review, pages: Page[], focus: string | null, change: Change = {}): Review {
  if (change.group && review.history[0]?.group === change.group)
    return {pages, history: review.history};
  const history = [{pages: review.pages, focus, ...change}, ...review.history.slice(0, 39)];
  const originals = new Set<Blob>();
  let bytes = 0;
  function count(frames: Page[]) {
    for (const {original} of frames) {
      if (originals.has(original)) continue;
      originals.add(original);
      bytes += original.size;
    }
  }
  count(pages);
  for (const [index, snapshot] of history.entries()) {
    count(snapshot.pages);
    if (bytes > MAX_ORIGINAL_BYTES) return {pages, history: history.slice(0, index)};
  }
  return {pages, history};
}

export function undo({history}: Review, selected: string | null = null) {
  const [last, ...rest] = history;
  // An ordinary append has no focus of its own. Keep reviewing a surviving page.
  const editing = last.focus ?? (last.pages.some((p) => p.id === selected) ? selected : null);
  return {review: {pages: last.pages, history: rest}, editing, previousSheet: last.previousSheet};
}

export function addCapture(
  review: Review,
  page: Page,
  target: Target | null,
  previousSheet?: Guide['last'],
) {
  const {pages} = review;
  if (!target) return record(review, insertPage(pages, page), null, {previousSheet});
  const index = pages.findIndex((item) => item.id === target.id);
  if (index < 0) throw new Error('Page no longer available.');
  // A retake at the page limit can still reuse the same slot.
  const rest =
    target.placement === 'retake' ? pages.filter((item) => item.id !== target.id) : pages;
  const position = target.placement === 'after' ? index + 1 : index;
  return record(review, insertPage(rest, page, position), target.id, {previousSheet});
}

// The most recent of these captures still in the scan. Undo and Delete step
// back to the one before, and restoring a page shows it again.
export function lastReceived(received: string[], pages: Page[]) {
  for (let i = received.length - 1; i >= 0; i--) {
    const page = pages.find((page) => page.id === received[i]);
    if (page) return page;
  }
}

export function movePage(review: Review, id: string, to: number) {
  const pages = review.pages.slice();
  const from = pages.findIndex((page) => page.id === id);
  if (from < 0 || from === to || to < 0 || to >= pages.length) return review;
  const [page] = pages.splice(from, 1);
  pages.splice(to, 0, page);
  return record(review, pages, id);
}

export function deletePage(review: Review, id: string, last?: Guide['last']) {
  return record(
    review,
    review.pages.filter((page) => page.id !== id),
    id,
    {previousSheet: last?.captureId === id ? last : undefined},
  );
}

export function editPage(review: Review, page: Page, edits: Edits, group?: symbol) {
  // A slider can report several points before React commits the next render.
  // Only its own gesture may supersede a previous edit of the same capture.
  const current = review.pages.find((item) => item.id === page.id);
  if (!current || (current !== page && !(group && review.history[0]?.group === group)))
    return review;
  if (sameEdits(current.edits, edits)) return review;
  const pages = review.pages.map((item) => (item === current ? {...current, edits} : item));
  return record(review, pages, page.id, {group});
}

export function resetEdits(page: Page): Edits {
  return {
    preset: 'document',
    corners: page.detectedCorners ?? null,
    rotation: 0,
    brightness: 0,
    contrast: 0,
  };
}

export function sameTone(a: Edits, b: Edits) {
  return a.preset === b.preset && a.brightness === b.brightness && a.contrast === b.contrast;
}

export function sameEdits(a: Edits, b: Edits) {
  const other = b.corners;
  const sameCorners =
    a.corners === other ||
    (a.corners && other && a.corners.every(({x, y}, i) => x === other[i].x && y === other[i].y));
  return (
    !!sameCorners &&
    sameTone(a, b) &&
    a.rotation === b.rotation &&
    (a.autoRotate ?? a.rotation === 0) === (b.autoRotate ?? b.rotation === 0) &&
    (a.deskew ?? true) === (b.deskew ?? true)
  );
}

// Approximate the change from the last completed frame while the worker
// recomputes lighting, clipping and thresholds from the original pixels.
export function toneFilter(from: Edits, to: Edits) {
  if (to.preset === 'original' || from.preset !== to.preset || sameTone(from, to)) return;
  const contrast = 2 ** ((to.contrast - from.contrast) / 100);
  const brightness = 2 ** ((to.brightness - from.brightness) / 100);
  return `contrast(${contrast}) brightness(${brightness})`;
}

export function applyToAll(review: Review, page: Page) {
  const {preset, brightness, contrast} = page.edits;
  const pages = review.pages.map((item) => {
    const {edits} = item;
    if (sameTone(edits, page.edits)) return item;
    return {...item, edits: {...edits, preset, brightness, contrast}};
  });
  if (pages.every((item, i) => item === review.pages[i])) return review;
  return record(review, pages, page.id);
}
