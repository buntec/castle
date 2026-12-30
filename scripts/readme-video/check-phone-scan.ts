// Run alongside just dev. Start with one local page so we can exercise
// review and Save without real camera access, a tailnet or store uploads.
import assert from 'node:assert/strict';
import { chromium, firefox } from 'playwright';

const engine = process.argv.includes('--firefox') ? firefox : chromium;
const browser = await engine.launch();
const page = await browser.newPage();
page.setDefaultTimeout(7000);
const button = (name: string) => page.getByRole('button', { name, exact: true });
const space = () => page.keyboard.press('Space');
const ready = (single = false) =>
  page.getByText(single ? 'Ready for one shot' : 'Phone connected', { exact: true }).waitFor();
try {
  await page.addInitScript(() => {
    navigator.mediaDevices.getUserMedia = async () => {
      const canvas = document.createElement('canvas');
      canvas.width = 800;
      canvas.height = 600;
      const stream = canvas.captureStream(10);
      const draw = () => {
        if (!stream.active) return;
        canvas.getContext('2d')!.fillRect(0, 0, 800, 600);
        requestAnimationFrame(draw);
      };
      draw();
      return stream;
    };
  });
  // Hold the simulated phone at each stage of a shot until the test advances it.
  const requests = new Map<number, string>();
  let busy: number | undefined;
  let stage = 'requested';
  let connected = true;
  let links = 0;
  let closes = 0;
  await page.route('**/api/scan', async route => {
    const { action, approve, mode, epoch, capture } = route.request().postDataJSON();
    if (action === 'open') {
      links++;
      return route.fulfill({ json: { owner: 'desktop', invite: 'test', url: 'https://scan.test' } });
    }
    if (action === 'close') closes++;
    if (action !== 'poll') return route.fulfill({ json: {} });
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
        pending: null,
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
  await button('Capture').click();
  await button('Edit page 1').waitFor();
  await page.getByText('Use phone', { exact: true }).click();
  await button('Approve').click();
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
  const closed = page.waitForRequest(request =>
    request.url().endsWith('/api/scan') && request.postDataJSON().action === 'close',
  );
  await button('Close scan').click();
  await closed;
} finally {
  await browser.close();
}
