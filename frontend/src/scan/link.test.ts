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
  nextShot,
  shotUnderway,
  unpairDesktop,
  unpairPhone,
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

test('a new scan forgets the last capture, but not that the phone must', async () => {
  const inbox = new Receiver();
  const take = (seq: number, id: string) =>
    inbox.receive(seq, async () => ({id}) as Page, () => {});
  const pages: string[] = [];
  const late = inbox.receive(
    1,
    async () => page,
    (p) => pages.push(p.id),
  );
  inbox.leave();
  await late;
  expect(pages).toEqual([]);
  // Saved pages are not removed.
  await take(1, 'saved');
  inbox.saved([{id: 'saved'} as Page]);
  inbox.leave();
  expect([inbox.last, inbox.discarded]).toEqual([undefined, undefined]);
  // Undone or discarded ones are, until the next capture.
  await take(2, 'discarded');
  inbox.leave();
  inbox.leave();
  expect([inbox.last, inbox.discarded]).toEqual([undefined, 2]);
  expect(inbox.receipt).toEqual({seq: 2, accepted: true});
  await take(3, 'next');
  expect([inbox.last, inbox.discarded]).toEqual([{id: 'next', seq: 3}, undefined]);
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
  expect(nextRead(pending, {...paused, mode: 'away'}, {...paused, mode: 'away'})).toBeNull();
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
  shutter.receive({...request(7), mode: 'away'}, 0);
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
  // The next shot has the same number before the phone hears of the receipt,
  // after it, and once it reports that shot.
  const next = new PhoneShutter();
  const late = (state: CameraState, page: number) => {
    next.report(1, state, () => {}, page);
    return nextShot(next.camera!, first);
  };
  expect(late('ready', 1)).toBe(2);
  for (const state of ['capturing', 'sending', 'retrying'] as const) expect(late(state, 1)).toBe(2);
  expect(late('ready', 2)).toBe(2);
  next.report(1, 'capturing', () => {}, 2);
  expect(shotUnderway({...idle, camera: next.camera!}, first)).toBe(2);
  // A cancelled shot gives its page number to the next one, not its own.
  report('ready', 2);
  expect(shotUnderway({...idle, camera: report('capturing', 2)}, first)).toBe(3);
  shutter.reset();
  expect(shotUnderway({...idle, camera: report('sending', 2)}, first)).toBe(3);
});

const ready: Status = {approved: true, connected: true, seconds: 90};

// A tab whose clock can jump, as it does when the device sleeps.
function tab() {
  const page = Object.assign(new EventTarget(), {visibilityState: 'visible'});
  const {now} = performance;
  let slept = 0;
  performance.now = () => now.call(performance) + slept;
  return {
    page: page as unknown as Document,
    sleep: (ms: number) => (slept += ms),
    show(visible: boolean) {
      page.visibilityState = visible ? 'visible' : 'hidden';
      page.dispatchEvent(new Event('visibilitychange'));
    },
    restore: () => (performance.now = now),
  };
}
const flush = async () => {
  for (let i = 0; i < 10; i++) await Promise.resolve();
};

test('lost contact never ends a link, as the desktop may have approved unseen', async () => {
  for (const approved of [false, true]) {
    jest.useFakeTimers();
    const messages: string[] = [];
    let polls = 0;
    let reply: 'lost' | 'gone' | undefined;
    const link = watch<Status>(
      async () => {
        polls++;
        if (reply === 'lost') throw new Error();
        if (reply === 'gone') throw new Ended('gone');
        return {...ready, approved, seconds: approved ? null : 90};
      },
      () => {},
      (message) => messages.push(message),
    );
    const pass = async (seconds: number) => {
      for (let i = 0; i < seconds * 10; i++) {
        jest.advanceTimersByTime(100);
        await flush();
      }
    };
    try {
      await flush();
      reply = 'lost';
      await pass(60);
      // Keeps trying, but less often.
      const before = polls;
      await pass(300);
      expect(polls - before > 50).toBe(true);
      expect(polls - before < 70).toBe(true);
      expect(messages).toEqual([]);
      reply = undefined;
      await pass(6);
      expect(polls - before > 70).toBe(true);
      reply = 'gone';
      await pass(1);
      expect(messages).toEqual(['gone']);
    } finally {
      link.stop();
      jest.useRealTimers();
    }
  }
});

