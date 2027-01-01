// Run alongside just dev. Exercise the desktop with encrypted test pages
// without real camera access, a tailnet or store uploads.
import assert from 'node:assert/strict';
import { isDeepStrictEqual } from 'node:util';
import { chromium, firefox } from 'playwright';
import type { Page } from '../../frontend/src/scan/pages';
import { frame } from '../../frontend/src/scan/geometry';
import type { Auto, AutoChange } from '../../frontend/src/scan/link';
import { hintColors } from '../../frontend/src/scan/guidance';
import { hints, type HintCode } from '../../frontend/src/scan/hints';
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
// The relay's end of the Auto capture switch, without its clock.
class Relay {
  auto: Auto = { on: false, pause: null, at: 0 };
  changes: AutoChange[] = [];
  private last = 0;
  private round = 0;
  // Each scan starts with it off.
  enter(round: number) {
    if (round > this.round) this.auto = { on: false, pause: null, at: 0 };
    this.round = Math.max(this.round, round);
  }
  receive(changes: AutoChange[]) {
    for (const change of changes) {
      if (change.id <= this.last || change.round !== this.round) continue;
      this.last = change.id;
      this.changes.push(change);
      const { on, pause } = change;
      if (!pause || this.auto.on) this.auto = { on, pause, at: ++this.auto.at };
    }
  }
  // The other end changes it.
  set(on: boolean, pause: Auto['pause'] = null) {
    this.auto = { on, pause, at: this.auto.at + 1 };
  }
}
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
  let approved = false;
  let links = 0;
  let version = 0;
  let shot = 0;
  let sheet = 1; // The page number of the current or next shot.
  let local: string | undefined; // A state the phone enters by itself.
  let reported = '';
  let closes = 0;
  let reads = 0;
  let unreadable = false;
  let relay = new Relay();
  let hint: HintCode | null = null;
  await page.route('**/api/scan', async route => {
    const { action, approve, mode, epoch, capture, seq, receipt, forget, auto, round } = route.request().postDataJSON();
    if (action === 'open') {
      links++;
      relay = new Relay();
      approved = false;
      return route.fulfill({ json: { owner: 'desktop', invite: 'test', url: 'https://scan.test' } });
    }
    if (action === 'read') {
      reads++;
      if (unreadable) return route.fulfill({ body: Buffer.alloc(200) });
      const detectedCorners = seq === 1 ? null : frame(size);
      const sealed = await seal({ original, detectedCorners } as Page, key, epoch, seq);
      return route.fulfill({ body: Buffer.from(sealed) });
    }
    assert.equal(action, 'poll');
    approved ||= !!approve;
    intents.add(`${epoch} ${mode}`);
    relay.enter(round);
    relay.receive(auto);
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
    const camera = mode === 'pause' || mode === 'away' ? null : { epoch, version, state, shot, page: sheet };
    return route.fulfill({
      json: {
        challenge: 'AB1234',
        approved,
        connected,
        camera,
        capture: stage === 'requested' ? capture?.id ?? null : null,
        pending: approve ? pending : null,
        auto: relay.auto,
        hint: camera && hint,
        seconds: approved ? null : 120,
        clock: 100,
      },
    });
  });
  await page.route('**/api/scan/close', route => {
    closes++;
    return route.fulfill({ json: {} });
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
  const auto = page.getByRole('switch', { name: 'Auto capture' });
  // The preview gives way so the controls and strip stay on a small window.
  const viewport = page.viewportSize()!;
  const small = { width: 360, height: 400 };
  const checkFit = async (small: { width: number; height: number }, status: string) => {
    await page.setViewportSize(small);
    for (const control of [text(status), button('Capture'), button('Unpair'), button('Next document'), page.getByRole('button', { name: /^Edit page 1/ }), button('Save'), page.getByRole('switch', { name: 'Sounds' }), auto]) {
      const box = (await control.boundingBox())!;
      assert(box.y >= 0 && box.y + box.height <= small.height, `${control} at ${JSON.stringify(box)}`);
      if (await control.isEnabled()) await control.click({ trial: true });
    }
    assert((await page.getByRole('img', { name: /^Last capture/ }).boundingBox())!.height > 40);
    await page.setViewportSize(viewport);
  };
  await checkFit(small, 'Phone connected');
  await checkFit({ width: 640, height: 360 }, 'Phone connected');

  // Either end switches Auto capture. A click leaves Space to the shutter.
  const autoIs = (on: boolean) => page.getByRole('switch', { name: 'Auto capture', checked: on }).waitFor();
  await autoIs(false);
  await auto.click();
  await autoIs(true);
  await page.waitForTimeout(300);
  assert.deepEqual(relay.changes.map(({ id, on, pause }) => [id, on, pause]), [[1, true, null]]);
  assert(await page.evaluate(() => document.activeElement?.getAttribute('role') !== 'switch'));
  relay.set(false);
  await autoIs(false);
  relay.set(true);
  await autoIs(true);
  // Each hint has its color, in light and dark, with a dot before it that is
  // hidden from screen readers. The dot and the rest of the panel stay in place.
  const shots = process.argv.find(arg => arg.startsWith('--shots='))?.slice(8);
  const boxes = () => Promise.all([
    lastCapture(1), text('Phone connected'), text('Showing page 1 · No outline'), button('Capture'), auto,
  ].map(part => part.boundingBox()));
  const still = await boxes();
  const dots = new Set<string>();
  const looks = { light: new Set<string>(), dark: new Set<string>() };
  for (const code of Object.keys(hints) as HintCode[]) {
    hint = code;
    const shown = page.locator('output[aria-hidden]', { hasText: new RegExp(`^${RegExp.escape(hints[code])}$`) });
    await shown.waitFor();
    assert.deepEqual(await boxes(), still, code);
    const line = (await shown.boundingBox())!;
    assert(line.height < 30, `${code} wraps: ${JSON.stringify(line)}`);
    dots.add(JSON.stringify(await shown.locator('xpath=preceding-sibling::*[1]').boundingBox()));
    assert.equal(dots.size, 1, `The dot moved for ${code}: ${[...dots].join(' ')}`);
    for (const colorScheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme });
      const look = await shown.evaluate((output, token) => {
        const dot = output.previousElementSibling!;
        const probe = document.createElement('i');
        probe.style.color = token;
        output.parentElement!.parentElement!.append(probe);
        const want = getComputedStyle(probe).color;
        probe.remove();
        return {
          want, text: getComputedStyle(output).color, dot: getComputedStyle(dot).fill,
          hidden: dot.getAttribute('aria-hidden'), width: dot.getBoundingClientRect().width,
        };
      }, hintColors[code]);
      assert.deepEqual(look, { want: look.want, text: look.want, dot: look.want, hidden: 'true', width: 20 }, code);
      looks[colorScheme].add(look.text);
      if (shots) await page.screenshot({ path: `${shots}/${code}-${colorScheme}.png` });
    }
  }
  // An unknown token would inherit the text color.
  assert.deepEqual([looks.light.size, looks.dark.size], [4, 4]);
  await page.emulateMedia({ colorScheme: null });
  hint = null;
  await page.locator('output[aria-hidden]', { hasText: hints.unsupported }).waitFor({ state: 'hidden' });
  assert.deepEqual(await boxes(), still);
  // The phone says what it sees and why Auto capture paused.
  hint = 'edges';
  await text(hints.edges).waitFor();
  await record();
  relay.set(false, 'outline');
  await autoIs(false);
  await text('Auto capture paused · No outline found').waitFor();
  await checkFit(small, hints.edges);
  await checkFit({ width: 640, height: 360 }, 'Auto capture paused · No outline found');
  // The outcome comes first. A hint waits, and a flickering one stays unsaid.
  hint = 'still';
  await text(hints.still).waitFor();
  await page.waitForTimeout(300);
  hint = 'replace';
  await text(hints.replace).waitFor();
  await page.waitForTimeout(3300);
  assert.deepEqual((await record()).spoken, [
    'Auto capture paused · No outline found', hints.replace,
  ]);
  hint = 'denied';
  local = 'error';
  await text('Camera unavailable · Check the phone').waitFor();
  await text(hints.denied).waitFor();
  local = undefined;
  hint = null;
  await ready();
  // Leave it on. It must survive the visits to review and Save below.
  relay.set(true);
  await autoIs(true);
  relay.changes = [];
  await record();

  // A click leaves Space to the shutter. The choice survives a reload.
  const sounds = page.getByRole('switch', { name: 'Sounds' });
  await sounds.click();
  assert.equal(await page.evaluate(() => localStorage.getItem('castle-scan-sound')), 'off');
  await sounds.click();
  assert.equal(await page.evaluate(() => localStorage.getItem('castle-scan-sound')), 'on');
  await page.waitForTimeout(100);
  assert.deepEqual((await record()).tones, accepted);
  await text('Received capture 1').waitFor({ state: 'hidden' });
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
  await text(/Phone not responding/).waitFor();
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
    assert.equal(await auto.count(), 0);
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
  await autoIs(true);
  assert.deepEqual(relay.changes, []);
  const removed = page.waitForRequest(request =>
    request.url().endsWith('/api/scan') && request.postDataJSON().forget === 1,
  );
  await record();
  await button('Undo').click();
  // The phone must not hear of the removal without the pause.
  await removed;
  await autoIs(false);
  await text('Auto capture paused · Page removed').waitFor();
  assert.deepEqual((await record()).spoken, ['Removed capture 1 · Auto capture paused · Page removed']);
  assert.deepEqual(relay.changes.map(({ on, pause }) => [on, pause]), [[false, 'removed']]);
  assert.equal(relay.auto.pause, 'removed');
  await page.getByText('0 pages in review').waitFor();
  await text('Removed capture 1').waitFor();
  await lastCapture(1).waitFor({ state: 'hidden' });
  // Turning Auto capture on and off again doesn't repeat the removal.
  await auto.click();
  await autoIs(true);
  await page.waitForTimeout(1300);
  await auto.click();
  await autoIs(false);
  await page.waitForTimeout(1300);
  assert.deepEqual(await record(), { tones: [], spoken: [], urls: 0 });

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
  await text(/Phone not responding/).waitFor();
  await settle();
  connected = true;
  await ready();
  await settle();
  assert.deepEqual((await record()).spoken, [
    'Camera paused · Bring the phone tab to the foreground', 'Phone connected',
    'Phone not responding · Unlock it and open its scanner tab', 'Phone connected',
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
  await auto.click();
  await autoIs(true);
  unreadable = true;
  pending = 4;
  await text('Phone image unreadable. Try a lower resolution.').waitFor();
  unreadable = false;
  await autoIs(false);
  await text('Auto capture paused · Page declined').waitFor();
  await page.waitForTimeout(1500);
  assert.deepEqual(await record(), {
    tones: failed,
    spoken: ['Removed capture 3', 'Phone image unreadable. Try a lower resolution. · Auto capture paused · Page declined'],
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
  // A press after the arrival waits until the phone is ready. Past its
  // deadline it sends nothing, as the sheet may have changed.
  const before = requests.size;
  const undoable = () => button('Undo').isEnabled();
  assert(await undoable());
  await record();
  await space();
  await page.getByText('Requesting capture…').waitFor();
  assert(!(await undoable()));
  assert(await button('Save').isDisabled());
  await page.waitForTimeout(3500);
  await page.getByText('Requesting capture…').waitFor();
  await expired.waitFor();
  assert.deepEqual((await record()).tones, failed);
  assert(await undoable());
  local = 'ready';
  await ready();
  await page.waitForTimeout(300);
  assert.equal(requests.size, before);
  local = undefined;
  sheet = 8;
  await page.getByText('Phone sending page…').waitFor();
  // It counts as a shot at once, for Undo and for N. A split requested
  // before it starts with its page, and N now asks for another one.
  await space();
  await page.keyboard.press('Control+z');
  await button('Edit page 5, document 2 page 2 of 2').waitFor();
  await page.keyboard.press('n');
  const second = page.getByText('After this page: Doc 4', { exact: true });
  await second.waitFor();
  assert.equal(requests.size, before);
  stage = 'requested';
  busy = undefined;
  for (let i = 0; i < 50 && requests.size === before; i++) await page.waitForTimeout(50);
  stage = 'capturing';
  await page.getByText('Capturing on phone…').waitFor();
  assert.equal(requests.size, before + 1);
  await second.waitFor();
  await page.keyboard.press('n');
  await page.getByText('Next page: Doc 3', { exact: true }).waitFor();
  // Undo during a shot would take the page before it, also while a poll fails.
  assert(!(await undoable()));
  await page.route('**/api/scan', route => route.abort(), { times: 1 });
  await page.getByText('Reconnecting…').first().waitFor();
  assert(!(await undoable()));
  await page.keyboard.press('Control+z');
  await page.getByText('Capturing on phone…').waitFor();
  await button('Edit page 5, document 2 page 2 of 2').waitFor();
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

  // Deleting any page pauses Auto capture, also seen after review.
  await auto.click();
  await autoIs(true);
  await record();
  await page.getByRole('button', { name: /^Edit page 2,/ }).click();
  await page.getByText('Pages', { exact: true }).click();
  await page.getByRole('region', { name: 'Edit page' }).getByRole('button', { name: 'Delete' }).click();
  await button('Undo').click();
  await button('Back').click();
  await ready();
  await text('Auto capture paused · Page removed').waitFor();
  await settle();
  // Said once on return, without the outcome from before.
  assert.deepEqual((await record()).spoken.filter(text => /capture/i.test(text)), ['Auto capture paused · Page removed']);
  await auto.click();
  await autoIs(true);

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
  await autoIs(true);
  assert.equal(links, 1);
  assert.equal(closes, 0);
  stage = 'capturing';
  await space();
  await page.getByText('Capturing on phone…').waitFor();
  assert.equal(requests.size, 12);
  assert.deepEqual(forgotten, []);

  // Closing the scanner keeps the phone, but nothing of the scan. A discarded
  // page must not look restored to the phone later. A saved one isn't removed.
  stage = 'ready';
  await ready();
  const reopened = async () => {
    await autoIs(false);
    await page.getByText('0 pages in review').waitFor();
    assert.equal(await page.getByText(/(Received|Removed) capture|Auto capture paused|\d left$/).count(), 0);
    assert.equal(await page.getByRole('img', { name: /^Last capture/ }).count(), 0);
    assert(await button('Undo').isHidden());
  };
  const latest = () => [...intents].at(-1)!.split(' ')[1];
  const reopen = async () => {
    assert.equal(latest(), 'away');
    assert(!relay.auto.on);
    await button('Scan, phone paired').click();
    await ready();
    await reopened();
  };
  pending = 11;
  await text('Received capture 11').waitFor();
  await button('Close scan').click();
  await button('Discard').click();
  await button('Scan, phone paired').waitFor();
  await page.waitForTimeout(300);
  await reopen();
  await page.waitForTimeout(300);
  assert.equal(forgotten.at(-1), 11);
  await auto.click();
  await autoIs(true);
  pending = 12;
  await text('Received capture 12').waitFor();
  await ready();
  await page.waitForTimeout(300);
  forgotten.length = 0;
  await button('Save').click();
  await button('Save').click();
  await button('Done').waitFor();
  await page.waitForTimeout(300);
  assert.equal(latest(), 'away'); // The phone can rest before this dialog closes.
  await button('Done').click();
  await reopen();
  assert.deepEqual(forgotten, []);
  // This camera keeps the phone too, also for the next scan.
  const source = (name: string) => page.getByText(name, { exact: true }).click();
  await auto.click();
  await autoIs(true);
  await source('This camera');
  await page.waitForTimeout(300);
  assert.equal(latest(), 'away');
  assert(!relay.auto.on);
  await source('Use phone');
  await ready();
  await reopened();
  await source('This camera');
  await button('Close scan').click();
  await button('Scan, phone paired').click();
  await page.getByRole('region', { name: 'This camera' }).waitFor();
  await source('Use phone');
  await ready();
  await reopened();
  assert.deepEqual([links, closes], [1, 0]);

  // The switch holds for the next pairing, even if storage refuses it.
  await page.evaluate(() => {
    Storage.prototype.setItem = () => { throw new DOMException('Refused', 'QuotaExceededError'); };
  });
  await sounds.click();
  await button('Unpair').click();
  await text('Phone unpaired').waitFor();
  assert.equal(closes, 1);
  await button('New QR code').click();
  await button('Approve').click();
  await record();
  pending = 1;
  await text('Phone image unreadable. Try a lower resolution.').waitFor();
  assert(!(await sounds.isChecked()));
  await autoIs(false); // A new pairing starts with it off.
  await page.waitForTimeout(200);
  assert.deepEqual((await record()).tones, []);
  await button('Close scan').click();
  await button('Scan, phone paired').waitFor();
  assert.equal(closes, 1);
  assert.equal((await record()).urls, 0);
  // Leaving the page ends it.
  await page.evaluate(() => window.dispatchEvent(new Event('pagehide')));
  await button('Scan').waitFor();
  assert.equal(closes, 2);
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
  const round = () => (epoch < 8 ? 0 : 8); // The scanner closes then.
  const uploads: number[] = [];
  const reports: string[] = [];
  const shots: [shot: number, page: number][] = [];
  let received = 0;
  let dropUpload = false;
  let relay = new Relay();
  const guidance: { version: number; hint: HintCode | null; at: number }[] = [];
  let held = 0;
  await phone.route('https://scan.test/**', async route => {
    const request = route.request();
    const { pathname, search } = new URL(request.url());
    if (pathname === '/api/scan/page') {
      uploads.push(Number(request.headers()['x-scan-seq']));
      if (uploads.length === 2) {
        epoch = 2;
        relay.set(true);
      }
      if (dropUpload) {
        dropUpload = false;
        return route.abort();
      }
      received = uploads.at(-1)!;
      return route.fulfill({ json: {} });
    }
    if (pathname === '/api/scan/phone') {
      const { action, camera, guidance: report, auto, seen } = request.postDataJSON();
      relay.enter(round());
      if (auto) relay.receive(auto);
      if (report) {
        guidance.push({ ...report, at: performance.now() });
        assert.equal(report.camera, camera.version);
        assert.equal(seen, undefined); // The relay must not hold this poll.
      }
      if (camera && camera.state !== reports.at(-1)) {
        reports.push(camera.state);
        shots.push([camera.shot, camera.page]);
      }
      if (action === 'claim') return route.fulfill({ json: { token: 'test', challenge: 'AB1234' } });
      const status = () => ({
        connected: true, approved: true, epoch, round: round(),
        mode: epoch === 6 ? 'single' : epoch === 8 ? 'away' : epoch % 2 ? 'append' : 'pause',
        auto: relay.auto,
        receipt: { seq: received, accepted: received > 0 && received !== 2 },
        pending: false, forget: 0, capture: null,
      });
      // Hold a poll that has seen this status, like the relay.
      const { clock, seconds, ...before } = seen ?? {};
      const until = performance.now() + 2000;
      if (isDeepStrictEqual(before, status())) held++;
      while (isDeepStrictEqual(before, status()) && performance.now() < until)
        await new Promise(resolve => setTimeout(resolve, 20));
      return route.fulfill({
        json: { ...status(), clock: Math.floor(performance.now()), seconds: null },
      }).catch(() => {}); // Superseded by a newer poll.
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
  // A shot lost to review pauses Auto capture, even if the desktop has only
  // just turned it on.
  const auto = phone.getByRole('switch', { name: 'Auto capture' });
  const autoIs = (on: boolean) => phone.getByRole('switch', { name: 'Auto capture', checked: on }).waitFor();
  await phone.waitForTimeout(300);
  assert.equal(relay.changes.at(-1)!.pause, 'cancelled');
  assert.equal(relay.auto.on, false);
  epoch = 3;
  await autoIs(false);
  await auto.click();
  await duplicate.waitFor();
  assert.deepEqual(uploads, [1, 2]);
  assert.equal(relay.auto.on, true);
  // Each outcome is announced once, not again after a pause.
  const spoken = await phone.evaluate(() => (window as unknown as { spoken: string[] }).spoken);
  assert.deepEqual(spoken.filter(text => /desktop|connected|captured/i.test(text)), [
    'Send captures to this desktop until you unpair?', 'Connected', 'Desktop received capture 1',
    'Paused for desktop review · Capture cancelled on desktop', 'Connected',
  ]);
  // One lock spans the pause for Save and ends with the pairing.
  const locks = () => phone.evaluate(() => (window as unknown as { locks: { released: boolean }[] }).locks);
  assert.deepEqual((await locks()).map(lock => lock.released), [false]);

  // Auto capture resumes after review, without taking the same sheet again.
  // A single shot waits for the shutter and leaves the switch on.
  epoch = 4;
  await phone.getByText(/Paused for desktop review/).first().waitFor();
  epoch = 5;
  await autoIs(true);
  await duplicate.waitFor();
  epoch = 6;
  await phone.getByText(/One shot requested/).first().waitFor();
  assert.equal(await auto.count(), 0);
  epoch = 7;
  await autoIs(true);
  await duplicate.waitFor();
  await phone.waitForTimeout(1000);
  assert.deepEqual(uploads, [1, 2]);
  assert.equal(relay.auto.on, true);
  assert.equal(guidance.at(-1)!.hint, 'replace');
  // The desktop switches it as well.
  relay.set(false);
  await autoIs(false);
  relay.set(true);
  await autoIs(true);
  await duplicate.waitFor();

  // A failed upload reports a retry to the desktop until the receipt.
  await auto.click();
  await autoIs(false);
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
  // A shot that fails on the phone pauses Auto capture and stays on the phone.
  relay.set(true);
  await autoIs(true);
  await duplicate.waitFor();
  await phone.evaluate(() => {
    HTMLCanvasElement.prototype.toBlob = done => done(null);
  });
  await capture.click();
  await autoIs(false);
  await phone.waitForTimeout(300);
  assert.equal(relay.auto.pause, 'failed');
  assert.equal(reports.at(-1), 'failed');
  assert.equal(uploads.length, 4);
  // Steady guidance sends no more changes.
  await phone.waitForTimeout(1500);
  const quiet = guidance.length;
  await phone.waitForTimeout(1000);
  assert.equal(guidance.length, quiet);
  // Nor does a held poll repeat one that has a reply. New ones keep their
  // distance, give or take the delay until they get here.
  assert(held > 3);
  assert.equal(new Set(guidance.map(({ version }) => version)).size, guidance.length);
  for (const [i, { at }] of guidance.entries())
    assert(!i || at - guidance[i - 1].at > 400, `${at - guidance[i - 1]?.at} ms`);
  // Once the desktop closes its scanner, the camera and the screen may go off.
  // Both return without a tap, but the sheet in view isn't taken again.
  epoch = 8;
  await phone.getByText(/Scanner closed on the desktop · This phone stays paired/).first().waitFor();
  assert.equal(await phone.locator('video').count(), 0);
  assert.deepEqual((await locks()).map(lock => lock.released), [true]);
  epoch = 9;
  await autoIs(false);
  await duplicate.waitFor();
  assert.deepEqual((await locks()).map(lock => lock.released), [true, false]);
  await auto.click();
  await phone.waitForTimeout(1500);
  assert.equal(uploads.length, 4);
  await phone.getByRole('button', { name: 'Unpair' }).click();
  await phone.getByText(/Unpaired/).first().waitFor();
  assert.deepEqual((await locks()).map(lock => lock.released), [true, true]);
}
