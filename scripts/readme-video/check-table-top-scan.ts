// Scan stacks of made-up sheets with two tabs, a desktop and a phone, through
// castle's real relay into a temporary store. Only the camera, the wake lock
// and Tailscale are stand-ins. Runs by itself, without just dev.
//
// Options: --firefox or --webkit for the desktop (the phone stays Chromium),
// or names of scenarios to run only those.
import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { chromium, firefox, webkit, type Browser, type BrowserContext, type Page } from 'playwright';
import { castleBin, startStack, TAILNET, type Stack } from './stack';

const accepted = [880, 1319];
const failed = [294, 196];

/** What the stand-ins keep on each page's window. */
type Recorded = { tones: number[]; spoken: string[]; secret: string; sheet: number; locks: { released: boolean }[] };

/** Record sounds, announcements and the secret in the QR code. */
function recorder() {
  const recorded: Recorded = { tones: [], spoken: [], secret: '', sheet: 0, locks: [] };
  Object.assign(window, { recorded });
  const { start } = OscillatorNode.prototype;
  OscillatorNode.prototype.start = function (when) {
    recorded.tones.push(Math.round(this.frequency.value));
    start.call(this, when);
  };
  const random = crypto.getRandomValues.bind(crypto);
  crypto.getRandomValues = <T extends ArrayBufferView | null>(bytes: T) => {
    random(bytes);
    if (bytes instanceof Uint8Array && bytes.length === 32)
      recorded.secret = [...bytes].map(b => b.toString(16).padStart(2, '0')).join('');
    return bytes;
  };
  new MutationObserver(changes => {
    for (const { target } of changes) {
      const live = target.parentElement?.closest('[aria-live]') ?? (target as Element).closest?.('[aria-live]');
      if (live?.textContent) recorded.spoken.push(live.textContent);
    }
  }).observe(document, { subtree: true, childList: true, characterData: true });
}

/** A camera over a dark table. Sheet 0 is the empty table. */
function phoneCamera() {
  const { recorded } = window as unknown as { recorded: Recorded };
  Object.defineProperty(navigator, 'wakeLock', {
    value: {
      async request() {
        const lock = { released: false, release: async () => { lock.released = true; } };
        recorded.locks.push(lock);
        return lock;
      },
    },
  });
  navigator.mediaDevices.getUserMedia = async () => {
    const canvas = document.createElement('canvas');
    canvas.width = 1280;
    canvas.height = 960;
    const context = canvas.getContext('2d')!;
    const stream = canvas.captureStream(15);
    function draw() {
      const { sheet } = recorded;
      context.fillStyle = '#303030';
      context.fillRect(0, 0, 1280, 960);
      if (!sheet) return;
      context.fillStyle = '#e8e8e8';
      context.fillRect(320, 40, 640, 880);
      context.fillStyle = '#101010';
      // The number as four bars, to find the sheet again in a saved PDF.
      for (let bit = 0; bit < 4; bit++) if (sheet & (1 << bit)) context.fillRect(380 + bit * 130, 90, 110, 50);
      // Every sheet has a layout of its own.
      let seed = sheet * 7919;
      const next = () => (seed = (seed * 48271) % 2147483647) / 2147483647;
      context.font = '26px sans-serif';
      for (let y = 210; y < 860; y += 44) {
        const x = 380 + Math.floor(next() * 6) * 40;
        if (next() < 0.3) context.fillRect(x, y - 24, 60 + next() * 200, 30);
        else if (next() < 0.8) context.fillText(`Sample ${sheet} river street`.slice(0, 8 + next() * 18), x, y);
      }
    }
    draw();
    const timer = setInterval(() => (stream.active ? draw() : clearInterval(timer)), 60);
    return stream;
  };
}

/** One person at a table: a desktop tab, a phone tab and a stack of sheets. */
class Table {
  desktop!: Page;
  phone!: Page;
  contexts: BrowserContext[] = [];
  /** Why the phone's next requests fail, if they do. */
  phoneDrops: 'none' | 'all' | 'uploads' = 'none';
  heard = 0; // Notes checked so far.
  invited!: Promise<{ owner: string; invite: string; url: string }>; // The invitation in the QR code.

  constructor(private stack: Stack, private browsers: { desktop: Browser; phone: Browser }) {}

