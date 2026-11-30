import {expect, test} from 'bun:test';
import {parseTheme, themeChoice} from './theme';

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
