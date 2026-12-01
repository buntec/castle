import {defineTheme} from '@astryxdesign/core/theme';
import {neutralTheme} from '@astryxdesign/theme-neutral';

/**
 * The neutral theme with castle's own changes. Built ahead of time: after
 * changing it or upgrading Astryx, run `bunx astryx theme build
 * src/themes/castle/castleTheme.ts` and commit what it writes.
 */
export const castleTheme = defineTheme({
  name: 'castle',
  extends: neutralTheme,
  components: {
    // An overlay only shows something (the map's "pinch to zoom" hint): what
    // is under it keeps every click, drag and wheel.
    'overlay-scrim': {base: {pointerEvents: 'none'}},
  },
});
