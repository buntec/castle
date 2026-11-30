import {readFileSync} from 'node:fs';
import {expect, test} from 'bun:test';
import {THEME_KEY, configuredTheme, parseTheme, themeChoice} from './theme';

test('parseTheme takes the three choices only', () => {
  expect(parseTheme('system')).toBe('system');
  expect(parseTheme('light')).toBe('light');
  expect(parseTheme('dark')).toBe('dark');
  for (const bad of [null, undefined, '', 'Dark', ' dark', 'auto', 'neutral']) {
    expect(parseTheme(bad)).toBeNull();
  }
});

test('the stored choice wins over the configured default', () => {
  expect(themeChoice('light', 'dark')).toBe('light');
  // Choosing System in the browser overrides a configured light or dark.
  expect(themeChoice('system', 'dark')).toBe('system');
});

test('the configured default applies without a stored choice', () => {
  expect(themeChoice(null, 'dark')).toBe('dark');
  expect(themeChoice('garbage', 'light')).toBe('light');
});

test('without either, the system setting', () => {
  expect(themeChoice(null, null)).toBe('system');
  expect(themeChoice(undefined, 'bogus')).toBe('system');
});

/** A document with `<meta name="castle-theme" content=…>` (none if null). */
function fakeDocument(configured: string | null) {
  const attributes: Record<string, string> = {};
  const meta = configured == null ? null : {getAttribute: () => configured};
  return {
    attributes,
    document: {
      querySelector: (selector: string) =>
        selector === 'meta[name="castle-theme"]' ? meta : null,
      documentElement: {
        setAttribute: (name: string, value: string) => {
          attributes[name] = value;
        },
      },
    },
  };
}

test('configuredTheme reads the tag castle serve writes', () => {
  expect(configuredTheme(fakeDocument('dark').document as unknown as Document)).toBe('dark');
  expect(configuredTheme(fakeDocument(null).document as unknown as Document)).toBeNull();
});

// public/theme-init.js applies themeChoice's rule before the first paint;
// run it against every combination and compare.
const initScript = readFileSync(new URL('../public/theme-init.js', import.meta.url), 'utf8');

test('theme-init.js picks what themeChoice picks', () => {
  const stored = [null, 'system', 'light', 'dark', 'garbage', 'throws'];
  const configured = [null, 'system', 'light', 'dark', 'bogus'];
  for (const s of stored) {
    for (const c of configured) {
      const {attributes, document} = fakeDocument(c);
      const window = {
        localStorage: {
          getItem: (key: string) => {
            if (s === 'throws') throw new Error('storage refused');
            return key === THEME_KEY ? s : null;
          },
        },
      };
      new Function('window', 'document', initScript)(window, document);
      const want = themeChoice(s === 'throws' ? null : s, c);
      // System leaves <html> alone: the OS setting decides.
      expect([s, c, attributes['data-theme'] ?? 'system']).toEqual([s, c, want]);
    }
  }
});
