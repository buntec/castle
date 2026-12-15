import {expect, test} from 'bun:test';
import {photoFolder, similarHash, similarRoute} from './dups';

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
