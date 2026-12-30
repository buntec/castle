// Run alongside just dev. Exercise the desktop with encrypted test pages
// without real camera access, a tailnet or store uploads.
import assert from 'node:assert/strict';
import { chromium, firefox } from 'playwright';
import type { Page } from '../../frontend/src/scan/pages';
import { newSecret, scanKey, seal } from '../../frontend/src/scan/transfer';

const engine = process.argv.includes('--firefox') ? firefox : chromium;
const browser = await engine.launch();
const page = await browser.newPage();
page.setDefaultTimeout(7000);
const button = (name: string) => page.getByRole('button', { name, exact: true });
const space = () => page.keyboard.press('Space');
const ready = (single = false) =>
  page.getByText(single ? 'Ready for one shot' : 'Phone connected', { exact: true }).waitFor();
try {
  // Give the simulated phone and the desktop the same one-time QR secret.
  const secret = newSecret();
  const key = await scanKey(secret);
  await page.addInitScript(secretBytes => {
    navigator.mediaDevices.getUserMedia = async () => {
      throw new DOMException('No desktop camera', 'NotFoundError');
    };
    const random = crypto.getRandomValues.bind(crypto);
    crypto.getRandomValues = <T extends ArrayBufferView | null>(bytes: T) => {
      if (!(bytes instanceof Uint8Array) || bytes.length !== secretBytes.length) return random(bytes);
      crypto.getRandomValues = random;
      bytes.set(secretBytes);
      return bytes;
    };
  }, Array.from(Buffer.from(secret, 'hex')));
  const jpeg = await page.evaluate(() => document.createElement('canvas').toDataURL('image/jpeg'));
  const original = await (await fetch(jpeg)).blob();
  // Hold the simulated phone at each stage of a shot until the test advances it.
  const requests = new Map<number, string>();
  let pending: number | null = 1;
  const forgotten: number[] = [];
  let busy: number | undefined;
  let stage = 'requested';
  let connected = true;
  let links = 0;
  let closes = 0;
  await page.route('**/api/scan', async route => {
    const { action, approve, mode, epoch, capture, seq, receipt, forget } = route.request().postDataJSON();
    if (action === 'open') {
      links++;
      return route.fulfill({ json: { owner: 'desktop', invite: 'test', url: 'https://scan.test' } });
    }
    if (action === 'read') {
      const frame = await seal({ original } as Page, key, epoch, seq);
      return route.fulfill({ body: Buffer.from(frame) });
    }
    if (action === 'close') closes++;
    if (action !== 'poll') return route.fulfill({ json: {} });
    if (receipt?.seq === pending && receipt.accepted) pending = null;
    if (forget !== undefined) forgotten.push(forget);
    if (capture) {
      requests.set(capture.id, mode);
      busy = epoch;
    }
    const state = busy === epoch && stage !== 'requested' ? stage : 'ready';
    const camera = mode === 'pause' ? null : { epoch, version: epoch, state };
    return route.fulfill({
      json: {
        challenge: 'AB1234',
        approved: !!approve,
        connected,
        camera,
        capture: stage === 'requested' ? capture?.id ?? null : null,
        pending: approve ? pending : null,
        seconds: 120,
        clock: 100,
      },
    });
  });
  await page.route('**/api/ocr/languages', route =>
    route.fulfill({ json: { available: true, languages: ['eng'], default: 'eng' } }),
  );
  // Hold recognition and the upload until another paused heartbeat arrives.
  const heartbeat = () => page.waitForRequest(request =>
    request.url().endsWith('/api/scan') && request.postDataJSON().mode === 'pause',
  );
  await page.route('**/api/ocr/scan-pdf?*', async route => {
    await heartbeat();
    const text = Buffer.from('First page\f');
    await route.fulfill({
      headers: { 'x-castle-preview-bytes': String(text.length) },
      body: Buffer.concat([text, route.request().postDataBuffer()!]),
    });
  });
  await page.route('**/api/ingest', async route => {
    if (route.request().method() !== 'POST') return route.continue();
    await heartbeat();
    await route.fulfill({ json: { files: [{ status: 'stored' }], ocr_queued: 0 } });
  });

  await page.goto(process.env.CASTLE_TEST_URL ?? 'http://localhost:5173/#token=dev');
  await button('Scan').click();
  await page.getByText('Use phone', { exact: true }).click();
  await button('Approve').click();
  await page.getByText('Received capture 1').waitFor();
  await ready();
  await page.keyboard.down('Space');
  await page.getByText('Requesting capture…').waitFor();
  assert(await button('Save').isDisabled());
  stage = 'capturing';
  await page.getByText('Capturing on phone…').waitFor();
  assert(await button('Save').isDisabled());
  await page.keyboard.down('Space');
  await page.keyboard.up('Space');
  await space();
  assert(await button('Capture').isDisabled());
  stage = 'sending';
  await page.getByText('Phone sending page…').waitFor();
  assert(await button('Save').isDisabled());
  connected = false;
  await page.getByText(/Phone disconnected/).waitFor();
  assert(await button('Save').isEnabled());
  connected = true;
  stage = 'ready';
  await ready();
  assert(await button('Save').isEnabled());

  // Miss a request in append mode, then enter a fresh single-shot epoch.
  await space();
  const expired = page.getByText('Capture request expired. Try again.');
  await expired.waitFor();
  assert(await button('Save').isEnabled());
  busy = undefined;
  stage = 'capturing';

  for (const action of ['Retake', 'Insert after']) {
    await button('Edit page 1').focus();
    await space();
    await page.getByText(/Phone paused/).waitFor();
    await page.getByText('Pages', { exact: true }).click();
    await button(action).click();
    await ready(true);
    assert(!(await expired.isVisible()));
    await space();
    await page.getByText('Capturing on phone…').waitFor();
    await button('Cancel').click();
    await button('Back').click();
    await ready();
  }

  await button('Save').focus();
  await space();
  const name = page.getByLabel('PDF name', { exact: true });
  await name.fill('First');
  await space();
  assert.equal(await name.inputValue(), 'First ');
  await button('Back').click();
  await ready();
  await space();
  await page.getByText('Capturing on phone…').waitFor();

  await button('Close scan').click();
  await page.getByRole('alertdialog').waitFor();
  await space(); // Cancel
  await page.getByRole('alertdialog').waitFor({ state: 'hidden' });
  await ready();
  await space();
  await page.getByText('Capturing on phone…').waitFor();
  assert.deepEqual(
    [...requests.values()],
    ['append', 'append', 'single', 'single', 'append', 'append'],
  );

  stage = 'ready';
  await ready();
  assert.deepEqual(forgotten, []);
  const removed = page.waitForRequest(request =>
    request.url().endsWith('/api/scan') && request.postDataJSON().forget === 1,
  );
  await button('Undo').click();
  await removed;
  await page.getByText('0 pages in review').waitFor();

  // Saving the next capture also clears the strip, but the phone must
  // continue comparing new shots with the sheet under its camera.
  pending = 2;
  await page.getByText('Received capture 2').waitFor();
  await ready();
  forgotten.length = 0;
  await button('Save').click();
  await page.getByRole('checkbox', { name: 'Save as searchable PDF' }).click();
  await page.getByRole('region', { name: 'Recognized text' }).waitFor();
  await button('Save and scan next').click();
  await ready();
  await page.getByText('0 pages in review').waitFor();
  assert.equal(links, 1);
  assert.equal(closes, 0);
  stage = 'capturing';
  await space();
  await page.getByText('Capturing on phone…').waitFor();
  assert.equal(requests.size, 7);
  assert.deepEqual(forgotten, []);
  const closed = page.waitForRequest(request =>
    request.url().endsWith('/api/scan') && request.postDataJSON().action === 'close',
  );
  await button('Close scan').click();
  await closed;
} finally {
  await browser.close();
}
