// Run alongside just dev. Split one scan from a synthetic camera into
// several documents and save them one by one, with uploads stubbed.
import assert from 'node:assert/strict';
import { chromium, firefox, type Locator } from 'playwright';

const useFirefox = process.argv.includes('--firefox');
const browser = await (useFirefox ? firefox : chromium).launch();
const page = await browser.newPage({ viewport: { width: 900, height: 700 }, hasTouch: true });
page.setDefaultTimeout(7000);
const button = (name: string) => page.getByRole('button', { name, exact: true });
const strip = page.getByRole('region', { name: 'Scanned pages' });
const thumbs = strip.getByRole('button', { name: /^Edit page/ });
const next = button('Next document');
const tags = page.getByRole('combobox', { name: 'Tags Optional' });
const name = page.getByLabel('PDF name', { exact: true });
type Upload = { scan: string; tags: string[]; allow_removed: boolean; device: string; files: { path: string }[] };
const uploads: Upload[] = [];
const replies: string[] = []; // Statuses for the next uploads, or stored.
let recognized = 0;

// The strip as "2 1": pages per document. Page numbers must run on.
async function layout() {
  const labels = await thumbs.evaluateAll(items => items.map(item => item.getAttribute('aria-label')!));
  const sizes: number[] = [];
  for (const [i, label] of labels.entries()) {
    const [, number, , document, part, of] = label.match(/^Edit page (\d+)(, document (\d+) page (\d+) of (\d+))?$/)!;
    assert.equal(Number(number), i + 1);
    if (!document) return String(labels.length);
    if (part === '1') sizes.push(Number(of));
  }
  return sizes.join(' ');
}
async function expectLayout(expected: string) {
  const { stack } = new Error(); // Name the step that failed.
  for (let i = 0; i < 40 && (await layout()) !== expected; i++) await page.waitForTimeout(50);
  assert.equal(await layout(), expected, stack);
}
// Tell pages apart by their thumbnails.
const order = () => strip.locator('img').evaluateAll(items => items.map(img => (img as HTMLImageElement).src));
async function capture(count: number) {
  await page.waitForFunction(() => {
    const video = document.querySelector('video');
    return !!video && video.readyState > 1 && document.activeElement === video;
  });
  await page.evaluate(n => { document.body.dataset.sheet = String(n); }, Math.random());
  await page.waitForTimeout(250);
  await page.keyboard.press('Space');
  await page.getByText(`${count} ${count === 1 ? 'page' : 'pages'}`, { exact: true }).first().waitFor();
}
async function addTag(tag: string) {
  await tags.fill(tag);
  await page.getByRole('option', { name: tag }).waitFor();
  await page.keyboard.press('Enter');
  await button('Remove ' + tag).waitFor();
}
async function drag(from: Locator, to: Locator, side: number) {
  const a = (await from.boundingBox())!;
  const b = (await to.boundingBox())!;
  await page.mouse.move(a.x + a.width / 2, a.y + a.height / 2);
  await page.mouse.down();
  await page.mouse.move(b.x + b.width * side, b.y + b.height / 2, { steps: 5 });
  await page.mouse.up();
}

