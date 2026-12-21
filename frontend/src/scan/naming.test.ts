import {expect, test} from 'bun:test';
import {suggestedName} from './naming';
import {destinations} from './save';

test('prefers a document heading and normalizes a single distinct date', () => {
  expect(
    suggestedName(['North Valley', 'Electricity invoice', 'Date: 2026-12-15', '15.12.2026']),
  ).toBe('2026-12-15 Electricity invoice.pdf');
  expect(suggestedName(['2026-12-15 Electricity invoice'])).toBe(
    '2026-12-15 Electricity invoice.pdf',
  );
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

test('date labels never outrank a real heading', () => {
  for (const label of [
    'Invoice date: 15.12.2026',
    'Statement date 2026-12-15',
    '15.12.2026 Rechnungsdatum',
    'Invoice date: 15 December 2026',
  ]) {
    expect(suggestedName(['North Valley Energy', label])).toBe(
      '2026-12-15 North Valley Energy.pdf',
    );
    expect(suggestedName([label])).toBeNull();
  }
});

test('unrelated numeric triples do not veto a clear date', () => {
  const header = ['Statement', '2026-12-15'];
  for (const triple of [
    'Sort code 12-34-56',
    'Section 1.2.3',
    '15.12.26',
    '31/02/2026',
    '1 - 31/02/2026',
  ])
    expect(suggestedName([...header, triple])).toBe('2026-12-15 Statement.pdf');
  expect(suggestedName([...header, '03/04/2026'])).toBeNull();
  expect(suggestedName([...header, 'December 16, 2026'])).toBeNull();
});

test('written months follow the selected OCR languages', () => {
  for (const [lang, date] of [
    ['eng', 'Apr 3, 2026'],
    ['deu', '3. April 2026'],
    ['fra', '3 avril 2026'],
    ['ita', '3 aprile 2026'],
    ['spa', '3 de abril de 2026'],
  ])
    expect(suggestedName(['Statement', date], [lang])).toBe('2026-04-03 Statement.pdf');
  expect(suggestedName(['Statement', '3 avril 2026'], ['eng'])).toBeNull();
});

test('field labels, identifiers and timestamps are not document headings', () => {
  for (const field of [
    'Invoice date 2026-12-15 10:30',
    'Statement date: December 15, 2026 14:00',
    'Invoice number: 123',
    'Customer ID 123',
    'Invoice #321',
    'Sort code: 12-34-56',
    'Bill to:',
    'Rechnungsnummer: 123',
    '\u3164'.repeat(4),
  ]) {
    expect(suggestedName([field, '2026-12-15'])).toBeNull();
    expect(suggestedName([field, 'Gas bill', '2026-12-15'])).toBe('2026-12-15 Gas bill.pdf');
  }
});

test('a date range with a shared year has no single document date', () => {
  expect(suggestedName(['Form 12 - 2026-12-15'])).toBe('2026-12-15 Form 12.pdf');
  for (const period of [
    '1–15 December 2026',
    '1. bis 15. Dezember 2026',
    '1.12.–15.12.2026',
    '12/01–12/15/2026',
    '2026-01-01 - 12/31',
  ]) {
    expect(suggestedName(['Gas bill', period], ['eng', 'deu'])).toBeNull();
  }
});
