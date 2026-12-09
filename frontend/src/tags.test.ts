import {expect, test} from 'bun:test';
import {TagTally, distinctTags, tagNames, tagProblem, taggedText} from './tags';

test('tags that differ in case or spacing are one', () => {
  expect(distinctTags(['Lisbon trip', ' lisbon   TRIP ', 'family', 'Straße', 'STRASSE'])).toEqual([
    'Lisbon trip',
    'family',
    'Straße',
  ]);
});

test('tags the server refuses are found', () => {
  expect(tagProblem('Lisbon trip')).toBeNull();
  expect(tagProblem('  spaced   out ')).toBeNull();
  expect(tagProblem('x'.repeat(100))).toBeNull();
  expect(tagProblem('x'.repeat(101))).toBe('A tag must be at most 100 characters long');
  expect(tagProblem('   ')).toBe('A tag must not be empty');
  expect(tagProblem('a,b')).toBe('A tag must not contain a comma');
  expect(tagProblem('a\u0007b')).toBe('A tag must not contain control characters');
});

test('what tagging did, in a sentence', () => {
  expect(tagNames(['family'])).toBe('“family”');
  expect(tagNames(['family', 'beach'])).toBe('2 tags');
  expect(taggedText(['Lisbon trip'], 120, 0)).toBe('Tagged 120 files with “Lisbon trip”.');
  expect(taggedText(['Lisbon trip'], 1, 3)).toBe(
    'Tagged 1 file with “Lisbon trip”; 3 files already had it.',
  );
  expect(taggedText(['a', 'b'], 0, 1)).toBe('Tagged 0 files with 2 tags; 1 file already had them.');
});

test('a run counts each content once', () => {
  const tally = new TagTally(['lisbon trip']);
  tally.add({tags: ['Lisbon trip'], tagged: ['a', 'b'], already_tagged: ['c']});
  // Another upload with a copy of a: it has the tag by now.
  tally.add({tags: ['Lisbon trip'], tagged: [], already_tagged: ['a', 'c', 'd']});
  expect(tally.tags).toEqual(['Lisbon trip']);
  expect(tally.tagged).toBe(2);
  expect(tally.alreadyTagged).toBe(2);
  // A reply with no tags (none given) keeps the spelling.
  tally.add({tags: [], tagged: [], already_tagged: []});
  expect(tally.tags).toEqual(['Lisbon trip']);
});
