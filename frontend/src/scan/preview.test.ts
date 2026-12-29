import {expect, test} from 'bun:test';
import {readPreview} from './preview';

function response(text: string, pdf = new Uint8Array([37, 80, 68, 70, 255, 0, 12])) {
  const prefix = new Blob([text]);
  return new Response(new Blob([prefix, pdf]), {
    headers: {'x-castle-preview-bytes': String(prefix.size), 'x-castle-empty-pages': '2'},
  });
}

test('UTF-8 preview keeps page boundaries and leaves every PDF byte intact', async () => {
  const pdf = new Uint8Array([37, 80, 68, 70, 255, 0, 12]);
  const preview = await readPreview(response('Café\n\f\f東京\f', pdf), 3);
  expect(preview.pages).toEqual(['Café\n', '', '東京']);
  expect(preview.emptyPages).toBe('2');
  expect(preview.pdf.type).toBe('application/pdf');
  expect(new Uint8Array(await preview.pdf.arrayBuffer())).toEqual(pdf);
});

test('blank, incomplete and failed responses never supply upload bytes', async () => {
  await expect(readPreview(response(' \n\f\f'), 2)).rejects.toThrow();
  await expect(readPreview(response('First\f'), 2)).rejects.toThrow();
  await expect(readPreview(response('First'), 1)).rejects.toThrow();
  await expect(readPreview(response('First\f', new Uint8Array()), 1)).rejects.toThrow();
  await expect(readPreview(new Response(null, {status: 401}), 1)).rejects.toThrow();
  const busy = Response.json({error: 'Busy'}, {status: 429});
  await expect(readPreview(busy, 1)).rejects.toThrow();
});