  async open() {
    const desktop = await this.browsers.desktop.newContext({ viewport: { width: 1000, height: 720 } });
    const phone = await this.browsers.phone.newContext({ viewport: { width: 390, height: 780 }, hasTouch: true });
    this.contexts.push(desktop, phone);
    for (const context of this.contexts) {
      context.setDefaultTimeout(10000);
      await context.addInitScript(recorder);
    }
    await desktop.addInitScript(() => {
      navigator.mediaDevices.getUserMedia = async () => { throw new DOMException('No camera', 'NotFoundError'); };
    });
    await phone.addInitScript(phoneCamera);
    // Forward the made-up HTTPS address as Tailscale would.
    await phone.route(`https://${TAILNET}**/**`, async route => {
      const request = route.request();
      const { pathname, search, host } = new URL(request.url());
      if (this.phoneDrops === 'all' || (this.phoneDrops === 'uploads' && pathname === '/api/scan/page')) return route.abort();
      try {
        const response = await route.fetch({ url: this.stack.tailnet + pathname + search, headers: { ...(await request.allHeaders()), host } });
        await route.fulfill({ response });
      } catch {
        await route.abort().catch(() => {}); // The page gave up on it.
      }
    });
    this.desktop = await desktop.newPage();
    this.phone = await phone.newPage();
    this.desktop.on('response', response => {
      if (!response.url().endsWith('/api/scan') || response.request().postDataJSON()?.action !== 'open') return;
      if (response.ok()) this.invited = response.json();
    });
    await this.desktop.goto(this.signIn);
    await this.button('Scan').click();
    await this.desktop.getByText('Use phone', { exact: true }).click();
  }

  get signIn() {
    return `${this.stack.url}/#token=${this.stack.token}`;
  }
  button(name: string) {
    return this.desktop.getByRole('button', { name, exact: true });
  }
  auto() {
    return this.desktop.getByRole('switch', { name: 'Auto capture' });
  }
  text(text: string | RegExp, page = this.desktop) {
    return page.getByText(text, typeof text === 'string' ? { exact: true } : {}).first();
  }

  /** Open the QR code's link on the phone and approve the matching code. */
  async pair() {
    await this.request();
    await this.button('Approve').click();
    await this.ready();
  }
  async request() {
    const qr = this.desktop.getByRole('img', { name: /^Scan to request phone camera/ });
    await qr.waitFor();
    const { url, invite } = await this.invited;
    const { secret } = await this.state(this.desktop);
    await this.phone.goto('about:blank');
    await this.phone.goto(`${url}/scanner#${invite}.${secret}`);
    await this.phone.getByRole('button', { name: 'Request pairing' }).tap();
    const code = await this.phone.getByText(/^Confirm [0-9A-F]{6} on the desktop$/).first().textContent();
    await this.desktop.getByText(code!.split(' ')[1], { exact: true }).waitFor();
  }

  ready = () => this.text('Phone connected').waitFor();
  state = (page: Page) => page.evaluate(() => (window as unknown as { recorded: Recorded }).recorded);
  /** Put a sheet under the phone. */
  sheet = (n: number) => this.phone.evaluate(n => { (window as unknown as { recorded: Recorded }).recorded.sheet = n; }, n);
  /** Wait for the next sound, as someone watching the paper would. */
  async hear(notes: number[]) {
    await this.desktop.waitForFunction(n => (window as unknown as { recorded: Recorded }).recorded.tones.length >= n, this.heard + 2);
    const { tones } = await this.state(this.desktop);
    assert.deepEqual(tones.slice(this.heard, this.heard + 2), notes);
    this.heard += 2;
  }
  async space(n: number) {
    await this.sheet(n);
    await this.desktop.waitForTimeout(200); // Longer than a frame of the camera.
    await this.desktop.keyboard.press('Space');
    await this.hear(accepted);
  }

  /** Open the scanner from the header while a phone is paired. */
  async reopen() {
    await this.button('Scan, phone paired').click();
  }
  asleep = () => this.text(/^Phone not responding · Unlock it/).waitFor();
  /** The phone's camera and screen are off, but it is still paired. */
  async away() {
    await this.text(/^Scanner closed on the desktop · This phone stays paired/, this.phone).waitFor();
    assert.equal(await this.phone.locator('video').count(), 0);
    assert.equal(await this.awake(), false);
  }
  awake = async () => (await this.state(this.phone)).locks.some(lock => !lock.released);

  /** Pages per document, such as [3, 4, 3]. */
  async layout() {
    const labels = await this.desktop.getByRole('button', { name: /^Edit page/ }).evaluateAll(items => items.map(item => item.getAttribute('aria-label')!));
    const sizes: number[] = [];
    for (const label of labels) {
      const [, part, of] = /page (\d+) of (\d+)$/.exec(label) ?? [];
      if (!part) return labels.length ? [labels.length] : [];
      if (part === '1') sizes.push(Number(of));
    }
    return sizes;
  }

