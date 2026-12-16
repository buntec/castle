import {expect, test} from 'bun:test';
import {ApiError, filterParams, folderZipUrl, hasAnyFilter, isGlobError, NO_FILTERS} from './api';

test('the path is sent as a literal, or as a glob with the toggle on', () => {
  const path = {...NO_FILTERS, path: ' 2019/ '};
  expect(filterParams(path, false).toString()).toBe('path=2019%2F');
  const glob = {...NO_FILTERS, path: '*.{jpg,png}', pathGlob: true};
  expect([...filterParams(glob, false)]).toEqual([['path_glob', '*.{jpg,png}']]);
  // Either way with the other filters, and nothing for an empty field.
  const both = filterParams({...glob, kind: 'image', tags: ['a', 'b']}, true);
  expect(Object.fromEntries(both)).toEqual({
    tags: 'a,b',
    path_glob: '*.{jpg,png}',
    kind: 'image',
    located: 'true',
  });
  expect(filterParams({...NO_FILTERS, pathGlob: true}, false).toString()).toBe('');
});

test('the glob toggle alone is no filter', () => {
  expect(hasAnyFilter(NO_FILTERS)).toBe(false);
  expect(hasAnyFilter({...NO_FILTERS, pathGlob: true})).toBe(false);
  expect(hasAnyFilter({...NO_FILTERS, path: '*.jpg', pathGlob: true})).toBe(true);
  expect(hasAnyFilter({...NO_FILTERS, noText: true})).toBe(true);
});

test("a glob error is the server's refusal of the pattern", () => {
  const glob = "error parsing glob '*.{jpg': unclosed alternate group; missing '}'";
  expect(isGlobError(new ApiError(400, glob))).toBe(true);
  expect(isGlobError(new ApiError(400, 'fts5: syntax error near "AND"'))).toBe(false);
  expect(isGlobError(new ApiError(503, glob))).toBe(false);
  expect(isGlobError(null)).toBe(false);
});

test('artist and album stay literal in search and folder download URLs', () => {
  const filters = {...NO_FILTERS, artist: ' Sage, Reed ', album: ' Sun & Sky 100%_ ', noText: true};
  const expected = {artist: 'Sage, Reed', album: 'Sun & Sky 100%_', no_text: 'true'};
  expect(Object.fromEntries(filterParams(filters, false))).toEqual(expected);
  const zip = new URL(folderZipUrl(filters, 'desk', 'music', false), 'http://localhost');
  expect(zip.searchParams.get('artist')).toBe(expected.artist);
  expect(zip.searchParams.get('album')).toBe(expected.album);
  expect(hasAnyFilter({...NO_FILTERS, artist: 'Reed'})).toBe(true);
  expect(hasAnyFilter({...NO_FILTERS, album: 'Sky'})).toBe(true);
  const blank = {...NO_FILTERS, artist: ' ', album: ' '};
  expect(filterParams(blank, false).toString()).toBe('');
  expect(hasAnyFilter(blank)).toBe(false);
  expect(hasAnyFilter({...blank, tags: ['live']})).toBe(true);
});