test('either end repeats an unpairing until the relay has it', async () => {
  const {fetch} = globalThis;
  for (const [unpair, path] of [
    [unpairDesktop, '/api/scan/close'],
    [unpairPhone, '/api/scan/phone'],
  ] as const) {
    for (const last of [200, 410]) {
      jest.useFakeTimers();
      const calls: {path: string; keepalive?: boolean}[] = [];
      const replies = [undefined, 502, 404, undefined, last];
      globalThis.fetch = (async (path: string, {keepalive}: RequestInit) => {
        calls.push({path, keepalive});
        const status = replies[calls.length - 1];
        if (!status) throw new Error('Connection lost');
        return new Response('{}', {status});
      }) as typeof globalThis.fetch;
      try {
        unpair('secret');
        // At once, as the page may be about to go.
        expect(calls).toEqual([{path, keepalive: true}]);
        const at: number[] = [];
        for (let i = 1; i <= 3000; i++) {
          await flush();
          const {length} = calls;
          jest.advanceTimersByTime(100);
          await flush();
          if (calls.length > length) at.push(i / 10);
        }
        expect(at).toEqual([0.7, 2.1, 4.9, 10.5]);
      } finally {
        globalThis.fetch = fetch;
        jest.useRealTimers();
      }
    }
  }
});

test('after a long sleep, the tab asks at once and a late timer ends nothing', async () => {
  jest.useFakeTimers();
  const phone = tab();
  const messages: string[] = [];
  const calls: {signal: AbortSignal; seen?: Status}[] = [];
  let reply: Status = {...ready, approved: false};
  const link = watch<Status>(
    async (signal, seen) => {
      calls.push({signal, seen});
      if (seen) return new Promise(() => {});
      return reply;
    },
    () => messages.push('offline'),
    (message) => messages.push(message),
    undefined,
    phone.page,
  );
  try {
    await flush();
    jest.advanceTimersByTime(100);
    expect(calls.length).toBe(2);
    phone.show(false);
    expect(calls.length).toBe(2);
    // The desktop approved meanwhile.
    phone.sleep(600000);
    jest.advanceTimersByTime(60000);
    await flush();
    reply = ready;
    const before = calls.length;
    phone.show(true);
    expect(calls.length).toBe(before + 1);
    expect(calls.at(-1)!.seen).toBe(undefined);
    await flush();
    // Approved now. It can sleep through any timer, with a dead request.
    for (let i = 0; i < 3; i++) {
      jest.advanceTimersByTime(100);
      const held = calls.at(-1)!;
      expect(held.seen).toEqual(ready);
      phone.show(false);
      phone.sleep(86400000);
      jest.advanceTimersByTime(60000);
      await flush();
      const before = calls.length;
      phone.show(true);
      expect(held.signal.aborted).toBe(true);
      expect(calls.length).toBe(before + 1);
      await flush();
    }
    expect(messages).toEqual([]);
    link.stop();
    const after = calls.length;
    phone.show(true);
    expect(calls.length).toBe(after);
  } finally {
    link.stop();
    phone.restore();
    jest.useRealTimers();
  }
});

