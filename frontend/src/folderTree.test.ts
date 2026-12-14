import {expect, test} from 'bun:test';
import {ApiError, NO_FILTERS} from './api';
import type {FileVersion, Filters, FolderListing} from './api';
import {
  appendPage,
  buildRows,
  isExpandable,
  listingKey,
  listingRowId,
  loadingStatus,
  markStale,
  moreLabel,
  onlyFolder,
  parseKey,
  pickTarget,
  toLoad,
  versionsLabel,
  zipSummaryLabel,
  zipTarget,
} from './folderTree';
import type {FolderStatus, Loaded, Row} from './folderTree';

const version = (hash: string, first_at = 1): FileVersion => ({
  hash,
  size: 1,
  mtime: null,
  first_at,
  last_at: first_at,
  kind: 'text',
  mime: 'text/plain',
  taken_at: null,
});

const done = (listing: FolderListing): Loaded => ({
  status: 'done',
  listing,
  isLoadingMore: false,
  moreError: null,
  isStale: false,
});

const top: FolderListing = {
  folders: [{name: '/home/sam', dir: '2f686f6d652f73616d2f', path: '/home/sam/', files: 3, bytes: 3}],
  files: [],
  more_files: 0,
};
const sam: FolderListing = {
  folders: [],
  files: [
    {name: 'notes.txt', path: '/home/sam/notes.txt', versions: [version('b', 2), version('a', 1)]},
    {name: 'todo.txt', path: '/home/sam/todo.txt', versions: [version('c')]},
  ],
  more_files: 600,
};

/** Each row as `type id`, children indented. */
function shape(rows: Row[], depth = 0): string[] {
  return rows.flatMap(r => [
    `${'  '.repeat(depth)}${r.type}`,
    ...('children' in r ? shape(r.children, depth + 1) : []),
  ]);
}

test('keys round-trip, whatever a device is called', () => {
  for (const device of ['laptop', 'a:b', 'dir:x', '']) {
    expect(parseKey(listingKey(device, '2f61'))).toEqual({device, dir: '2f61'});
  }
});

test('rows show what is loaded, loading and failed', () => {
  const devices = [
    {name: 'laptop', files: 3, bytes: 3},
    {name: 'phone', files: 1, bytes: 1},
    {name: 'tablet', files: 1, bytes: 1},
  ];
  const listings = new Map<string, Loaded>([
    [listingKey('laptop', ''), done(top)],
    [listingKey('laptop', top.folders[0].dir), done(sam)],
    [listingKey('phone', ''), {status: 'loading'}],
    [listingKey('tablet', ''), {status: 'error', error: new ApiError(503, 'busy')}],
  ]);
  const rows = buildRows(devices, listings);
  expect(shape(rows)).toEqual([
    'device',
    '  folder',
    '    file',
    '      version',
    '      version',
    '    file',
    '    more',
    'device',
    '  loading',
    'device',
    '  error',
  ]);
  const folder = rows[0].type === 'device' ? rows[0].children[0] : null;
  expect(folder?.id).toBe(listingRowId(listingKey('laptop', top.folders[0].dir)));
  // Only files with several versions expand.
  const files = folder != null && 'children' in folder ? folder.children : [];
  expect(files.map(isExpandable)).toEqual([true, false, false]);
  const versions = files[0].type === 'file' ? files[0].children : [];
  expect(versions.map(v => (v.type === 'version' ? [v.version.hash, v.isCurrent] : null))).toEqual(
    [
      ['b', true],
      ['a', false],
    ],
  );
  expect(files[2].type === 'more' ? files[2].count : null).toBe(600);
  // Ids are unique.
  const ids = new Set<string>();
  const walk = (rs: Row[]) =>
    rs.forEach(r => {
      expect(ids.has(r.id)).toBe(false);
      ids.add(r.id);
      if ('children' in r) walk(r.children);
    });
  walk(rows);
});

test('a file recorded as / has a label and cannot tick the entire folder', () => {
  const root = {name: '/', dir: '2f', path: '/', files: 1, bytes: 1};
  const file = {name: '', path: '/', versions: [version('a')]};
  const listings = new Map([
    [listingKey('disk', ''), done({folders: [root], files: [], more_files: 0})],
    [listingKey('disk', '2f'), done({folders: [], files: [file], more_files: 0})],
  ]);
  const [device] = buildRows([{name: 'disk', files: 1, bytes: 1}], listings);
  if (device.type !== 'device') throw new Error('missing device');
  const [folder] = device.children;
  if (folder.type !== 'folder') throw new Error('missing folder');
  const [row] = folder.children;
  if (row.type !== 'file') throw new Error('missing file');
  expect(row.file.name).toBe('/');
  expect(pickTarget(row)).toBeNull();
  expect(pickTarget(folder)?.node.path).toBe('2f');
});

