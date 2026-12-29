import {errorMessage} from '../api';

// Only decode the UTF-8 prefix. Each page ends in a form feed, even when
// blank. Slice the exact PDF that pdftotext read for the subsequent upload.
export async function readPreview(response: Response, pageCount: number) {
  if (response.status === 401) throw new Error('Sign in to Castle in another tab, then retry.');
  if (!response.ok) throw new Error((await errorMessage(response)) || 'Recognition failed.');
  const length = Number(response.headers.get('x-castle-preview-bytes'));
  const body = await response.blob();
  if (!Number.isSafeInteger(length) || length <= 0 || length >= body.size)
    throw new Error('Incomplete searchable PDF response.');
  const text = await body.slice(0, length).text();
  const pages = text.split('\f');
  if (pages.pop() !== '' || pages.length !== pageCount)
    throw new Error('Incomplete recognized text.');
  if (!text.trim())
    throw new Error('No text recognized. Check the languages and page orientation.');
  const pdf = body.slice(length, body.size, 'application/pdf');
  return {pdf, pages, emptyPages: response.headers.get('x-castle-empty-pages')};
}

export type Preview = Awaited<ReturnType<typeof readPreview>>;

export async function recognize(pdf: Blob, lang: string, count: number, signal: AbortSignal) {
  const response = await fetch('/api/ocr/scan-pdf?' + new URLSearchParams({lang}), {
    method: 'POST',
    body: pdf,
    signal,
    cache: 'no-store',
  });
  return readPreview(response, count);
}
