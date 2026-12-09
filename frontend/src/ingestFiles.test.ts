import {expect, test} from 'bun:test';
import {
  ALONE_FROM_BYTES,
  GROUP_MAX_BYTES,
  GROUP_MAX_FILES,
  deviceProblem,
  folderPrefix,
  groupUploads,
  isBadPath,
  isExcluded,
  logNameLength,
  relativePath,
  uploadBody,
  withoutRepeats,
} from './ingestFiles';

const sized = (size: number) => ({file: {size}});

test('paths are absolute, from the folder picked or dropped', () => {
  expect(relativePath('a.jpg', '')).toBe('/a.jpg');
  expect(relativePath('a.jpg', 'Photos/2019/a.jpg')).toBe('/Photos/2019/a.jpg');
  expect(relativePath('a.jpg', '/Photos/a.jpg')).toBe('/Photos/a.jpg');
});

test('names castle ingest skips are skipped, in folders too', () => {
  expect(isExcluded('/Photos/a.jpg')).toBe(false);
  expect(isExcluded('/Photos/.DS_Store')).toBe(true);
  expect(isExcluded('/Photos/.stversions/a.jpg')).toBe(true);
  expect(isExcluded('/Photos/.syncthing.a.jpg.tmp')).toBe(true);
  expect(isExcluded('/Photos/~syncthing~a.jpg.tmp')).toBe(true);
});

test('a folder to put the files under must be absolute and plain', () => {
  expect(folderPrefix('')).toBe('');
  expect(folderPrefix('  ')).toBe('');
  expect(folderPrefix('/Users/sam/')).toBe('/Users/sam');
  expect(folderPrefix('/')).toBe('');
  expect(folderPrefix('Users/sam')).toBeNull();
  expect(folderPrefix('/Users//sam')).toBeNull();
  expect(folderPrefix('/Users/../sam')).toBeNull();
});

test('device names are checked as the server checks them', () => {
  expect(deviceProblem('web')).toBeNull();
  expect(deviceProblem('Sam’s phone')).toBeNull();
  expect(deviceProblem('') != null).toBe(true);
  expect(deviceProblem(' web') != null).toBe(true);
  expect(deviceProblem('x'.repeat(81)) != null).toBe(true);
  expect(deviceProblem('a\nb') != null).toBe(true);
  // As long as its log file's name may be, as the server counts it.
  expect(deviceProblem('東'.repeat(24))).toBeNull();
  expect(deviceProblem('東'.repeat(25)) != null).toBe(true);
  expect(deviceProblem('!'.repeat(73))).toBeNull();
  expect(deviceProblem('!'.repeat(74)) != null).toBe(true);
  expect(logNameLength('.a.b')).toBe(6);
});

test('bad paths', () => {
  expect(isBadPath('/a/b')).toBe(false);
  expect(isBadPath('/a/../b')).toBe(true);
  expect(isBadPath('/a//b')).toBe(true);
  expect(isBadPath(`/${'a'.repeat(4095)}`)).toBe(false);
  expect(isBadPath(`/${'a'.repeat(4096)}`)).toBe(true);
});

test('small files are grouped, big ones go alone', () => {
  const big = sized(ALONE_FROM_BYTES);
  const groups = groupUploads([sized(1), sized(2), big, sized(3)]);
  expect(groups.map(g => g.map(e => e.file.size))).toEqual([[ALONE_FROM_BYTES], [1, 2, 3]]);

  const many = Array.from({length: GROUP_MAX_FILES + 1}, () => sized(1));
  expect(groupUploads(many).map(g => g.length)).toEqual([GROUP_MAX_FILES, 1]);

  const half = ALONE_FROM_BYTES - 1;
  const n = Math.floor(GROUP_MAX_BYTES / half);
  const full = Array.from({length: n + 1}, () => sized(half));
  expect(groupUploads(full).map(g => g.length)).toEqual([n, 1]);
  expect(groupUploads([])).toEqual([]);
});

test('files dropped twice are listed once', () => {
  const file = new File(['x'], 'a.txt', {lastModified: 5});
  const other = new File(['y'], 'a.txt', {lastModified: 6});
  const entries = withoutRepeats([
    {file, path: '/a.txt'},
    {file, path: '/a.txt'},
    {file: other, path: '/a.txt'},
  ]);
  expect(entries.length).toBe(2);
});

test('an upload is a line of JSON, then the files', async () => {
  const a = new File(['alpha'], 'a.txt', {lastModified: 1_700_000_000_123});
  const b = new File(['beta'], 'b.txt', {lastModified: 7});
  const body = uploadBody(
    [
      {file: a, path: '/N/a.txt'},
      {file: b, path: '/N/b.txt'},
    ],
    '/Users/sam',
    {device: 'phone', allowRemoved: false, ocr: true, tags: ['Lisbon trip']},
  );
  const text = await body.text();
  const [line, rest] = [text.slice(0, text.indexOf('\n')), text.slice(text.indexOf('\n') + 1)];
  expect(JSON.parse(line)).toEqual({
    device: 'phone',
    allow_removed: false,
    ocr: true,
    tags: ['Lisbon trip'],
    files: [
      {path: '/Users/sam/N/a.txt', size: 5, modified: 1_700_000_000_123},
      {path: '/Users/sam/N/b.txt', size: 4, modified: 7},
    ],
  });
  expect(rest).toBe('alphabeta');
});
