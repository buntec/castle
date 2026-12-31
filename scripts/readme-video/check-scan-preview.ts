// Check the pages shown beside the form when saving a scan, with made-up
// sheets from a synthetic camera. Runs by itself in a temporary store, without
// just dev. CASTLE_TEST_URL names a running test server instead.
//
// Options: --firefox or --webkit, --shots=DIR to keep screenshots, or names of
// scenarios to run only those. They run side by side.
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { chromium, firefox, webkit, type Browser, type BrowserContextOptions, type Page } from 'playwright';
import { startStack } from './stack';

const options = process.argv.slice(2);
const shots = options.find(option => option.startsWith('--shots='))?.slice(8);
if (shots) mkdirSync(shots, { recursive: true });

/** What the stand-ins keep on the page's window. */
type Recorded = { sheet: number; landscape: boolean; urls: string[]; workers: number; broken: boolean };
type Box = { x: number; y: number; width: number; height: number };

/** A camera over a dark table, and counts of what the page holds on to. */
function standIns() {
  const recorded: Recorded = { sheet: 1, landscape: false, urls: [], workers: 0, broken: false };
  Object.assign(window, { recorded });
  const { createObjectURL, revokeObjectURL } = URL;
  URL.createObjectURL = blob => {
    const url = createObjectURL.call(URL, blob);
    if (blob instanceof Blob && blob.type.startsWith('image/')) recorded.urls.push(url);
    return url;
  };
  URL.revokeObjectURL = url => {
    recorded.urls = recorded.urls.filter(open => open !== url);
    revokeObjectURL.call(URL, url);
  };
  window.Worker = class extends Worker {
    constructor(...args: ConstructorParameters<typeof Worker>) {
      super(...args);
      if (!String(args[0]).includes('process')) return;
      recorded.workers++;
      if (recorded.broken) setTimeout(() => this.dispatchEvent(new Event('error')));
    }
  };
  // WebKit forgets a stand-in on the object itself.
  MediaDevices.prototype.getUserMedia = async () => {
    const canvas = document.createElement('canvas');
    canvas.width = 1280;
    canvas.height = 960;
    const context = canvas.getContext('2d')!;
    const stream = canvas.captureStream(15);
    function draw() {
      const { sheet, landscape } = recorded;
      const [width, height] = landscape ? [1100, 700] : [620, 880];
      const [left, top] = [(1280 - width) / 2, (960 - height) / 2];
      context.fillStyle = '#303030';
      context.fillRect(0, 0, 1280, 960);
      context.fillStyle = '#f2f2f2';
      context.fillRect(left, top, width, height);
      context.fillStyle = '#101010';
      context.font = '44px sans-serif';
      context.fillText(`Sample sheet ${sheet}`, left + 60, top + 90);
      context.font = '22px sans-serif';
      // Lines of different words, or the page looks like text on its side.
      const words = 'Harbour lane river street market square by the old town hall gate under tall lime trees'.split(' ');
      for (let y = top + 150, n = sheet; y < top + height - 60; y += 40) {
        let line = words[n % words.length];
        while (context.measureText(line).width < width - 260) line += ' ' + words[(n = (n * 7 + 3) % 101) % words.length];
        context.fillText(line, left + 60, y);
      }
    }
    draw();
    const timer = setInterval(() => (stream.active ? draw() : clearInterval(timer)), 40);
    return stream;
  };
}

class Scan {
  constructor(public page: Page) {}

  button = (name: string) => this.page.getByRole('button', { name, exact: true });
  text = (text: string) => this.page.getByText(text, { exact: true }).first();
  name = () => this.page.getByLabel('PDF name', { exact: true });
  view = () => this.page.getByRole('region', { name: 'PDF preview' });
  thumbs = () => this.page.getByRole('region', { name: 'PDF pages' }).getByRole('button');
  sheet = (n: number, of: number) => this.view().getByRole('img', { name: `Page ${n} of ${of}`, exact: true });
  recorded = () => this.page.evaluate(() => (window as unknown as { recorded: Recorded }).recorded);
  isFocused = (name: string) => this.button(name).evaluate(el => el === document.activeElement);
  scrollTop = () => this.view().evaluate(el => el.scrollTop);