  /** Save every document, the last with Save and scan next, or Save. */
  async save(names: string[], last = 'Save and scan next', total = names.length) {
    await this.button('Save').click();
    for (const [i, name] of names.entries()) {
      await this.text(total > 1 ? `Document ${i + 1} of ${total}` : 'Save scan').waitFor();
      const field = this.desktop.getByLabel('PDF name', { exact: true });
      assert(await field.evaluate(el => el === document.activeElement));
      await field.fill(name);
      await this.button(i < names.length - 1 ? 'Save and continue' : last).click();
    }
  }
  /** The sheets in a saved PDF, read back from the store. */
  async saved(name: string) {
    const { request } = this.contexts[0];
    const found = await (await request.get(`${this.stack.url}/api/find?path=${encodeURIComponent(`/Scans/${name}.pdf`)}`)).json();
    assert.equal(found.hits.length, 1, name);
    const pdf = await (await request.get(`${this.stack.url}/api/blobs/${found.hits[0].hash}/content`)).body();
    const sheets: number[] = [];
    // Castle's PDFs hold one JPEG per page, in order.
    for (let at = 0; (at = pdf.indexOf('/Filter /DCTDecode', at)) >= 0; ) {
      const length = Number(/\/Length (\d+)/.exec(pdf.subarray(at, at + 60).toString('latin1'))![1]);
      const start = pdf.indexOf('stream\n', at) + 7;
      at = start + length;
      sheets.push(
        await this.desktop.evaluate(async url => {
          const image = new Image();
          image.src = url;
          await image.decode();
          const canvas = document.createElement('canvas');
          canvas.width = 640;
          canvas.height = 880;
          const context = canvas.getContext('2d')!;
          context.drawImage(image, 0, 0, 640, 880);
          let sheet = 0;
          for (let bit = 0; bit < 4; bit++) if (context.getImageData(60 + bit * 130 + 55, 75, 1, 1).data[0] < 128) sheet |= 1 << bit;
          return sheet;
        }, 'data:image/jpeg;base64,' + pdf.subarray(start, at).toString('base64')),
      );
    }
    return sheets;
  }
  async expectSaved(documents: Record<string, number[]>) {
    for (const [name, sheets] of Object.entries(documents)) assert.deepEqual(await this.saved(name), sheets, name);
  }
  /** Switch the phone to another app, or back. */
  hide = (hidden: boolean) =>
    this.phone.evaluate(hidden => {
      Object.defineProperty(document, 'hidden', { value: hidden, configurable: true });
      Object.defineProperty(document, 'visibilityState', { value: hidden ? 'hidden' : 'visible', configurable: true });
      const { locks } = (window as unknown as { recorded: Recorded }).recorded;
      if (hidden) for (const lock of locks) lock.released = true;
      document.dispatchEvent(new Event('visibilitychange'));
    }, hidden);
  async close() {
    for (const context of this.contexts) await context.close();
  }
}

const range = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => from + i);

