import {expect, jest, test} from 'bun:test';
import type {CameraState} from './link';
import {Cues, Sounds} from './sound';

function phone(version: number, state: CameraState, more = {}) {
  const camera = {version, state};
  return {connected: true, pending: null, capture: null, camera, ...more};
}

test('an accepted page sounds once and a declined one differs', () => {
  const cues = new Cues();
  cues.requested();
  expect(cues.status(phone(1, 'ready', {capture: 1}), 1)).toBe(undefined);
  expect(cues.status(phone(2, 'capturing'), 1)).toBe(undefined);
  expect(cues.status(phone(3, 'sending'), 1)).toBe(undefined);
  expect(cues.status(phone(3, 'sending', {pending: 1}), 1)).toBe(undefined);
  expect(cues.transfer(1, {seq: 1, accepted: true})).toBe('accepted');
  // The phone still reports the old shot, then may leave.
  expect(cues.status(phone(3, 'sending'), 2)).toBe(undefined);
  expect(cues.ended()).toBe(undefined);
  expect(cues.status(phone(4, 'ready'), 2)).toBe(undefined);
  expect(cues.transfer(2, {seq: 2, accepted: false})).toBe('failed');
});

test('retries of one page sound once, whichever end has to repeat the transfer', () => {
  const cues = new Cues();
  expect(cues.status(phone(3, 'retrying'), 1)).toBe('failed');
  expect(cues.status(phone(3, 'retrying'), 1)).toBe(undefined);
  expect(cues.transfer(1)).toBe(undefined);
  expect(cues.status({...phone(3, 'retrying'), connected: false}, 1)).toBe(undefined);
  expect(cues.transfer(1, {seq: 1, accepted: true})).toBe('accepted');
  // Neither a repeated nor a late report of that retry is about page 2.
  expect(cues.status(phone(3, 'retrying'), 2)).toBe(undefined);
  expect(cues.status(phone(4, 'retrying'), 2)).toBe(undefined);
  expect(cues.status(phone(5, 'capturing'), 2)).toBe(undefined);
  expect(cues.transfer(2, {seq: 1, accepted: true})).toBe('failed');
  expect(cues.transfer(2, {seq: 1, accepted: true})).toBe(undefined);
});

test('the next page can sound a retry of its own', () => {
  const cues = new Cues();
  cues.transfer(1, {seq: 1, accepted: true});
  expect(cues.status(phone(3, 'sending'), 2)).toBe(undefined);
  expect(cues.status(phone(4, 'ready'), 2)).toBe(undefined);
  expect(cues.status(phone(5, 'sending'), 2)).toBe(undefined);
  expect(cues.status(phone(6, 'retrying'), 2)).toBe('failed');
});

test('a new shot can fail again under the number of a cancelled or lost one', () => {
  const cues = new Cues();
  expect(cues.status(phone(3, 'retrying'), 1)).toBe('failed');
  cues.cancel();
  expect(cues.status(phone(6, 'retrying'), 1)).toBe('failed');
  // The phone starts the next shot by itself.
  expect(cues.status(phone(7, 'capturing'), 1)).toBe(undefined);
  expect(cues.status({...phone(7, 'capturing'), connected: false}, 1)).toBe('failed');
  expect(cues.status({...phone(7, 'capturing'), connected: false}, 1)).toBe(undefined);
  // The desktop requests one that never reaches the camera.
  cues.requested();
  expect(cues.status({...phone(8, 'ready'), connected: false}, 1)).toBe('failed');
});

