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

// A document is a run of neighbouring pages with the same ID. It ends with
// its last page, so there are no empty documents to keep track of.
export type ScanPage = Page & {document: string};
type Change = {
  group?: symbol;
  // Set for a capture at the end: whether it started a document.
  next?: boolean;
  // Only undoing a capture or deleting the tracked sheet changes the guide.
  // Undefined leaves it alone. Null restores a camera with no previous sheet.
  previousSheet?: Guide['last'];
};
type Snapshot = Change & {pages: ScanPage[]; focus: string | null};
export type Review = {
  pages: ScanPage[];
  history: Snapshot[];
  next?: boolean; // The next capture at the end starts a document.
};

export function documents(pages: ScanPage[]) {
  const runs: {id: string; pages: ScanPage[]}[] = [];
  for (const page of pages) {
    const run = runs.at(-1);
    if (run?.id === page.document) run.pages.push(page);
    else runs.push({id: page.document, pages: [page]});
  }
  return runs;
}

// Snapshots share immutable pages, thumbnails and blobs. Drop the oldest
// history first when keeping a deleted or replaced frame would cost space.
function record(
  review: Review,
  pages: ScanPage[],
  focus: string | null,
  change: Change = {},
): Review {
  const next = review.next && pages.length > 0;
  if (change.group && review.history[0]?.group === change.group)
    return {pages, history: review.history, next};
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
    if (bytes > MAX_ORIGINAL_BYTES) return {pages, history: history.slice(0, index), next};
  }
  return {pages, history, next};
}

export function undo({history, next}: Review, selected: string | null = null) {
  const [last, ...rest] = history;
  // An ordinary append has no focus of its own. Keep reviewing a surviving page.
  const editing = last.focus ?? (last.pages.some((p) => p.id === selected) ? selected : null);
  // Repeating an undone capture puts it in the same document. Undoing
  // anything else leaves a boundary requested in the meantime alone.
  const review: Review = {
    pages: last.pages,
    history: rest,
    next: (last.next ?? next) && last.pages.length > 0,
  };
  return {review, editing, previousSheet: last.previousSheet};
}

export function addCapture(
  review: Review,
  page: Page,
  target: Target | null,
  previousSheet?: Guide['last'],
  // For a shot already under way at the last request: whether it uses an
  // earlier one. The last request then waits for the page after it.
  early?: {starts: boolean},
) {
  const {pages} = review;
  if (!target) {
    const last = pages.at(-1);
    const next = !!last && !!(early ? early.starts : review.next);
    const document = last && !next ? last.document : crypto.randomUUID();
    const added = record(review, insertPage(pages, {...page, document}), null, {
      previousSheet,
      next,
    });
    return {...added, next: !!early && review.next};
  }
  const index = pages.findIndex((item) => item.id === target.id);
  if (index < 0) throw new Error('Page no longer available.');
  // A retake at the page limit can still reuse the same slot.
  const rest =
    target.placement === 'retake' ? pages.filter((item) => item.id !== target.id) : pages;
  const position = target.placement === 'after' ? index + 1 : index;
  const {document} = pages[index];
  return record(review, insertPage(rest, {...page, document}, position), target.id, {
    previousSheet,
  });
}

// The most recent of these captures still in the scan. Undo and Delete step
// back to the one before, and restoring a page shows it again.
export function lastReceived(received: string[], pages: Page[]) {
  for (let i = received.length - 1; i >= 0; i--) {
    const page = pages.find((page) => page.id === received[i]);
    if (page) return page;
  }
}

// Turn "start a document with the next page" on or off. A scan without pages
// starts one anyway.
export function toggleNext(review: Review, next = !review.next): Review {
  return {...review, next: next && review.pages.length > 0};
}

// The page joins the document it lands in. By default that is the one of
// the page whose place it takes.
export function movePage(
  review: Review,
  id: string,
  to: number,
  document = review.pages[to]?.document,
): Review {
  const pages = review.pages.slice();
  const from = pages.findIndex((page) => page.id === id);
  if (from < 0 || to < 0 || to >= pages.length) return review;
  const [page] = pages.splice(from, 1);
  if (from === to && page.document === document) return review;
  // Never leave a page apart from the rest of its document.
  if (![pages[to - 1], pages[to]].some((page) => page?.document === document)) return review;
  pages.splice(to, 0, page.document === document ? page : {...page, document});
  return record(review, pages, id);
}

// One step past a neighbour or, at the edge of a document, into the next one
// without changing the page order.
export function stepPage(review: Review, id: string, step: -1 | 1) {
  const from = review.pages.findIndex((page) => page.id === id);
  const page = review.pages[from];
  const neighbour = review.pages[from + step];
  if (!page || !neighbour) return review;
  const to = neighbour.document === page.document ? from + step : from;
  return movePage(review, id, to, neighbour.document);
}

// Where a page dragged onto another one lands. It takes that page's place
// within a document. In another document, the side of the page it is dropped
// on decides, so both edges of a boundary can be reached.
export function dropPlace(pages: ScanPage[], id: string, over: number, after: boolean) {
  const from = pages.findIndex((page) => page.id === id);
  const {document} = pages[over];
  if (pages[from].document === document) return {to: over, document};
  return {to: over + Number(after) - Number(from < over), document};
}

// Start a document at this page, or join it to the document before it.
export function toggleBoundary(review: Review, id: string): Review {
  const {pages} = review;
  const index = pages.findIndex((page) => page.id === id);
  if (index < 1) return review;
  const {document} = pages[index];
  const before = pages[index - 1].document;
  const split = before === document;
  const joined = split ? crypto.randomUUID() : before;
  return record(
    review,
    pages.map((page, i) =>
      i >= index && page.document === document ? {...page, document: joined} : page,
    ),
    null,
  );
}

// Take a saved document out of the scan. Every earlier state either holds its
// pages or predates them, so none of the history is safe to go back to.
export function removeDocument(review: Review, id: string): Review {
  const pages = review.pages.filter((page) => page.document !== id);
  return {pages, history: [], next: review.next && pages.length > 0};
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