test('an idle desktop polls rarely until the scanner opens', async () => {
  jest.useFakeTimers();
  let polls = 0;
  let mode: Intent['mode'] = 'away';
  const link = watch<Status>(
    async () => {
      polls++;
      return ready;
    },
    () => {},
    () => {},
    () => (mode === 'away' ? 30000 : 0),
  );
  const pass = async (seconds: number) => {
    for (let i = 0; i < seconds * 10; i++) {
      jest.advanceTimersByTime(100);
      await flush();
    }
  };
  try {
    await pass(300);
    expect(polls < 13).toBe(true);
    const before = polls;
    mode = 'append';
    void link.refresh();
    expect(polls).toBe(before + 1);
    await pass(1);
    expect(polls > before + 5).toBe(true);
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

// The relay's rule (`AutoSwitch::change` in src/web/scan.rs) for two ends
// whose clocks have nothing in common. Times are the relay's.
function autoLink() {
  let state: Auto = {on: false, pause: null, at: 0};
  let latent: {since: number; pause: Auto['pause']} | undefined;
  const last = {desktop: 0, phone: 0};
  const ends = {desktop: new AutoSwitch(), phone: new AutoSwitch()};
  const offsets = {desktop: -5000, phone: 70000};
  type End = keyof typeof ends;
  function apply(end: End, changes: AutoChange[], clock: number) {
    for (const {id, on, pause, at: time} of changes) {
      if (id <= last[end]) continue;
      last[end] = id;
      const at = Math.min(time, Math.max(clock, state.at + 1));
      if (at < state.at || (at === state.at && !pause)) {
        if (on && latent && at > latent.since) {
          state = {...state, pause: latent.pause};
          latent = undefined;
        }
      } else if (pause && !state.on) {
        latent = {since: latent?.since ?? state.at, pause};
        state = {...state, at};
      } else {
        latent = undefined;
        state = {on, pause, at};
      }
    }
  }
  return {
    ends,
    set: (end: End, clock: number, on: boolean, pause?: Auto['pause']) =>
      ends[end].set(on, pause, clock + offsets[end]),
    apply,
    // A poll that takes `up` to reach the relay and `down` to return.
    poll(end: End, asked: number, up = 0, down = 0) {
      const {changes} = ends[end];
      apply(end, changes, asked + up);
      const reply = {auto: state, clock: asked + up};
      ends[end].receive(reply, changes, asked + offsets[end], asked + up + down + offsets[end]);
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
  apply('desktop', ends.desktop.changes, 1610);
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
  const {changes} = end;
  end.set(false, null, 20);
  end.receive({auto: {...off, on: true}, clock: 30}, changes, 29, 30);
  expect(end.state.on).toBe(false);
  expect(end.changes.map(({id}) => id)).toEqual([2]);
  end.receive({auto: off, clock: 40}, end.changes, 39, 40);
  expect(end.changes).toEqual([]);
});

test('the next scan starts with the switch off and without changes from the last', () => {
  const end = new AutoSwitch();
  end.receive({auto: {on: false, pause: null, at: 0}, clock: 10}, [], 9, 10);
  end.set(true, null, 20);
  end.enter(3);
  expect(end.state.on).toBe(false);
  expect(end.changes).toEqual([]);
  end.set(true, null, 30);
  end.enter(3);
  expect(end.changes.map(({round, on}) => [round, on])).toEqual([[3, true]]);
});

test('Auto says why it paused, whichever change reaches the relay first', () => {
  for (const order of [
    ['desktop', 'phone', 'desktop'],
    ['phone', 'desktop', 'phone'],
  ] as const) {
    const {set, poll, ends} = autoLink();
    poll('phone', 10);
    poll('desktop', 10);
    set('desktop', 20, true);
    // The phone takes a shot without an outline before it hears of that.
    set('phone', 30, false, 'outline');
    for (const [i, end] of order.entries()) poll(end, 40 + i);
    expect(ends.desktop.state).toEqual({on: false, pause: 'outline', at: 31});
    expect(ends.phone.state).toEqual(ends.desktop.state);
  }
  // A pause can also end an enable that never left this end.
  const {set, poll, ends} = autoLink();
  poll('desktop', 10);
  set('desktop', 20, true);
  set('desktop', 30, false, 'removed');
  expect(ends.desktop.state.pause).toBe('removed');
  poll('desktop', 40);
  poll('phone', 50);
  expect(ends.desktop.state.pause).toBe('removed');
  // Off already. A second problem changes nothing, a user's choice does.
  set('phone', 80, false, 'outline');
  poll('phone', 90);
  expect(ends.phone.state.pause).toBe('removed');
  set('phone', 110, true);
  poll('phone', 120);
  poll('desktop', 130);
  expect(ends.desktop.state).toEqual({on: true, pause: null, at: 110});
  // Nothing to explain if nobody had turned it on.
  set('phone', 200, false);
  poll('phone', 210);
  set('phone', 220, false, 'outline');
  poll('phone', 230);
  expect(ends.phone.state.pause).toBe(null);
});

test('a slow reply cannot make an earlier enable outrank a pause', () => {
  // Request and reply delays of the phone's polls, the last one slowest.
  for (const delays of [
    [[5, 5], [5, 700]],
    [[5, 5], [700, 5]],
    [[300, 5], [5, 700]],
    [[5, 700]],
    [[700, 5]],
  ]) {
    for (const order of [['desktop', 'phone'], ['phone', 'desktop']] as const) {
      const {set, poll, ends} = autoLink();
      poll('desktop', 100, 5, 5);
      delays.forEach(([up, down], i) => poll('phone', 200 + i * 800, up, down));
      set('desktop', 2000, true);
      set('phone', 2050, false, 'outline');
      for (const end of order) poll(end, 2100, 5, 5);
      for (const end of ['desktop', 'phone'] as const) poll(end, 2200, 5, 5);
      expect(ends.desktop.state).toEqual(ends.phone.state);
      expect([ends.desktop.state.on, ends.desktop.state.pause]).toEqual([false, 'outline']);
      // Whoever turns it on after seeing that gets their way.
      set('desktop', 2210, true);
      poll('desktop', 2215, 5, 5);
      expect(ends.desktop.state.on).toBe(true);
    }
  }
  // An enable only just before the pause on a slow connection both ways.
  const {set, poll, ends} = autoLink();
  poll('desktop', 100, 400, 400);
  poll('phone', 100, 400, 400);
  set('desktop', 2000, true);
  set('phone', 2001, false, 'outline');
  poll('phone', 2010, 400, 400);
  poll('desktop', 2010, 500, 400);
  expect(ends.desktop.state.on).toBe(false);
});

test('a clock that stood still corrects itself', () => {
  const end = new AutoSwitch();
  const auto = {on: false, pause: null, at: 0};
  end.receive({auto, clock: 1000}, [], 990, 1010);
  // The device slept for a minute, but its clock did not count that.
  end.receive({auto, clock: 61100}, [], 1090, 1110);
  end.set(false, 'outline', 1200);
  expect(end.changes[0].at).toBe(61211);
  end.set(true, null, 1300);
  expect(end.changes[0].at).toBe(61290);
});

// Run timers and the clock in small steps, with replies settling between.
async function simulate(run: (advance: (ms: number) => Promise<void>) => Promise<void>) {
  jest.useFakeTimers();
  const {now: real} = performance;
  let now = 0;
  performance.now = () => now;
  try {
    await run(async (ms) => {
      for (const end = now + ms; now < end; ) {
        now += 5;
        jest.advanceTimersByTime(5);
        for (let i = 0; i < 8; i++) await Promise.resolve();
      }
    });
  } finally {
    performance.now = real;
    jest.useRealTimers();
  }
}
const delay = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

test('guidance goes out twice a second at most, whichever poll takes it, and once', async () => {
  await simulate(async (advance) => {
    const sent: [time: number, hint: unknown, version?: number][] = [];
    const guidance = new GuidanceReport(() => poll());
    function poll(reply = true) {
      const report = guidance.take();
      if (report) sent.push([performance.now(), report.hint, report.version]);
      if (reply) guidance.done(report);
      return report;
    }
    guidance.report(1, 'still');
    await advance(5);
    expect(sent).toEqual([[5, 'still', 1]]);
    // Other polls can't take a hint early or repeat one with a reply.
    await advance(195);
    guidance.report(1, 'closer');
    poll();
    await advance(100);
    guidance.report(1, 'light');
    poll();
    expect(sent.length).toBe(1);
    await advance(205);
    expect(sent.slice(1)).toEqual([[505, 'light', 2]]);
    poll();
    await advance(50);
    poll();
    // One that flickers back is no news.
    guidance.report(1, 'still');
    await advance(100);
    guidance.report(1, 'light');
    await advance(1000);
    expect(sent.length).toBe(2);
    // Another poll takes a hint that is due, and the timer has none left.
    guidance.report(1, 'ready');
    expect(poll()?.hint).toBe('ready');
    await advance(1000);
    expect(sent.length).toBe(3);

    // Without a reply, the next poll repeats it. A newer hint waits for that.
    guidance.report(1, 'still');
    const lost = poll(false);
    guidance.report(1, 'glare');
    await advance(200);
    expect(poll(false)).toBe(lost);
    await advance(1000);
    expect(sent.length).toBe(5);
    const newer = poll(false)!;
    expect([newer.hint, newer.version]).toEqual(['glare', lost!.version + 1]);
    guidance.done(lost); // Too late to matter.
    expect(poll()).toBe(newer);
    expect(poll()).toBe(undefined);

    // The relay drops the hint with the camera version, so say it again.
    guidance.report(2, null);
    await advance(1000);
    expect(poll()).toBe(undefined);
    guidance.report(3, 'glare');
    await advance(5);
    expect(sent.at(-1)!.slice(1)).toEqual(['glare', newer.version + 1]);
    guidance.report(3, 'still');
    guidance.reset();
    await advance(1000);
    expect(poll()).toBe(undefined);
  });
});

test('constantly changing guidance neither starves the link nor falls behind', async () => {
  // Round trips on a fast and a slow connection. The relay holds a poll that
  // has seen its state for two seconds, and hints don't change that state.
  for (const trip of [0, 1200]) {
    await simulate(async (advance) => {
      let ended = '';
      let replies = 0;
      const arrived: string[] = [];
      const times: number[] = [];
      const guidance = new GuidanceReport(() => void link.refresh());
      const link = watch<Status>(
        async (signal, seen) => {
          const report = guidance.take();
          if (report) times.push(performance.now());
          if (trip) await delay(trip / 2);
          if (report) arrived.push(report.hint!);
          if (seen && !report) await delay(2000);
          if (trip) await delay(trip / 2);
          if (signal.aborted) throw new Error('aborted');
          replies++;
          guidance.done(report);
          return ready;
        },
        () => (ended = 'offline'),
        (message) => (ended = message),
      );
      try {
        for (let i = 0; i < 50; i++) {
          guidance.report(1, i % 2 ? 'edges' : 'still');
          await advance(760);
        }
        expect(ended).toBe('');
        expect(replies > 15).toBe(true);
        expect(arrived.length > 15).toBe(true);
        const gaps = times.slice(1).map((time, i) => time - times[i]);
        expect(Math.min(...gaps) >= 500).toBe(true);
      } finally {
        guidance.reset();
        link.stop();
      }
    });
  }
});
