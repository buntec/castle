import {expect, test} from 'bun:test';
import {Guide} from './guidance';
import type {Auto, AutoChange, CaptureRequest, Mode} from './link';
import type {Page} from './pages';
import {connect} from './Phone';

const settle = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));

// The phone's end of a pairing, with a relay that answers at once.
async function pair({approved = true} = {}) {
  const relay = {
    mode: 'append' as Mode,
    epoch: 1,
    round: 0,
    approved,
    connected: true,
    receipt: {seq: 0, accepted: false},
    forget: 0,
    pending: false,
    capture: null as CaptureRequest | null,
    auto: {on: false, pause: null, at: 0} as Auto,
  };
  let gone = false;
  let dropped = false;
  let refusal = 0;
  let uploads = 0;
  const actions: string[] = [];
  const changes: AutoChange[] = [];
  const {fetch} = globalThis;
  globalThis.fetch = (async (path: string, init: RequestInit) => {
    await settle();
    init.signal?.throwIfAborted();
    if (dropped) throw new Error('Connection lost');
    if (refusal) return new Response('', {status: refusal});
    if (gone) return new Response('{}', {status: 410});
    if (path.endsWith('/page')) {
      uploads++;
      relay.pending = true;
      return Response.json({});
    }
    const {action, auto} = JSON.parse(String(init.body));
    actions.push(action);
    if (action === 'claim') return Response.json({token: 'test', challenge: 'AB1234'});
    changes.push(...(auto ?? []));
    return Response.json({...relay, clock: Math.floor(performance.now()), seconds: null});
  }) as typeof globalThis.fetch;

  const guide = new Guide();
  type Camera = Parameters<Parameters<typeof connect>[2]>[0];
  const phone = {camera: null as Camera, message: '', rests: 0, ended: ''};
  const hangUp = connect(
    `#invite.${'ab'.repeat(32)}`,
    guide,
    (camera) => (phone.camera = camera),
    (message) => (phone.message = message),
    () => phone.rests++,
    (message) => (phone.ended = message),
  );
  const close = async () => {
    hangUp();
    await settle(10);
    globalThis.fetch = fetch;
  };
  const next = () => settle(260); // At least one poll.
  await next();
  return {
    relay,
    guide,
    phone,
    close,
    next,
    actions,
    changes,
    uploads: () => uploads,
    end: () => (gone = true),
    drop: (on: boolean) => (dropped = on),
    refuse: (status: number) => (refusal = status),
  };
}
const original = {size: 1, type: 'image/jpeg', arrayBuffer: async () => new ArrayBuffer(1)};
const page = {original, detectedCorners: null} as unknown as Page;
const sheet = {captureId: 'sheet'} as unknown as Guide['last'];

test('the phone rests while the scanner is closed and comes back without stale state', async () => {
  const {relay, guide, phone, close, next, changes, uploads} = await pair();
  try {
    expect(!!phone.camera).toBe(true);
    let shots = 0;
    const live = () => phone.camera!.report('ready', () => shots++, null);
    live();
    phone.camera!.capture(page, sheet);
    await next();
    expect(uploads()).toBe(1);
    Object.assign(relay, {pending: false, receipt: {seq: 1, accepted: true}});
    await next();
    expect(guide.last).toBe(sheet);
    expect(phone.camera!.notice).toBe('Desktop received capture 1');

    // Review keeps the phone awake, a closed scanner does not.
    Object.assign(relay, {mode: 'pause', epoch: 2});
    await next();
    expect(phone.camera).toBeNull();
    expect(phone.rests).toBe(0);
    // The desktop hardly polls while its scanner is closed.
    Object.assign(relay, {mode: 'away', epoch: 3, round: 3, connected: false});
    await next();
    expect(phone.camera).toBeNull();
    expect(phone.rests > 0).toBe(true);
    expect(phone.message).toBe('Scanner closed on the desktop · This phone stays paired');

    Object.assign(relay, {mode: 'append', epoch: 4, connected: true});
    await next();
    expect(phone.camera!.notice).toBe('');
    expect(phone.camera!.count).toBe(1);
    expect(phone.camera!.auto.on).toBe(false);
    // Turned on again, Auto capture still knows the saved sheet in view.
    expect(guide.last).toBe(sheet);
    live();
    await next();
    expect(shots).toBe(0);
    expect(uploads()).toBe(1);
    expect(changes).toEqual([]);
    expect(phone.ended).toBe('');
  } finally {
    await close();
  }
});

