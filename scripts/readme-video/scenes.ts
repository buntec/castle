/**
 * What the demo shows, in order. Each scene ends with `calm()`, where the
 * video wipes to the other theme. Paced for the speed `record.ts` plays at.
 */
import assert from 'node:assert/strict';
import type { Page } from 'playwright';
import type { Demo } from './record';

const exact = (name: string) => (p: Page) => p.getByText(name, { exact: true });
const role = (r: Parameters<Page['getByRole']>[0], name: string | RegExp) => (p: Page) =>
  p.getByRole(r, { name, exact: typeof name === 'string' });

/** The chevron that opens a folder in the Folders view. */
const expander = (name: string) => (p: Page) =>
  p.getByRole('row').filter({ has: p.getByText(name, { exact: true }) }).getByRole('button').first();

/** Wait until both pages show `text`, e.g. a result count. */
async function shows(demo: Demo, text: string | RegExp) {
  await demo.both((p) => p.getByText(text).first().waitFor({ state: 'visible' }));
}

export async function scenes(demo: Demo) {
  // 1. Full-text search finds a lease by a word in it; the PDF opens beside the results.
  await demo.pause(600);
  await demo.click((p) => p.getByPlaceholder(/Search the text/));
  await demo.type('deposit');
  await shows(demo, /^1 file$/);
  await demo.pause(500);
  await demo.click(exact('2019-05-28 Lease agreement.pdf'));
  await demo.both((p) => p.locator('iframe, embed, object').first().waitFor({ state: 'visible' }));
  await demo.pause(1500);
  // Down the details: what castle read from it, then its text. The wheel
  // turns in the panel's margin, not over the text box (which scrolls too).
  const left = (await demo.box(exact('Download'))).x - 8;
  await demo.scrollTo(exact('Type'), left, 600, 316);
  await demo.pause(1800);
  await demo.scrollTo((p) => p.getByRole('heading', { name: 'Text', exact: true }), left, 600, 260);
  await demo.pause(2200);
  await demo.calm();
  await demo.pause(1200);

  // 2. Photos: the grid, a year on the timeline, a photo's details, a tag.
  await demo.click(role('button', 'Close details'));
  await demo.click(role('button', 'Clear all'));
  await shows(demo, /^38 files$/);
  await demo.click(role('radio', 'Grid'));
  await demo.pause(900);
  const year = await demo.box((p) => p.locator('[role=slider]').getByText('2021', { exact: true }));
  await demo.clickAt(year.x + 45, year.y - 25);
  await shows(demo, /^8 files$/);
  await demo.pause(900);
  await demo.click(exact('IMG_1879.jpg'));
  await demo.pause(900);
  await demo.click((p) => p.getByPlaceholder('Add a tag'));
  await demo.type('Northern lights');
  await demo.pause(400);
  await demo.click(exact('Create "Northern lights"'));
  // Saved: the tag shows as a token, the suggestion is gone.
  await demo.both((p) => p.getByText('Create "Northern lights"').waitFor({ state: 'detached' }));
  await demo.both((p) => p.getByText('Northern lights', { exact: true }).first().waitFor({ state: 'visible' }));
  await demo.pause(1200);
  await demo.calm();
  await demo.pause(1200);

  // 3. The map: every photo with a location; a box around Japan finds the Kyoto trip,
  //    which the timeline shows by day.
  await demo.click(role('button', 'Close details'));
  await demo.click(role('button', 'Clear all'));
  await demo.click(role('radio', 'Map'));
  await demo.click(role('switch', 'Timeline'));
  await demo.both((p) => p.locator('[role=slider]').waitFor({ state: 'detached' }));
  await shows(demo, /files with a location/);
  await demo.click(role('button', /fit|all/i), 500);
  await demo.pause(1200);
  await demo.click(exact('Search a box'));
  const map = await demo.box((p) => p.locator('canvas').first());
  // Around Japan, where the fitted map of these samples draws it at this
  // viewport (CSS pixels from the map's corner); the count below checks it.
  await demo.drag(map.x + 1170, map.y + 225, map.x + 1290, map.y + 345);
  await shows(demo, /^7 files with a location$/);
  await demo.pause(1000);
  await demo.click(role('radio', 'Grid'));
  await shows(demo, /^7 files$/);
  await demo.pause(900);
  // The timeline scales to the matches: the trip's days, not years.
  await demo.click(role('switch', 'Timeline'));
  await demo.both((p) => p.locator('[role=slider]').waitFor({ state: 'visible' }));
  await demo.pause(2200);
  await demo.calm();
  await demo.pause(1200);

  // 4. Folders: where everything came from, as a tree.
  await demo.click(role('button', 'Clear all'));
  await demo.click(role('radio', 'Folders'));
  await demo.pause(800);
  await demo.click(expander('Pictures'));
  await demo.both((p) => p.getByText('2021 Iceland', { exact: true }).waitFor({ state: 'visible' }));
  await demo.pause(700);
  await demo.click(expander('2023 Kyoto'));
  await demo.pause(1500);
  await demo.calm();
  await demo.pause(1800);
  assert.equal(demo.marks.length, 4);
}
