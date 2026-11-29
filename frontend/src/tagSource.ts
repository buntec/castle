import type {SearchableItem, SearchSource} from '@astryxdesign/core/Typeahead';
import {tags} from './api';

export type TagItem = SearchableItem<{count?: number}>;

/**
 * A tag as a token. The server writes each tag one way (tags that differ only
 * in case, in Unicode's sense, are one tag), so its spelling identifies it.
 */
export function tagItem(tag: string, count?: number): TagItem {
  return {id: tag, label: tag, auxiliaryData: {count}};
}

/**
 * The store's tags, as suggestions. Asks the server each time, so tags
 * given meanwhile (here or with `castle tag`) are suggested too.
 */
export const tagSource: SearchSource<TagItem> = {
  async search(query: string) {
    const q = query.trim().toLowerCase();
    const all = await tags();
    return all.filter(t => t.tag.toLowerCase().includes(q)).map(t => tagItem(t.tag, t.count));
  },
  bootstrap() {
    return this.search('');
  },
};
