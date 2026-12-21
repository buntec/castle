// Files picked or dropped for *Add files*: their paths, which are skipped,
// and how they are grouped into uploads. See `src/web_ingest.rs`.

/** A file to add, and the path it is logged under. */
export type Entry = {
  file: File;
  /** Relative to the folder picked or dropped, from `/`: `/Photos/a.jpg`. */
  path: string;
};

/** Skipped by name, file or folder, as `castle ingest` skips them by default. */
const EXCLUDED = new Set(['.stfolder', '.stversions', '.stignore', '.DS_Store']);

export function isExcludedName(name: string): boolean {
  return EXCLUDED.has(name) || name.startsWith('.syncthing.') || name.startsWith('~syncthing~');
}

/** Whether a file at `path` is skipped: its name or a folder's on the way. */
export function isExcluded(path: string): boolean {
  return path.split('/').some(isExcludedName);
}

/** A file's path from what the browser says: `/` + its path relative to the
 *  folder picked (`webkitRelativePath`) or dropped (`fullPath`), else its name. */
export function relativePath(name: string, relative: string): string {
  const parts = (relative !== '' ? relative : name).split('/').filter(p => p !== '');
  return `/${parts.join('/')}`;
}

/**
 * The folder the files are put under, as typed: `` (none) or an absolute
 * path such as `/Users/sam`, without a trailing `/`. Null if it is not one.
 */
export function folderPrefix(typed: string): string | null {
  const t = typed.trim().replace(/\/+$/, '');
  if (t === '') return '';
  if (!t.startsWith('/')) return null;
  const parts = t.slice(1).split('/');
  return parts.some(p => p === '' || p === '.' || p === '..') ? null : t;
}

/** Why a device name cannot be used, as the server checks it; null if it can. */
export function deviceProblem(device: string): string | null {
  if (device.trim() === '') return 'Name the device the files come from';
  if (device.trim() !== device) return 'Remove the spaces at the start or end';
  if ([...device].length > 80) return 'At most 80 characters';
  // Control characters: the server refuses them.
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f-\u009f]/.test(device)) return 'No control characters';
  if (logNameLength(device) > MAX_LOG_NAME) return 'Too long to name its log file: shorten it';
  return null;
}

/** The longest log file name of a device, before `.jsonl` (`MAX_LOG_NAME` in
 *  `src/web_ingest.rs`). */
const MAX_LOG_NAME = 220;

/** Bytes of a device's log file name: ASCII letters, digits, `-`, `_` and
 *  `.` (not first) as they are, every other UTF-8 byte as `%XX`. */
export function logNameLength(device: string): number {
  let n = 0;
  new TextEncoder().encode(device).forEach((b, i) => {
    const c = String.fromCharCode(b);
    n += /[A-Za-z0-9_-]/.test(c) || (c === '.' && i > 0) ? 1 : 3;
  });
  return n;
}

/** Longest path the server takes, in UTF-8 bytes. */
const MAX_PATH = 4096;

/** Whether the server refuses a path: a part `.` or `..`, which a browser
 *  should never give, a NUL, or more than 4096 bytes. */
export function isBadPath(path: string): boolean {
  return (
    path.includes('\0') ||
    new TextEncoder().encode(path).length > MAX_PATH ||
    path
      .split('/')
      .slice(1)
      .some(p => p === '' || p === '.' || p === '..')
  );
}

/** Drop entries listed twice (the same folder dropped again): same path, size and time. */
export function withoutRepeats(entries: Entry[]): Entry[] {
  const seen = new Set<string>();
  return entries.filter(e => {
    const key = `${e.path}\u0000${e.file.size}\u0000${e.file.lastModified}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

/** Small files go several to an upload, one log sync for all of them. */
export const GROUP_MAX_FILES = 50;
export const GROUP_MAX_BYTES = 32 * 1024 * 1024;
/** Files this big go alone: one that fails or is sent again takes no others along. */
export const ALONE_FROM_BYTES = 8 * 1024 * 1024;

/** Split files into uploads, keeping their order within each. */
export function groupUploads<T extends {file: {size: number}}>(entries: T[]): T[][] {
  const groups: T[][] = [];
  let group: T[] = [];
  let bytes = 0;
  for (const e of entries) {
    if (e.file.size >= ALONE_FROM_BYTES) {
      groups.push([e]);
      continue;
    }
    if (group.length === GROUP_MAX_FILES || (group.length > 0 && bytes + e.file.size > GROUP_MAX_BYTES)) {
      groups.push(group);
      group = [];
      bytes = 0;
    }
    group.push(e);
    bytes += e.file.size;
  }
  if (group.length > 0) groups.push(group);
  return groups;
}

/** What the server is told of a file (`FileEntry`). */
export type FileInfo = {path: string; size: number; modified: number};

export function fileInfo(e: Entry, prefix: string): FileInfo {
  return {path: prefix + e.path, size: e.file.size, modified: e.file.lastModified};
}

/** The first line of an upload, then the files' bytes. */
export function uploadBody(
  entries: Entry[],
  prefix: string,
  options: {device: string; allowRemoved: boolean; ocr: boolean; tags: string[]},
  scan?: 'pdf' | 'pdf_with_originals' | 'capture',
): Blob {
  const manifest = {
    scan,
    device: options.device,
    allow_removed: options.allowRemoved,
    ocr: options.ocr,
    tags: options.tags,
    files: entries.map(e => fileInfo(e, prefix)),
  };
  return new Blob([JSON.stringify(manifest), '\n', ...entries.map(e => e.file)]);
}
