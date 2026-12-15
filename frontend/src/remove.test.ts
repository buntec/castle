import {readFileSync} from 'node:fs';
import {expect, test} from 'bun:test';
import {confirmation, goneHashes, isConfirmed, isWholeName, namePrefix, removeAllowed} from './remove';

function docWith(content: string | null) {
  return {
    querySelector: () =>
      content == null ? null : {getAttribute: (name: string) => (name === 'content' ? content : null)},
  } as unknown as Document;
}

test('the page says whether files may be removed', () => {
  expect(removeAllowed(docWith('on'))).toBe(true);
  expect(removeAllowed(docWith('off'))).toBe(false);
  // Without the tag (Vite's dev server), the server decides.
  expect(removeAllowed(docWith(null))).toBe(true);
});

test('index.html carries the tag castle serve replaces', () => {
  const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
  expect(html.includes('<meta name="castle-remove" content="on" />')).toBe(true);
});

test('one file is confirmed by the start of its name', () => {
  expect(namePrefix('holiday.jpg')).toBe('holi');
  expect(namePrefix('a.b')).toBe('a.b');
  expect(namePrefix('')).toBe('');
  // An accented letter, written as two code points, counts once, as does an emoji.
  expect(namePrefix('Café menu.pdf')).toBe('Café');
  expect(namePrefix('👨‍👩‍👧 trip.mov')).toBe('👨‍👩‍👧 tr');
  // Bytes that are not UTF-8 are typed as shown.
  expect(namePrefix('\\xff\\xfe.txt')).toBe('\\xff');
});

test('typing must match exactly', () => {
  expect(isConfirmed('holi', 'holi', false)).toBe(true);
  expect(isConfirmed('Holi', 'holi', false)).toBe(false);
  expect(isConfirmed('hol', 'holi', false)).toBe(false);
  expect(isConfirmed('holi ', 'holi', false)).toBe(false);
  expect(isConfirmed('Café', 'Café', false)).toBe(true);
  expect(isConfirmed(' 37 ', '37', true)).toBe(true);
  expect(isConfirmed('36', '37', true)).toBe(false);
  // A name that starts with digits is still matched exactly.
  expect(isConfirmed(' 2024', '2024', false)).toBe(false);
});

test('several files are confirmed by their number', () => {
  expect(confirmation(1, 'notes.txt')).toBe('note');
  expect(confirmation(37, null)).toBe('37');
  expect(confirmation(1, null)).toBe('1');
});

test('a name is typed whole when it has no more characters than asked', () => {
  expect(isWholeName('abc')).toBe(true);
  expect(isWholeName('abcd')).toBe(true);
  expect(isWholeName('abcde')).toBe(false);
  // Characters as a reader counts them, not UTF-16 units.
  expect(isWholeName('\u{1F468}‍\u{1F469}‍\u{1F467}')).toBe(true);
  expect(isWholeName('\u{1F389}\u{1F38A}')).toBe(true);
  expect(isWholeName('été')).toBe(true);
});

test('selection cleanup includes files removed meanwhile without changing the deletion count', () => {
  const reply = {
    removed: ['a'],
    errors: [{hash: 'b', error: 'no file b'}],
    bytes: 100,
    warning: null,
  };
  expect(goneHashes(reply)).toEqual(['a', 'b']);
  expect(reply.removed).toEqual(['a']);
});
