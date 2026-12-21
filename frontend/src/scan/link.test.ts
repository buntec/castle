import {expect, test} from 'bun:test';
import {Receiver, nextRead, shotAction, type Intent} from './link';
import type {Page} from './pages';

const intent: Intent = {mode: 'single', epoch: 4};
const pending = {pending: 1, connected: true};
const page = {id: 'original'} as Page;

test('a delayed desktop read spans polls and losing a receipt never appends twice', async () => {
  const inbox = new Receiver();
  const pages: Page[] = [];
  let resolve!: (page: Page) => void;
  const response = new Promise<Page>((done) => {
    resolve = done;
  });
  const first = inbox.receive(
    1,
    () => response,
    (p) => pages.push(p),
  );
  // Another status reply arrives before the bytes of the first one-shot.
  await inbox.receive(
    1,
    async () => page,
    (p) => pages.push(p),
  );
  expect(pages.length).toBe(0);
  resolve(page);
  await first;
  expect(inbox.receipt).toEqual({seq: 1, accepted: true});
  expect(pages).toEqual([page]);
  expect(nextRead(pending, intent, intent, inbox.receipt)).toBeNull();
  expect(nextRead({...pending, pending: 2}, intent, intent, inbox.receipt)).toBe(2);
});

test('a lost read is retried but a declined capture stays declined', async () => {
  const inbox = new Receiver();
  const full = () => {
    throw new Error('Page limit');
  };
  await inbox.receive(
    1,
    async () => {
      throw new Error('Connection lost');
    },
    full,
  );
  expect(nextRead(pending, intent, intent, inbox.receipt)).toBe(1);
  expect(await inbox.receive(1, async () => page, full)).toBe('Page limit');
  expect(inbox.receipt).toEqual({seq: 1, accepted: false});
  expect(nextRead(pending, intent, intent, inbox.receipt)).toBeNull();
});

test('changing intent during decode prevents both acceptance and a stale receipt', async () => {
  const inbox = new Receiver();
  const pages: Page[] = [];
  const reading = inbox.receive(
    1,
    async () => page,
    (p) => pages.push(p),
  );
  inbox.cancel();
  await reading;
  expect(pages.length).toBe(0);
  expect(inbox.receipt).toBe(undefined);
  expect(nextRead(pending, intent, {...intent, epoch: 6})).toBeNull();
  expect(nextRead({...pending, connected: false}, intent, intent)).toBeNull();
});

test('a phone retries only an outstanding capture with no pending frame', () => {
  const shot = {seq: 2, epoch: 3};
  const state = {receipt: {seq: 1, accepted: true}, epoch: 3, pending: false};
  expect(shotAction(shot, state)).toBe('retry');
  expect(shotAction(shot, {...state, pending: true})).toBe('wait');
  expect(shotAction(shot, {...state, epoch: 4})).toBe('cancelled');
});

test('an accepted one-shot survives an epoch change, a cancelled one differs from a decline', () => {
  const shot = {seq: 2, epoch: 3};
  const state = {receipt: {seq: 2, accepted: false}, epoch: 3, pending: false};
  expect(shotAction(shot, state)).toBe('declined');
  expect(shotAction(shot, {...state, epoch: 4})).toBe('cancelled');
  expect(shotAction(shot, {...state, epoch: 4, receipt: {seq: 2, accepted: true}})).toBe(
    'accepted',
  );
});
