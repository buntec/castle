import {expect, test} from 'bun:test';
import {
  lastOffset,
  photoFolder,
  selectOthers,
  similarHash,
  similarRoute,
  visiblePicks,
  photoSelection,
} from './dups';
import {pickRange} from './usePicks';

test('duplicates defaults to identical files, similar photos to eight bits', () => {
  expect(similarRoute('#/dups')).toBeNull();
  expect(similarRoute('#/dups/similar')).toEqual({threshold: 8, offset: 0});
});

test('similar photo links preserve both ends of the range and the group page', () => {
  for (const threshold of [0, 8, 16]) {
    expect(similarRoute(similarHash(threshold, 25))).toEqual({threshold, offset: 25});
  }
});

test('invalid thresholds and page offsets fall back to defaults', () => {
  for (const value of ['-1', '17', 'abc', '2.5', '']) {
    expect(similarRoute(`#/dups/similar?threshold=${value}&offset=${value}`))
      .toEqual({threshold: 8, offset: 0});
  }
});

test('folder labels distinguish copies under a long shared path', () => {
  expect(photoFolder('/albums/trips/phone')).toBe('phone · /albums/trips');
  expect(photoFolder('/albums/trips/export')).toBe('export · /albums/trips');
  expect(photoFolder('/')).toBe('/');
  expect(photoFolder('phone')).toBe('phone');
  expect(photoFolder('')).toBe('');
});

const photos = ['a', 'b', 'c', 'd'].map(hash => ({hash}));
const pair = ['x', 'y'].map(hash => ({hash}));

test('select others replaces just the shown group and unchecks the chosen photo', () => {
  const picked = selectOthers(new Set(['b', 'x']), photos, 'b');
  expect(picked).toEqual(new Set(['a', 'c', 'd', 'x']));
  expect(selectOthers(picked, photos, 'a')).toEqual(new Set(['b', 'c', 'd', 'x']));
});

test('ranges work backwards and stop at group boundaries', () => {
  const picked = pickRange(new Set(['d']), photos, 'd', photos[1], true);
  expect(picked).toEqual(new Set(['b', 'c', 'd']));
  expect(pickRange(picked, photos, 'b', photos[2], false)).toEqual(new Set(['d']));
  expect(pickRange(picked, pair, 'b', pair[1], true)).toEqual(new Set(['b', 'c', 'd', 'y']));
});

test('refresh drops removed and hidden photos, leaving a page clears all picks', () => {
  const picked = new Set(['a', 'b', 'x']);
  const groups = [{total: 3, photos: photos.slice(1)}];
  expect(visiblePicks(picked, groups)).toEqual(new Set(['b']));
  expect(visiblePicks(picked, [])).toEqual(new Set());
});

test('only whole groups count towards the deletion warning, including omitted photos', () => {
  const groups = [{total: 4, photos}, {total: 2, photos: pair}];
  const all = new Set(['a', 'b', 'c', 'd', 'x', 'y']);
  expect(photoSelection(groups, all).wholeGroups).toBe(2);
  expect(photoSelection(groups, new Set(['a', 'x'])).wholeGroups).toBe(0);
  expect(photoSelection([{total: 5, photos}, groups[1]], all).wholeGroups).toBe(1);
});

test('the final group page moves back when the last group on it disappears', () => {
  expect(lastOffset(26)).toBe(25);
  expect(lastOffset(25)).toBe(0);
  expect(lastOffset(0)).toBe(0);
});

test('after a deletion only fresh group totals can authorize the next selection', () => {
  const picked = new Set(['b', 'c', 'd']);
  expect(photoSelection([{total: 4, photos}], picked).wholeGroups).toBe(0);
  expect(photoSelection(undefined, picked)).toEqual({selected: [], wholeGroups: 0});
  const remaining = photos.slice(1);
  expect(photoSelection([{total: 3, photos: remaining}], picked)).toEqual({
    selected: remaining,
    wholeGroups: 1,
  });
});
