import {InfoTip} from '@astryxdesign/core/InfoTip';
import type {TablePlugin} from '@astryxdesign/core/Table';

/** What a Date column, of files of mixed kinds, shows. */
export const DATE_INFO =
  "When a photo or video was taken, a document's date, or an audio file's release date. The date can also come from the file name";

/**
 * A table plugin that puts an InfoTip after the headers of the columns in
 * `tips` (by column key): `[name, help]`. In the header's `after` slot, so it
 * stays outside the button a sortable column wraps its label in.
 */
export function headerTips<T extends Record<string, unknown>>(
  tips: Record<string, [label: string, content: string]>,
): TablePlugin<T> {
  return {
    transformHeaderCell(props, column) {
      const tip = Object.hasOwn(tips, column.key) ? tips[column.key] : undefined;
      if (tip == null) return props;
      const info = <InfoTip label={tip[0]} content={tip[1]} size="xsm" />;
      return {
        ...props,
        after: props.after == null ? info : <>{props.after}{info}</>,
      };
    },
  };
}
