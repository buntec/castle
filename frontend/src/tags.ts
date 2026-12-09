// Tags as the server takes them (`src/annotate.rs`): shared by the dialogs
// that give them.
import {count} from './format';

/** The key two tags are compared by: equal ignoring case and spacing. */
function tagKey(tag: string): string {
  // Upper then lower case folds more than lower case alone (ß, SS).
  return tag.trim().replace(/\s+/g, ' ').normalize('NFD').toUpperCase().toLowerCase().normalize('NFC');
}

/** Tags as the server takes them: equal ignoring case and spacing are one. */
export function distinctTags(tags: string[]): string[] {
  const seen = new Set<string>();
  return tags.filter(t => {
    const key = tagKey(t);
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

/** Longest tag, in characters (`MAX_TAG_CHARS` in `src/annotate.rs`). */
const MAX_TAG_CHARS = 100;

/** Why the server refuses a tag (`annotate::normalize_tag`); null if it takes it. */
export function tagProblem(tag: string): string | null {
  const t = tag.normalize('NFC').trim().replace(/\s+/g, ' ');
  if (t === '') return 'A tag must not be empty';
  if ([...t].length > MAX_TAG_CHARS) return `A tag must be at most ${MAX_TAG_CHARS} characters long`;
  if (t.includes(',')) return 'A tag must not contain a comma';
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f-\u009f]/.test(t)) return 'A tag must not contain control characters';
  return null;
}

/** `“Lisbon trip”`, or `2 tags`. */
export function tagNames(tags: string[]): string {
  return tags.length === 1 ? `“${tags[0]}”` : `${tags.length} tags`;
}

function files(n: number): string {
  return `${count(n)} ${n === 1 ? 'file' : 'files'}`;
}

/** What giving tags did, in a sentence: `Tagged 120 files with “Lisbon
 *  trip”; 3 already had it.` */
export function taggedText(tags: string[], tagged: number, already: number): string {
  const them = tags.length === 1 ? 'it' : 'them';
  const rest = already > 0 ? `; ${files(already)} already had ${them}` : '';
  return `Tagged ${files(tagged)} with ${tagNames(tags)}${rest}.`;
}

/** What the server says giving tags did (`web_ingest::TagReply`). */
export type TagReply = {
  /** As written: in the store's spelling if it had the tag. */
  tags: string[];
  /** Content that gained at least one, and that had them all. */
  tagged: string[];
  already_tagged: string[];
};

/**
 * Sums up tag replies of one run, by content: each request tags a blob once,
 * but a blob can come up in several (a copy of a file in another upload).
 */
export class TagTally {
  /** As last written. */
  tags: string[];
  private gained = new Set<string>();
  private had = new Set<string>();

  constructor(tags: string[]) {
    this.tags = tags;
  }

  add(reply: TagReply) {
    if (reply.tags.length > 0) this.tags = reply.tags;
    reply.tagged.forEach(h => this.gained.add(h));
    reply.already_tagged.forEach(h => this.had.add(h));
  }

  /** Content that gained a tag in this run. */
  get tagged(): number {
    return this.gained.size;
  }

  /** Content handled that had them all already, and gained none in this run. */
  get alreadyTagged(): number {
    let n = 0;
    this.had.forEach(h => {
      if (!this.gained.has(h)) n += 1;
    });
    return n;
  }
}