const scenarios: Record<string, (table: Table) => Promise<void>> = {
  /** Ten pages with Space, split with N. Then another batch. */
  async space(t) {
    for (const n of range(1, 10)) {
      if (n === 4 || n === 8) await t.desktop.keyboard.press('n');
      await t.space(n);
    }
    assert.deepEqual(await t.layout(), [3, 4, 3]);
    await t.save(['Invoice', 'Letter', 'Form']);
    await t.ready();
    await t.space(11);
    await t.space(12);
    await t.save(['Receipt'], 'Save');
    await t.button('Done').click();
    await t.expectSaved({ Invoice: range(1, 3), Letter: range(4, 7), Form: range(8, 10), Receipt: [11, 12] });
    await t.away();
    await t.reopen();
    await t.ready();
    await t.space(13);
    assert.deepEqual(await t.layout(), [1]);
  },

  /** Close and open the scanner in every way, with one pairing. */
  async reopen(t) {
    // Nothing from the scan before, and nothing captured by itself.
    const fresh = async () => {
      await t.ready();
      await t.text('0 pages in review').waitFor();
      assert(!(await t.auto().isChecked()));
      for (const old of [/Received capture/, /Removed capture/, /Auto capture paused/, /left$/]) assert.equal(await t.desktop.getByText(old).count(), 0);
      assert.equal(await t.desktop.getByRole('img', { name: /^Last capture/ }).count(), 0);
      assert(await t.button('Undo').isHidden());
    };
    const discard = async () => {
      await t.button('Close scan').click();
      await t.button('Discard').click();
    };
    const quiet = async () => {
      await t.desktop.waitForTimeout(2500);
      assert.deepEqual(await t.layout(), []);
      assert.equal((await t.state(t.desktop)).tones.length, t.heard);
    };
    await t.auto().click();
    await t.sheet(1);
    await t.hear(accepted);
    await t.save(['Invoice'], 'Save');
    await t.away(); // Before the last dialog closes.
    await t.button('Done').click();
    await t.reopen();
    await fresh();
    assert(await t.awake());
    await quiet();
    // Switched on again, it still knows the saved sheet.
    await t.auto().click();
    await t.text('Remove or replace the page').waitFor();
    await quiet();
    await t.sheet(2);
    await t.hear(accepted);
    await discard();
    await t.away();
    await t.reopen();
    await fresh();
    await quiet();

    // Use this camera for a while, then open the scanner on it again.
    await t.space(3);
    await t.auto().click();
    await t.desktop.getByText('This camera', { exact: true }).click();
    await t.away();
    await t.desktop.getByText('Use phone', { exact: true }).click();
    await t.ready();
    assert(!(await t.auto().isChecked()));
    assert.deepEqual(await t.layout(), [1]);
    await t.space(4);
    await t.desktop.getByText('This camera', { exact: true }).click();
    await discard();
    await t.reopen();
    await t.desktop.getByRole('region', { name: 'This camera' }).waitFor();
    await t.away();
    await t.desktop.getByText('Use phone', { exact: true }).click();
    await fresh();

    // A closed scanner leaves the relay alone, apart from a rare check.
    await t.button('Close scan').click();
    await t.away();
    let polls = 0;
    t.desktop.on('request', request => { if (request.url().endsWith('/api/scan')) polls++; });
    await t.desktop.waitForTimeout(6000);
    assert(polls <= 1, `${polls} polls`);

    // The phone sleeps. The scanner says what to do and waits.
    await t.hide(true);
    t.phoneDrops = 'all';
    await t.desktop.waitForTimeout(7000);
    await t.reopen();
    await t.asleep();
    t.phoneDrops = 'none';
    await t.hide(false);
    await fresh();
    assert(await t.awake());
    await t.space(5);
    assert.deepEqual(await t.layout(), [1]);
    await discard();

    // Unpair on the phone, then on the computer. Then reload the page.
    await t.away();
    await t.desktop.waitForTimeout(3000); // Until the desktop asks only rarely.
    await t.phone.getByRole('button', { name: 'Unpair' }).tap();
    await t.reopen();
    await t.text(/^Pairing ended/).waitFor();
    await t.button('New QR code').click();
    await t.pair();
    await t.button('Unpair').click();
    await t.text('Phone unpaired').waitFor();
    await t.text(/^Pairing ended/, t.phone).waitFor();
    await t.button('New QR code').click();
    await t.pair();
    await t.button('Close scan').click();
    await t.away();
    await t.desktop.reload();
    await t.text(/^Pairing ended/, t.phone).waitFor();
    await t.button('Scan').waitFor();
  },

  /** Cancelled before approval, closing the scanner ends the pairing. */
  async unapproved(t) {
    const camera = () => t.desktop.getByRole('region', { name: 'This camera' }).waitFor();
    await t.button('Unpair').click();
    await t.button('New QR code').click();
    await t.request();
    await t.text(/^\d:\d\d left$/).waitFor();
    await t.desktop.getByText('This camera', { exact: true }).click();
    await t.text(/^Pairing ended/, t.phone).waitFor();
    await camera();
    await t.desktop.getByText('Use phone', { exact: true }).click();
    await t.request();
    await t.button('Close scan').click();
    await t.text(/^Pairing ended/, t.phone).waitFor();
    await t.button('Scan').click();
    await camera();
  },

  /** The same with Auto capture, switched on once from the desktop. */
  async auto(t) {
    await t.auto().click();
    for (const n of range(1, 10)) {
      if (n === 4 || n === 8) await t.desktop.keyboard.press('n');
      await t.sheet(n);
      await t.hear(accepted);
    }
    assert.deepEqual(await t.layout(), [3, 4, 3]);
    await t.save(['Invoice', 'Letter', 'Form']);
    await t.ready();
    // Sheet 10 is still on the table and must not be taken again.
    await t.text('Remove or replace the page').waitFor();
    for (const n of [11, 12]) {
      await t.sheet(n);
      await t.hear(accepted);
    }
    assert.deepEqual(await t.layout(), [2]);
    await t.save(['Receipt'], 'Save');
    await t.button('Done').click();
    await t.expectSaved({ Invoice: range(1, 3), Letter: range(4, 7), Form: range(8, 10), Receipt: [11, 12] });
  },

  /** One long scan, split afterwards between the thumbnails. */
  async strip(t) {
    for (const n of range(1, 10)) await t.space(n);
    assert.deepEqual(await t.layout(), [10]);
    await t.button('Edit page 1').click();
    await t.button('Split before page 4').click();
    await t.button('Split before page 8').click();
    assert.deepEqual(await t.layout(), [3, 4, 3]);
    await t.save(['Invoice', 'Letter', 'Form']);
    await t.ready();
    await t.space(11);
    await t.space(12);
    await t.save(['Receipt'], 'Save');
    await t.button('Done').click();
    await t.expectSaved({ Invoice: range(1, 3), Letter: range(4, 7), Form: range(8, 10), Receipt: [11, 12] });
  },

  /** Keys pressed right after the sound, while the phone has yet to hear of the page. */
  async early(t) {
    // Hold the desktop's next reply once it has sent the receipt for a page.
    let hold: { seq: number; ms: number } | undefined;
    await t.desktop.route('**/api/scan', async route => {
      const { action, receipt } = route.request().postDataJSON();
      const held = hold;
      if (action === 'poll' && held && receipt?.seq === held.seq) {
        hold = undefined;
        await t.desktop.waitForTimeout(held.ms);
      }
      await route.continue().catch(() => {}); // Superseded meanwhile.
    });
    const press = async (sheet: number, ...keys: string[]) => {
      await t.sheet(sheet);
      await t.desktop.waitForTimeout(200);
      for (const key of ['Space', ...keys]) await t.desktop.keyboard.press(key);
    };
    // Undo waits for the shot, instead of taking the page before it.
    hold = { seq: 1, ms: 1500 };
    await t.space(1);
    await press(2, 'ControlOrMeta+z');
    assert(await t.button('Undo').isDisabled());
    hold = { seq: 2, ms: 1500 };
    await t.hear(accepted);
    assert.deepEqual(await t.layout(), [2]);
    // N applies to the page after it.
    await press(3, 'n');
    await t.text('After this page: Doc 2').waitFor();
    await t.hear(accepted);
    await t.space(4);
    assert.deepEqual(await t.layout(), [3, 1]);
    // A press that has expired never takes the next sheet.
    await t.ready();
    hold = { seq: 5, ms: 4700 };
    await t.space(5);
    await press(6);
    await t.hear(failed);
    await t.text('Capture request expired. Try again.').waitFor();
    await t.sheet(7);
    await t.ready();
    await t.desktop.waitForTimeout(1500);
    assert.deepEqual(await t.layout(), [3, 2]);
    await t.space(8);
    await t.save(['Invoice', 'Letter'], 'Save');
    await t.button('Done').click();
    await t.expectSaved({ Invoice: [1, 2, 3], Letter: [4, 5, 8] });
  },

  /** Lost uploads and lost contact, on either side. */
  async connection(t) {
    await t.space(1);
    t.phoneDrops = 'uploads';
    await t.sheet(2);
    await t.desktop.waitForTimeout(200);
    await t.desktop.keyboard.press('Space');
    await t.hear(failed);
    await t.text('Retrying page transfer…').waitFor();
    // Undo keeps waiting for this page when the desktop loses contact too.
    await t.contexts[0].setOffline(true);
    await t.text('Reconnecting…').waitFor();
    await t.desktop.keyboard.press('ControlOrMeta+z');
    assert(await t.button('Undo').isDisabled());
    await t.contexts[0].setOffline(false);
    t.phoneDrops = 'none';
    await t.hear(accepted);
    await t.ready();
    for (const [drop, lost] of [
      [async (on: boolean) => { t.phoneDrops = on ? 'all' : 'none'; }, /^Phone not responding/],
      [(on: boolean) => t.contexts[0].setOffline(on), /Reconnecting/],
    ] as const) {
      await drop(true);
      await t.text(lost).waitFor();
      await t.desktop.waitForTimeout(3000);
      await drop(false);
      await t.ready();
    }
    // A shot cut off by the connection arrives once.
    t.phoneDrops = 'uploads';
    await t.sheet(3);
    await t.desktop.waitForTimeout(200);
    await t.desktop.keyboard.press('Space');
    await t.hear(failed);
    t.phoneDrops = 'all';
    await t.asleep();
    t.phoneDrops = 'none';
    await t.hear(accepted);
    await t.space(4);
    await t.save(['Letter'], 'Save');
    await t.button('Done').click();
    await t.expectSaved({ Letter: range(1, 4) });
  },

  /** The phone's tab hidden, suspended for a moment, then for a while. */
  async background(t) {
    await t.space(1);
    await t.hide(true);
    await t.text(/Camera paused/).waitFor();
    await t.desktop.keyboard.press('Space');
    await t.hide(false);
    await t.ready();
    await t.space(2);
    assert.deepEqual(await t.layout(), [2]);
    const { locks } = await t.state(t.phone);
    assert.equal(locks.at(-1)!.released, false);
    const cdp = await t.contexts[1].newCDPSession(t.phone);
    await cdp.send('Debugger.enable');
    // A paused debugger stops all scripts and timers, like a suspended tab.
    const suspend = () => cdp.send('Debugger.pause');
    const resume = () => cdp.send('Debugger.resume');
    await suspend();
    await t.asleep();
    await resume();
    await t.ready();
    await t.space(3);
    await t.desktop.keyboard.press('n');
    await suspend();
    await t.asleep();
    await t.desktop.waitForTimeout(32000);
    assert.deepEqual(await t.layout(), [3]);
    await resume();
    await t.ready();
    await t.space(4);
    assert.deepEqual(await t.layout(), [3, 1]);
  },

  /** The computer sleeps while the phone sends. The page arrives once. */
  async asleep(t) {
    await t.space(1);
    await t.sheet(2);
    await t.contexts[0].route('**/api/scan', route => route.abort());
    await t.phone.getByRole('button', { name: 'Capture', exact: true }).tap();
    await t.text(/^Desktop disconnected/, t.phone).waitFor();
    await t.desktop.waitForTimeout(32000);
    assert.equal(await t.awake(), false);
    await t.contexts[0].unroute('**/api/scan');
    await t.ready();
    await t.desktop.getByRole('button', { name: 'Edit page 2' }).waitFor();
    assert(await t.awake());
    await t.desktop.waitForTimeout(1000);
    assert.deepEqual(await t.layout(), [2]);
  },

  /** The scanner closes and opens while the computer is offline. */
  async missed(t) {
    await t.desktop.route('**/api/scan', route => route.abort());
    await t.button('Close scan').click();
    await t.sheet(1);
    // The phone hasn't heard yet and still has its switch.
    await t.phone.getByRole('switch', { name: 'Auto capture' }).tap();
    await t.desktop.unroute('**/api/scan');
    await t.reopen();
    await t.ready();
    await t.phone.getByRole('switch', { name: 'Auto capture', checked: false }).waitFor();
    await t.desktop.waitForTimeout(3000);
    assert(!(await t.auto().isChecked()));
    assert.deepEqual(await t.layout(), []);
    await t.auto().click();
    await t.hear(accepted);
    assert.deepEqual(await t.layout(), [1]);
  },

  /** The phone loses contact as it is approved, and for longer than a scan waits for approval. */
  async approval(t) {
    await t.button('Unpair').click();
    await t.button('New QR code').click();
    await t.request();
    t.phoneDrops = 'all';
    await t.button('Approve').click();
    await t.button('Unpair').waitFor();
    await t.desktop.waitForTimeout(36000);
    await t.text(/Reconnecting/, t.phone).waitFor();
    t.phoneDrops = 'none';
    await t.ready();
    await t.space(1);
  },

  /** The one request that unpairs gets lost, from either end. */
  async unpair(t) {
    await t.desktop.route('**/api/scan/close', route => route.abort(), { times: 1 });
    await t.button('Unpair').click();
    await t.text('Phone unpaired').waitFor();
    await t.text(/^Pairing ended/, t.phone).waitFor();
    await t.button('New QR code').click();
    await t.pair();
    t.phoneDrops = 'all';
    await t.phone.getByRole('button', { name: 'Unpair' }).tap();
    await t.text(/^Unpaired/, t.phone).waitFor();
    await t.desktop.waitForTimeout(500);
    t.phoneDrops = 'none';
    await t.text(/^Pairing ended/).waitFor();
  },

  /** A retake with this camera doesn't depend on a phone kept for later. */
  async local(t) {
    await t.space(1);
    await t.desktop.getByText('This camera', { exact: true }).click();
    await t.away();
    const retake = async () => {
      await t.button('Edit page 1').click();
      await t.desktop.getByText('Pages', { exact: true }).click();
      await t.button('Retake').click();
      await t.text('Retake page 1').waitFor();
    };
    // Ask the relay at once, as on returning to this tab.
    const check = async () => {
      const answered = t.desktop.waitForResponse(/\/api\/scan$/);
      await t.desktop.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
      await answered;
      await t.desktop.waitForTimeout(300);
      await t.text('Retake page 1').waitFor();
    };
    await retake();
    t.phoneDrops = 'all';
    await t.desktop.waitForTimeout(8000);
    await check();
    t.phoneDrops = 'none';
    await t.away();
    await t.phone.getByRole('button', { name: 'Unpair' }).tap();
    await t.desktop.waitForTimeout(500);
    await check();
  },

  /** The phone sleeps through the end of a scan and the start of the next. */
  async boundary(t) {
    await t.space(1);
    const cdp = await t.contexts[1].newCDPSession(t.phone);
    await cdp.send('Debugger.enable');
    await cdp.send('Debugger.pause');
    await t.button('Close scan').click();
    await t.button('Discard').click();
    await t.reopen();
    await t.asleep();
    await cdp.send('Debugger.resume');
    await t.ready();
    await t.text('Connected · Ready to send', t.phone).waitFor();
    await t.desktop.waitForTimeout(1500);
    assert.equal(await t.phone.getByText(/capture (1|removed)/i).count(), 0);
    // It may take the discarded sheet again.
    await t.auto().click();
    await t.hear(accepted);
    await t.text(/Desktop received capture 2/, t.phone).waitFor();
  },

  /** Undo as soon as the page is there, and too early. */
  async undo(t) {
    await t.space(1);
    await t.sheet(2);
    await t.desktop.waitForTimeout(500);
    await t.desktop.keyboard.press('Space');
    await t.desktop.keyboard.press('ControlOrMeta+z');
    await t.hear(accepted);
    assert.deepEqual(await t.layout(), [2]);
    await t.desktop.keyboard.press('ControlOrMeta+z');
    assert.deepEqual(await t.layout(), [1]);
    await t.space(2);
    await t.desktop.keyboard.press('ControlOrMeta+z');
    await t.text('Removed capture 3').waitFor();
    assert.deepEqual(await t.layout(), [1]);
    await t.space(3);
    await t.desktop.keyboard.press('n');
    await t.space(4);
    await t.desktop.keyboard.press('ControlOrMeta+z');
    await t.space(5);
    assert.deepEqual(await t.layout(), [2, 1]);
    // Auto capture pauses, so that it doesn't take the sheet again.
    await t.auto().click();
    await t.sheet(6);
    await t.hear(accepted);
    await t.desktop.keyboard.press('ControlOrMeta+z');
    await t.text('Auto capture paused · Page removed').waitFor();
    await t.desktop.waitForTimeout(2000);
    assert.deepEqual(await t.layout(), [2, 1]);
    await t.auto().click();
    await t.hear(accepted);
    assert.deepEqual(await t.layout(), [2, 2]);
    await t.save(['Invoice', 'Letter'], 'Save');
    await t.button('Done').click();
    await t.expectSaved({ Invoice: [1, 3], Letter: [5, 6] });
  },

  /** An upload that fails for the second of three documents. */
  async saving(t) {
    for (const n of range(1, 5)) {
      if (n === 3 || n === 5) await t.desktop.keyboard.press('n');
      await t.space(n);
    }
    let uploads = 0;
    await t.desktop.route('**/api/ingest', route =>
      route.request().method() === 'POST' && ++uploads === 2 ? route.abort() : route.continue(),
    );
    await t.save(['Invoice', 'Letter'], 'Save and continue', 3);
    await t.text('PDF not confirmed').waitFor();
    // Go back for a page that is missing, with the phone still paired.
    await t.button('Back').click();
    await t.ready();
    assert.deepEqual(await t.layout(), [2, 1]);
    await t.space(6);
    await t.button('Save').click();
    await t.text('Document 2 of 3').waitFor();
    assert.equal(await t.desktop.getByLabel('PDF name', { exact: true }).inputValue(), 'Letter');
    await t.button('Save and continue').click();
    await t.text('Document 3 of 3').waitFor();
    await t.desktop.getByLabel('PDF name', { exact: true }).fill('Form');
    await t.button('Save and scan next').click();
    await t.ready();
    await t.space(7);
    await t.expectSaved({ Invoice: [1, 2], Letter: [3, 4], Form: [5, 6] });
  },

  /** The desktop signed out, then pairing over, with pages in review. */
  async expiry(t) {
    await t.space(1);
    await t.contexts[0].clearCookies();
    await t.text('Signed out. Sign in again to pair.').waitFor();
    await t.text(/^Pairing ended/, t.phone).waitFor();
    const other = await t.contexts[0].newPage();
    await other.goto(t.signIn);
    await other.getByRole('button', { name: 'Scan', exact: true }).waitFor();
    await other.close();
    await t.button('New QR code').click();
    await t.pair();
    await t.space(2);
    // To both tabs, a closed link looks like one that expired.
    await t.desktop.evaluate(owner => fetch('/api/scan/close', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ owner }),
    }), (await t.invited).owner);
    await t.text(/^Pairing ended/).waitFor();
    await t.text(/^Pairing ended/, t.phone).waitFor();
    await t.button('New QR code').click();
    await t.pair();
    await t.space(3);
    await t.save(['Letter'], 'Save');
    await t.button('Done').click();
    await t.expectSaved({ Letter: range(1, 3) });
    // Signed out with the scanner closed. Any page that notices ends it.
    await t.away();
    await t.contexts[0].clearCookies();
    await t.desktop.getByRole('link', { name: 'Statistics' }).click();
    await t.text(/^Pairing ended/, t.phone).waitFor();
  },
};