test('only open, shown folders that are not loaded or loading are loaded', () => {
  const laptop = listingKey('laptop', '');
  const phone = listingKey('phone', '');
  const devices = [
    {name: 'laptop', files: 3, bytes: 3},
    {name: 'phone', files: 1, bytes: 1},
  ];
  const sub = listingKey('laptop', top.folders[0].dir);
  const open = new Set([listingRowId(laptop), listingRowId(phone), listingRowId(sub)]);
  const rows = (listings: Map<string, Loaded>) =>
    buildRows(devices, listings).flatMap(function flat(r): Row[] {
      return [r, ...('children' in r && open.has(r.id) ? r.children.flatMap(flat) : [])];
    });
  // The subfolder's row is not there before its parent is loaded.
  expect(toLoad(rows(new Map()), open, new Map())).toEqual([laptop, phone]);
  const loading = new Map<string, Loaded>([[laptop, {status: 'loading'}]]);
  expect(toLoad(rows(loading), open, loading)).toEqual([phone]);
  const loaded = new Map<string, Loaded>([[laptop, done(top)], [phone, {status: 'loading'}]]);
  expect(toLoad(rows(loaded), open, loaded)).toEqual([sub]);
  // Open under a closed device, or with no devices at all: nothing loads.
  const closed = new Set([listingRowId(sub)]);
  const onlyTop = buildRows(devices, loaded);
  expect(toLoad(onlyTop, closed, new Map([[laptop, done(top)]]))).toEqual([]);
  expect(toLoad(buildRows([], new Map()), open, new Map())).toEqual([]);
  // Files changed: what was loaded stays, and loads again; the rest from scratch.
  const stale = markStale(new Map<string, Loaded>([...loaded, [sub, done(sam)]]));
  expect([...stale.keys()]).toEqual([laptop, sub]);
  expect(shape(buildRows(devices, stale)).slice(0, 3)).toEqual(['device', '  folder', '    file']);
  expect(toLoad(rows(stale), open, stale)).toEqual([laptop, sub, phone]);
});

test('a file keeps its row when its folder loads again with other files', () => {
  const devices = [{name: 'laptop', files: 3, bytes: 3}];
  const fileIds = (listing: FolderListing) => {
    const rows = buildRows(
      devices,
      new Map<string, Loaded>([
        [listingKey('laptop', ''), done(top)],
        [listingKey('laptop', top.folders[0].dir), done(listing)],
      ]),
    );
    const folder = rows[0].type === 'device' ? rows[0].children[0] : null;
    return folder != null && 'children' in folder
      ? folder.children.flatMap(r => (r.type === 'file' ? [[r.file.name, r.id]] : []))
      : [];
  };
  const before = new Map(fileIds(sam).map(([name, id]) => [name, id]));
  const after = new Map(fileIds({...sam, files: sam.files.slice(1)}).map(([name, id]) => [name, id]));
  expect(after.get('todo.txt')).toBe(before.get('todo.txt'));
  // Two paths with the same text, one of them not UTF-8 (with `path_hex`),
  // get rows of their own, each kept when the other goes.
  const escaped = {...sam.files[1], name: 'caf\\xE9.txt', path: '/home/sam/caf\\xE9.txt'};
  const odd = {...escaped, name_hex: '636166e92e747874', path_hex: '2f686f6d652f73616d2f636166e92e747874'};
  const both = new Map(fileIds({...sam, files: [escaped, odd]}).map(([, id]) => [id, id]));
  expect(both.size).toBe(2);
  const oddAlone = fileIds({...sam, files: [odd]})[0][1];
  expect(both.has(oddAlone)).toBe(true);
});