try {
  await page.addInitScript(() => {
    navigator.mediaDevices.getUserMedia = async () => {
      const camera = document.createElement('canvas');
      camera.width = 640;
      camera.height = 480;
      const context = camera.getContext('2d')!;
      const draw = () => {
        const shade = Number(document.body?.dataset.sheet ?? 0);
        context.fillStyle = `hsl(${shade * 360} 60% 70%)`;
        context.fillRect(0, 0, 640, 480);
      };
      draw();
      const stream = camera.captureStream(15);
      const timer = setInterval(() => (stream.active ? draw() : clearInterval(timer)), 50);
      return stream;
    };
  });
  await page.route('**/api/ocr/languages', route =>
    route.fulfill({ json: { available: true, languages: ['eng'], default: 'eng' } }),
  );
  await page.route('**/api/ocr/scan-pdf?*', async route => {
    recognized++;
    const pdf = route.request().postDataBuffer()!;
    // Castle returns one text per page, so a wrong page count fails.
    const pages = pdf.toString('latin1').match(/\/Type\s*\/Page\b/g)!.length;
    const text = Buffer.from('Words\f'.repeat(pages));
    await route.fulfill({
      headers: { 'x-castle-preview-bytes': String(text.length) },
      body: Buffer.concat([text, pdf]),
    });
  });
  await page.route('**/api/ingest', async route => {
    if (route.request().method() !== 'POST') return route.continue();
    const body = route.request().postDataBuffer()!;
    const upload: Upload = JSON.parse(body.subarray(0, body.indexOf(10)).toString());
    uploads.push(upload);
    const status = replies.shift() ?? 'stored';
    if (status === 'offline') return route.abort();
    await route.fulfill({ json: { files: upload.files.map(() => ({ status })), ocr_queued: 0 } });
  });
  // The page behind the scan asks for its results again after each save.
  let signedOut = false;
  await page.route('**/api/find*', route =>
    signedOut ? route.fulfill({ status: 401, json: { error: 'signed out' } }) : route.continue(),
  );
  const refused = () => page.waitForResponse(response => response.url().includes('/api/find') && response.status() === 401);
  await page.goto(process.env.CASTLE_TEST_URL ?? 'http://localhost:5173/#token=dev');
  await button('Scan').click();
  await page.mouse.move(0, 350); // Off the info tip.
  await page.locator('video').waitFor();

  // One document keeps the plain strip. There is nothing to end yet.
  assert(await next.isDisabled());
  await capture(1);
  await capture(2);
  assert.equal(await layout(), '2');
  assert.equal(await strip.getByText(/^Doc/).count(), 0);

  // N asks for a boundary and takes it back. It makes no document by itself.
  const tile = strip.getByText('Next page: Doc 2');
  await page.keyboard.press('n');
  await tile.waitFor();
  assert.equal(await next.getAttribute('aria-pressed'), 'true');
  await page.getByText('Next page starts document 2').waitFor();
  await page.keyboard.press('n');
  await tile.waitFor({ state: 'hidden' });
  await page.getByText('Next page stays in document 1').waitFor();
  await page.keyboard.press('Control+n');
  assert.equal(await tile.count(), 0);
  // A click leaves Space to the camera.
  await next.click();
  await tile.waitFor();
  await capture(3);
  await expectLayout('2 1');
  await capture(4);
  await expectLayout('2 2');
  // Auto capture stays on across N.
  const auto = page.getByRole('switch', { name: 'Auto capture' });
  await auto.click();
  await page.locator('video').focus();
  await page.keyboard.press('n');
  assert(await auto.isChecked());
  await page.keyboard.press('n');
  await auto.click();
  await page.locator('video').focus();
  // Repeating an undone first page starts the document again.
  await page.keyboard.press('n');
  await capture(5);
  await expectLayout('2 2 1');
  await button('Undo').click();
  await strip.getByText('Next page: Doc 3').waitFor();
  await capture(5);
  await expectLayout('2 2 1');

  // The page order stays the same when stepping over a boundary.
  let before = await order();
  await thumbs.nth(1).focus();
  await page.keyboard.press('Alt+ArrowRight');
  await expectLayout('1 3 1');
  assert.deepEqual(await order(), before);
  await page.getByText('Page 2 of 5 · Document 2, page 1 of 3').waitFor();
  assert(await thumbs.nth(1).evaluate(el => el === document.activeElement));
  await page.keyboard.press('Alt+ArrowLeft');
  await expectLayout('2 2 1');
  assert.deepEqual(await order(), before);
  await page.keyboard.press('Control+z');
  await expectLayout('1 3 1');
  await page.keyboard.press('Control+z');
  await expectLayout('2 2 1');

  // Split and merge with the keyboard from the same control.
  await button('Split before page 4').focus();
  await page.keyboard.press('Enter');
  await expectLayout('2 1 1 1');
  assert(await button('Merge document 3 into 2').evaluate(el => el === document.activeElement));
  await page.keyboard.press('Enter');
  await expectLayout('2 2 1');
  await button('Merge document 3 into 2').click();
  await expectLayout('2 3');
  await button('Undo').click();
  await expectLayout('2 2 1');
  await page.getByRole('region', { name: 'Page preview' }).waitFor(); // Still reviewing.

  // Drop next to a boundary from either side, then into another document.
  await drag(thumbs.nth(1), thumbs.nth(2), 0.2);
  await expectLayout('1 3 1');
  assert.deepEqual(await order(), before);
  await drag(thumbs.nth(1), thumbs.nth(0), 0.8);
  await expectLayout('2 2 1');
  assert.deepEqual(await order(), before);
  await drag(thumbs.nth(4), thumbs.nth(0), 0.2);
  await expectLayout('3 2');
  assert.deepEqual(await order(), [before[4], ...before.slice(0, 4)]);
  await button('Undo').click();
  await expectLayout('2 2 1');
  before = await order();

  // By touch: tap to split, then drag the selected page over the boundary.
  await button('Split before page 2').tap();
  await expectLayout('1 1 2 1');
  await button('Merge document 2 into 1').tap();
  await expectLayout('2 2 1');
  if (!useFirefox) {
    await thumbs.nth(1).tap();
    await page.getByText('Page 2 of 5 · Document 1, page 2 of 2').waitFor();
    const from = (await thumbs.nth(1).boundingBox())!;
    const to = (await thumbs.nth(2).boundingBox())!;
    const touch = await page.context().newCDPSession(page);
    const y = from.y + from.height / 2;
    const start = from.x + from.width / 2;
    const end = to.x + to.width * 0.2;
    await touch.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: start, y }] });
    for (let i = 1; i <= 5; i++)
      await touch.send('Input.dispatchTouchEvent', {
        type: 'touchMove',
        touchPoints: [{ x: start + ((end - start) * i) / 5, y }],
      });
    await touch.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    await expectLayout('1 3 1');
    await button('Undo').click();
    await expectLayout('2 2 1');
  }

  // A cancelled request is news only while its document number holds.
  const live = () => page.locator('output[aria-live]').allTextContents();
  await button('Back').click();
  await page.locator('video').waitFor();
  await page.keyboard.press('n');
  await page.keyboard.press('n');
  await page.getByText('Next page stays in document 3').waitFor();
  await thumbs.nth(4).click();
  await button('Merge document 3 into 2').click();
  await expectLayout('2 3');
  await button('Back').click();
  await page.locator('video').waitFor();
  assert(!(await live()).join().includes('stays in document'));
  await button('Undo').click();
  await expectLayout('2 2 1');
  await thumbs.nth(4).click();

  // A small window still fits the camera controls and the strip.
  await button('Back').click();
  await page.locator('video').waitFor();
  await page.keyboard.press('n');
  await page.setViewportSize({ width: 360, height: 640 });
  for (const control of [button('Capture'), next, button('Save')]) {
    const box = (await control.boundingBox())!;
    assert(box.x >= 0 && box.x + box.width <= 360 && box.y + box.height <= 640, `${control}`);
  }
  await page.setViewportSize({ width: 900, height: 700 });
  await page.keyboard.press('n');

  // Document 1. Its choices carry over, and nothing of the others is sent.
  const heading = (n: number, of = 3) => page.getByText(`Document ${n} of ${of}`, { exact: true });
  await button('Save').click();
  await heading(1).waitFor();
  assert(await name.evaluate(el => el === document.activeElement));
  const stamp = await name.inputValue();
  assert.match(stamp, /Scan\.pdf$/);
  assert.equal(await button('Save and scan next').count(), 0);
  await name.fill('First');
  await addTag('shared');
  await page.getByRole('checkbox', { name: 'Save as searchable PDF' }).click();
  await page.getByRole('checkbox', { name: 'Ingest previously removed content' }).click();
  signedOut = true;
  const refresh = refused();
  await button('Save and continue').click();
  await refresh;
  await heading(2).waitFor();
  assert.equal(recognized, 1);
  assert.deepEqual(uploads.map(upload => [upload.files[0].path, upload.tags, upload.allow_removed]), [
    ['/Scans/First.pdf', ['shared'], true],
  ]);
  await page.getByText('Saved /Scans/First.pdf').waitFor();
  assert(await name.evaluate(el => el === document.activeElement));
  assert.match(await name.inputValue(), /Scan\.pdf$/);
  assert.notEqual(await name.inputValue(), stamp);
  assert(!(await page.getByRole('checkbox', { name: 'Ingest previously removed content' }).isChecked()));
  assert(await page.getByRole('checkbox', { name: 'Save as searchable PDF' }).isChecked());

  // Back keeps the other two, without a way to undo into the saved one.
  await name.fill('Second');
  await button('Back').click();
  await expectLayout('2 1');
  assert.deepEqual(await order(), before.slice(2));
  await strip.getByText('Doc 3').waitFor();
  assert.equal(await button('Undo').count(), 0);
  await button('Close scan').click();
  const prompt = page.getByRole('alertdialog');
  await prompt.getByText('Discard 2 unsaved documents?').waitFor();
  await prompt.getByText(/1 document of this scan was already saved/).waitFor();
  await prompt.getByRole('button', { name: 'Cancel' }).click();
  await prompt.waitFor({ state: 'hidden' });

  // A failed upload in the middle retries only that document.
  await button('Save').click();
  await heading(2).waitFor();
  assert.equal(await name.inputValue(), 'Second');
  await addTag('extra');
  await page.getByRole('checkbox', { name: 'Keep original captures' }).click();
  replies.push('offline', 'stored', 'offline');
  await button('Save and continue').click();
  await page.getByText('PDF not confirmed').waitFor();
  assert(await name.isEditable());
  await button('Retry').click();
  await page.getByText('PDF saved · 0 of 2 originals saved').waitFor();
  await heading(2).waitFor();
  assert(!(await name.isEditable()));
  await button('Retry').click();
  await heading(3).waitFor();
  assert(await name.isEditable());
  assert.deepEqual(uploads.slice(1).map(({ files }) => files.map(file => file.path)), [
    ['/Scans/Second.pdf'],
    ['/Scans/Second.pdf'],
    ['/Scans/Second/001.jpg', '/Scans/Second/002.jpg'],
    ['/Scans/Second.pdf'],
    ['/Scans/Second/001.jpg', '/Scans/Second/002.jpg'],
  ]);
  assert.deepEqual(uploads.at(-1)!.tags, ['shared', 'extra']);

  // The last document ends the scan as a single one does.
  await name.fill('Third');
  await page.getByRole('checkbox', { name: 'Keep original captures' }).click();
  await button('Save and scan next').click();
  for (const saved of ['First', 'Second', 'Third']) await page.getByText(`Saved /Scans/${saved}.pdf`).waitFor();
  assert.equal(await strip.count(), 0);
  assert(!(await live()).join().includes('document'));
  await capture(1);
  assert.equal(await layout(), '1');
  await button('Save').click();
  await page.getByText('Save scan', { exact: true }).waitFor();
  await button('Save and scan next').waitFor();
  await button('Save').click();
  // Signed in again elsewhere in the meantime, the page just carries on.
  signedOut = false;
  await button('Done').click();
  assert.equal(uploads.length, 8);
  await page.getByRole('main', { name: 'Results' }).getByText('The store is empty').waitFor();

  // Splitting keeps its control in view, not the page open for review.
  await button('Scan').click();
  await page.mouse.move(0, 350);
  await page.locator('video').waitFor();
  for (let n = 1; n <= 8; n++) await capture(n);
  await page.setViewportSize({ width: 360, height: 640 });
  await thumbs.first().click();
  await page.getByText('Page 1 of 8').waitFor();
  const split = button('Split before page 8');
  const merge = button('Merge document 2 into 1');
  const inView = async (control: Locator) => {
    await page.waitForTimeout(200);
    const row = (await strip.boundingBox())!;
    const box = (await control.boundingBox())!;
    assert(box.x >= row.x - 1 && box.x + box.width <= row.x + row.width + 1, JSON.stringify([box, row]));
  };
  await split.focus();
  for (const press of [() => page.keyboard.press('Enter'), () => page.mouse.down().then(() => page.mouse.up())]) {
    await press();
    await merge.waitFor();
    await inView(merge);
    await merge.hover();
    await page.mouse.down();
    await page.mouse.up();
    await split.waitFor();
    await inView(split);
    await split.hover();
  }
  await button('Edit page 7').click();
  await page.getByText('Page 7 of 8').waitFor();
  await inView(button('Edit page 7'));

  // Closing the scan while still signed out leads to the sign-in page.
  signedOut = true;
  const ended = refused();
  await button('Save').click();
  await button('Save').click();
  await ended;
  await button('Done').click();
  await page.getByRole('heading', { name: 'Not signed in' }).waitFor();
} catch (error) {
  console.log((await page.locator('body').ariaSnapshot()).slice(-3000));
  throw error;
} finally {
  await browser.close();
}
