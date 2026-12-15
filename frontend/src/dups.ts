import {splitPath} from './format';

export const DEFAULT_THRESHOLD = 8;
export const MAX_THRESHOLD = 16;
export const GROUPS_PER_PAGE = 25;

export function similarHash(threshold = DEFAULT_THRESHOLD, offset = 0): string {
  return `#/dups/similar?threshold=${threshold}${offset ? `&offset=${offset}` : ''}`;
}

export function similarRoute(hash: string) {
  const [path, query] = hash.split('?');
  if (path !== '#/dups/similar') return null;
  const params = new URLSearchParams(query);
  const threshold = Number(params.get('threshold') || DEFAULT_THRESHOLD);
  const offset = Number(params.get('offset'));
  return {
    threshold: Number.isInteger(threshold) && threshold >= 0 && threshold <= MAX_THRESHOLD
      ? threshold : DEFAULT_THRESHOLD,
    offset: Number.isSafeInteger(offset) && offset >= 0 && offset % GROUPS_PER_PAGE === 0
      ? offset : 0,
  };
}

/** Keep the nearest folder visible even when a long common prefix is clipped. */
export function photoFolder(folder: string): string {
  const [name, parent] = splitPath(folder);
  return name && parent ? `${name} · ${parent}` : folder;
}

type Photo = {hash: string};
type Group<T extends Photo = Photo> = {total: number; photos: T[]};

export function selectOthers(picked: ReadonlySet<string>, photos: Photo[], keep: string) {
  const next = new Set(picked);
  for (const {hash} of photos) {
    if (hash === keep) next.delete(hash);
    else next.add(hash);
  }
  return next;
}

/** A pending regroup or failed refresh has no actionable photos. Keep the
 * picks separately until a fresh page tells us which ones still apply. */
export function photoSelection<T extends Photo>(groups: Group<T>[] | undefined, picked: ReadonlySet<string>) {
  const selected: T[] = [];
  let wholeGroups = 0;
  for (const {photos, total} of groups ?? []) {
    const matches = photos.filter(p => picked.has(p.hash));
    selected.push(...matches);
    if (matches.length === total) wholeGroups++;
  }
  return {selected, wholeGroups};
}

export function visiblePicks(picked: ReadonlySet<string>, groups: Group[]) {
  const shown = new Set(groups.flatMap(g => g.photos.map(p => p.hash)));
  return new Set([...picked].filter(hash => shown.has(hash)));
}

export function lastOffset(total: number) {
  return Math.floor(Math.max(0, total - 1) / GROUPS_PER_PAGE) * GROUPS_PER_PAGE;
}
