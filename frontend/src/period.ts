import type {TimeUnit} from './api';

/**
 * Periods as `--after` and `--before` take them: `2019`, `2019-06` or
 * `2019-06-14`. They name local times, as cameras record them: no time zone.
 */
type Day = {y: number; m: number; d: number};

const PERIOD = /^(\d{4})(?:-(\d{2})(?:-(\d{2}))?)?$/;
const MS_PER_DAY = 86_400_000;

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
  return new Date(Date.UTC(y, m, 0)).getUTCDate();
}

function dayNumber({y, m, d}: Day): number {
  return Date.UTC(y, m - 1, d) / MS_PER_DAY;
}

function fromDayNumber(n: number): Day {
  const t = new Date(n * MS_PER_DAY);
  return {y: t.getUTCFullYear(), m: t.getUTCMonth() + 1, d: t.getUTCDate()};
}

const pad = (n: number) => String(n).padStart(2, '0');

/** The period of `unit` that a day is in. */
function periodOf({y, m, d}: Day, unit: TimeUnit): string {
  const year = String(y).padStart(4, '0');
  return unit === 'year' ? year : unit === 'month' ? `${year}-${pad(m)}` : `${year}-${pad(m)}-${pad(d)}`;
}

/** The period after this one, of the same unit: what `--before` takes to end it. */
export function nextPeriod(period: string): string {
  const p = parsePeriod(period);
  if (p == null) return period;
  const {y, m} = p.start;
  if (p.unit === 'year') return periodOf({y: y + 1, m: 1, d: 1}, 'year');
  if (p.unit === 'month') return periodOf(m === 12 ? {y: y + 1, m: 1, d: 1} : {y, m: m + 1, d: 1}, 'month');
  return periodOf(fromDayNumber(dayNumber(p.start) + 1), 'day');
}

/**
 * The unit a timeline of this range shows: days for up to two months,
 * months for up to three years, else years.
 */
export function unitFor(after: string, before: string): TimeUnit {
  const from = parsePeriod(after);
  const to = parsePeriod(before);
  if (from == null || to == null) return 'year';
  const days = dayNumber(to.start) - dayNumber(from.start);
  if (days <= 0) return 'year';
  return days <= 62 ? 'day' : days <= 3 * 366 ? 'month' : 'year';
}

/** Most bars drawn; a longer run shows only the periods with files. */
const MAX_BARS = 400;

/**
 * Every period of `unit` from the first to the last with files, widened to
 * the range searched, so empty periods show as gaps.
 */
export function periodsToShow(
  withFiles: string[],
  unit: TimeUnit,
  after: string,
  before: string,
): string[] {
  const from = parsePeriod(after);
  const to = parsePeriod(before);
  let first = withFiles[0] ?? null;
  let last = withFiles[withFiles.length - 1] ?? null;
  if (from != null) {
    const p = periodOf(from.start, unit);
    if (first == null || p < first) first = p;
  }
  if (to != null) {
    // The bound is exclusive: the range ends the day before it.
    const p = periodOf(fromDayNumber(dayNumber(to.start) - 1), unit);
    if (last == null || p > last) last = p;
  }
  if (first == null || last == null) return [];
  const all: string[] = [];
  for (let p = first; p <= last; p = nextPeriod(p)) {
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
  const from = parsePeriod(after);
  const to = parsePeriod(before);
  if (from == null || to == null) {
    return after.trim() === '' && before.trim() === '' ? null : {after: '', before: ''};
  }
  const start = dayNumber(from.start);
  const end = dayNumber(to.start);
  for (const unit of ['month', 'year'] as const) {
    const p = periodOf(from.start, unit);
    const next = nextPeriod(p);
    const pStart = dayNumber(parsePeriod(p)!.start);
    const pEnd = dayNumber(parsePeriod(next)!.start);
    if (end <= pEnd && (pStart < start || pEnd > end)) return {after: p, before: next};
  }
  return {after: '', before: ''};
}

const monthName = (m: number, style: 'short' | 'long') =>
  new Date(Date.UTC(2000, m - 1, 1)).toLocaleDateString(undefined, {month: style, timeZone: 'UTC'});

/** A period in words: `2019`, `June 2019`, `14 June 2019` (in the browser's language). */
export function periodName(period: string): string {
  const p = parsePeriod(period);
  if (p == null) return period;
  const {y, m, d} = p.start;
  const date = new Date(Date.UTC(y, m - 1, d));
  if (p.unit === 'year') return String(y);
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

/** A short axis label; the first bar and each new month or year say which. */
export function tickLabel(period: string, isFirst: boolean): string {
  const p = parsePeriod(period);
  if (p == null) return period;
  const {y, m, d} = p.start;
  if (p.unit === 'year') return String(y);
  if (p.unit === 'month') return m === 1 || isFirst ? `${monthName(m, 'short')} ${y}` : monthName(m, 'short');
  return d === 1 || isFirst ? `${d} ${monthName(m, 'short')}` : String(d);
}