for (const before of ['received', 'sending', 'undone'] as const) {
  test(`asleep with a page ${before}, the phone has no news of it in the next scan`, async () => {
    const {relay, guide, phone, close, next, changes} = await pair();
    try {
      phone.camera!.capture(page, sheet);
      await next();
      const taken = {pending: false, receipt: {seq: 1, accepted: true}};
      if (before !== 'sending') {
        Object.assign(relay, taken);
        await next();
        expect(phone.camera!.notice).toBe('Desktop received capture 1');
      }
      if (before === 'undone') {
        relay.forget = 1;
        await next();
        expect(phone.camera!.notice).toBe('Capture removed on desktop');
      }
      // Asleep while the desktop discarded that scan and started another.
      Object.assign(relay, taken, {epoch: 4, round: 3, forget: 1});
      await next();
      expect(phone.camera!.notice).toBe('');
      expect(phone.camera!.count).toBe(1);
      // The discarded sheet can be captured again.
      expect(guide.last).toBeNull();
      await next();
      expect(phone.camera!.notice).toBe('');
      expect(changes).toEqual([]);
      // What happens in this scan is news.
      phone.camera!.capture(page, sheet);
      await next();
      Object.assign(relay, {pending: false, receipt: {seq: 2, accepted: true}, forget: 0});
      await next();
      expect(phone.camera!.notice).toBe('Desktop received capture 2');
    } finally {
      await close();
    }
  });
}

test('a shot cut off by the end of its scan does not pause Auto capture in the next', async () => {
  const {relay, phone, close, next, changes} = await pair();
  try {
    phone.camera!.capture(page, sheet);
    phone.camera!.setAuto(true);
    await next();
    const {length} = changes;
    Object.assign(relay, {pending: false, receipt: {seq: 1, accepted: false}});
    Object.assign(relay, {epoch: 4, round: 3, auto: {on: true, pause: null, at: 1}});
    await next();
    await next();
    expect(phone.camera!.busy).toBe(false);
    expect(phone.camera!.notice).toBe('');
    expect(phone.camera!.auto.on).toBe(true);
    expect(changes.length).toBe(length);
  } finally {
    await close();
  }
});

test('an approval whose reply was lost still counts after a long outage', async () => {
  const {phone, close, next, relay, drop} = await pair({approved: false});
  try {
    expect(phone.message).toBe('Confirm AB1234 on the desktop');
    const {now} = performance;
    drop(true);
    relay.approved = true;
    performance.now = () => now.call(performance) + 40000;
    try {
      await next();
      expect(phone.message).toBe('Connection interrupted · Reconnecting…');
      drop(false);
      await settle(800);
    } finally {
      performance.now = now;
    }
    expect(phone.ended).toBe('');
    expect(!!phone.camera).toBe(true);
  } finally {
    await close();
  }
});

test('a proxy that refuses requests for a while does not end pairing', async () => {
  const {phone, close, next, refuse, end} = await pair();
  try {
    for (const status of [404, 429]) {
      refuse(status);
      await next();
      expect(phone.message).toBe('Connection interrupted · Reconnecting…');
      refuse(0);
      await settle(800);
      expect(phone.ended).toBe('');
      expect(!!phone.camera).toBe(true);
    }
    end();
    await next();
    expect(phone.ended.startsWith('Pairing ended')).toBe(true);
  } finally {
    await close();
  }
});

test('a shot that the closed scanner never got is not sent to the next one', async () => {
  const {relay, phone, close, next, uploads} = await pair();
  try {
    phone.camera!.capture(page, sheet);
    await settle(30);
    Object.assign(relay, {mode: 'away', epoch: 2, round: 2, pending: false, receipt: {seq: 1, accepted: false}});
    await next();
    const sent = uploads();
    Object.assign(relay, {mode: 'append', epoch: 3});
    await next();
    await next();
    expect(phone.camera!.busy).toBe(false);
    expect(uploads()).toBe(sent);
  } finally {
    await close();
  }
});

test('either end unpairs', async () => {
  const desktop = await pair();
  desktop.end();
  await desktop.next();
  expect(desktop.phone.ended.startsWith('Pairing ended')).toBe(true);
  await desktop.close();

  const phone = await pair();
  await phone.close();
  expect(phone.actions.at(-1)).toBe('close');
  const {length} = phone.actions;
  await phone.next();
  expect(phone.actions.length).toBe(length);
});
