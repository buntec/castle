// Run alongside just dev. Start with one local page so we can exercise
// review and Save without real camera access, a tailnet or store uploads.
import assert from 'node:assert/strict';
import { chromium } from 'playwright';

const browser = await chromium.launch();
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
  // Simulate approval and a phone that remains busy until the next epoch.
  const requests = new Map<number, string>();
  let busy: number | undefined;
  await page.route('**/api/scan', async route => {
    const { action, approve, mode, epoch, capture } = route.request().postDataJSON();
    if (action === 'open')
      return route.fulfill({ json: { owner: 'desktop', invite: 'test', url: 'https://scan.test' } });
    if (action !== 'poll') return route.fulfill({ json: {} });
    if (capture) {
      requests.set(capture.id, mode);
      busy = epoch;
    }
    const camera = mode === 'pause'
      ? null
      : { epoch, version: epoch, state: busy === epoch ? 'capturing' : 'ready' };
    return route.fulfill({
      json: {
        challenge: 'AB1234',
        approved: !!approve,
        connected: true,
        camera,
        capture: null,
        pending: null,
        seconds: 120,
        clock: 100,
      },
    });
  });

  await page.goto(process.env.CASTLE_TEST_URL ?? 'http://localhost:5173/#token=dev');
  await button('Scan').click();
  await button('Capture').click();
  await button('Edit page 1').waitFor();
  await page.getByText('Use phone', { exact: true }).click();
  await button('Approve').click();
  await ready();
  await page.keyboard.down('Space');
  await page.getByText('Capturing on phone…').waitFor();
  await page.keyboard.down('Space');
  await page.keyboard.up('Space');
  await space();
  assert(await button('Capture').isDisabled());

  for (const action of ['Retake', 'Insert after']) {
    await button('Edit page 1').focus();
    await space();
    await page.getByText(/Phone paused/).waitFor();
    await page.getByText('Pages', { exact: true }).click();
    await button(action).click();
    await ready(true);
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
  assert.deepEqual([...requests.values()], ['append', 'single', 'single', 'append', 'append']);
} finally {
  await browser.close();
}
