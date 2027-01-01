import {expect, test} from 'bun:test';
import {ScreenAwake} from './wakeLock';

// A page whose browser drops the lock when hidden, as the spec requires.
function phone() {
  const page = Object.assign(new EventTarget(), {visibilityState: 'visible'});
  const locks: {released: boolean; release: () => Promise<void>}[] = [];
  let requests = 0;
  let refuse = false;
  let gate: Promise<void> | undefined;
  const api = {
    async request() {
      requests++;
      await gate;
      if (refuse || page.visibilityState !== 'visible') throw new Error('NotAllowedError');
      const lock = {
        released: false,
        async release() {
          lock.released = true;
        },
      };
      locks.push(lock);
      return lock;
    },
  };
  return {
    awake: new ScreenAwake(api as unknown as WakeLock, page as unknown as Document),
    held: () => locks.filter((lock) => !lock.released).length,
    requests: () => requests,
    drop: () => locks.forEach((lock) => (lock.released = true)),
    refuse: (value: boolean) => (refuse = value),
    hold: (until?: Promise<void>) => (gate = until),
    tap: () => page.dispatchEvent(new Event('click')),
    show(visible: boolean) {
      page.visibilityState = visible ? 'visible' : 'hidden';
      if (!visible) locks.forEach((lock) => (lock.released = true));
      page.dispatchEvent(new Event('visibilitychange'));
    },
  };
}
const settle = () => new Promise((resolve) => setTimeout(resolve));

test('the first live frame acquires one lock, kept until pairing ends', async () => {
  const {awake, held, requests, show, tap} = phone();
  awake.camera('starting');
  await settle();
  expect(requests()).toBe(0);
  // The desktop can pause and restart the camera without letting go.
  for (const state of ['ready', 'capturing', 'sending', 'ready', 'starting', 'ready'] as const) {
    awake.camera(state);
    await settle();
    expect(held()).toBe(1);
  }
  tap();
  await settle();
  expect(requests()).toBe(1);
  awake.release();
  expect(held()).toBe(0);
  show(false);
  show(true);
  tap();
  await settle();
  expect(requests()).toBe(1);
});

test('closing the scanner lets the phone sleep and the next live frame wakes it', async () => {
  const {awake, held, requests, refuse, show, tap} = phone();
  awake.camera('ready');
  await settle();
  for (const refused of [false, true]) {
    awake.release();
    awake.release(); // Each poll says that the scanner is closed.
    expect(held()).toBe(0);
    const before = requests();
    show(false);
    show(true);
    tap();
    awake.camera('starting');
    await settle();
    expect(requests()).toBe(before);
    refuse(refused);
    awake.camera('ready');
    await settle();
    expect(held()).toBe(refused ? 0 : 1);
  }
  // This browser wants a tap after all.
  refuse(false);
  tap();
  await settle();
  expect(held()).toBe(1);
});

test('the lock returns with the tab, even if hidden while requesting', async () => {
  const {awake, held, show, hold} = phone();
  awake.camera('ready');
  await settle();
  show(false);
  expect(held()).toBe(0);
  show(true);
  await settle();
  expect(held()).toBe(1);

  show(false);
  let open!: () => void;
  hold(new Promise((resolve) => (open = resolve)));
  show(true);
  show(false);
  open();
  await settle();
  expect(held()).toBe(0);
  hold(new Promise((resolve) => (open = resolve)));
  show(true);
  show(false);
  show(true);
  open();
  await settle();
  expect(held()).toBe(1);
  awake.release();
  expect(held()).toBe(0);
});

test('a camera error or a late grant after disconnecting leaves no lock', async () => {
  const {awake, held, hold} = phone();
  awake.camera('ready');
  await settle();
  awake.camera('error');
  expect(held()).toBe(0);
  awake.camera('starting');
  let open!: () => void;
  hold(new Promise((resolve) => (open = resolve)));
  awake.camera('ready');
  awake.release();
  open();
  await settle();
  expect(held()).toBe(0);
});

test('a refused or withdrawn lock is retried on a tap or camera restart, not every report', async () => {
  const {awake, held, requests, refuse, tap, drop} = phone();
  refuse(true);
  awake.camera('ready');
  await settle();
  awake.camera('capturing');
  awake.camera('ready');
  await settle();
  expect(requests()).toBe(1);
  refuse(false);
  tap();
  await settle();
  expect(held()).toBe(1);
  drop(); // Low battery
  awake.camera('starting');
  awake.camera('ready');
  await settle();
  expect(held()).toBe(1);
  expect(requests()).toBe(3);
  awake.release();
});

test('browsers without the API carry on', async () => {
  const page = new EventTarget() as Document;
  const awake = new ScreenAwake(undefined, page);
  awake.camera('ready');
  await settle();
  awake.release();
});
