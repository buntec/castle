import type {SearchableItem, SearchSource} from '@astryxdesign/core/Typeahead';
import {tags} from './api';

export type TagItem = SearchableItem<{count?: number}>;

/** Tags are the same if they differ only in case. */
export function tagItem(tag: string, count?: number): TagItem {
  return {id: tag.toLowerCase(), label: tag, auxiliaryData: {count}};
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
