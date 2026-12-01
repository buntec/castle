import {defineTheme} from '@astryxdesign/core/theme';
import {themes, defaultThemeSlug} from './astryx-themes';

/**
 * The installed theme (astryx-themes.js, generated: not edited by hand),
 * with castle's own changes on top.
 */
export const appTheme = defineTheme({
  name: 'castle',
  extends: themes[defaultThemeSlug],
  components: {
    // An overlay only shows something (the map's "pinch to zoom" hint): what
    // is under it keeps every click, drag and wheel.
    'overlay-scrim': {base: {pointerEvents: 'none'}},
  },
});
