// Run with bun scripts/readme-video/check-bulk-actions.ts alongside just dev.
// Use the demo photos and stub the write so the sample store stays unchanged.
import assert from 'node:assert/strict';
import { chromium } from 'playwright';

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

  await checkRibbon();
  await page.goto('http://localhost:5173/#/dups/similar?threshold=16');
  const looser = page.getByText('Looser', { exact: true });
  await looser.waitFor();
  const wide = await looser.boundingBox();
  assert(wide && wide.x > 400 && wide.x < 500);
  await toolbar.waitFor();
  await checkRibbon();

  // Put a checkbox behind the toolbar, still inside the scroll viewport
  // where the browser alone would see no need to scroll it into view.
  const first = results.getByRole('checkbox').first();
  await first.evaluate(el => {
    const content = el.closest('[role="main"]')!;
    content.scrollTop += el.getBoundingClientRect().top - content.getBoundingClientRect().top;
  });
  await first.focus();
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
  await page.waitForFunction(() => document.querySelector('[role="main"]')?.scrollTop === 0);
  const report = await undo.boundingBox();
  const bar = await toolbar.boundingBox();
  assert(report && bar && report.y >= bar.y + bar.height);
  await checkRibbon();
  assert((await undo.boundingBox())!.y < (await toolbar.boundingBox())!.y);

  await page.setViewportSize({ width: 390, height: 780 });
  const narrow = await looser.boundingBox();
  assert(narrow && narrow.x < wide.x && narrow.x + narrow.width <= 390);
  await results.evaluate(el => { el.scrollTop = el.scrollHeight; });
  assert((await toolbar.boundingBox())!.y < (await results.boundingBox())!.y);
} finally {
  await browser.close();
}
