import {expect, jest, test} from 'bun:test';
import {
  AutoSwitch,
  Ended,
  GuidanceReport,
  PhoneShutter,
  Receiver,
  movedOn,
  nextRead,
  shotAction,
  shotUnderway,
  watch,
  type Auto,
  type AutoChange,
  type CameraState,
  type Intent,
  type Status,
} from './link';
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

test('saving retires only the saved capture from removal tracking and keeps its receipt', async () => {
  const inbox = new Receiver();
  const other = {id: 'other'} as Page;
  await inbox.receive(1, async () => page, () => {});
  // Saving other pages must not undo a Delete on the phone.
  inbox.saved([other]);
  expect(inbox.last).toEqual({id: page.id, seq: 1});
  // Saving the tracked page must not look like a Delete.
  inbox.saved([page]);
  expect(inbox.last).toBe(undefined);
  expect(inbox.receipt).toEqual({seq: 1, accepted: true});
  expect(nextRead(pending, intent, intent, inbox.receipt)).toBeNull();
  await inbox.receive(2, async () => other, () => {});
  expect(inbox.last).toEqual({id: other.id, seq: 2});
});

test('a read from before Save cannot append to the next document or replace its receipt', async () => {
  const inbox = new Receiver();
  const pages: Page[] = [];
  const append = (p: Page) => pages.push(p);
  let deliver!: (page: Page) => void;
  const late = inbox.receive(1, () => new Promise((resolve) => (deliver = resolve)), append);
  inbox.cancel();
  const paused: Intent = {mode: 'pause', epoch: 5};
  const next: Intent = {mode: 'append', epoch: 6};
  expect(nextRead(pending, paused, paused)).toBeNull();
  expect(nextRead(pending, intent, next)).toBeNull();
  const fresh = {id: 'next'} as Page;
  await inbox.receive(2, async () => fresh, append);
  deliver(page);
  await late;
  expect(pages).toEqual([fresh]);
  expect(inbox.receipt).toEqual({seq: 2, accepted: true});
  expect(inbox.last?.id).toBe(fresh.id);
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

test('only a poll started after an upload can retry it on an empty slot', () => {
  const shot = {seq: 2, epoch: 3};
  const state = {receipt: {seq: 1, accepted: true}, epoch: 3, pending: false};
  expect(shotAction(shot, state)).toBe('wait');
  expect(shotAction(shot, state, 1)).toBe('wait');
  expect(shotAction(shot, state, shot.seq)).toBe('retry');
  expect(shotAction(shot, {...state, pending: true}, shot.seq)).toBe('wait');
  expect(shotAction(shot, {...state, epoch: 4})).toBe('cancelled');
  expect(shotAction(shot, {...state, receipt: {seq: 2, accepted: true}})).toBe('accepted');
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

test('the phone consumes capture numbers once, even when a reply is too late', () => {
  const shutter = new PhoneShutter();
  let shots = 0;
  const shoot = () => shots++;
  const state = {...intent, pending: false, clock: 100};
  const request = (id: number) => ({...state, capture: {id, version: 1, expires: 4100}});
  expect(shutter.report(intent.epoch, 'ready', shoot, 1)).toBe(true);
  expect(shutter.report(intent.epoch, 'ready', shoot, 1)).toBe(false);
  shutter.receive(request(2), 100);
  shutter.receive(request(2), 120);
  shutter.receive(request(1), 10);
  expect(shots).toBe(1);
  shutter.receive(request(3), 4000);
  shutter.receive(request(3), 10);
  shutter.receive({...request(4), clock: 4100}, 0);
  shutter.receive({...request(5), epoch: 3}, 0);
  shutter.receive({...request(6), pending: true}, 0);
  shutter.receive({...request(7), mode: 'pause'}, 0);
  expect(shots).toBe(1);
  shutter.receive({...request(8), mode: 'append'}, 2000);
  expect(shots).toBe(2);
});

test('a failed send only affects the current camera attempt', () => {
  const shutter = new PhoneShutter();
  const shoot = () => {};
  function fail() {
    shutter.report(4, 'capturing', shoot, 1);
    shutter.report(4, 'sending', shoot, 1);
    shutter.sendFailed(4);
    shutter.report(4, 'ready', shoot, 1);
    expect(shutter.camera?.state).toBe('failed');
    expect(shutter.hasSendFailure(4)).toBe(true);
  }
  function ready(epoch: number) {
    shutter.report(epoch, 'ready', shoot, 1);
    expect(shutter.camera?.state).toBe('ready');
    expect(shutter.hasSendFailure(epoch)).toBe(false);
  }

  fail();
  // A new Auto exposure can return to ready without ever sending a page.
  shutter.report(4, 'capturing', shoot, 1);
  ready(4);
  fail();
  shutter.report(4, 'starting', shoot, 1);
  ready(4);
  fail();
  shutter.reset();
  ready(4);
  fail();
  expect(shutter.hasSendFailure(5)).toBe(false);
  ready(5);
  shutter.sendFailed(4);
  ready(5);
});

test('mount, reconnect, camera changes and local shots cannot replay a shutter request', () => {
  const shutter = new PhoneShutter();
  let shots = 0;
  const shoot = () => shots++;
  const request = (id: number, version: number) => ({
    ...intent,
    pending: false,
    clock: 100,
    capture: {id, version, expires: 4100},
  });
  shutter.receive(request(1, 1), 0);
  shutter.report(4, 'ready', shoot, 1);
  shutter.receive(request(1, 1), 0);
  shutter.reset();
  shutter.receive(request(2, 1), 0);
  shutter.report(4, 'ready', shoot, 1);
  shutter.receive(request(3, 1), 0);
  expect(shots).toBe(0);
  let id = 4;
  for (const state of ['paused', 'error', 'starting', 'capturing', 'sending'] as const) {
    const before = shutter.camera!.version;
    shutter.report(4, state, shoot, 1);
    const during = request(id++, shutter.camera!.version);
    shutter.receive(during, 0);
    shutter.report(4, 'ready', shoot, 1);
    shutter.receive(during, 0);
    shutter.receive(request(id++, before), 0);
  }
  expect(shots).toBe(0);
  shutter.receive(request(id++, shutter.camera!.version), 0);
  expect(shots).toBe(1);
});

test('a shot is under way until its page arrives, however late the phone reports it', () => {
  const shutter = new PhoneShutter();
  const report = (state: CameraState, page: number) => {
    shutter.report(4, state, () => {}, page);
    return shutter.camera!;
  };
  const idle = {capture: null, pending: null};
  const first = {seq: 1, accepted: true};
  let camera = report('ready', 1);
  expect(shotUnderway({...idle, camera: null})).toBe(undefined);
  expect(shotUnderway({...idle, camera})).toBe(undefined);
  // Requested, or already delivered, before the phone reports the shot.
  expect(shotUnderway({...idle, camera, capture: 9})).toBe(1);
  expect(shotUnderway({...idle, camera, pending: 1})).toBe(1);
  expect(shotUnderway({...idle, camera, pending: 1}, first)).toBe(undefined);
  for (const state of ['capturing', 'sending', 'retrying'] as const) {
    camera = report(state, 1);
    expect(shotUnderway({...idle, camera, pending: 1})).toBe(1);
    // The same report after this page has arrived is late.
    expect(shotUnderway({...idle, camera, pending: 1}, first)).toBe(undefined);
  }
  report('ready', 2);
  expect(shotUnderway({...idle, camera: report('capturing', 2)}, first)).toBe(2);
  // A cancelled shot gives its page number to the next one, not its own.
  report('ready', 2);
  expect(shotUnderway({...idle, camera: report('capturing', 2)}, first)).toBe(3);
  shutter.reset();
  expect(shotUnderway({...idle, camera: report('sending', 2)}, first)).toBe(3);
});

const ready: Status = {approved: true, connected: true, seconds: 90};

test('a renewal can arrive past the old deadline but lost contact still ends the link', async () => {
  jest.useFakeTimers();
  let renew!: (state: Status) => void;
  const messages: string[] = [];
  const link = watch<Status>(
    async (_, seen) => {
      if (!seen) return {...ready, seconds: 0};
      return new Promise((resolve) => (renew = resolve));
    },
    () => {},
    (message) => messages.push(message),
  );
  try {
    await Promise.resolve();
    const waiting = link.refresh();
    jest.advanceTimersByTime(1500);
    expect(messages).toEqual([]);
    renew({...ready, seconds: 1799});
    await waiting;
    jest.advanceTimersByTime(29999);
    expect(messages).toEqual([]);
    jest.advanceTimersByTime(1);
    expect(messages).toEqual(['Connection expired. Get a new QR code on the desktop.']);
  } finally {
    link.stop();
    jest.useRealTimers();
  }
});

test('a desktop change interrupts a held poll, ignoring its late error and retaining seen', async () => {
  jest.useFakeTimers();
  const calls: {signal: AbortSignal; seen?: Status}[] = [];
  const messages: string[] = [];
  let reject!: (error: Error) => void;
  const link = watch<Status>(
    async (signal, seen) => {
      calls.push({signal, seen});
      if (calls.length === 2) return new Promise<Status>((_, fail) => (reject = fail));
      return ready;
    },
    () => messages.push('offline'),
    (message) => messages.push(message),
  );
  try {
    await Promise.resolve();
    expect(calls[0].seen).toBe(undefined);
    jest.advanceTimersByTime(50);
    expect(calls.length).toBe(1);
    jest.advanceTimersByTime(50);
    expect(calls[1].seen).toEqual(ready);
    await link.refresh();
    expect(calls[1].signal.aborted).toBe(true);
    expect(calls[2].seen).toEqual(ready);
    reject(new Ended('stale'));
    await Promise.resolve();
    await Promise.resolve();
    expect(messages).toEqual([]);
    link.stop();
    await link.refresh();
    jest.advanceTimersByTime(31000);
    expect(calls.length).toBe(3);
    expect(messages).toEqual([]);
  } finally {
    link.stop();
    jest.useRealTimers();
  }
});

test('a failed transfer interrupts a held poll after 700 ms and requests fresh status', async () => {
  jest.useFakeTimers();
  const calls: {seen?: Status; signal: AbortSignal}[] = [];
  const link = watch<Status>(
    async (signal, seen) => {
      calls.push({seen, signal});
      if (seen) return new Promise<Status>(() => {});
      return ready;
    },
    () => {},
    () => {},
  );
  try {
    await Promise.resolve();
    jest.advanceTimersByTime(400);
    expect(calls[1].seen).toEqual(ready);
    link.retryTransfer(() => true);
    jest.advanceTimersByTime(699);
    expect(calls.length).toBe(2);
    expect(calls[1].signal.aborted).toBe(false);
    jest.advanceTimersByTime(1);
    expect(calls[1].signal.aborted).toBe(true);
    expect(calls[2].seen).toBe(undefined);

    await Promise.resolve();
    jest.advanceTimersByTime(100);
    expect(calls[3].seen).toEqual(ready);
    let outstanding = true;
    link.retryTransfer(() => outstanding);
    outstanding = false;
    jest.advanceTimersByTime(700);
    expect(calls.length).toBe(4);
    link.retryTransfer(() => true);
    link.stop();
    jest.advanceTimersByTime(700);
    expect(calls.length).toBe(4);
  } finally {
    link.stop();
    jest.useRealTimers();
  }
});

test('status retries back off, request fresh state after errors and stop on expiry', async () => {
  jest.useFakeTimers();
  const calls: (Status | undefined)[] = [];
  const messages: string[] = [];
  const link = watch<Status>(
    async (_, seen) => {
      calls.push(seen);
      if (calls.length === 1) return ready;
      if (calls.length === 2) throw new Error();
      throw new Ended('expired');
    },
    () => messages.push('offline'),
    (message) => messages.push(message),
  );
  try {
    await Promise.resolve();
    await link.refresh();
    expect(messages).toEqual(['offline']);
    jest.advanceTimersByTime(699);
    expect(calls.length).toBe(2);
    jest.advanceTimersByTime(1);
    await Promise.resolve();
    expect(calls).toEqual([undefined, ready, undefined]);
    jest.advanceTimersByTime(31000);
    expect(calls.length).toBe(3);
    expect(messages).toEqual(['offline', 'expired']);
  } finally {
    link.stop();
    jest.useRealTimers();
  }
});

test('an outcome is outdated once by the next shot, a stop or lost contact', () => {
  const view = (version: number, state: CameraState, connected = true) => ({
    connected,
    camera: {epoch: 1, version, state},
  });
  const before = view(1, 'ready');
  for (const state of ['capturing', 'paused', 'error', 'failed'] as const) {
    expect(movedOn(before, view(2, state))).toBe(true);
    expect(movedOn(view(2, state), view(2, state))).toBe(false);
  }
  for (const state of ['starting', 'sending', 'retrying', 'ready'] as const)
    expect(movedOn(before, view(2, state))).toBe(false);
  expect(movedOn(before, view(1, 'ready', false))).toBe(true);
  expect(movedOn(view(1, 'ready', false), view(1, 'ready', false))).toBe(false);
  expect(movedOn(view(1, 'ready', false), before)).toBe(false);
  expect(movedOn(undefined, {connected: false, camera: null})).toBe(false);
});

// The relay's rule (`Auto::change` in src/web/scan.rs) for two ends whose
// clocks have nothing in common.
function autoLink() {
  let state: Auto = {on: false, pause: null, at: 0};
  const last = {desktop: 0, phone: 0};
  const ends = {desktop: new AutoSwitch(), phone: new AutoSwitch()};
  const offsets = {desktop: -5000, phone: 70000};
  type End = keyof typeof ends;
  function apply(end: End, change: AutoChange | undefined, clock: number) {
    if (!change || change.id <= last[end]) return;
    const {id, on, pause} = change;
    last[end] = id;
    const at = Math.min(change.at, clock);
    if (at < state.at) return;
    state = pause && !state.on ? {...state, at} : {on, pause, at};
  }
  return {
    ends,
    set: (end: End, clock: number, on: boolean, pause?: Auto['pause']) =>
      ends[end].set(on, pause, clock + offsets[end]),
    apply,
    // One whole poll.
    poll(end: End, clock: number) {
      const {change} = ends[end];
      apply(end, change, clock);
      return ends[end].receive({auto: state, clock}, change, clock + offsets[end]);
    },
    shown: () => [ends.desktop.state.on, ends.phone.state.on],
  };
}

test('both ends show the same Auto switch, and the latest change wins', () => {
  const {set, poll, shown, ends, apply} = autoLink();
  function sync(clock: number) {
    for (const end of ['desktop', 'phone', 'desktop'] as const) poll(end, clock);
    expect(ends.desktop.state).toEqual(ends.phone.state);
    return ends.phone.state.on;
  }
  sync(100);
  set('desktop', 200, true);
  expect(shown()).toEqual([true, false]);
  expect(sync(210)).toBe(true);
  set('phone', 300, false);
  expect(sync(310)).toBe(false);
  // The desktop's change is older, but arrives after the phone's.
  set('desktop', 400, false);
  set('phone', 450, true);
  poll('phone', 460);
  expect(sync(900)).toBe(true);
  // The other way round, with the older one from the phone.
  set('phone', 1000, false);
  set('desktop', 1050, true);
  poll('desktop', 1060);
  expect(sync(1500)).toBe(true);
  // The relay has a change, but its reply is lost. The resent change must
  // not undo a newer one.
  set('desktop', 1600, false);
  apply('desktop', ends.desktop.change, 1610);
  poll('phone', 1620);
  set('phone', 1630, true);
  poll('phone', 1640);
  expect(sync(2300)).toBe(true);
  // Only the last of several quick changes counts.
  set('desktop', 2400, false);
  set('desktop', 2410, true);
  set('desktop', 2420, false);
  expect(sync(2430)).toBe(false);
});

test('a reply to an earlier poll does not flip a switch changed meanwhile', () => {
  const end = new AutoSwitch();
  const off = {on: false, pause: null, at: 0};
  end.set(true, null, 10);
  const {change} = end;
  end.set(false, null, 20);
  expect(end.receive({auto: {...off, on: true}, clock: 30}, change, 30)).toBe(false);
  expect(end.state.on).toBe(false);
  expect(end.change?.id).toBe(2);
  end.receive({auto: off, clock: 40}, end.change, 40);
  expect(end.change).toBe(undefined);
});

test('Auto tells the other end why it paused, even if that end just switched it on', () => {
  const {set, poll, ends} = autoLink();
  poll('phone', 10);
  poll('desktop', 10);
  set('desktop', 20, true);
  // The phone takes a shot without an outline before it hears of that.
  set('phone', 30, false, 'outline');
  poll('desktop', 40);
  poll('phone', 50);
  expect(poll('desktop', 60)).toBe(true);
  expect(ends.desktop.state).toEqual({on: false, pause: 'outline', at: 30});
  expect(poll('desktop', 70)).toBe(false);
  // Off already. A second problem changes nothing, a user's choice does.
  set('desktop', 80, false, 'removed');
  poll('desktop', 90);
  expect(poll('phone', 100)).toBe(false);
  expect(ends.phone.state.pause).toBe('outline');
  set('phone', 110, true);
  poll('phone', 120);
  poll('desktop', 130);
  expect(ends.desktop.state).toEqual({on: true, pause: null, at: 110});
});

test('guidance goes out as changes, twice a second at most, and not if it flickers back', () => {
  jest.useFakeTimers();
  let now = 0;
  const {now: real} = performance;
  performance.now = () => now;
  function advance(ms: number) {
    now += ms;
    jest.advanceTimersByTime(ms);
  }
  const sent: unknown[] = [];
  const guidance = new GuidanceReport(() => sent.push(guidance.take()?.hint));
  try {
    guidance.report(1, 'still');
    advance(0);
    expect(sent).toEqual(['still']);
    for (let i = 0; i < 9; i++) {
      guidance.report(1, i % 2 ? 'still' : 'closer');
      advance(50);
    }
    expect(sent).toEqual(['still']);
    advance(50);
    expect(sent).toEqual(['still', 'closer']);
    guidance.report(1, 'still');
    guidance.report(1, 'closer');
    advance(1000);
    expect(sent).toEqual(['still', 'closer']);
    // A poll for another reason takes the hint along.
    guidance.report(1, 'ready');
    const {version} = guidance.take()!;
    advance(1000);
    expect(sent.length).toBe(2);
    expect(guidance.take()).toEqual({epoch: 1, version, hint: 'ready'});
    // The same hint in the next view is news to the desktop.
    guidance.report(1, 'still');
    guidance.reset();
    advance(1000);
    expect(sent.length).toBe(2);
    guidance.report(2, 'ready');
    advance(500);
    expect(sent.length).toBe(3);
    expect(guidance.take()!.version > version).toBe(true);
  } finally {
    performance.now = real;
    jest.useRealTimers();
  }
});
