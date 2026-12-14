// The Folders view's rows: devices, folders, files and their versions, built
// from the listings loaded so far. Folders load when expanded.

import type {
  ApiError,
  FileVersion,
  Filters,
  Folder,
  FolderDevice,
  FolderFile,
  FolderListing,
} from './api';
import {bytes} from './format';
import {pathHex} from './folderSelection';
import type {Node} from './folderSelection';

/** A folder's contents, as far as they are loaded. */
export type Loaded =
  | {status: 'loading'}
  | {status: 'error'; error: ApiError}
  | {
      status: 'done';
      /** Every page loaded so far, in one listing. */
      listing: FolderListing;
      /** A further page of files is loading, or failed to. */
      isLoadingMore: boolean;
      moreError: ApiError | null;
      /** Loaded before files changed: shown until it is loaded again. */
      isStale: boolean;
    };

export type Row =
  | {
      type: 'device';
      id: string;
      device: FolderDevice;
      /** Its listing's key. */
      key: string;
      children: Row[];
    }
  | {type: 'folder'; id: string; device: string; folder: Folder; key: string; children: Row[]}
  | {type: 'file'; id: string; device: string; file: FolderFile; children: Row[]}
  | {
      type: 'version';
      id: string;
      device: string;
      /** The file it is a version of. */
      file: FolderFile;
      version: FileVersion;
      isCurrent: boolean;
    }
  /** The rest of a folder's files, not loaded yet. */
  | {type: 'more'; id: string; key: string; device: string; dir: string; count: number;
      isLoading: boolean; error: ApiError | null}
  | {type: 'loading'; id: string}
  | {type: 'error'; id: string; key: string; error: ApiError};

/** The key of a folder's listing: `dir` is its bytes in hex, empty for a device's top. */
export function listingKey(device: string, dir: string): string {
  return `${device}\u0000${dir}`;
}

/** The device and folder of a listing key. */
export function parseKey(key: string): {device: string; dir: string} {
  const i = key.lastIndexOf('\u0000');
  return {device: key.slice(0, i), dir: key.slice(i + 1)};
}

/** The id of the row of a device or folder: its listing's key, marked. */
export function listingRowId(key: string): string {
  return `dir:${key}`;
}

/** Rows for what is in a listing. */
function contents(key: string, device: string, dir: string, loaded: Loaded | undefined,
  listings: ReadonlyMap<string, Loaded>): Row[] {
  if (loaded == null || loaded.status === 'loading') {
    return [{type: 'loading', id: `loading:${key}`}];
  }
  if (loaded.status === 'error') {
    return [{type: 'error', id: `error:${key}`, key, error: loaded.error}];
  }
  const {listing} = loaded;
  const rows: Row[] = listing.folders.map(folder => {
    const k = listingKey(device, folder.dir);
    return {
      type: 'folder',
      id: listingRowId(k),
      device,
      folder,
      key: k,
      children: contents(k, device, folder.dir, listings.get(k), listings),
    };
  });
  // By the path's exact bytes (its text says them unless there is
  // `path_hex`; no path holds NUL), so a file keeps its row, and whether it
  // is open, when its folder loads again. Two paths with the same text (a
  // byte that is not UTF-8, and its escape spelled out) get rows of their own.
  listing.files.forEach(entry => {
    // A file ingested as its own --root-path has no basename.
    const file = entry.path === '/' ? {...entry, name: '/'} : entry;
    const exact = file.path_hex != null ? `hex:${file.path_hex}` : `text:${file.path}`;
    const id = `file:${key}\u0000${exact}`;
    rows.push({
      type: 'file',
      id,
      device,
      file,
      // Expandable only with several versions; listed newest first.
      children:
        file.versions.length > 1
          ? file.versions.map((version, j) => ({
              type: 'version',
              id: `${id}\u0000${j}`,
              device,
              file,
              version,
              isCurrent: j === 0,
            }))
          : [],
    });
  });
  if (listing.more_files > 0) {
    rows.push({
      type: 'more',
      id: `more:${key}`,
      key,
      device,
      dir,
      count: listing.more_files,
      isLoading: loaded.isLoadingMore,
      error: loaded.moreError,
    });
  }
  return rows;
}

/** The tree: a row per device, with what is loaded beneath it. */
export function buildRows(
  devices: FolderDevice[],
  listings: ReadonlyMap<string, Loaded>,
): Row[] {
  return devices.map(device => {
    const key = listingKey(device.name, '');
    return {
      type: 'device',
      id: listingRowId(key),
      device,
      key,
      children: contents(key, device.name, '', listings.get(key), listings),
    };
  });
}