  /** Capture sheets: a number each, negative for landscape. A 0 starts a document. */
  async capture(...sheets: number[]) {
    let count = 0;
    for (const sheet of sheets) {
      if (!sheet) {
        await this.page.keyboard.press('n');
        continue;
      }
      await this.page.waitForFunction(() => {
        const video = document.querySelector('video');
        return !!video && video.readyState > 1 && document.activeElement === video;
      });
      await this.page.evaluate(n => {
        Object.assign((window as unknown as { recorded: Recorded }).recorded, { sheet: Math.abs(n), landscape: n < 0 });
      }, sheet);
      await this.page.waitForTimeout(200); // Longer than a frame of the camera.
      await this.page.keyboard.press('Space');
      await this.button('Save').waitFor();
      count++;
      await this.page.waitForFunction(n => document.querySelectorAll('[aria-label="Scanned pages"] img').length === n, count);
    }
  }
  async save() {
    await this.button('Save').click();
    await this.name().waitFor();
  }
  ready = () => this.text('PDF ready').waitFor({ state: 'attached' });
  async choose(field: string, option: string) {
    await this.page.getByRole('combobox', { name: field }).click();
    await this.page.getByRole('option', { name: option, exact: true }).click();
  }
  async box(n: number, of: number): Promise<Box> {
    return (await this.sheet(n, of).boundingBox())!;
  }
  /** Wait until a page starts at the top of the preview, or it ends there, with its picture. */
  async expectAt(n: number, of: number) {
    const { stack } = new Error(); // Name the step that failed.
    const at = async () => {
      const view = (await this.view().boundingBox())!;
      const page = await this.box(n, of);
      const offset = page.y - view.y;
      const atEnd = await this.view().evaluate(el => el.scrollTop + el.clientHeight >= el.scrollHeight - 1);
      return offset >= 0 && (offset < 40 || (atEnd && offset + page.height <= view.height)) && (await this.sheet(n, of).locator('img').count()) === 1;
    };
    for (let i = 0; i < 60; i++) {
      if (await at()) return;
      await this.page.waitForTimeout(50);
    }
    assert.fail(`page ${n} is not at the top: ${stack}`);
  }
  /** Pictures loaded in the page, from the images of this document only. */
  async expectImages() {
    const { stack } = new Error();
    for (let i = 0; ; i++) {
      const { shown, urls } = await this.page.evaluate(() => ({
        shown: Array.from(document.querySelectorAll('img')).map(img => img.src).filter(src => src.startsWith('blob:')),
        urls: (window as unknown as { recorded: Recorded }).recorded.urls,
      }));
      if (shown.length && shown.length === urls.length && shown.every(url => urls.includes(url))) return shown;
      assert(i < 60, `${shown.length} pictures, ${urls.length} URLs: ${stack}`);
      await this.page.waitForTimeout(50);
    }
  }
  /** On touch screens a dialog ignores taps while it opens. */
  opened = () => this.page.waitForTimeout(400);
  async shot(name: string) {
    if (!shots) return;
    await this.opened();
    await this.page.screenshot({ path: path.join(shots, name + '.png') });
  }
}

const wide = { viewport: { width: 1280, height: 800 } };
const phone = { viewport: { width: 390, height: 640 }, hasTouch: true };
const run = ' ' + Date.now(); // A test server can have files of earlier runs.
const near = (a: number, b: number, tolerance = 2) => assert(Math.abs(a - b) <= tolerance, `${a} is not ${b}`);