const args = process.argv.slice(2);
const names = args.filter(arg => !arg.startsWith('--'));
const known = ['--firefox', '--webkit', 'startup', ...Object.keys(scenarios)];
const unknown = args.filter(arg => !known.includes(arg));
if (unknown.length) throw new Error(`unknown: ${unknown.join(', ')}. Choose from ${known.join(', ')}`);
const engine = args.includes('--firefox') ? firefox : args.includes('--webkit') ? webkit : chromium;
process.env.CASTLE_BIN = castleBin(); // Build once.
// Exit in order, so that no castle is left behind.
for (const signal of ['SIGINT', 'SIGTERM'] as const) process.once(signal, () => process.exit(1));
const root = mkdtempSync(path.join(tmpdir(), 'castle-table-'));
const browsers = { desktop: await engine.launch(), phone: await chromium.launch() };
try {
  const runs = Object.entries(scenarios).filter(([name]) => !names.length || names.includes(name));
  const results = await Promise.allSettled([
    ...runs.map(async ([name, run]) => {
      const started = performance.now();
      let stack: Stack | undefined;
      let table: Table | undefined;
      try {
        // A server each: castle pairs at most four phones at a time.
        stack = await startStack(path.join(root, name), { tailnet: true });
        table = new Table(stack, browsers);
        await table.open();
        await table.pair();
        await run(table);
        console.log(`${name}: passed in ${Math.round((performance.now() - started) / 1000)} s`);
      } catch (error) {
        process.exitCode = 1;
        console.log(`${name}: failed`, error);
        for (const page of [table?.desktop, table?.phone])
          console.log((await page?.locator('body').ariaSnapshot().catch(String))?.slice(-2500));
      } finally {
        await table?.close().catch(console.error);
        await stack?.stop();
      }
    }),
    ...(!names.length || names.includes('startup') ? [checkStartup()] : []),
  ]);
  for (const result of results)
    if (result.status === 'rejected') {
      process.exitCode = 1;
      console.log('failed', result.reason);
    }
} finally {
  // Every castle has exited, so none can miss its stand-in for Tailscale.
  await browsers.desktop.close();
  await browsers.phone.close();
  rmSync(root, { recursive: true, force: true });
}

/** A castle whose tailnet route fails must be gone before its stand-in is. */
async function checkStartup() {
  const dir = path.join(root, 'startup');
  // What castle would find next on PATH. The other castles find theirs first.
  const next = path.join(root, 'next');
  const fallback = path.join(root, 'fallback');
  mkdirSync(next);
  writeFileSync(path.join(next, 'tailscale'), `#!/bin/sh\necho "$*" >> '${fallback}'\nexit 1\n`, { mode: 0o755 });
  process.env.PATH = `${next}:${process.env.PATH}`;
  await assert.rejects(startStack(dir, { tailnet: 'refused' }), /no tailnet route/);
  const calls = readFileSync(path.join(dir, 'calls'), 'utf8');
  const pid = Number(/^(\d+) serve --bg/m.exec(calls)![1]);
  assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' });
  rmSync(dir, { recursive: true });
  await Bun.sleep(11000); // castle tries a failed route again after 10 s.
  assert(!existsSync(fallback));
  console.log('startup: passed');
}
