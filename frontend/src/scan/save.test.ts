import {expect, test} from 'bun:test';
import type {UploadReply, UploadStatus} from '../api';
import {buildPdf, placement} from './pdf';
import type {Page} from './pages';
import {destinations, saveScan, scanEntries, scanName} from './save';

function page(id: string, type = 'image/jpeg'): Page {
  return {
    id,
    width: 600,
    height: 900,
    thumbnail: 'unused',
    original: new Blob([new Uint8Array([255, 216]), id, new Uint8Array([255, 217])], {type}),
    edits: {corners: null, rotation: 0, preset: 'original', brightness: 0, contrast: 0},
  };
}
const pages = [page('second'), page('first')];
const options = {device: 'desk', prefix: '/Scans', tags: ['April'], ocr: true, allowRemoved: false};
const entries = scanEntries(
  destinations('Report', '/Scans', pages).paths!,
  new Blob(['pdf']),
  pages,
);
const signal = new AbortController().signal;
const ignore = () => {};

test('Auto follows each image, fixed paper centres it and turns for landscape', () => {
  const auto = placement(pages[0], 'Auto');
  expect(Math.round(auto.h)).toBe(842);
  expect(Math.round(auto.w)).toBe(561);
  expect(placement({width: 900, height: 600}, 'Letter')).toEqual({
    w: 792,
    h: 612,
    x: 792,
    y: 528,
    left: 0,
    bottom: 42,
  });
  const a4 = placement({width: 700, height: 700}, 'A4');
  expect(Math.round(a4.w)).toBe(595);
  expect(Math.round(a4.bottom)).toBe(123);
});

test('local PDF embeds original JPEG streams in review order with byte-accurate cross references', async () => {
  const progress: number[] = [];
  const pdf = await buildPdf(pages, 'Auto', 'High', signal, (i) => progress.push(i));
  expect(progress).toEqual([1, 2]);
  expect(pdf.type).toBe('application/pdf');
  const text = new TextDecoder('latin1').decode(await pdf.arrayBuffer());
  expect(text.startsWith('%PDF-1.4')).toBe(true);
  expect(text.includes('/Count 2 /Kids [3 0 R 6 0 R]')).toBe(true);
  expect(text.includes('unused')).toBe(false);
  expect(text.includes('second') && text.indexOf('second') < text.indexOf('first')).toBe(true);
  const xref = Number(text.split('startxref\n')[1].split('\n')[0]);
  const lines = text.slice(xref).split('\n');
  expect(lines.slice(0, 2)).toEqual(['xref', '0 9']);
  for (let i = 1; i <= 8; i++) {
    const offset = Number(lines[2 + i].slice(0, 10));
    expect(text.slice(offset).startsWith(`${i} 0 obj\n`)).toBe(true);
  }
});

test('timestamp and numbered paths use actual formats and exact original bytes', async () => {
  expect(scanName(new Date(2026, 4, 6, 7, 8, 9, 10))).toBe('2026-05-06 07-08-09.010 Scan.pdf');
  expect(destinations('Receipt', '', []).paths).toEqual(['/Receipt.pdf']);
  const mixed = [pages[0], page('png', 'image/png'), page('webp', 'image/webp')];
  const {paths} = destinations(' Receipt.PDF ', '/Scans', mixed);
  expect(paths).toEqual([
    '/Receipt.pdf',
    '/Receipt/001.jpg',
    '/Receipt/002.png',
    '/Receipt/003.webp',
  ]);
  const files = scanEntries(paths!, new Blob(['pdf']), mixed);
  for (const [i, p] of mixed.entries()) {
    const file = files[i + 1].file;
    expect(file.type).toBe(p.original.type);
    expect(await file.arrayBuffer()).toEqual(await p.original.arrayBuffer());
  }
});

test('refuse unsafe, excluded, overlong and unknown capture paths before sending anything', () => {
  for (const name of [
    '.pdf',
    ' ',
    '..',
    '../in',
    'a\\b',
    'a\0b',
    '~syncthing~one',
    'ä'.repeat(126),
  ]) {
    expect(!!destinations(name, '', []).error).toBe(true);
  }
  expect(!!destinations('ok', '/.stversions', []).error).toBe(true);
  expect(!!destinations('ok', '/' + 'a'.repeat(4086), pages).error).toBe(true);
  expect(!!destinations('ok', '', [page('x', '')]).error).toBe(true);
});

function reply(...statuses: UploadStatus[]): UploadReply {
  return {
    files: statuses.map((status) => ({status})),
    tags: {tags: [], tagged: [], already_tagged: []},
    ocr_queued: 0,
  };
}

test('a refused PDF never sends originals, even with Keep enabled', async () => {
  const bodies: Blob[] = [];
  const result = await saveScan(entries, options, signal, ignore, async (body) => {
    bodies.push(body);
    return reply('removed');
  });
  expect(bodies.length).toBe(1);
  expect((await bodies[0].text()).split('\n')[1]).toBe('pdf');
  expect(result.confirmed).toBe(0);
  expect(result.errors[0].includes('Previously removed')).toBe(true);
});

test('partial save identifies the skipped original and retries with the chosen filing options', async () => {
  const answers = [
    {...reply('stored'), ocr_queued: 1},
    reply('known', 'removed'),
    reply('known'),
    reply('known', 'stored'),
  ];
  const requests: Blob[] = [];
  const send = async (body: Blob) => {
    requests.push(body);
    return answers.shift()!;
  };
  const first = await saveScan(entries, options, signal, ignore, send);
  expect(first.confirmed).toBe(2);
  expect(first.errors[0].includes('/Report/002.jpg')).toBe(true);
  expect(first.ocr).toBe('OCR queued.');
  const second = await saveScan(entries, {...options, allowRemoved: true}, signal, ignore, send);
  expect(second.confirmed).toBe(3);
  expect(second.errors).toEqual([]);
  const manifests = await Promise.all(
    requests.map(async (body) => JSON.parse((await body.text()).split('\n')[0])),
  );
  expect(manifests.map((m) => m.scan)).toEqual([
    'pdf_with_originals',
    'capture',
    'pdf_with_originals',
    'capture',
  ]);
  expect(manifests.map((m) => m.allow_removed)).toEqual([false, false, true, true]);
  expect(manifests[0].files[0].path).toBe('/Scans/Report.pdf');
  expect(manifests[3].files[1].path).toBe('/Scans/Report/002.jpg');
  expect(manifests[3].tags).toEqual(['April']);
});

test('unconfirmed replies keep the document retryable, OCR failure alone does not', async () => {
  const offline = await saveScan(entries, options, signal, ignore, async () => {
    throw new Error('offline');
  });
  expect(offline.confirmed).toBe(0);
  expect(offline.errors.length).toBe(1);
  const stored = await saveScan([entries[0]], options, signal, ignore, async () => ({
    ...reply('stored'),
    ocr_error: 'No tools',
  }));
  expect(stored.confirmed).toBe(1);
  expect(stored.errors).toEqual([]);
  expect(stored.ocr.includes('No tools')).toBe(true);
});
