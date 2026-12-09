import {expect, test} from 'bun:test';
import {
  MAX_BARS,
  nextPeriod,
  parsePeriod,
  periodName,
  periodsToShow,
  tickLabel,
  unitFor,
  widerRange,
} from './period';

test('parsePeriod takes years, months and valid days, years 0000 to 9999', () => {
  expect(parsePeriod('2019')).toEqual({start: {y: 2019, m: 1, d: 1}, unit: 'year'});
  expect(parsePeriod(' 2019-06 ')).toEqual({start: {y: 2019, m: 6, d: 1}, unit: 'month'});
  expect(parsePeriod('2020-02-29')?.unit).toBe('day');
  expect(parsePeriod('2019-02-29')).toBeNull();
  expect(parsePeriod('0000-02-29')?.unit).toBe('day');
  expect(parsePeriod('0100-02-29')).toBeNull();
  for (const bad of ['', '19', '2019-13', '2019-06-00', '10000', '2019-6', 'soon']) {
    expect(parsePeriod(bad)).toBeNull();
  }
});

test('nextPeriod steps one unit, across years and leap days, and stops after 9999', () => {
  expect(nextPeriod('2019')).toBe('2020');
  expect(nextPeriod('2019-12')).toBe('2020-01');
  expect(nextPeriod('2019-12-31')).toBe('2020-01-01');
  expect(nextPeriod('2020-02-28')).toBe('2020-02-29');
  expect(nextPeriod('2020-02-29')).toBe('2020-03-01');
  // Years below 100 are not taken for 1900 and on.
  expect(nextPeriod('0050-01-01')).toBe('0050-01-02');
  expect(nextPeriod('0099')).toBe('0100');
  expect(nextPeriod('9999')).toBeNull();
  expect(nextPeriod('9999-12')).toBeNull();
  expect(nextPeriod('9999-12-31')).toBeNull();
  expect(nextPeriod('9999-12-30')).toBe('9999-12-31');
  expect(nextPeriod('nonsense')).toBeNull();
});

test('unitFor narrows with the range searched', () => {
  expect(unitFor('', '')).toBe('year');
  expect(unitFor('2019', '')).toBe('year');
  expect(unitFor('2015', '2020')).toBe('year');
  expect(unitFor('2018', '2021')).toBe('month');
  expect(unitFor('2019', '2020')).toBe('month');
  expect(unitFor('2019-06', '2019-08')).toBe('day');
  expect(unitFor('2019-06-14', '2019-06-15')).toBe('day');
  // Empty or inverted ranges.
  expect(unitFor('2020-06', '2020-06')).toBe('year');
  expect(unitFor('2025', '2020')).toBe('year');
});

test('periodsToShow fills gaps, and without files shows the range searched', () => {
  expect(periodsToShow(['2017', '2019'], 'year', '', '')).toEqual(['2017', '2018', '2019']);
  expect(periodsToShow([], 'year', '', '')).toEqual([]);
  expect(periodsToShow(['2019-03'], 'month', '2019', '2020')).toEqual(
    Array.from({length: 12}, (_, i) => `2019-${String(i + 1).padStart(2, '0')}`),
  );
  // The bound is exclusive.
  expect(periodsToShow([], 'day', '2019-02-27', '2019-03-02')).toEqual([
    '2019-02-27',
    '2019-02-28',
    '2019-03-01',
  ]);
  expect(periodsToShow(['9999-12-31'], 'day', '9999-12', '')).toEqual(
    Array.from({length: 31}, (_, i) => `9999-12-${String(i + 1).padStart(2, '0')}`),
  );
  expect(periodsToShow(['9999'], 'year', '9998', '')).toEqual(['9999']);
  expect(periodsToShow([], 'year', '2017', '2020')).toEqual(['2017', '2018', '2019']);
  expect(periodsToShow([], 'year', '', '0000-01-01')).toEqual([]);
  // An empty or inverted range adds no bars.
  expect(periodsToShow([], 'year', '2020-06', '2020-06')).toEqual([]);
  expect(periodsToShow([], 'year', '2020-08', '2020-03')).toEqual([]);
  // Too long a run: only the periods with files.
  expect(periodsToShow(['2019-01-01', '2021-01-01'], 'day', '', '')).toEqual([
    '2019-01-01',
    '2021-01-01',
  ]);
  expect(periodsToShow(['1600', '2019'], 'year', '', '').length).toBeLessThanOrEqual(MAX_BARS);
});

const months = (y: number) =>
  Array.from({length: 12}, (_, i) => `${y}-${String(i + 1).padStart(2, '0')}`);
const days = (ym: string, n: number) =>
  Array.from({length: n}, (_, i) => `${ym}-${String(i + 1).padStart(2, '0')}`);

