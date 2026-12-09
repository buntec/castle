import type {TimeUnit} from './api';

/**
 * Periods as `--after` and `--before` take them: `2019`, `2019-06` or
 * `2019-06-14`, years 0000 to 9999. They name local times, as cameras record
 * them: no time zone.
 */
type Day = {y: number; m: number; d: number};

const PERIOD = /^(\d{4})(?:-(\d{2})(?:-(\d{2}))?)?$/;
const MS_PER_DAY = 86_400_000;

/**
 * Midnight UTC of a day, which may overflow its month (day 0 is the last
 * day of the month before). Not `Date.UTC`, which takes years 0–99 for 1900–1999.
 */
function utc(y: number, m: number, d: number): Date {
  const t = new Date(0);
  t.setUTCFullYear(y, m - 1, d);
  return t;
}

/** The first day of a period, and its unit; null if it is none. */
export function parsePeriod(s: string): {start: Day; unit: TimeUnit} | null {
  const match = PERIOD.exec(s.trim());
  if (match == null) return null;
  const y = Number(match[1]);
  const m = match[2] == null ? 1 : Number(match[2]);
  const d = match[3] == null ? 1 : Number(match[3]);
  if (m < 1 || m > 12 || d < 1 || d > daysIn(y, m)) return null;
  return {start: {y, m, d}, unit: match[3] != null ? 'day' : match[2] != null ? 'month' : 'year'};
}

function daysIn(y: number, m: number): number {
  return utc(y, m + 1, 0).getUTCDate();
}

function dayNumber({y, m, d}: Day): number {
  return utc(y, m, d).getTime() / MS_PER_DAY;
}

function fromDayNumber(n: number): Day {
  const t = new Date(n * MS_PER_DAY);
  return {y: t.getUTCFullYear(), m: t.getUTCMonth() + 1, d: t.getUTCDate()};
}

const pad = (n: number) => String(n).padStart(2, '0');

/** The period of `unit` that a day is in; null outside years 0000–9999. */
function periodOf({y, m, d}: Day, unit: TimeUnit): string | null {
  if (y < 0 || y > 9999) return null;
  const year = String(y).padStart(4, '0');
  return unit === 'year' ? year : unit === 'month' ? `${year}-${pad(m)}` : `${year}-${pad(m)}-${pad(d)}`;
}

/**
 * The period after this one, of the same unit: what `--before` takes to end
 * it. Null after 9999, or for no period.
 */
export function nextPeriod(period: string): string | null {
  const p = parsePeriod(period);
  if (p == null) return null;
  const {y, m} = p.start;
  if (p.unit === 'year') return periodOf({y: y + 1, m: 1, d: 1}, 'year');
  if (p.unit === 'month') {
    return periodOf(m === 12 ? {y: y + 1, m: 1, d: 1} : {y, m: m + 1, d: 1}, 'month');
  }
  return periodOf(fromDayNumber(dayNumber(p.start) + 1), 'day');
}

/** Days from `after` to `before`, or null unless both are periods. */
function spanDays(after: string, before: string): number | null {
  const from = parsePeriod(after);
  const to = parsePeriod(before);
  return from == null || to == null ? null : dayNumber(to.start) - dayNumber(from.start);
}

/**
 * The unit a timeline of this range calls for: days for up to two months,
 * months for up to three years, else years. The server's timeline may pick
 * a finer one from the files' dates (`query::timeline_unit`, the same
 * thresholds).
 */
export function unitFor(after: string, before: string): TimeUnit {
  const days = spanDays(after, before);
  if (days == null || days <= 0) return 'year';
  return days <= 62 ? 'day' : days <= 3 * 366 ? 'month' : 'year';
}

/** Most bars drawn; a longer run shows only the periods with files. */
export const MAX_BARS = 400;

/** The first and last day of the year around a month or year, or the month around a day. */
function enclosing(period: string): {first: Day; last: Day} | null {
  const p = parsePeriod(period);
  if (p == null) return null;
  const {y, m} = p.start;
  return p.unit === 'day'
    ? {first: {y, m, d: 1}, last: {y, m, d: daysIn(y, m)}}
    : {first: {y, m: 1, d: 1}, last: {y, m: 12, d: 31}};
}

/**
 * Every period of `unit` the timeline shows, so empty periods show as gaps:
 * from the first to the last with files, widened to the year (of months)
 * or month (of days) around them, so a narrow result shows in context. A
 * range searched that is narrower than that is shown whole instead; a
 * wider one only cuts it. Without files, the range searched, if it has
 * both bounds. An empty range (before at or before after) changes nothing.
 */
