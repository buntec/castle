// Run with bun scripts/readme-video/check-bulk-actions.ts alongside just dev.
// Use the demo photos and stub the write so the sample store stays unchanged.
import assert from 'node:assert/strict';
import { chromium, type Locator } from 'playwright';

const browser = await chromium.launch();
try {
  const page = await browser.newPage({ viewport: { width: 1600, height: 720 } });
  await page.goto('http://localhost:5173/#token=dev');
  const toolbar = page.getByRole('toolbar', { name: 'Change the selected files' });
  const results = page.getByRole('main', { name: /Results|Duplicates/ });
  await toolbar.waitFor();

  async function checkRibbon() {
    await results.evaluate(el => { el.scrollTop = el.scrollHeight; });
    const box = await results.boundingBox();
    const bar = await toolbar.boundingBox();
    assert(box && bar && await results.evaluate(el => el.scrollTop > 0));
    assert(bar.y >= box.y && bar.y + bar.height <= box.y + box.height);
    assert(await toolbar.evaluate(el => {
      const { left, top, width } = el.getBoundingClientRect();
      return el.contains(document.elementFromPoint(left + width / 2, top + 1));
    }));
  }

  // Put a checkbox under the bar but inside the scroll viewport, where
  // the browser alone would see no need to scroll it into view.
  async function tabBackUnderRibbon(box: Locator) {
    await page.keyboard.press('Tab');
    await box.evaluate(el => {
      const content = el.closest('[role="main"]')!;
      content.scrollTop += el.getBoundingClientRect().top - content.getBoundingClientRect().top;
    });
    await page.keyboard.press('Shift+Tab');
    assert(await box.evaluate(el => el === document.activeElement));
  }

  const scrollTop = () => results.evaluate(el => el.scrollTop);
  const radio = (name: string) => page.getByRole('radio', { name, exact: true }).click();
  const resetScroll = () => results.evaluate(el => { el.scrollTop = 0; });
  async function checkScrollingRibbon() {
    // Wait for the media query and the ribbon's resize observer to settle.
    await page.waitForFunction(bar => {
      const content = bar.closest('[role="main"]')!;
      content.scrollTop = content.scrollHeight;
      return bar.getBoundingClientRect().bottom < content.getBoundingClientRect().top;
    }, await toolbar.elementHandle());
  }

  await checkRibbon();
  await resetScroll();
  await radio('Grid');
  await results.getByRole('checkbox').last().press('Space');
  const position = await results.evaluate(el => {
    el.scrollTop = (el.scrollHeight - el.clientHeight) * 0.7;
    return el.scrollTop;
  });
  assert(position > 0);
  const dialog = page.getByRole('dialog');
  for (const action of ['Correct', 'Add tags', 'Delete']) {
    await toolbar.getByText(action, { exact: true }).click();
    await dialog.waitFor();
    assert.equal(await scrollTop(), position, action);
    for (let i = 0; i < 4; i++) {
      await page.keyboard.press('Tab');
      assert.equal(await scrollTop(), position, action);
    }
    await dialog.getByRole('button', { name: 'Cancel' }).click();
    await dialog.waitFor({ state: 'hidden' });
    assert.equal(await scrollTop(), position, action);
  }

  await resetScroll();
  await page.getByText('IMG_1879.jpg', { exact: true }).first().click();
  const close = page.getByRole('button', { name: 'Close details' });
  await close.waitFor();
  // With details open, clearing the last selection replaces a short count
  // with a longer hint. The second toolbar row must not cover the checkbox.
  await toolbar.getByText('Unselect all').click();
  const box = results.getByRole('checkbox').nth(15);
  await box.press('Space');
  // Leave a small gap between the actions and count, regardless of font.
  const count = await toolbar.getByText(/1 file selected/).boundingBox();
  const lastAction = await toolbar.getByText('Delete', { exact: true }).boundingBox();
  assert(count && lastAction);
  const gap = count.x - (lastAction.x + lastAction.width);
  await page.setViewportSize({ width: Math.round(page.viewportSize()!.width - gap + 24), height: 850 });
  const singleRow = await toolbar.boundingBox();
  assert(singleRow);
  await tabBackUnderRibbon(box);
  await page.keyboard.press('Space');
  await page.waitForFunction(({ bar, height }) => bar.getBoundingClientRect().height > height,
    { bar: await toolbar.elementHandle(), height: singleRow.height });
  await page.waitForFunction(el => {
    const { x, y, width, height } = el.getBoundingClientRect();
    return el === document.activeElement && el.contains(document.elementFromPoint(x + width / 2, y + height / 2));
  }, await box.elementHandle());

  await page.setViewportSize({ width: 800, height: 600 });
  await checkScrollingRibbon();
  await close.click();
  await page.setViewportSize({ width: 1300, height: 720 });
  await resetScroll();
  await radio('Folders');
  await page.getByText('Tick folders or files to change many at once').waitFor();
  const timeline = results.getByRole('slider', { name: /^Date, by/ });
  await timeline.focus();
  await page.keyboard.press('Tab');
  await checkRibbon();
  await page.keyboard.press('Shift+Tab');
  assert(await timeline.evaluate(el => el === document.activeElement));
  const plot = await timeline.boundingBox();
  const viewport = await results.boundingBox();
  const tools = await toolbar.boundingBox();
  assert(plot && viewport && tools && plot.y >= tools.y + tools.height);
  assert(plot.y + plot.height <= viewport.y + viewport.height);

  await page.setViewportSize({ width: 1600, height: 720 });
  await resetScroll();
  await radio('Map');
  const map = results.getByRole('application');
  for (const tool of ['Move', 'Search a box', 'Search a circle']) {
    // Reload to clear any area filter from the previous drag.
    await page.reload();
    await results.getByText(/files with a location/).first().waitFor();
    await resetScroll();
    await radio(tool);
    const start = await results.evaluate(el => {
      el.scrollTop = (el.scrollHeight - el.clientHeight) * 0.6;
      return el.scrollTop;
    });
    assert(start > 0 && (await map.boundingBox())!.y < (await toolbar.boundingBox())!.y);
    await page.mouse.move(700, 480);
    await page.mouse.down();
    assert(await map.evaluate(el => el === document.activeElement));
    assert.equal(await scrollTop(), start, tool);
    await page.mouse.move(800, 560, { steps: 5 });
    assert.equal(await scrollTop(), start, tool);
    await page.mouse.up();
  }

  await page.goto('http://localhost:5173/#/dups/similar?threshold=16');
  const looser = page.getByText('Looser', { exact: true });
  await looser.waitFor();
  const wide = await looser.boundingBox();
  assert(wide && wide.x > 400 && wide.x < 500);
  await toolbar.waitFor();
  await checkRibbon();

  const first = results.getByRole('checkbox').first();
  await first.focus();
  await tabBackUnderRibbon(first);
  const focused = await first.boundingBox();
  const ribbon = await toolbar.boundingBox();
  assert(focused && ribbon && focused.y >= ribbon.y + ribbon.height);

  await results.getByRole('checkbox').last().press('Space');
  await page.route('**/api/batch', route => {
    const { hashes, add_tags } = route.request().postDataJSON();
    return route.fulfill({ json: {
      files: hashes.length, changed: hashes, errors: [],
      tag_changes: [{ tag: add_tags[0], added: true, hashes }],
    } });
  });
  await toolbar.getByText('Add tags').click();
  await page.getByPlaceholder('Type a tag').fill('Demo');
  await page.getByText('Create "Demo"').click();
  await page.getByRole('dialog').getByRole('button', { name: /to 1 file/ }).click();
  const undo = page.getByRole('button', { name: 'Undo', exact: true });
  await undo.waitFor();
  await page.waitForFunction(el => el.scrollTop === 0, await results.elementHandle());
  const report = await undo.boundingBox();
  const bar = await toolbar.boundingBox();
  assert(report && bar && report.y >= bar.y + bar.height);
  await checkRibbon();
  assert((await undo.boundingBox())!.y < (await toolbar.boundingBox())!.y);

  await page.setViewportSize({ width: 390, height: 780 });
  await checkScrollingRibbon();
  const narrow = await looser.boundingBox();
  assert(narrow && narrow.x < wide.x && narrow.x + narrow.width <= 390);
} finally {
  await browser.close();
}
