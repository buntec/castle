import {expect, test} from 'bun:test';
import {takenAt, takenLabel, unixDate} from './format';

test('unixDate is local time shaped like takenAt', () => {
  const seconds = new Date(2019, 5, 4, 9, 5, 7).getTime() / 1000;
  expect(unixDate(seconds)).toBe('2019-06-04 09:05:07');
  expect(unixDate(seconds)).toBe(takenAt('2019-06-04T09:05:07'));
});

test('unixDate shows years before 0 with a sign, and times a Date cannot hold as they are', () => {
  const seconds = new Date(-2, 11, 17, 14, 47, 28).setFullYear(-2) / 1000;
  expect(unixDate(seconds)).toBe('-0002-12-17 14:47:28');
  expect(unixDate(9_000_000_000_000)).toBe('9000000000000 (unix)');
});

test('a document has a date, a photo or video a capture time', () => {
  expect(takenLabel('document')).toBe('Date');
  expect(takenLabel('image')).toBe('Taken');
  expect(takenLabel('video')).toBe('Taken');
});
