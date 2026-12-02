import {expect, test} from 'bun:test';
import {
  NO_PICKS,
  isEmpty,
  isVersionPicked,
  pathHex,
  pickScope,
  pickState,
  selectionContext,
  selectionRequest,
  setPicked,
  setVersionPicked,
  withoutUnused,
} from './folderSelection';
import type {FolderPicks, Node} from './folderSelection';

const hex = (s: string) => pathHex({path: s});
const device: Node = {device: 'laptop', path: ''};
const pics: Node = {device: 'laptop', path: hex('/home/sam/pics/')};
const y2023: Node = {device: 'laptop', path: hex('/home/sam/pics/2023/')};
const beach: Node = {device: 'laptop', path: hex('/home/sam/pics/2023/beach.jpg')};
const notes: Node = {device: 'laptop', path: hex('/home/sam/pics/notes.txt')};
const picsOld: Node = {device: 'laptop', path: hex('/home/sam/pics-old/')};
const phone: Node = {device: 'phone', path: ''};

const tick = (p: FolderPicks, n: Node, on = true) => setPicked(p, n, `label ${n.path}`, on);

test('a file path in hex: its text, or the bytes the server gave', () => {
  expect(hex('/a b')).toBe('2f612062');
  expect(hex('/é')).toBe('2fc3a9');
  expect(pathHex({path: '/caf\\xE9', path_hex: '2f636166e9'})).toBe('2f636166e9');
});

test('a folder ticked selects what is under it, not folders that only start the same', () => {
  const p = tick(NO_PICKS, pics);
  expect(pickState(p, pics)).toBe(true);
  expect(pickState(p, beach)).toBe(true);
  expect(pickState(p, picsOld)).toBe(false);
  // Above it: something under it is selected.
  expect(pickState(p, device)).toBe('indeterminate');
  expect(pickState(p, phone)).toBe(false);
  expect(isEmpty(p)).toBe(false);
  expect(isEmpty(NO_PICKS)).toBe(true);
});

test('unticking inside a ticked folder leaves it out; ticking again puts it back', () => {
  let p = tick(NO_PICKS, pics);
  p = tick(p, y2023, false);
  expect(pickState(p, pics)).toBe('indeterminate');
  expect(pickState(p, y2023)).toBe(false);
  expect(pickState(p, beach)).toBe(false);
  expect(pickState(p, notes)).toBe(true);
  // A file ticked again inside the folder left out.
  p = tick(p, beach);
  expect(pickState(p, y2023)).toBe('indeterminate');
  expect(pickState(p, beach)).toBe(true);
  expect(selectionRequest(p).marks).toEqual([
    {device: 'laptop', path: pics.path, include: true},
    {device: 'laptop', path: y2023.path, include: false},
    {device: 'laptop', path: beach.path, include: true},
  ]);
  expect(pickScope(p)).toEqual({labels: [`label ${pics.path}`, `label ${beach.path}`], excluded: 1});
  // Ticking 2023 again drops what was marked under it: no marks left but pics.
  p = tick(p, y2023);
  expect(pickState(p, pics)).toBe(true);
  expect(selectionRequest(p).marks).toEqual([{device: 'laptop', path: pics.path, include: true}]);
});

test('ticking an indeterminate row selects all of it; unticking clears it', () => {
  let p = tick(tick(NO_PICKS, pics), y2023, false);
  p = tick(p, device);
  expect(selectionRequest(p).marks).toEqual([{device: 'laptop', path: '', include: true}]);
  expect(pickState(p, beach)).toBe(true);
  p = tick(p, device, false);
  expect(p.marks.size).toBe(0);
  expect(isEmpty(p)).toBe(true);
});

test('earlier versions are ticked by themselves and go when a folder above is unticked', () => {
  const v = {...notes, hash: 'a'.repeat(64), label: 'laptop:/home/sam/pics/notes.txt'};
  let p = setVersionPicked(NO_PICKS, v, true);
  expect(isVersionPicked(p, v)).toBe(true);
  expect(pickState(p, notes)).toBe('indeterminate');
  expect(pickState(p, pics)).toBe('indeterminate');
  expect(pickScope(p).labels).toEqual(['laptop:/home/sam/pics/notes.txt (earlier version)']);
  expect(selectionRequest(p).versions).toEqual([
    {device: 'laptop', path: notes.path, hash: v.hash},
  ]);
  // Ticking the folder keeps it (a folder holds current contents only).
  p = tick(p, pics);
  expect(isVersionPicked(p, v)).toBe(true);
  expect(pickState(p, pics)).toBe(true);
  p = tick(p, pics, false);
  expect(isVersionPicked(p, v)).toBe(false);
  expect(isEmpty(p)).toBe(true);
  p = setVersionPicked(setVersionPicked(NO_PICKS, v, true), v, false);
  expect(isEmpty(p)).toBe(true);
});

test('what the dialogs say: the files also elsewhere, what was ticked and left out', () => {
  const p = tick(tick(NO_PICKS, pics), y2023, false);
  const reply = {files: 2, paths: 3, bytes: 9, unused: {marks: [], versions: []}};
  expect(selectionContext(reply, p)).toEqual({
    elsewhere: new Set(),
    elsewhereDevices: [],
    otherPaths: [],
    otherPathCount: 0,
    scope: [`label ${pics.path}`],
    excluded: 1,
  });
  const other = {device: 'phone', path: '/DCIM/beach.jpg'};
  const c = selectionContext(
    {
      ...reply,
      elsewhere: {files: 1, hashes: ['h'], devices: ['phone'], other_paths: [other], other_path_count: 3},
    },
    p,
  );
  expect([...c.elsewhere]).toEqual(['h']);
  expect([c.elsewhereDevices, c.otherPaths, c.otherPathCount]).toEqual([['phone'], [other], 3]);
});

test('rows that select nothing are dropped, by their place in the request', () => {
  const v = {...notes, hash: 'a'.repeat(64), label: 'laptop:/home/sam/pics/notes.txt'};
  let p = tick(tick(tick(NO_PICKS, pics), y2023, false), phone);
  p = setVersionPicked(p, v, true);
  expect(withoutUnused(p, {marks: [], versions: []})).toBe(p);
  const q = withoutUnused(p, {marks: [0, 1], versions: [0]});
  // What the request listed second and first is gone: pics and 2023.
  expect(selectionRequest(q)).toEqual({
    marks: [{device: 'phone', path: '', include: true}],
    versions: [],
  });
  expect(pickState(q, pics)).toBe(false);
  expect(pickState(q, phone)).toBe(true);
});
