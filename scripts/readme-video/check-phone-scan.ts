// Run alongside just dev. Exercise the desktop with encrypted test pages
// without real camera access, a tailnet or store uploads.
import assert from 'node:assert/strict';
import { chromium, firefox } from 'playwright';
import type { Page } from '../../frontend/src/scan/pages';
import { frame } from '../../frontend/src/scan/geometry';
import { newSecret, scanKey, seal } from '../../frontend/src/scan/transfer';

const engine = process.argv.includes('--firefox') ? firefox : chromium;
const browser = await engine.launch();
const page = await browser.newPage();
page.setDefaultTimeout(7000);
const button = (name: string) => page.getByRole('button', { name, exact: true });
const space = () => page.keyboard.press('Space');
const ready = (single = false) =>
  page.getByText(single ? 'Ready for one shot' : 'Phone connected', { exact: true }).first().waitFor();
// Visible text comes first, its screen reader announcement second.
const text = (name: string | RegExp) => page.getByText(name).first();
const lastCapture = (n: number) => page.getByRole('img', { name: `Last capture, page ${n}`, exact: true });
const record = () => page.evaluate(() => {
  const { tones, spoken, urls } = window as unknown as { tones: number[]; spoken: string[]; urls: Set<string> };
  return { tones: tones.splice(0), spoken: spoken.splice(0), urls: urls.size };
});
const accepted = [880, 1319];
const failed = [294, 196];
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
    // Record sounds, announcements and unreleased images.
    const tones: number[] = [];
    const spoken: string[] = [];
    const urls = new Set<string>();
    Object.assign(window, { tones, spoken, urls });
    const { start } = OscillatorNode.prototype;
    OscillatorNode.prototype.start = function (when) {
      tones.push(Math.round(this.frequency.value));
      start.call(this, when);
    };
    const { createObjectURL, revokeObjectURL } = URL;
    URL.createObjectURL = blob => {
      const url = createObjectURL(blob);
      urls.add(url);
      return url;
    };
    URL.revokeObjectURL = url => {
      urls.delete(url);
      revokeObjectURL(url);
    };
    new MutationObserver(changes => {
      for (const { target } of changes) {
        const live = target.parentElement?.closest('[aria-live]') ?? (target as Element).closest?.('[aria-live]');
        if (live?.textContent) spoken.push(live.textContent);
      }
    }).observe(document, { subtree: true, childList: true, characterData: true });
  }, Array.from(Buffer.from(secret, 'hex')));
  const jpeg = await page.evaluate(() => document.createElement('canvas').toDataURL('image/jpeg'));
  const size = { width: 300, height: 150 };
  const original = await (await fetch(jpeg)).blob();
  // Hold the simulated phone at each stage of a shot until the test advances it.
  const requests = new Map<number, string>();
  let pending: number | null = 1;
  const forgotten: number[] = [];
  const intents = new Set<string>(); // Each epoch and mode the desktop asked for.
  let busy: number | undefined;
  let stage = 'requested';
  let connected = true;
  let links = 0;
  let version = 0;
  let shot = 0;
  let sheet = 1; // The page number of the current or next shot.
  let local: string | undefined; // A state the phone enters by itself.
  let reported = '';
  let closes = 0;
  let reads = 0;
  let unreadable = false;
  await page.route('**/api/scan', async route => {
    const { action, approve, mode, epoch, capture, seq, receipt, forget } = route.request().postDataJSON();
    if (action === 'open') {
      links++;
      return route.fulfill({ json: { owner: 'desktop', invite: 'test', url: 'https://scan.test' } });
    }
    if (action === 'read') {
      reads++;
      if (unreadable) return route.fulfill({ body: Buffer.alloc(200) });
      const detectedCorners = seq === 1 ? null : frame(size);
      const sealed = await seal({ original, detectedCorners } as Page, key, epoch, seq);
      return route.fulfill({ body: Buffer.from(sealed) });
    }
    if (action === 'close') closes++;
    if (action !== 'poll') return route.fulfill({ json: {} });
    intents.add(`${epoch} ${mode}`);
    if (receipt?.seq === pending) pending = null;
    if (forget !== undefined) forgotten.push(forget);
    if (capture) {
      requests.set(capture.id, mode);
      busy = epoch;
    }
    const state = local ?? (busy === epoch && stage !== 'requested' ? stage : 'ready');
    const report = `${epoch} ${state}`;
    if (report !== reported) {
      version++;
      if (state === 'capturing') shot++;
      if (state !== 'sending' && state !== 'retrying') sheet = (receipt?.seq ?? 0) + 1;
    }
    reported = report;
    const camera = mode === 'pause' ? null : { epoch, version, state, shot, page: sheet };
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
    const pages = route.request().postDataBuffer()!.toString('latin1').match(/\/Type\s*\/Page\b/g)!;
    const text = Buffer.from('Printed page\f'.repeat(pages.length));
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
  await text('Received capture 1').waitFor();
  await ready();
  await lastCapture(1).waitFor();
  await text('Showing page 1 · No outline').waitFor();
  assert.deepEqual((await record()).tones, accepted);
  // The preview gives way so the controls and strip stay on a small window.
  const viewport = page.viewportSize()!;
  const small = { width: 360, height: 400 };
  const checkFit = async (small: { width: number; height: number }, status: string) => {
    await page.setViewportSize(small);
    for (const control of [text(status), button('Capture'), button('Disconnect'), button('Next document'), page.getByRole('button', { name: /^Edit page 1/ }), button('Save'), page.getByRole('switch', { name: 'Sounds' })]) {
      const box = (await control.boundingBox())!;
      assert(box.y >= 0 && box.y + box.height <= small.height, `${control} at ${JSON.stringify(box)}`);
      if (await control.isEnabled()) await control.click({ trial: true });
    }
    assert((await page.getByRole('img', { name: /^Last capture/ }).boundingBox())!.height > 40);
    await page.setViewportSize(viewport);
  };
  await checkFit(small, 'Phone connected');
  await checkFit({ width: 640, height: 360 }, 'Phone connected');

  // A click leaves Space to the shutter. The choice survives a reload.
  const sounds = page.getByRole('switch', { name: 'Sounds' });
  await sounds.click();
  assert.equal(await page.evaluate(() => localStorage.getItem('castle-scan-sound')), 'off');
  await sounds.click();
  assert.equal(await page.evaluate(() => localStorage.getItem('castle-scan-sound')), 'on');
  await page.waitForTimeout(100);
  assert.deepEqual((await record()).tones, accepted);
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
  await text(/Phone disconnected/).waitFor();
  assert(await button('Save').isEnabled());
  connected = true;
  stage = 'ready';
  await ready();
  assert(await button('Save').isEnabled());

  // Miss a request in append mode, then enter a fresh single-shot epoch.
  await space();
  const expired = text('Capture request expired. Try again.');
  await expired.waitFor();
  assert(await button('Save').isEnabled());
  busy = undefined;
  stage = 'capturing';

  for (const action of ['Retake', 'Insert after']) {
    await button('Edit page 1').focus();
    await space();
    await text(/Phone paused/).waitFor();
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
  await text('Removed capture 1').waitFor();
  await lastCapture(1).waitFor({ state: 'hidden' });
  assert.equal((await record()).urls, 0);

  // Saving the next capture also clears the strip, but the phone must
  // continue comparing new shots with the sheet under its camera.
  pending = 2;
  await text('Received capture 2').waitFor();
  await ready();
  await lastCapture(1).waitFor();
  assert.deepEqual((await record()).tones, accepted);
  pending = 3;
  await text('Received capture 3').waitFor();
  await lastCapture(2).waitFor();
  assert.deepEqual(await record(), { tones: accepted, spoken: ['Received capture 3'], urls: 1 });
  // A shot cancelled on the phone is not news, and neither is the old outcome.
  const settle = () => page.waitForTimeout(1300);
  stage = 'ready';
  local = 'capturing';
  await page.getByText('Capturing on phone…').waitFor();
  local = undefined;
  await ready();
  await settle();
  assert.deepEqual((await record()).spoken, []);
  local = 'paused';
  await text(/Camera paused/).waitFor();
  await checkFit(small, 'Camera paused · Bring the phone tab to the foreground');
  await settle();
  local = undefined;
  await ready();
  await settle();
  connected = false;
  await text(/Phone disconnected/).waitFor();
  await settle();
  connected = true;
  await ready();
  await settle();
  assert.deepEqual((await record()).spoken, [
    'Camera paused · Bring the phone tab to the foreground', 'Phone connected',
    'Phone disconnected · Reconnecting…', 'Phone connected',
  ]);
  // A missed second attempt is announced over the failure it follows.
  local = 'failed';
  await text(/Capture failed/).waitFor();
  assert.equal(await page.getByText(/Received capture/).count(), 0);
  await settle();
  await space();
  await expired.waitFor();
  await settle();
  assert.deepEqual(await record(), {
    tones: [...failed, ...failed],
    spoken: ['Capture failed · Check the phone and try again', 'Capture request expired. Try again.'],
    urls: 1,
  });
  local = undefined;
  await ready();
  // Undo steps back to the previous capture.
  await button('Undo').click();
  await lastCapture(1).waitFor();
  await text('Removed capture 3').waitFor();
  unreadable = true;
  pending = 4;
  await text('Phone image unreadable. Try a lower resolution.').waitFor();
  unreadable = false;
  await page.waitForTimeout(1500);
  assert.deepEqual(await record(), {
    tones: failed,
    spoken: ['Removed capture 3', 'Phone image unreadable. Try a lower resolution.'],
    urls: 1,
  });
  assert.equal(reads, 4);
  // Both retries of one shot make a single sound.
  stage = 'retrying';
  busy = undefined;
  await space();
  await page.waitForFunction(() => (window as unknown as { tones: number[] }).tones.length);
  await text('Retrying page transfer…').waitFor();
  assert(await button('Save').isDisabled());
  stage = 'ready';
  await ready();
  assert.deepEqual((await record()).tones, failed);
  pending = 5;
  await text('Received capture 5').waitFor();
  await ready();
  forgotten.length = 0;

  // N during a shot applies after that page, and never touches the link.
  // A click on Capture leaves N and Space to the panel.
  intents.clear();
  stage = 'requested';
  await button('Capture').click();
  await page.getByText('Requesting capture…').waitFor();
  stage = 'capturing';
  await page.getByText('Capturing on phone…').waitFor();
  await page.keyboard.press('n');
  await page.getByText('After this page: Doc 2', { exact: true }).waitFor();
  stage = 'sending';
  pending = 6;
  await text('Received capture 6').waitFor();
  assert.equal(await page.getByText('Doc 1', { exact: true }).count(), 0);
  stage = 'ready';
  await ready();
  const boundary = page.getByText('Next page: Doc 2', { exact: true });
  await boundary.waitFor();
  await page.keyboard.press('n');
  await boundary.waitFor({ state: 'hidden' });
  await button('Next document').click();
  await boundary.waitFor();
  await checkFit(small, 'Phone connected');
  await checkFit({ width: 640, height: 360 }, 'Phone connected');
  pending = 7;
  await text('Received capture 7').waitFor();
  await button('Edit page 4, document 2 page 1 of 1').waitFor();
  await boundary.waitFor({ state: 'hidden' });
  assert.equal(intents.size, 1);

  // The phone can report a page as sending after the desktop has it. Then N
  // applies to the next shot, even if no poll shows the phone ready between.
  stage = 'requested';
  await space();
  await page.getByText('Requesting capture…').waitFor();
  stage = 'capturing';
  await page.getByText('Capturing on phone…').waitFor();
  stage = 'sending';
  await page.getByText('Phone sending page…').waitFor();
  pending = 8;
  await button('Edit page 5, document 2 page 2 of 2').waitFor();
  await page.getByText('Phone sending page…').waitFor();
  await page.keyboard.press('n');
  await page.getByText('Next page: Doc 3', { exact: true }).waitFor();
  stage = 'capturing';
  await page.getByText('Capturing on phone…').waitFor();
  await page.getByText('Next page: Doc 3', { exact: true }).waitFor();
  stage = 'sending';
  await page.getByText('Phone sending page…').waitFor();
  pending = 9;
  await button('Edit page 6, document 3 page 1 of 1').waitFor();
  // With N before and during a shot, its page starts a document and so does
  // the one after. Another N takes back only the last request.
  await page.keyboard.press('n');
  await page.getByText('Next page: Doc 4', { exact: true }).waitFor();
  stage = 'capturing';
  await page.getByText('Capturing on phone…').waitFor();
  await page.keyboard.press('n');
  const after = page.getByText('After this page: Doc 5', { exact: true });
  await after.waitFor();
  await page.keyboard.press('n');
  await page.getByText('Next page: Doc 4', { exact: true }).waitFor();
  await page.keyboard.press('n');
  await after.waitFor();
  stage = 'sending';
  await page.getByText('Phone sending page…').waitFor();
  pending = 10;
  await button('Edit page 7, document 4 page 1 of 1').waitFor();
  await page.getByText('Next page: Doc 5', { exact: true }).waitFor();
  await page.keyboard.press('n');
  await page.getByText('Next page: Doc 5', { exact: true }).waitFor({ state: 'hidden' });
  // A shot that replaces a cancelled one isn't the shot N waited for.
  stage = 'capturing';
  await page.getByText('Capturing on phone…').waitFor();
  await page.keyboard.press('n');
  await page.getByText('After this page: Doc 5', { exact: true }).waitFor();
  shot += 1;
  version += 2;
  await page.getByText('Next page: Doc 5', { exact: true }).waitFor();
  await page.keyboard.press('n');
  stage = 'ready';
  await ready();

  await button('Save').click();
  await page.getByText('Document 1 of 4', { exact: true }).waitFor();
  await page.getByRole('checkbox', { name: 'Save as searchable PDF' }).click();
  await page.getByRole('region', { name: 'Recognized text' }).waitFor();
  await button('Save and continue').click();
  for (const n of [2, 3, 4]) {
    await page.getByText(`Document ${n} of 4`, { exact: true }).waitFor();
    assert.equal(closes, 0);
    await page.getByRole('region', { name: 'Recognized text' }).waitFor();
    if (n < 4) await button('Save and continue').click();
  }
  await button('Save and scan next').click();
  await ready();
  await page.getByText('0 pages in review').waitFor();
  assert.equal(links, 1);
  assert.equal(closes, 0);
  stage = 'capturing';
  await space();
  await page.getByText('Capturing on phone…').waitFor();
  assert.equal(requests.size, 11);
  assert.deepEqual(forgotten, []);
  // The switch holds for the next pairing, even if storage refuses it.
  await page.evaluate(() => {
    Storage.prototype.setItem = () => { throw new DOMException('Refused', 'QuotaExceededError'); };
  });
  await sounds.click();
  await button('Disconnect').click();
  await button('New QR code').click();
  await button('Approve').click();
  await record();
  pending = 1;
  await text('Phone image unreadable. Try a lower resolution.').waitFor();
  assert(!(await sounds.isChecked()));
  await page.waitForTimeout(200);
  assert.deepEqual((await record()).tones, []);
  const closed = page.waitForRequest(request =>
    request.url().endsWith('/api/scan') && request.postDataJSON().action === 'close',
  );
  await button('Close scan').click();
  await closed;
  assert.equal((await record()).urls, 0);
  await checkPhoneCamera();
} finally {
  await browser.close();
}

// Exercise the other end of the link. The same sheet stays under the
// camera while Save cancels a second, undelivered shot of it.
async function checkPhoneCamera() {
  const phone = await browser.newPage();
  phone.setDefaultTimeout(10000);
  await phone.addInitScript(() => {
    const spoken: string[] = [];
    Object.assign(window, { spoken });
    new MutationObserver(changes => {
      for (const { target } of changes) {
        const live = target.parentElement?.closest('output:not([aria-hidden])') ?? (target as Element).closest?.('output:not([aria-hidden])');
        if (live?.textContent) spoken.push(live.textContent);
      }
    }).observe(document, { subtree: true, childList: true, characterData: true });
    // Headless browsers refuse real wake locks.
    const locks: { released: boolean }[] = [];
    Object.assign(window, { locks });
    Object.defineProperty(navigator, 'wakeLock', {
      value: {
        async request() {
          const lock = { released: false, release: async () => { lock.released = true; } };
          locks.push(lock);
          return lock;
        },
      },
    });
    navigator.mediaDevices.getUserMedia = async () => {
      const canvas = document.createElement('canvas');
      canvas.width = 1280;
      canvas.height = 960;
      const stream = canvas.captureStream(15);
      const context = canvas.getContext('2d')!;
      function draw() {
        if (!stream.active) return;
        context.fillStyle = '#303030';
        context.fillRect(0, 0, 1280, 960);
        context.fillStyle = '#e8e8e8';
        context.fillRect(280, 64, 720, 832);
        context.fillStyle = 'black';
        context.font = '40px sans-serif';
        for (let y = 150; y < 820; y += 58) context.fillText('Paperwork for River Street', 335, y);
        requestAnimationFrame(draw);
      }
      draw();
      return stream;
    };
  });
  // Serve the local scanner as the HTTPS phone page, with a simulated desktop.
  await phone.routeWebSocket('**/*', () => {}); // No Vite hot reload on the simulated phone.
  let epoch = 1;
  const uploads: number[] = [];
  const reports: string[] = [];
  const shots: [shot: number, page: number][] = [];
  let received = 0;
  let dropUpload = false;
  await phone.route('https://scan.test/**', async route => {
    const request = route.request();
    const { pathname, search } = new URL(request.url());
    if (pathname === '/api/scan/page') {
      uploads.push(Number(request.headers()['x-scan-seq']));
      if (uploads.length === 2) epoch = 2;
      if (dropUpload) {
        dropUpload = false;
        return route.abort();
      }
      received = uploads.at(-1)!;
      return route.fulfill({ json: {} });
    }
    if (pathname === '/api/scan/phone') {
      const { action, camera } = request.postDataJSON();
      if (camera && camera.state !== reports.at(-1)) {
        reports.push(camera.state);
        shots.push([camera.shot, camera.page]);
      }
      if (action === 'claim') return route.fulfill({ json: { token: 'test', challenge: 'AB1234' } });
      const seq = received;
      return route.fulfill({
        json: {
          connected: true, approved: true, epoch, mode: epoch === 2 ? 'pause' : 'append',
          receipt: { seq, accepted: seq > 0 && seq !== 2 },
          pending: false, forget: 0, capture: null, clock: 100, seconds: 1800,
        },
      });
    }
    const local = new URL(pathname + search, page.url());
    const response = await route.fetch({ url: local.href, headers: { host: local.host } });
    if (pathname !== '/scanner') return route.fulfill({ response });
    const body = (await response.text()).replace('content="local"', 'content="tailnet"');
    await route.fulfill({ response, body });
  });
  await phone.goto(`https://scan.test/scanner#${newSecret()}.${newSecret()}`);
  await phone.getByRole('button', { name: 'Request pairing' }).click();
  const capture = phone.getByRole('button', { name: 'Capture', exact: true });
  const duplicate = phone.getByText(/Remove or replace the page/).first();
  await phone.getByText(/^Ready( · OCR may miss text)?$/).first().waitFor();
  await capture.click();
  await duplicate.waitFor();
  await capture.click();
  await phone.getByText(/Paused for desktop review · Capture cancelled/).first().waitFor();
  epoch = 3;
  await phone.getByRole('switch', { name: 'Auto capture' }).click();
  await duplicate.waitFor();
  assert.deepEqual(uploads, [1, 2]);
  // Each outcome is announced once, not again after a pause.
  const spoken = await phone.evaluate(() => (window as unknown as { spoken: string[] }).spoken);
  assert.deepEqual(spoken.filter(text => /desktop|connected|captured/i.test(text)), [
    'Send captures to this desktop scan?', 'Connected', 'Desktop received capture 1',
    'Paused for desktop review · Capture cancelled on desktop', 'Connected',
  ]);
  // One lock spans the pause for Save and ends with the pairing.
  const locks = () => phone.evaluate(() => (window as unknown as { locks: { released: boolean }[] }).locks);
  assert.deepEqual((await locks()).map(lock => lock.released), [false]);

  // A failed upload reports a retry to the desktop until the receipt.
  await phone.getByRole('switch', { name: 'Auto capture' }).click();
  dropUpload = true;
  await capture.click();
  await phone.getByText(/Desktop received capture 3/).first().waitFor();
  await phone.waitForTimeout(500);
  assert.deepEqual(uploads, [1, 2, 3, 3]);
  assert.deepEqual(reports.slice(-4), ['capturing', 'sending', 'retrying', 'ready']);
  // The desktop tells this shot from the next by its number and page.
  const [last] = shots.at(-1)!;
  assert(last >= 3);
  assert.deepEqual(shots.slice(-4), [[last, 3], [last, 3], [last, 3], [last, 4]]);
  await phone.getByRole('button', { name: 'Disconnect' }).click();
  await phone.getByText(/Disconnected/).first().waitFor();
  assert.deepEqual((await locks()).map(lock => lock.released), [true]);
}