test('pages of files add up; a folder alone in its folder opens', () => {
  const more = appendPage(sam, {folders: [], files: sam.files.slice(0, 1), more_files: 100});
  expect(more.files.length).toBe(3);
  expect(more.more_files).toBe(100);
  expect(onlyFolder(top)).toBe(top.folders[0]);
  expect(onlyFolder(sam)).toBeNull();
  expect(versionsLabel(3)).toBe('3 versions');
  expect(moreLabel(200)).toBe('Show 200 more');
  expect(moreLabel(700)).toBe('Show 500 more of 700');
  expect(versionsLabel(1200)).toBe(`${(1200).toLocaleString()} versions`);
});

test('files changed: the status keeps its numbers while the same search loads again', () => {
  const filters: Filters = {...NO_FILTERS, text: 'invoice', near: 'Springfield'};
  const found: FolderStatus = {
    files: 0,
    isLoading: false,
    nearPlace: 'Springfield, US',
    error: null,
    filters,
  };
  // The same filters: "No files match" and the place stay, loading.
  expect(loadingStatus(found, filters)).toEqual({...found, isLoading: true});
  expect(loadingStatus({...found, files: 12}, filters).files).toBe(12);
  // Another search knows nothing yet, nor does the first load.
  const other: Filters = {...filters, text: 'receipt'};
  expect(loadingStatus(found, other)).toEqual({
    files: null,
    isLoading: true,
    nearPlace: null,
    error: null,
    filters: other,
  });
  expect(loadingStatus(null, filters).files).toBeNull();
  // Filters alike but set anew (another search) are not the same filters.
  expect(loadingStatus(found, {...filters}).files).toBeNull();
  // Loading again after a failure: still nothing known, the error kept
  // (an invalid path glob stays shown under its field).
  const error = new ApiError(400, "error parsing glob '*.{jpg': unclosed alternate group");
  const failed: FolderStatus = {files: null, isLoading: false, nearPlace: null, error, filters};
  expect(loadingStatus(failed, filters).files).toBeNull();
  expect(loadingStatus(failed, filters).error).toBe(error);
  expect(loadingStatus(failed, other).error).toBeNull();
});

test('device and folder rows download as zip, other rows do not', () => {
  const rows = buildRows(
    [{name: 'laptop', files: 2, bytes: 3}],
    new Map([
      [
        listingKey('laptop', ''),
        done({
          folders: [
            {name: '/home/sam', dir: '2f686f6d652f73616d2f', path: '/home/sam/', files: 2, bytes: 3},
          ],
          files: [],
          more_files: 0,
        }),
      ],
    ]),
  );
  const device = rows[0];
  expect(zipTarget(device)).toEqual({device: 'laptop', dir: '', title: 'laptop'});
  const folder = device.type === 'device' ? device.children[0] : null;
  expect(folder != null && zipTarget(folder)).toEqual({
    device: 'laptop',
    dir: '2f686f6d652f73616d2f',
    title: '/home/sam/',
  });
  expect(zipTarget({type: 'loading', id: 'x'})).toBeNull();
});

test('zip summaries', () => {
  expect(zipSummaryLabel(1, 512)).toBe('1 file, 512 B');
  expect(zipSummaryLabel(1234, 1536)).toBe(`${(1234).toLocaleString()} files, 1.5 KiB`);
});

test('what ticking a row selects: a device, a folder or a file, by its bytes', () => {
  const rows = buildRows(
    [{name: 'laptop', files: 3, bytes: 3}],
    new Map<string, Loaded>([
      [listingKey('laptop', ''), done(top)],
      [listingKey('laptop', top.folders[0].dir), done(sam)],
    ]),
  );
  const device = rows[0];
  expect(pickTarget(device)).toEqual({node: {device: 'laptop', path: ''}, label: 'laptop'});
  const folder = device.type === 'device' ? device.children[0] : device;
  expect(pickTarget(folder)).toEqual({
    node: {device: 'laptop', path: '2f686f6d652f73616d2f'},
    label: 'laptop:/home/sam/',
  });
  const file = folder.type === 'folder' ? folder.children[0] : folder;
  expect(pickTarget(file)).toEqual({
    node: {device: 'laptop', path: '2f686f6d652f73616d2f6e6f7465732e747874'},
    label: 'laptop:/home/sam/notes.txt',
  });
  // Versions are ticked by themselves; rows that load, not at all.
  const version = file.type === 'file' ? file.children[1] : file;
  expect(version.type).toBe('version');
  expect(pickTarget(version)).toBeNull();
  expect(pickTarget({type: 'loading', id: 'x'})).toBeNull();
});
