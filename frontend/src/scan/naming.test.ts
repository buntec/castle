import {expect, test} from 'bun:test';
import {suggestedName} from './naming';
import {destinations} from './save';

test('prefers a document heading and normalizes a single distinct date', () => {
  expect(
    suggestedName(['North Valley', 'Electricity invoice', 'Date: 2026-12-15', '15.12.2026']),
  ).toBe('2026-12-15 Electricity invoice.pdf');
  expect(suggestedName(['2026-12-15 Electricity invoice'])).toBe('2026-12-15 Electricity invoice.pdf');
  expect(suggestedName(['Rechnung', 'Datum: 03.04.2026'])).toBe('2026-04-03 Rechnung.pdf');
  expect(suggestedName(['Water bill', '12/15/2026'])).toBe('2026-12-15 Water bill.pdf');
});

test('no guess for missing, invalid, ambiguous or conflicting evidence', () => {
  for (const date of ['', '2026-02-29', '2026-00-11', '12/11/2026', '2026-01-02 due 2026-01-03'])
    expect(suggestedName(['Statement', date])).toBeNull();
  for (const title of ['', 'Date', 'x@y.com', 'Z'.repeat(181), '123456'])
    expect(suggestedName([title, '2024-02-29'])).toBeNull();
});

test('a suggestion is one portable filename with no controls or hidden extension', () => {
  const name = suggestedName(['../Énergie: *eau?\\gaz\u202e', '2024-02-29']);
  expect(name).toBe('2024-02-29 Énergie eau gaz.pdf');
  expect(destinations(name!, '/Scans', []).paths).toEqual(['/' + name]);
});
