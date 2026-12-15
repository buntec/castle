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
