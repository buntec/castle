import {expect, test} from 'bun:test';
import {similarHash, similarRoute} from './dups';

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