test('failed, missed and lost shots sound, but cancelled ones and idle changes do not', () => {
  const cues = new Cues();
  expect(cues.status(phone(1, 'failed'), 1)).toBe('failed');
  expect(cues.status(phone(1, 'failed'), 1)).toBe(undefined);
  expect(cues.status(phone(2, 'capturing'), 1)).toBe(undefined);
  expect(cues.status(phone(3, 'failed'), 1)).toBe('failed');
  expect(cues.status(phone(4, 'ready'), 1, true)).toBe('failed');
  expect(cues.status(phone(5, 'paused'), 1)).toBe(undefined);
  expect(cues.status(phone(6, 'error'), 1)).toBe(undefined);
  expect(cues.status({...phone(6, 'error'), connected: false}, 1)).toBe(undefined);
  expect(cues.ended()).toBe(undefined);

  cues.status(phone(7, 'capturing'), 1);
  expect(cues.status(phone(8, 'paused'), 1)).toBe('failed');
  cues.status(phone(9, 'capturing'), 1);
  expect(cues.status({...phone(9, 'capturing'), connected: false}, 1)).toBe('failed');
  cues.requested();
  expect(cues.ended()).toBe('failed');
  expect(cues.ended()).toBe(undefined);
  cues.requested();
  cues.cancel();
  expect(cues.ended()).toBe(undefined);
});

// Records what would be played. Resuming waits for a gesture if blocked.
function fakeAudio(state = 'running') {
  const notes: number[] = [];
  let disconnected = 0;
  let resume = () => {};
  const param = {setValueAtTime() {}, linearRampToValueAtTime() {}};
  const node = {connect: (to: unknown) => to, disconnect: () => disconnected++};
  const context = {
    state,
    currentTime: 0,
    destination: {},
    resume: () =>
      new Promise<void>((resolve) => {
        resume = () => {
          context.state = 'running';
          resolve();
        };
      }),
    async close() {
      context.state = 'closed';
    },
    createGain: () => ({...node, gain: param}),
    createOscillator: () => {
      const frequency = {value: 0};
      return {...node, frequency, start: () => notes.push(frequency.value), stop() {}};
    },
  };
  return {
    context,
    notes,
    resume: () => resume(),
    disconnected: () => disconnected,
    create: () => context as unknown as AudioContext,
  };
}

test('acceptance rises, failure falls lower, and a new sound replaces the last', async () => {
  const audio = fakeAudio();
  const sounds = new Sounds(true, audio.create);
  await sounds.play('accepted');
  const [a, b] = audio.notes.splice(0);
  expect(b > a).toBe(true);
  expect(audio.disconnected()).toBe(0);
  await sounds.play('failed');
  const [c, d] = audio.notes;
  expect(d < c && c < a / 2).toBe(true);
  expect(audio.disconnected()).toBe(1);
  sounds.close();
  expect(audio.context.state).toBe('closed');
  await sounds.play('accepted');
  expect(audio.notes.length).toBe(2);
});

test('blocked audio drops stale sounds and works after a gesture', async () => {
  jest.useFakeTimers();
  try {
    const audio = fakeAudio('suspended');
    const sounds = new Sounds(true, audio.create);
    const blocked = sounds.play('accepted');
    jest.advanceTimersByTime(500);
    audio.resume();
    await blocked;
    expect(audio.notes).toEqual([]);
    await sounds.play('accepted');
    expect(audio.notes.length).toBe(2);
    sounds.close();
  } finally {
    jest.useRealTimers();
  }
});

test('a blocked sound cannot play through a context opened after switching off and on', async () => {
  const blocked = fakeAudio('suspended');
  const next = fakeAudio();
  const contexts = [blocked, next];
  const sounds = new Sounds(true, () => contexts.shift()!.create());
  const stale = sounds.play('failed');
  sounds.enable(false);
  sounds.enable(true);
  await sounds.unlock();
  blocked.resume();
  await stale;
  expect(blocked.notes).toEqual([]);
  expect(next.notes).toEqual([880, 1319]);
  expect(next.disconnected()).toBe(0);
  sounds.close();
});

test('switched off or unsupported audio stays silent', async () => {
  const audio = fakeAudio();
  let created = 0;
  const sounds = new Sounds(false, () => {
    created++;
    return audio.create();
  });
  await sounds.unlock();
  await sounds.play('failed');
  expect(created).toBe(0);
  sounds.enable(true);
  await sounds.unlock();
  expect(created).toBe(1);
  sounds.enable(false);
  expect(audio.context.state).toBe('closed');
  const missing = new Sounds(true, () => {
    throw new Error('No audio device');
  });
  await missing.play('accepted');
  missing.close();
  expect(audio.notes.length).toBe(2);
});
