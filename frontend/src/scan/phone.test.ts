import {expect, test} from 'bun:test';
import {Guide} from './guidance';
import type {Auto, AutoChange, CaptureRequest, Mode} from './link';
import type {Page} from './pages';
import {connect} from './Phone';

const settle = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));

// The phone's end of a pairing, with a relay that answers at once.
async function pair() {
  const relay = {
    mode: 'append' as Mode,
    epoch: 1,
    approved: true,
    connected: true,
    receipt: {seq: 0, accepted: false},
    forget: 0,
    pending: false,
    capture: null as CaptureRequest | null,
    auto: {on: false, pause: null, at: 0} as Auto,
  };
  let gone = false;
  let uploads = 0;
  const actions: string[] = [];
  const changes: AutoChange[] = [];
  const {fetch} = globalThis;
  globalThis.fetch = (async (path: string, init: RequestInit) => {
    await settle();
    init.signal?.throwIfAborted();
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
    Object.assign(relay, {mode: 'away', epoch: 3, connected: false});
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

test('a capture discarded with its scan stays removed on the phone', async () => {
  const {relay, guide, phone, close, next} = await pair();
  try {
    phone.camera!.capture(page, sheet);
    Object.assign(relay, {pending: false, receipt: {seq: 1, accepted: true}});
    await next();
    relay.forget = 1;
    await next();
    expect(guide.last).toBeNull();
    // Asleep while the scanner closed and opened again.
    relay.epoch = 3;
    await next();
    expect(guide.last).toBeNull();
    expect(phone.camera!.notice.includes('restored')).toBe(false);
  } finally {
    await close();
  }
});

test('a shot that the closed scanner never got is not sent to the next one', async () => {
  const {relay, phone, close, next, uploads} = await pair();
  try {
    phone.camera!.capture(page, sheet);
    await settle(30);
    Object.assign(relay, {mode: 'away', epoch: 2, pending: false, receipt: {seq: 1, accepted: false}});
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
