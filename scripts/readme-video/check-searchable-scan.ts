// Run alongside just dev with Poppler and English Tesseract installed.
// Synthetic camera only. Stub uploads so the demo store stays unchanged.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chromium } from 'playwright';

declare global {
  interface Window {
    scans: Blob[];
    uploads: Blob[];
    pending: { signal: AbortSignal; finish: () => void }[];
  }
}

const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 880, height: 860 } });
page.setDefaultTimeout(10000);
try {
  await page.addInitScript(() => {
    window.scans = [];
    window.uploads = [];
    window.pending = [];
    const send = window.fetch;
    const fetchScan = async (url: RequestInfo | URL, options?: RequestInit) => {
      if (String(url).startsWith('/api/ocr/scan-pdf?')) {
        const pdf = options!.body as Blob;
        window.scans.push(pdf);
        // Use real OCR on the first document. On the next, deliberately
        // resolve after abort, as if cancellation raced the completed reply.
        if (window.scans.length > 1) {
          return new Promise<Response>(resolve => {
            const text = window.scans.length > 5 ? 'Old result\fPage two\f' : 'Old result\f';
            window.pending.push({
              signal: options!.signal!,
              finish: () =>
                resolve(
                  new Response(new Blob([text, pdf, 'old']), {
                    headers: { 'x-castle-preview-bytes': String(text.length) },
                  }),
                ),
            });
          });
        }
      }
      return send(url, options);
    };
    Object.assign(window, { fetch: fetchScan });
    const upload = XMLHttpRequest.prototype.send;
    XMLHttpRequest.prototype.send = function (body) {
      if (body instanceof Blob) window.uploads.push(body);
      upload.call(this, body);
    };
    navigator.mediaDevices.getUserMedia = async () => {
      const camera = document.createElement('canvas');
      camera.width = 1440;
      camera.height = 960;
      const context = camera.getContext('2d')!;
      const draw = () => {
        context.fillStyle = 'white';
        context.fillRect(0, 0, camera.width, camera.height);
        context.fillStyle = 'black';
        context.font = '64px sans-serif';
        context.fillText(document.body.dataset.sheet ?? '', 110, 220);
      };
      draw();
      const stream = camera.captureStream(15);
      const timer = setInterval(() => (stream.active ? draw() : clearInterval(timer)), 70);
      return stream;
    };
  });
  const button = (name: string) => page.getByRole('button', { name, exact: true });
  const box = (name: string) => page.getByRole('checkbox', { name, exact: true });
  const searchable = box('Save as searchable PDF');
  const preview = page.getByRole('region', { name: 'Recognized text' });
  const scanUrl = '**/api/ocr/scan-pdf?*';
  // Keep this independent of the local OCR default.
  await page.route('**/api/ocr/languages', route =>
    route.fulfill({
      json: { available: true, languages: ['eng'], default: 'eng' },
    }),
  );
  let uploads = 0;
  await page.route('**/api/ingest', async route => {
    if (route.request().method() !== 'POST') return route.continue();
    const status = ++uploads === 2 ? 'failed' : 'stored';
    await route.fulfill({
      json: { files: Array.from({ length: uploads === 2 ? 3 : 1 }, () => ({ status })), ocr_queued: 0 },
    });
  });
  await page.goto(process.env.CASTLE_TEST_URL ?? 'http://localhost:5173/#token=dev');
  await button('Scan').click();
  async function capture(text: string, number: number) {
    await button('Capture').waitFor();
    await page.evaluate(text => {
      document.body.dataset.sheet = text;
    }, text);
    await page.evaluate(
      () =>
        new Promise<void>(resolve => {
          const video = document.querySelector('video')!;
          let frames = 0;
          function frame() {
            if (++frames === 4) resolve();
            else video.requestVideoFrameCallback(frame);
          }
          video.requestVideoFrameCallback(frame);
        }),
    );
    await button('Capture').click();
    await button('Edit page ' + number).waitFor();
  }
  await capture('Market Square', 1);
  await capture('River Street', 2);
  await capture('', 3);
  await button('Save').click();
  await searchable.waitFor();
  assert(!(await searchable.isChecked()));
  if (!(await box('OCR new scans').isChecked())) await box('OCR new scans').click();
  const response = page.waitForResponse(scanUrl);
  await searchable.click();
  const result = await response;
  assert(result.ok(), result.statusText());
  await preview.waitFor();
  assert.match(await preview.innerText(), /Market Square[\s\S]*River Street/);
  await page.getByText('No text on page 3', { exact: true }).waitFor();
  const read = async (index: number, scan = false) =>
    Buffer.from(
      await page.evaluate(
        async ([i, input]) => Array.from(await (input ? window.scans : window.uploads)[i].bytes()),
        [index, scan] as const,
      ),
    );
  const before = await read(0, true);
  const after = (await result.body()).subarray(Number(result.headers()['x-castle-preview-bytes']));
  assert(after.subarray(0, before.length).equals(before));
  await page.getByText('PDF · ' + (after.length / 1024).toFixed(1) + ' KiB', { exact: true }).waitFor();
  for (const i of ['1', '2', '3']) {
    const pixels = (input: Buffer) => {
      const rendered = spawnSync('pdftoppm', ['-r', '60', '-singlefile', '-f', i, '-l', i, '-'], {
        input,
        maxBuffer: 4 << 20,
      });
      assert.equal(rendered.status, 0, rendered.stderr.toString());
      assert(rendered.stdout.length);
      return rendered.stdout;
    };
    assert(pixels(before).equals(pixels(after)), 'changed page ' + i);
  }
  const next = button('Save and scan next');
  const keep = box('Keep original captures');
  assert(await box('OCR new scans (off for this PDF)').isDisabled());
  await keep.click();
  await next.click();
  await button('Retry').waitFor();
  assert(await searchable.isDisabled());
  assert(await button('PDF languages').isDisabled());
  await keep.click();
  await next.click();
  await button('Capture').waitFor();
  const first = await read(0);
  const retry = await read(2);
  assert(after.equals(retry.subarray(retry.indexOf(10) + 1)));
  assert(after.equals(first.subarray(first.indexOf(10) + 1)));
  assert.equal(JSON.parse(first.subarray(0, first.indexOf(10)).toString()).ocr, false);
  assert.equal(await page.evaluate(() => window.scans.length), 1);

  await capture('Lake Road', 1);
  const save = button('Save');
  await save.click();
  async function waiting(index: number) {
    await page.waitForFunction(i => window.pending.length === i + 1, index);
    assert(await searchable.isChecked());
    assert((await save.isDisabled()) && (await next.isDisabled()));
    assert(!(await preview.isVisible()));
  }
  async function stale(index: number) {
    assert(
      await page.evaluate(i => {
        const old = window.pending[i];
        old.finish();
        return old.signal.aborted;
      }, index),
    );
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(resolve)));
    assert(!(await preview.isVisible()));
  }
  await waiting(0);
  // The page itself doesn't wait for its text.
  await page.getByRole('img', { name: 'Page 1 of 1', exact: true }).locator('img').waitFor();
  await page.getByRole('combobox', { name: 'Paper size' }).click();
  await page.getByRole('option', { name: 'Letter' }).click();
  await stale(0);
  await waiting(1);
  await page.getByRole('combobox', { name: 'Quality' }).click();
  await page.getByRole('option', { name: 'Compact' }).click();
  await stale(1);
  await waiting(2);
  // The header and PDF language choices are independent. Closing the
  // naming controls must leave full-document recognition running.
  await button('Suggest name').click();
  await button('Languages').click();
  await page.getByRole('option', { name: 'eng', exact: true }).click();
  await page.keyboard.press('Escape');
  assert(await button('Read header on Castle').isDisabled());
  await button('Cancel').click();
  assert(await button('Cancel OCR').isVisible());
  assert(await page.evaluate(() => !window.pending[2].signal.aborted));
  await button('PDF languages').click();
  const english = page.getByRole('option', { name: 'eng', exact: true });
  await english.click();
  await stale(2);
  assert(await save.isDisabled());
  await english.click();
  await page.keyboard.press('Escape');
  await waiting(3);
  await button('Back').click();
  await stale(3);
  await capture('New page', 2);
  await save.click();
  await waiting(4);
  await button('Cancel OCR').press('Enter');
  await stale(4);
  assert(await save.isDisabled());
  assert(await button('Retry OCR').evaluate(el => el === document.activeElement));
  await page.keyboard.press('Enter');
  await waiting(5);
  assert(await button('Cancel OCR').evaluate(el => el === document.activeElement));
  await searchable.click();
  await stale(5);
  assert(await box('OCR new scans').isChecked());
  await save.click();
  await button('Done').waitFor();
  const imageOnly = await read(3);
  assert((await read(6, true)).equals(imageOnly.subarray(imageOnly.indexOf(10) + 1)));
  assert.equal(JSON.parse(imageOnly.subarray(0, imageOnly.indexOf(10)).toString()).ocr, true);

  await page.route('**/api/ocr/languages', route =>
    route.fulfill({
      json: { available: false, languages: [], default: '', error: 'Missing language data' },
    }),
  );
  await page.reload();
  await button('Scan').click();
  await capture('Hill Park', 1);
  await save.click();
  await page.getByText('Missing language data').waitFor();
  assert(await searchable.isDisabled());
  assert(!(await searchable.isChecked()));
} catch (error) {
  console.log((await page.locator('body').ariaSnapshot()).slice(-2500));
  throw error;
} finally {
  await browser.close();
}