/** Whether a row shows an expander, loaded or not. */
export function isExpandable(row: Row): boolean {
  return (
    row.type === 'device' ||
    row.type === 'folder' ||
    (row.type === 'file' && row.file.versions.length > 1)
  );
}

/** A further page of files appended to a listing. */
export function appendPage(listing: FolderListing, page: FolderListing): FolderListing {
  return {
    folders: listing.folders,
    files: [...listing.files, ...page.files],
    more_files: page.more_files,
  };
}

/** Files a folder lists per request: the server's page. */
export const FILES_PAGE = 500;

/** The button that loads the next page of a folder's files. */
export function moreLabel(left: number): string {
  return left <= FILES_PAGE
    ? `Show ${left.toLocaleString()} more`
    : `Show ${FILES_PAGE} more of ${left.toLocaleString()}`;
}

/** "3 versions" */
export function versionsLabel(n: number): string {
  return `${n.toLocaleString()} versions`;
}

/**
 * The listings to load: of the rows shown (none under a closed row), the
 * devices and folders that are open but neither loaded nor loading, or
 * loaded before files changed.
 */
export function toLoad(
  shown: readonly Row[],
  expanded: ReadonlySet<string>,
  listings: ReadonlyMap<string, Loaded>,
): string[] {
  return shown.flatMap(row => {
    if ((row.type !== 'device' && row.type !== 'folder') || !expanded.has(row.id)) return [];
    const loaded = listings.get(row.key);
    return loaded == null || (loaded.status === 'done' && loaded.isStale) ? [row.key] : [];
  });
}

/**
 * The listings kept when files changed: loaded ones, marked to load again
 * (with as many files), and shown until then. Others load again from scratch.
 */
export function markStale(listings: ReadonlyMap<string, Loaded>): Map<string, Loaded> {
  const next = new Map<string, Loaded>();
  for (const [key, loaded] of listings) {
    if (loaded.status === 'done') {
      next.set(key, {...loaded, isStale: true, isLoadingMore: false, moreError: null});
    }
  }
  return next;
}

/** A listing that holds just one folder: opened at once, as a chain would be. */
export function onlyFolder(listing: FolderListing): Folder | null {
  return listing.files.length === 0 && listing.folders.length === 1
    ? listing.folders[0]
    : null;
}

/** How many files match (paths, on all devices), once known; loading or
 *  not; the place Near named, as /api/find says; for which filters. */
export type FolderStatus = {
  files: number | null;
  isLoading: boolean;
  nearPlace: string | null;
  /** Why the search failed, if it did. */
  error: ApiError | null;
  /** The filters this status is for: until the view has seen others, a
   *  status kept from before speaks of an earlier search. */
  filters: Filters | null;
};

/**
 * The status while the tree loads for `filters`, after `last` was reported.
 * Files changed (the same filters): the numbers stay until the new ones
 * arrive, as the tree does. A new search knows none yet.
 */
export function loadingStatus(last: FolderStatus | null, filters: Filters): FolderStatus {
  return last != null && last.filters === filters
    ? {...last, isLoading: true}
    : {files: null, isLoading: true, nearPlace: null, error: null, filters};
}

/** What a device or folder row downloads as a zip: the folder (`dir` in
 *  hex; empty for the whole device) and how the dialog names it. */
export type ZipTarget = {device: string; dir: string; title: string};

export function zipTarget(row: Row): ZipTarget | null {
  switch (row.type) {
    case 'device':
      return {device: row.device.name, dir: '', title: row.device.name};
    case 'folder':
      return {device: row.device, dir: row.folder.dir, title: row.folder.path};
    default:
      return null;
  }
}

/** "3 files, 1.5 KiB" */
export function zipSummaryLabel(files: number, size: number): string {
  return `${files.toLocaleString()} ${files === 1 ? 'file' : 'files'}, ${bytes(size)}`;
}

/** What ticking a row selects, and how the delete dialog names it: a
 *  device, a folder or a file (not a version, nor the rows that load). */
export function pickTarget(row: Row): {node: Node; label: string} | null {
  switch (row.type) {
    case 'device':
      return {node: {device: row.device.name, path: ''}, label: row.device.name};
    case 'folder':
      return {
        node: {device: row.device, path: row.folder.dir},
        label: `${row.device}:${row.folder.path}`,
      };
    case 'file':
      // A mark at / selects the entire folder, never just the file named /.
      if (row.file.path === '/') return null;
      return {
        node: {device: row.device, path: pathHex(row.file)},
        label: `${row.device}:${row.file.path}`,
      };
    default:
      return null;
  }
}
