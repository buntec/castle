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
type Snapshot = {pages: Page[]; focus: string | null; group?: symbol};
export type Review = {pages: Page[]; history: Snapshot[]};

// Snapshots share immutable pages, thumbnails and blobs. Drop the oldest
// history first when keeping a deleted or replaced frame would cost space.
function record(review: Review, pages: Page[], focus: string | null, group?: symbol): Review {
  if (group && review.history[0]?.group === group) return {pages, history: review.history};
  const history = [{pages: review.pages, focus, group}, ...review.history.slice(0, 39)];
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

export function undo({history}: Review) {
  const [last, ...rest] = history;
  return {review: {pages: last.pages, history: rest}, editing: last.focus};
}

export function addCapture(review: Review, page: Page, target: Target | null) {
  const {pages} = review;
  if (!target) return record(review, insertPage(pages, page), null);
  const index = pages.findIndex((item) => item.id === target.id);
  if (index < 0) throw new Error('Page no longer available.');
  // A retake at the page limit can still reuse the same slot.
  const rest =
    target.placement === 'retake' ? pages.filter((item) => item.id !== target.id) : pages;
  const position = target.placement === 'after' ? index + 1 : index;
  return record(review, insertPage(rest, page, position), target.id);
}

export function movePage(review: Review, id: string, to: number) {
  const pages = review.pages.slice();
  const from = pages.findIndex((page) => page.id === id);
  if (from < 0 || from === to || to < 0 || to >= pages.length) return review;
  const [page] = pages.splice(from, 1);
  pages.splice(to, 0, page);
  return record(review, pages, id);
}

export function deletePage(review: Review, id: string) {
  return record(
    review,
    review.pages.filter((page) => page.id !== id),
    id,
  );
}

export function editPage(review: Review, page: Page, edits: Edits, group?: symbol) {
  // A slider can report several points before React commits the next render.
  // Only its own gesture may supersede a previous edit of the same capture.
  const current = review.pages.find((item) => item.id === page.id);
  if (!current || (current !== page && !(group && review.history[0]?.group === group)))
    return review;
  const pages = review.pages.map((item) => (item === current ? {...current, edits} : item));
  return record(review, pages, page.id, group);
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