const scenarios: Record<string, [BrowserContextOptions, (scan: Scan) => Promise<void>]> = {
  /** One column beside the other, each paper and fit, and the keyboard. */
  wide: [
    { ...wide, colorScheme: 'dark' },
    async scan => {
      const { page } = scan;
      await scan.capture(1, -2, 3);
      await scan.save();
      await scan.ready();
      assert(await scan.name().evaluate(el => el === document.activeElement));
      assert.equal(await scan.thumbs().count(), 0);
      const view = (await scan.view().boundingBox())!;
      near(view.width, 1280 - 28 * 16);
      near(view.height, 800);
      await scan.expectAt(1, 3);

      // A whole page fits above the floating control.
      const control = (await page.getByRole('radiogroup', { name: 'Preview size' }).boundingBox())!;
      const first = await scan.box(1, 3);
      assert(first.y + first.height <= control.y, 'the control covers the page');
      assert(first.height > 600, `only ${first.height} high`);
      const second = await scan.box(2, 3);
      assert(second.width > second.height, `${second.width} by ${second.height}`);

      // Paper changes the sheet and its margins without encoding again.
      const { workers } = await scan.recorded();
      const sizes = { A4: 210 / 297, Letter: 612 / 792, Legal: 612 / 1008 };
      for (const [paper, aspect] of Object.entries(sizes)) {
        await scan.choose('Paper size', paper);
        const [portrait, turned] = [await scan.box(1, 3), await scan.box(2, 3)];
        near(portrait.width / portrait.height, aspect, 0.01);
        near(turned.height / turned.width, aspect, 0.01);
        const image = (await scan.sheet(1, 3).locator('img').boundingBox())!;
        near(image.x - portrait.x, portrait.x + portrait.width - image.x - image.width);
        near(image.y - portrait.y, portrait.y + portrait.height - image.y - image.height);
        if (paper === 'Legal') assert(image.y - portrait.y > 20, 'no margins');
        await scan.shot('wide-dark-' + paper);
      }
      assert.equal((await scan.recorded()).workers, workers);

      // Fit width keeps the page being read, and so does Quality.
      await scan.view().focus();
      await page.keyboard.press('End');
      await page.waitForFunction(() => document.querySelector('[aria-label="PDF preview"]')!.scrollTop > 900);
      await page.waitForTimeout(300);
      await page.getByRole('radio', { name: 'Fit width' }).click();
      await scan.expectAt(3, 3);
      near((await scan.box(3, 3)).width, view.width - 32, 20);
      await scan.shot('wide-dark-fit-width');
      const before = await scan.scrollTop();
      const urls = await scan.expectImages();
      await scan.choose('Quality', 'Compact');
      await scan.ready();
      assert.equal((await scan.recorded()).workers, workers + 3);
      await scan.expectAt(3, 3);
      near(await scan.scrollTop(), before);
      assert(!(await scan.expectImages()).some(url => urls.includes(url)));
      await page.getByRole('radio', { name: 'Fit page' }).click();
      await scan.expectAt(3, 3);

      // Arrow and page keys scroll the focused preview, not the form.
      await scan.view().focus();
      await page.keyboard.press('Home');
      await page.waitForFunction(() => document.querySelector('[aria-label="PDF preview"]')!.scrollTop === 0);

      // A smaller window keeps what was typed, and a larger one the page.
      await scan.name().fill('Harbour');
      await page.getByRole('combobox', { name: 'Tags Optional' }).fill('half a t');
      await page.setViewportSize({ width: 700, height: 800 });
      await scan.thumbs().first().waitFor();
      assert.equal(await scan.view().count(), 0);
      assert.equal(await scan.name().inputValue(), 'Harbour');
      assert.equal(await page.getByRole('combobox', { name: 'Tags Optional' }).inputValue(), 'half a t');
      await scan.name().focus(); // Closes the tag suggestions.
      await scan.thumbs().nth(1).click();
      await scan.view().waitFor();
      await page.setViewportSize(wide.viewport);
      await scan.button('Done').waitFor({ state: 'hidden' });
      await scan.expectAt(1, 3);
      assert.equal(await page.evaluate(() => document.activeElement?.tagName), 'INPUT');
      await scan.button('Back').click();
      await page.getByRole('region', { name: 'Scanned pages' }).waitFor();
      assert.equal((await scan.recorded()).urls.length, 0);
    },
  ],

  /** Three documents, the second refused at first. */
  batch: [
    wide,
    async scan => {
      const { page } = scan;
      let hold: (() => void) | undefined;
      let fail = false;
      await page.route('**/api/ingest', async route => {
        if (route.request().method() !== 'POST') return route.continue();
        await new Promise<void>(resolve => (hold = resolve));
        await (fail ? route.abort() : route.continue());
      });
      const answer = async (failing: boolean) => {
        for (let i = 0; !hold && i < 100; i++) await page.waitForTimeout(50);
        fail = failing;
        hold!();
        hold = undefined;
      };
      await scan.capture(1, 2, 3, 0, -4, 5, 0, 6);
      await scan.save();
      await scan.ready();
      await scan.shot('batch-1');
      await scan.view().focus();
      await page.keyboard.press('End');
      await scan.expectAt(3, 3);
      const old = await scan.expectImages();
      await scan.name().fill('First' + run);
      await scan.button('Save and continue').click();
      await scan.button('Cancel upload').waitFor();
      // The form waits. The pages can still be read.
      assert(await scan.name().evaluate(el => !!el.closest('[inert]')));
      await scan.view().hover();
      await page.mouse.wheel(0, -5000);
      await scan.expectAt(1, 3);
      await answer(false);

      await scan.text('Document 2 of 3').waitFor();
      await scan.expectAt(1, 2);
      near(await scan.scrollTop(), 0);
      await scan.ready();
      assert(!(await scan.expectImages()).some(url => old.includes(url)));
      assert(await scan.name().evaluate(el => el === document.activeElement));
      await scan.name().fill('Second' + run);
      await scan.view().hover();
      await page.mouse.wheel(0, 5000);
      await scan.expectAt(2, 2);
      const kept = await scan.scrollTop();
      await page.getByRole('checkbox', { name: 'Keep original captures' }).click();
      await scan.button('Save and continue').click();
      await answer(true);
      await scan.text('PDF not confirmed').waitFor();
      near(await scan.scrollTop(), kept);
      // The PDF arrives and its originals don't, so the PDF is locked.
      await scan.button('Retry').click();
      await answer(false);
      await answer(true);
      await scan.text('PDF saved · 0 of 2 originals saved').waitFor();
      assert(!(await scan.name().isEditable()));
      near(await scan.scrollTop(), kept);
      await scan.expectAt(2, 2);
      await scan.expectImages();
      await scan.shot('batch-locked');
      await scan.button('Retry').click();
      await answer(false);
      await answer(false);

      await scan.text('Document 3 of 3').waitFor();
      await scan.expectAt(1, 1);
      await scan.name().fill('Third' + run);
      await page.getByRole('checkbox', { name: 'Keep original captures' }).click();
      await scan.ready();
      await scan.button('Save').click();
      await answer(false);
      await scan.button('Done').click();
      assert.equal((await scan.recorded()).urls.length, 0);
    },
  ],

  /** Many pages: shown while the rest are prepared, and few decoded. */
  many: [
    wide,
    async scan => {
      const { page } = scan;
      const count = 24;
      await scan.capture(...Array.from({ length: count }, (_, i) => i + 1));
      await scan.save();
      await scan.sheet(1, count).locator('img').waitFor();
      assert.equal(await scan.text('PDF ready').count(), 0, 'waited for every page');
      await scan.view().getByRole('img', { name: `Page ${count} of ${count}, preparing` }).waitFor();
      await scan.shot('many-preparing');
      await scan.ready();
      assert((await scan.expectImages()).length <= 4);
      await scan.view().focus();
      await page.keyboard.press('End');
      await scan.expectAt(count, count);
      assert((await scan.expectImages()).length <= 4);
      await page.setViewportSize({ width: 600, height: 800 });
      await scan.thumbs().first().waitFor();
      assert.equal(await scan.thumbs().count(), count);
      assert((await scan.expectImages()).length < count);
      await scan.shot('many-narrow');
      await scan.thumbs().last().click();
      await scan.expectAt(count, count);
    },
  ],

  /** Changing the fit keeps the chosen page, also with several in view. */
  fits: [
    { viewport: { width: 390, height: 844 }, hasTouch: true },
    async scan => {
      const { page } = scan;
      await scan.capture(1, -2, -3, -4, 5, -6);
      await scan.save();
      await scan.ready();
      await scan.opened();
      const view = () => scan.view().boundingBox();
      // The last page can't reach the top. It must stay in view all the same.
      for (const n of [2, 3, 6]) {
        await scan.button(`Open page ${n} of 6`).tap();
        await scan.expectAt(n, 6);
        await scan.opened();
        const place = async () => (await scan.box(n, 6)).y - (await view())!.y;
        const start = await place();
        if (n < 6) near(start, 16);
        for (const fit of ['Fit width', 'Fit page', 'Fit width', 'Fit page']) {
          await page.getByRole('radio', { name: fit }).tap();
          await page.waitForTimeout(150); // Past the scroll event.
          near(await place(), start);
        }
        await scan.shot(`fits-${n}`);
        await scan.button('Done').tap();
        await scan.button('Done').waitFor({ state: 'hidden' });
      }
      // Scrolled a little into a page, equal sheets stay where they are.
      await scan.button('Open page 2 of 6').tap();
      await scan.expectAt(2, 6);
      await scan.opened();
      await scan.view().evaluate(el => el.scrollBy(0, 40));
      await page.waitForTimeout(150);
      const { y } = await scan.box(2, 6);
      for (const fit of ['Fit width', 'Fit page']) {
        await page.getByRole('radio', { name: fit }).tap();
        await page.waitForTimeout(150);
        near((await scan.box(2, 6)).y, y);
      }
    },
  ],

  /** A scrollbar that takes space, as on Linux and Windows, leaves even margins. */
  scrollbar: [
    wide,
    async scan => {
      const { page } = scan;
      await page.addStyleTag({ content: '::-webkit-scrollbar { width: 16px; background: #ccc }' });
      await scan.capture(-1, 2);
      await scan.save();
      await scan.ready();
      if (engine === chromium) assert.equal(await scan.view().evaluate(el => (el as HTMLElement).offsetWidth - el.clientWidth), 16);
      for (const fit of ['Fit width', 'Fit page']) {
        await page.getByRole('radio', { name: fit }).click();
        for (const n of [1, 2]) {
          const { x, width } = await scan.box(n, 2);
          near(x, (await scan.view().evaluate(el => el.clientWidth)) - x - width);
        }
        await scan.shot('scrollbar-' + fit);
      }
    },
  ],

  /** A page that can't be prepared: an error, no endless loading, and a retry. */
  broken: [
    wide,
    async scan => {
      const breakIt = (broken: boolean) =>
        scan.page.evaluate(broken => {
          Object.assign((window as unknown as { recorded: Recorded }).recorded, { broken });
        }, broken);
      await scan.capture(1, 2);
      await breakIt(true);
      await scan.save();
      await scan.page.getByText(/^Page 1 · Could not process this page/).waitFor();
      await scan.view().getByRole('img', { name: 'Page 2 of 2, not prepared' }).waitFor();
      await scan.shot('broken');
      await breakIt(false);
      await scan.button('Retry PDF').click();
      await scan.ready();
      await scan.expectAt(1, 2);
    },
  ],

  /** Thumbnails and the full-screen pages. */
  narrow: [
    phone,
    async scan => {
      const { page } = scan;
      await scan.capture(1, -2, 3);
      await scan.save();
      await scan.ready();
      assert.equal(await scan.view().count(), 0);
      assert.equal(await scan.thumbs().count(), 3);
      assert(await scan.name().evaluate(el => el === document.activeElement));
      await scan.expectImages();
      await scan.shot('narrow');
      await scan.name().fill('Pocket');
      await scan.opened();

      const form = page.locator('section:has(> [aria-label="PDF pages"])');
      const third = 'Open page 3 of 3';
      await scan.button(third).tap();
      await scan.expectAt(3, 3);
      await scan.opened();
      await scan.shot('narrow-open');
      await scan.button('Done').tap();
      await scan.button('Done').waitFor({ state: 'hidden' });
      assert(await scan.isFocused(third));
      assert.equal(await scan.name().inputValue(), 'Pocket');

      // Escape closes the pages first, then the save screen.
      await form.evaluate(el => (el.scrollTop = 30));
      await page.keyboard.press('Enter');
      await scan.expectAt(3, 3);
      await scan.opened();
      await page.getByRole('radio', { name: 'Fit width' }).tap();
      await scan.expectAt(3, 3);
      await page.keyboard.press('Escape');
      await scan.button('Done').waitFor({ state: 'hidden' });
      assert(await scan.isFocused(third));
      assert.equal(await form.evaluate(el => el.scrollTop), 30);

      // Pages can be opened while saving. They give way to an error.
      let refuse!: () => void;
      await page.route('**/api/ingest', async route => {
        if (route.request().method() !== 'POST') return route.continue();
        await new Promise<void>(resolve => (refuse = resolve));
        await route.abort();
      });
      await scan.button('Save').tap();
      await scan.button('Cancel upload').waitFor();
      await scan.button('Open page 1 of 3').tap();
      await scan.expectAt(1, 3);
      refuse();
      await scan.button('Done').waitFor({ state: 'hidden' });
      await scan.text('PDF not confirmed').waitFor();
      await scan.shot('narrow-failed');
      await page.keyboard.press('Escape');
      await page.getByRole('region', { name: 'Scanned pages' }).waitFor();
      assert.equal((await scan.recorded()).urls.length, 0);
    },
  ],
};

