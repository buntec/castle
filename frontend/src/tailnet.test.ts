import {readFileSync} from 'node:fs';
import {expect, test} from 'bun:test';
import {access, codeFromUrl, groupCode, qrPath} from './tailnet';

function docWith(content: string | null) {
  return {
    querySelector: () =>
      content == null ? null : {getAttribute: (name: string) => (name === 'content' ? content : null)},
  } as unknown as Document;
}

test('the page says which listener served it', () => {
  expect(access(docWith('tailnet'))).toBe('tailnet');
  expect(access(docWith('local'))).toBe('local');
  expect(access(docWith(null))).toBe('local');
  expect(access(docWith('Tailnet'))).toBe('local');
});

test('index.html carries the tag castle serve replaces', () => {
  const html = readFileSync(new URL('../index.html', import.meta.url), 'utf8');
  expect(html.includes('<meta name="castle-access" content="local" />')).toBe(true);
});

test('a pairing link carries its code in the fragment', () => {
  expect(codeFromUrl('/pair', '#code=ABCDE12345')).toBe('ABCDE12345');
  expect(codeFromUrl('/pair', '#code=abcde-12345')).toBe('abcde-12345');
  expect(codeFromUrl('/', '#code=ABCDE12345')).toBeNull();
  expect(codeFromUrl('/pair', '#/stats')).toBeNull();
  expect(codeFromUrl('/pair', '#code=<script>')).toBeNull();
});

test('codes are grouped for reading', () => {
  expect(groupCode('ABCDE12345')).toBe('ABCDE-12345');
  expect(groupCode(' abcde-12345 ')).toBe('ABCDE-12345');
  expect(groupCode('A')).toBe('A');
});

test('QR codes draw their dark modules', () => {
  const {size, path} = qrPath('https://box.tail1.ts.net:8071/pair#code=ABCDE12345');
  // Version 3 or so, plus the border on both sides.
  expect(size > 21).toBe(true);
  expect(path.startsWith('M')).toBe(true);
  // The border is light: nothing is drawn in column 0.
  expect(/M0 /.test(path)).toBe(false);
});
