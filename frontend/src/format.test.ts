import {expect, test} from 'bun:test';
import {takenAt, unixDate} from './format';

test('unixDate is local time shaped like takenAt', () => {
  const seconds = new Date(2019, 5, 4, 9, 5, 7).getTime() / 1000;
  expect(unixDate(seconds)).toBe('2019-06-04 09:05:07');
  expect(unixDate(seconds)).toBe(takenAt('2019-06-04T09:05:07'));
});
