/**
 * The UI's light/dark/system choice. The root `Theme` takes it as `mode`.
 *
 * The browser's stored choice wins; without one, the default `castle serve`
 * writes into index.html (`[serve] theme` in the config file); without that,
 * the system's setting. `public/theme-init.js` applies the same rule before
 * the first paint: keep the two in step.
 */

export type ThemeChoice = 'system' | 'light' | 'dark';

/** localStorage key, beside `castle-view`, `castle-sort`, `castle-thumbnails` and `castle-timeline`. */
export const THEME_KEY = 'castle-theme';

const CHOICES: readonly ThemeChoice[] = ['system', 'light', 'dark'];

export function parseTheme(value: string | null | undefined): ThemeChoice | null {
  return CHOICES.find(c => c === value) ?? null;
}

/** The choice in effect: stored, else configured, else the system's. */
export function themeChoice(
  stored: string | null | undefined,
  configured: string | null | undefined,
): ThemeChoice {
  return parseTheme(stored) ?? parseTheme(configured) ?? 'system';
}

/** The default index.html names, as `castle serve` wrote it. */
export function configuredTheme(doc: Document = document): string | null {
  return doc.querySelector('meta[name="castle-theme"]')?.getAttribute('content') ?? null;
}