const chosen = options.filter(option => !option.startsWith('--'));
const unknown = chosen.filter(name => !scenarios[name]);
if (unknown.length) throw new Error(`No scenario ${unknown.join(', ')}. There are ${Object.keys(scenarios).join(', ')}.`);

async function check(browser: Browser, url: string, name: string) {
  const [context, scenario] = scenarios[name];
  const page = await browser.newPage(context);
  page.setDefaultTimeout(10000);
  const errors: Error[] = [];
  page.on('pageerror', error => errors.push(error));
  try {
    await page.addInitScript(standIns);
    await page.goto(url);
    const scan = new Scan(page);
    await scan.button('Scan').click();
    await page.mouse.move(0, 400); // Off the info tip.
    await scenario(scan);
    assert.deepEqual(errors, []);
    console.log(`${name}: ok`);
  } catch (error) {
    await describe(page, name);
    throw error;
  }
}
async function describe(page: Page, name: string) {
  console.log(`${name}: failed\n${(await page.locator('body').ariaSnapshot().catch(() => '')).slice(-2500)}`);
}

const root = mkdtempSync(path.join(tmpdir(), 'castle-preview-'));
const stack = process.env.CASTLE_TEST_URL ? undefined : await startStack(root);
const engine = options.includes('--firefox') ? firefox : options.includes('--webkit') ? webkit : chromium;
const browser = await engine.launch({ ignoreDefaultArgs: ['--hide-scrollbars'] });
try {
  const url = stack ? `${stack.url}/#token=${stack.token}` : process.env.CASTLE_TEST_URL!;
  const names = chosen.length ? chosen : Object.keys(scenarios);
  const results = await Promise.allSettled(names.map(name => check(browser, url, name)));
  const failures = results.flatMap(result => (result.status === 'rejected' ? [result.reason] : []));
  if (failures.length) throw new AggregateError(failures, `${failures.length} of ${names.length} failed`);
} finally {
  await browser.close();
  await stack?.stop();
  rmSync(root, { recursive: true, force: true });
}
