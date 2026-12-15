// Removing files from the store (`castle remove`) in the UI: whether it is
// allowed, and what the user types to confirm it.

import type {RemoveReply} from './api';

/** A successful reply reports files removed now and files already missing.
 * Both leave the selection and details, only the former count as deleted. */
export function goneHashes(reply: RemoveReply): string[] {
  return [...reply.removed, ...reply.errors.map(e => e.hash)];
}

/** For one file, this many characters of its name are typed to confirm. */
export const NAME_CHARS = 4;

/**
 * Whether the UI may remove files, as index.html's `castle-remove` tag says
 * (`serve.allow_remove`). The server refuses removals when it is off anyway.
 */
export function removeAllowed(doc: Pick<Document, 'querySelector'> = document): boolean {
  const meta = doc.querySelector('meta[name="castle-remove"]');
  return meta?.getAttribute('content') !== 'off';
}

/**
 * What to type to remove one file: the first `NAME_CHARS` characters of its
 * name as shown (non-UTF-8 bytes as `\xNN`), or the whole name if shorter.
 * Characters as a reader counts them: an emoji or an accented letter is one.
 */
export function namePrefix(name: string): string {
  const text = name.normalize('NFC');
  const segments = new Intl.Segmenter(undefined, {granularity: 'grapheme'}).segment(text);
  let prefix = '';
  let n = 0;
  for (const {segment} of segments) {
    if (n === NAME_CHARS) break;
    prefix += segment;
    n += 1;
  }
  return prefix;
}

/** Whether a file's name is typed whole to confirm: it is that short. */
export function isWholeName(name: string): boolean {
  return namePrefix(name) === name.normalize('NFC');
}

/**
 * What to type to confirm removing these files: for one, the start of its
 * name; for several, how many.
 */
export function confirmation(files: number, name: string | null): string {
  return files === 1 && name != null ? namePrefix(name) : String(files);
}

/**
 * Whether `typed` confirms: exactly what was asked, case and all (in the
 * same Unicode form). Spaces around a number of files (`isCount`) do not
 * count; around a name that starts with digits, they do.
 */
export function isConfirmed(typed: string, expected: string, isCount: boolean): boolean {
  const t = typed.normalize('NFC');
  return isCount ? t.trim() === expected : t === expected;
}