test('periodsToShow pads the files to the year or month around them', () => {
  // No filter, files on one day: the server says months; all of that year.
  expect(periodsToShow(['2019-05'], 'month', '', '')).toEqual(months(2019));
  // Within one month or two: whole months of days.
  expect(periodsToShow(['2019-05-02', '2019-05-28'], 'day', '', '')).toEqual(days('2019-05', 31));
  expect(periodsToShow(['2020-02-10', '2020-03-05'], 'day', '', '')).toEqual([
    ...days('2020-02', 29),
    ...days('2020-03', 31),
  ]);
  // Within a year, and within three: January of the first to December of the last.
  expect(periodsToShow(['2019-01', '2019-11'], 'month', '', '')).toEqual(months(2019));
  expect(periodsToShow(['2017-03', '2019-10'], 'month', '', '')).toEqual([
    ...months(2017),
    ...months(2018),
    ...months(2019),
  ]);
  // Many years: years, as before.
  expect(periodsToShow(['2010', '2012'], 'year', '', '')).toEqual(['2010', '2011', '2012']);
  // A filter wider than the files: the padding, not the whole range.
  expect(periodsToShow(['2019-05'], 'month', '2000', '2030')).toEqual(months(2019));
  expect(periodsToShow(['2019-05-02', '2019-05-28'], 'day', '2019', '2020')).toEqual(
    days('2019-05', 31),
  );
  // ...within the range searched.
  expect(periodsToShow(['2019-05'], 'month', '2019-03-15', '')).toEqual(months(2019).slice(2));
  expect(periodsToShow(['2019-05'], 'month', '2000', '2019-08')).toEqual(months(2019).slice(0, 7));
  // A filter that calls for the unit shown, but is wider: the padding too.
  expect(periodsToShow(['2019-05'], 'month', '2018', '2021')).toEqual(months(2019));
  expect(periodsToShow(['2010', '2015'], 'year', '2000', '2030')).toEqual([
    '2010',
    '2011',
    '2012',
    '2013',
    '2014',
    '2015',
  ]);
  // A narrower filter: all of it.
  expect(periodsToShow(['2019-05'], 'month', '2019-03', '2019-07')).toEqual(
    months(2019).slice(2, 6),
  );
  expect(periodsToShow(['2019-05'], 'month', '2018-10', '2019-07')).toEqual([
    ...months(2018).slice(9),
    ...months(2019).slice(0, 6),
  ]);
  expect(periodsToShow(['2019-05-28'], 'day', '2019-05-20', '2019-06-03')).toEqual([
    ...days('2019-05', 31).slice(19),
    '2019-06-01',
    '2019-06-02',
  ]);
});

test('widerRange goes to the month, the year, then all time', () => {
  expect(widerRange('', '')).toBeNull();
  expect(widerRange('2019-06-14', '2019-06-15')).toEqual({after: '2019-06', before: '2019-07'});
  expect(widerRange('2019-06-01', '2019-07-01')).toEqual({after: '2019', before: '2020'});
  expect(widerRange('2019-06', '2019-07')).toEqual({after: '2019', before: '2020'});
  expect(widerRange('2019-03', '2019-06')).toEqual({after: '2019', before: '2020'});
  expect(widerRange('2019', '2020')).toEqual({after: '', before: ''});
  expect(widerRange('2019-12', '2020-02')).toEqual({after: '', before: ''});
  expect(widerRange('2019', '')).toEqual({after: '', before: ''});
  expect(widerRange('soon', '')).toEqual({after: '', before: ''});
  // Empty and inverted ranges.
  expect(widerRange('2025', '2020')).toEqual({after: '', before: ''});
  expect(widerRange('2020-06', '2020-06')).toEqual({after: '', before: ''});
  // Year 9999 has no period after it: no crash, all time.
  expect(widerRange('9999-06', '9999-07')).toEqual({after: '', before: ''});
  expect(widerRange('9999-12-01', '9999-12-02')).toEqual({after: '', before: ''});
  expect(widerRange('0050-06-14', '0050-06-15')).toEqual({after: '0050-06', before: '0050-07'});
});

test('periodName and tickLabel keep years below 100', () => {
  expect(periodName('2019')).toBe('2019');
  expect(periodName('0050-06').includes('1950')).toBe(false);
  expect(periodName('0050-06-14').includes('1950')).toBe(false);
  expect(periodName('nonsense')).toBe('nonsense');
});

test('tickLabel says the month or year when it changes from the label before', () => {
  const short = (m: number) =>
    new Date(Date.UTC(2000, m - 1, 1)).toLocaleDateString(undefined, {
      month: 'short',
      timeZone: 'UTC',
    });
  expect(tickLabel('2019', null)).toBe('2019');
  expect(tickLabel('2019-06', null)).toBe(`${short(6)} 2019`);
  expect(tickLabel('2019-07', '2019-06')).toBe(short(7));
  expect(tickLabel('2020-03', '2019-11')).toBe(`${short(3)} 2020`);
  expect(tickLabel('2019-06-14', null)).toBe(`14 ${short(6)}`);
  expect(tickLabel('2019-06-18', '2019-06-14')).toBe('18');
  // The 1st was not labeled; the next label still says the month changed.
  expect(tickLabel('2019-07-03', '2019-06-29')).toBe(`3 ${short(7)}`);
});