export function periodsToShow(
  withFiles: string[],
  unit: TimeUnit,
  after: string,
  before: string,
): string[] {
  const from = parsePeriod(after);
  const to = parsePeriod(before);
  const days = spanDays(after, before);
  const isEmptyRange = days != null && days <= 0;
  // The range's first and last day: the bound is exclusive.
  const rangeFirst = from == null || isEmptyRange ? null : from.start;
  const rangeLast = to == null || isEmptyRange ? null : fromDayNumber(dayNumber(to.start) - 1);
  const filesFirst = withFiles[0] ?? null;
  const filesLast = withFiles[withFiles.length - 1] ?? null;
  let firstDay: Day | null = rangeFirst;
  let lastDay: Day | null = rangeLast;
  const lo = filesFirst == null ? null : enclosing(filesFirst);
  const hi = filesLast == null ? null : enclosing(filesLast);
  if (lo != null && hi != null) {
    const padFirst = dayNumber(lo.first);
    const padLast = dayNumber(hi.last);
    const isNarrower =
      rangeFirst != null &&
      rangeLast != null &&
      dayNumber(rangeLast) - dayNumber(rangeFirst) < padLast - padFirst;
    if (!isNarrower) {
      firstDay = rangeFirst != null && dayNumber(rangeFirst) > padFirst ? rangeFirst : lo.first;
      lastDay = rangeLast != null && dayNumber(rangeLast) < padLast ? rangeLast : hi.last;
    }
  }
  let first = firstDay == null || lastDay == null ? null : periodOf(firstDay, unit);
  let last = firstDay == null || lastDay == null ? null : periodOf(lastDay, unit);
  // The files' periods are always shown, such as one dated to a whole
  // month that overlaps a range starting within it.
  if (filesFirst != null && (first == null || filesFirst < first)) first = filesFirst;
  if (filesLast != null && (last == null || filesLast > last)) last = filesLast;
  if (first == null || last == null) return [];
  const all: string[] = [];
  for (let p: string | null = first; p != null && p <= last; p = nextPeriod(p)) {
    all.push(p);
    if (all.length > MAX_BARS) return withFiles;
  }
  return all;
}

/**
 * The range one level up from the one searched: the month or year around
 * it, else all time (null when that is what is searched already).
 */
export function widerRange(after: string, before: string): {after: string; before: string} | null {
  if (after.trim() === '' && before.trim() === '') return null;
  const from = parsePeriod(after);
  const to = parsePeriod(before);
  if (from == null || to == null) return {after: '', before: ''};
  const start = dayNumber(from.start);
  const end = dayNumber(to.start);
  if (end <= start) return {after: '', before: ''};
  for (const unit of ['month', 'year'] as const) {
    const p = periodOf(from.start, unit);
    const next = p == null ? null : nextPeriod(p);
    const pStart = p == null ? null : parsePeriod(p);
    const pEnd = next == null ? null : parsePeriod(next);
    if (p == null || next == null || pStart == null || pEnd == null) continue;
    const [s, e] = [dayNumber(pStart.start), dayNumber(pEnd.start)];
    if (end <= e && (s < start || e > end)) return {after: p, before: next};
  }
  return {after: '', before: ''};
}

const monthName = (m: number, style: 'short' | 'long') =>
  utc(2000, m, 1).toLocaleDateString(undefined, {month: style, timeZone: 'UTC'});

/** A period in words: `2019`, `June 2019`, `14 June 2019` (in the browser's language). */
export function periodName(period: string): string {
  const p = parsePeriod(period);
  if (p == null) return period;
  const {y, m, d} = p.start;
  if (p.unit === 'year') return String(y);
  const date = utc(y, m, d);
  if (p.unit === 'month') {
    return date.toLocaleDateString(undefined, {year: 'numeric', month: 'long', timeZone: 'UTC'});
  }
  return date.toLocaleDateString(undefined, {
    year: 'numeric',
    month: 'long',
    day: 'numeric',
    timeZone: 'UTC',
  });
}

/**
 * A short axis label. It says the month (of a day) or the year (of a month)
 * when that differs from the label drawn before it, `previous`, or there is none.
 */
export function tickLabel(period: string, previous: string | null): string {
  const p = parsePeriod(period);
  if (p == null) return period;
  const {y, m, d} = p.start;
  if (p.unit === 'year') return String(y);
  const before = previous == null ? null : parsePeriod(previous);
  if (p.unit === 'month') {
    return before == null || before.start.y !== y
      ? `${monthName(m, 'short')} ${y}`
      : monthName(m, 'short');
  }
  return before == null || before.start.y !== y || before.start.m !== m
    ? `${d} ${monthName(m, 'short')}`
    : String(d);
}
