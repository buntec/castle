import {expect, test} from 'bun:test';
import {SignedOut, type UploadReply, type UploadStatus} from '../api';
import {encodePages, pdf as assemblePdf, placement, type EncodedPage} from './pdf';
import type {Page} from './pages';
import {renderPage} from './render';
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
  const encoded: EncodedPage[] = [];
  const images = await encodePages(pages, 'High', signal, (image) => encoded.push(image));
  const pdf = assemblePdf(images, 'Auto');
  expect(encoded).toEqual(images);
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

test('changing paper reuses every encoded page without a new render', async () => {
  let calls = 0;
  const images = await encodePages(pages, 'High', signal, ignore, (page, signal) => {
    calls++;
    return renderPage(page, signal);
  });
  expect(calls).toBe(2);
  const auto = assemblePdf(images, 'Auto');
  const letter = assemblePdf(images, 'Letter');
  expect((await auto.text()).includes('612.0000 792.0000')).toBe(false);
  expect((await letter.text()).includes('612.0000 792.0000')).toBe(true);
  expect(calls).toBe(2);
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

test('only upload phases change the announcement while percentages stay visible', async () => {
  const phases: string[] = [];
  const details: string[] = [];
  await saveScan(
    entries,
    options,
    signal,
    ({phase, detail}) => {
      if (phase !== phases.at(-1)) phases.push(phase);
      details.push(detail);
    },
    null,
    async (body, report) => {
      report(body.size / 2);
      report(body.size);
      return phases.length === 1 ? reply('stored') : reply('stored', 'stored');
    },
  );
  expect(phases).toEqual(['Saving PDF', 'Saving originals']);
  expect(details.filter((detail) => detail.includes('%')).length).toBe(4);
});

test('a refused PDF never sends originals, even with Keep enabled', async () => {
  const bodies: Blob[] = [];
  const result = await saveScan(entries, options, signal, ignore, null, async (body) => {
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
  const first = await saveScan(entries, options, signal, ignore, null, send);
  expect(first.confirmed).toBe(2);
  expect(first.errors[0].includes('/Report/002.jpg')).toBe(true);
  expect(first.ocr).toBe('OCR queued.');
  const second = await saveScan(
    entries,
    {...options, allowRemoved: true},
    signal,
    ignore,
    first,
    send,
  );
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

test('retry keeps the confirmed PDF and paths even across an interrupted retry and a changed draft', async () => {
  const images = await encodePages(pages, 'High', signal, ignore);
  const original = scanEntries(
    entries.map((e) => e.path),
    assemblePdf(images, 'A4'),
    pages,
  );
  const changed = scanEntries(
    destinations('Other', '/Other', pages).paths!,
    assemblePdf(images, 'Letter'),
    pages,
  );
  const requests: Blob[] = [];
  const answers = [
    reply('stored'),
    reply('failed', 'stored'),
    null,
    reply('known'),
    reply('stored', 'known'),
  ];
  const send = async (body: Blob) => {
    requests.push(body);
    const answer = answers.shift();
    if (!answer) throw new Error('offline');
    return answer;
  };
  const other = {...options, device: 'other', prefix: '/Other'};
  const first = await saveScan(original, options, signal, ignore, null, send);
  const offline = await saveScan(changed, other, signal, ignore, first, send);
  const retry = await saveScan(changed, other, signal, ignore, offline, send);
  expect(retry.confirmed).toBe(3);
  expect(await requests[3].arrayBuffer()).toEqual(await requests[0].arrayBuffer());
  expect(await requests[4].arrayBuffer()).toEqual(await requests[1].arrayBuffer());
});

test('session expiry during originals defers refresh and preserves the retry', async () => {
  let calls = 0;
  const partial = await saveScan(entries, options, signal, ignore, null, async () => {
    if (++calls === 1) return {...reply('stored'), ocr_queued: 1};
    throw new SignedOut();
  });
  expect(partial.signedOut).toBe(true);
  expect(partial.saved?.entries).toBe(entries);
  expect(partial.errors[0].includes('Sign in again')).toBe(true);
  const done = await saveScan(entries, options, signal, ignore, partial, async () =>
    ++calls === 3 ? reply('known') : reply('stored', 'stored'),
  );
  expect(!!done.signedOut).toBe(false);
  expect(done.confirmed).toBe(3);
  expect(done.ocr).toBe('OCR queued.');
});

test('unconfirmed replies keep the document retryable, OCR failure alone does not', async () => {
  const offline = await saveScan(entries, options, signal, ignore, null, async () => {
    throw new Error('offline');
  });
  expect(offline.confirmed).toBe(0);
  expect(offline.errors.length).toBe(1);
  const stored = await saveScan([entries[0]], options, signal, ignore, null, async () => ({
    ...reply('stored'),
    ocr_error: 'No tools',
  }));
  expect(stored.confirmed).toBe(1);
  expect(stored.errors).toEqual([]);
  expect(stored.ocr.includes('No tools')).toBe(true);
});
