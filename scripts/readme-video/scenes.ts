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
  // The close button scrolled away with the panel's top: back up to it.
  await demo.scrollTo(role('button', 'Close details'), left, 600, 300, 500);
  await demo.click(role('button', 'Close details'));
  await demo.both((p) => p.getByRole('button', { name: 'Close details' }).waitFor({ state: 'detached' }));
  await demo.click(role('button', 'Clear all'));
  await shows(demo, /^44 files$/);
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
  await demo.pause(500);
  await demo.scrollTo(exact('2023 Kyoto'), 700, 700, 560);
  await demo.pause(1500);
  await demo.calm();
  await demo.pause(1200);

  // 5. Statistics: what is stored and what deduplication saved, then the metadata found.
  await demo.click(role('link', 'Statistics'));
  await demo.box(role('heading', 'Storage'));
  await demo.pause(2200);
  await demo.scrollTo(role('heading', 'Metadata'), 1300, 600, 120);
  await demo.pause(1800);
  await demo.calm();
  await demo.pause(1200);

  // 6. Duplicates: files ingested from several paths, then photos that only look alike.
  await demo.click(role('link', 'Duplicates'));
  await shows(demo, /^6 duplicated files$/);
  await demo.pause(2200);
  await demo.click(role('radio', 'Similar photos'));
  await shows(demo, /^Groups 1–4 of 4$/);
  await demo.pause(2400);
  // A stricter threshold drops the looser matches.
  const thumb = await demo.box(role('slider', 'Similarity threshold'));
  const [x, y] = [thumb.x + thumb.width / 2, thumb.y + thumb.height / 2];
  const left4 = await demo.pages[0].getByRole('slider', { name: 'Similarity threshold' }).evaluate((el) => {
    // The thumb sits at 8 of 16, the middle of the track it is in: 4 is a quarter along.
    const thumb = el.getBoundingClientRect();
    let track = el.parentElement!;
    while (track.getBoundingClientRect().width < 4 * thumb.width) track = track.parentElement!;
    return track.getBoundingClientRect().width / 4;
  });
  await demo.drag(x, y, x - left4, y);
  await demo.both((p) => p.waitForURL(/threshold=4$/));
  await shows(demo, /^Groups 1–3 of 3$/);
  await demo.pause(1600);
  // Keep the original of a burst, select the rest: the bar offers what to do with them.
  await demo.click((p) => p.getByRole('button', { name: /^Select others, keeping .*IMG_5521\.jpg$/ }));
  await shows(demo, /3 (files )?selected/);
  await demo.pause(2200);
  await demo.calm();
  await demo.pause(1800);
  assert.equal(demo.marks.length, 6);
}
