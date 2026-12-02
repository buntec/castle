// What is ticked in the Folders view: rows ticked and unticked (marks), and
// earlier versions ticked by themselves. The server works out which files
// that is (`POST /api/folders/selection`); this only keeps the marks.
//
// A mark is at a device (`path` empty), a folder (its exact bytes in hex,
// ending in `2f`, a `/`) or a file (its path's bytes in hex). Whether a row is
// selected is said by the nearest mark at or above it: a folder ticked holds
// everything under it, except what is unticked below it, and so on.

import type {FolderSelection, OtherPath} from './api';

/** A row that can be ticked: a device, a folder or a file. */
export type Node = {device: string; path: string};

export type Mark = Node & {
  include: boolean;
  /** `device:path`, or the device: how the delete dialog names it. */
  label: string;
};

/** An earlier version of a file, ticked by itself. */
export type VersionPick = Node & {hash: string; label: string};

export type FolderPicks = {
  marks: ReadonlyMap<string, Mark>;
  versions: ReadonlyMap<string, VersionPick>;
};

export const NO_PICKS: FolderPicks = {marks: new Map(), versions: new Map()};

function markKey(n: Node): string {
  return `${n.device}\u0000${n.path}`;
}

function versionKey(v: Node & {hash: string}): string {
  return `${markKey(v)}\u0000${v.hash}`;
}

/** A device or a folder: something with rows under it. */
function isDir(path: string): boolean {
  // Hex of whole bytes: it ends in `2f` only when its last byte is `/`.
  return path === '' || path.endsWith('2f');
}

/** Whether `a` is a device or folder that holds `b` (and is not `b`). */
function holds(a: Node, b: Node): boolean {
  return (
    a.device === b.device &&
    isDir(a.path) &&
    a.path.length < b.path.length &&
    b.path.startsWith(a.path)
  );
}

/** Whether `v` is an earlier version of `n` or of a file under it. */
function versionUnder(n: Node, v: VersionPick): boolean {
  return v.device === n.device && (v.path === n.path || holds(n, v));
}

/** The nearest mark at (unless `isAboveOnly`) or above `n`: whether it is selected. */
function nearest(picks: FolderPicks, n: Node, isAboveOnly: boolean): boolean {
  let best: Mark | null = null;
  for (const m of picks.marks.values()) {
    const isAt = m.device === n.device && m.path === n.path;
    if ((isAt && !isAboveOnly) || holds(m, n)) {
      if (best == null || m.path.length > best.path.length) best = m;
    }
  }
  return best?.include ?? false;
}

/**
 * A row's checkbox: ticked if it is selected with nothing under it left out;
 * indeterminate if something under it differs (or, for a row not selected,
 * an earlier version under it is ticked).
 */
export function pickState(picks: FolderPicks, n: Node): boolean | 'indeterminate' {
  const selected = nearest(picks, n, false);
  for (const m of picks.marks.values()) {
    if (holds(n, m) && m.include !== selected) return 'indeterminate';
  }
  if (!selected) {
    for (const v of picks.versions.values()) {
      if (versionUnder(n, v)) return 'indeterminate';
    }
  }
  return selected;
}

/**
 * Tick (`include`) or untick a row: whatever was marked under it goes, as it
 * now holds all of it or none. Unticking also drops earlier versions ticked
 * under it; ticking keeps them, as a folder selects current contents only.
 */
export function setPicked(
  picks: FolderPicks,
  n: Node,
  label: string,
  include: boolean,
): FolderPicks {
  const marks = new Map(picks.marks);
  for (const [k, m] of marks) {
    if (holds(n, m)) marks.delete(k);
  }
  const versions = new Map(picks.versions);
  if (!include) {
    for (const [k, v] of versions) {
      if (versionUnder(n, v)) versions.delete(k);
    }
  }
  const key = markKey(n);
  marks.delete(key);
  // A mark only where it differs from what holds the row.
  if (nearest({marks, versions}, n, true) !== include) {
    marks.set(key, {device: n.device, path: n.path, include, label});
  }
  return {marks, versions};
}

export function isVersionPicked(picks: FolderPicks, v: Node & {hash: string}): boolean {
  return picks.versions.has(versionKey(v));
}

export function setVersionPicked(
  picks: FolderPicks,
  v: VersionPick,
  isPicked: boolean,
): FolderPicks {
  const versions = new Map(picks.versions);
  if (isPicked) versions.set(versionKey(v), v);
  else versions.delete(versionKey(v));
  return {marks: picks.marks, versions};
}

/** Nothing is selected. */
export function isEmpty(picks: FolderPicks): boolean {
  return picks.versions.size === 0 && ![...picks.marks.values()].some(m => m.include);
}

/** The selection as `POST /api/folders/selection` takes it. */
export function selectionRequest(picks: FolderPicks) {
  return {
    marks: [...picks.marks.values()].map(({device, path, include}) => ({device, path, include})),
    versions: [...picks.versions.values()].map(({device, path, hash}) => ({device, path, hash})),
  };
}

/**
 * Without the rows the server found select nothing (`unused`: positions in
 * `selectionRequest(picks)`): ticks of rows the tree no longer shows, or
 * left over above them. The same `picks` if there are none.
 */
export function withoutUnused(
  picks: FolderPicks,
  unused: {marks: number[]; versions: number[]},
): FolderPicks {
  if (unused.marks.length === 0 && unused.versions.length === 0) return picks;
  const drop = <T>(m: ReadonlyMap<string, T>, at: number[]) => {
    const gone = new Set(at);
    return new Map([...m].filter((_, i) => !gone.has(i)));
  };
  return {marks: drop(picks.marks, unused.marks), versions: drop(picks.versions, unused.versions)};
}

/** What was ticked, as the delete dialog names it, and how many rows under it were unticked. */
export function pickScope(picks: FolderPicks): {labels: string[]; excluded: number} {
  const marks = [...picks.marks.values()];
  return {
    labels: [
      ...marks.filter(m => m.include).map(m => m.label),
      ...[...picks.versions.values()].map(v => `${v.label} (earlier version)`),
    ],
    excluded: marks.filter(m => !m.include).length,
  };
}

const HEX = Array.from({length: 256}, (_, i) => i.toString(16).padStart(2, '0'));

/** A file's exact bytes in hex: `path_hex` if its text does not say them, else its text's. */
export function pathHex(file: {path: string; path_hex?: string}): string {
  if (file.path_hex != null) return file.path_hex;
  let out = '';
  for (const b of new TextEncoder().encode(file.path)) out += HEX[b];
  return out;
}

/** What a Folders selection holds beyond its files: what the dialogs say. */
export type SelectionContext = {
  /** The hashes of the files also ingested from paths outside the selection. */
  elsewhere: ReadonlySet<string>;
  /** The devices of those other paths. */
  elsewhereDevices: string[];
  /** The first of those other paths, and how many there are. */
  otherPaths: OtherPath[];
  otherPathCount: number;
  /** The rows ticked, as `device:path`, and how many under them were unticked. */
  scope: string[];
  excluded: number;
};

/** What the dialogs say about a selection, from the server's reply. */
export function selectionContext(reply: FolderSelection, picks: FolderPicks): SelectionContext {
  const {labels, excluded} = pickScope(picks);
  return {
    elsewhere: new Set(reply.elsewhere?.hashes ?? []),
    elsewhereDevices: reply.elsewhere?.devices ?? [],
    otherPaths: reply.elsewhere?.other_paths ?? [],
    otherPathCount: reply.elsewhere?.other_path_count ?? 0,
    scope: labels,
    excluded,
  };
}
