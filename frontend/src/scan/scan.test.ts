import {expect, test} from 'bun:test';
import {constraints, cameraError, openCamera} from './camera';
import {insertPage, capture, type Page} from './pages';

test('use browser preference on desktop and prefer the rear camera on mobile', () => {
  expect(constraints('', 'Default', false)).toEqual({});
  expect(constraints('', 'Default', true)).toEqual({facingMode: {ideal: 'environment'}});
  expect(constraints('chosen', '720p', true)).toEqual({
    deviceId: {exact: 'chosen'},
    width: {ideal: 1280},
    height: {ideal: 720},
  });
  expect(constraints('', '4K', false).width).toEqual({ideal: 3840});
});

test('camera recovery instructions distinguish permission, missing device and busy camera', () => {
  expect(cameraError({name: 'NotAllowedError'}).includes('Allow')).toBe(true);
  expect(cameraError({name: 'NotFoundError'}).includes('Connect')).toBe(true);
  expect(cameraError({name: 'NotReadableError'}).includes('Close')).toBe(true);
});

function page(id: string, size = 1) {
  return {id, original: {size}} as Page;
}

test('append preserves order and identity and enforces both session limits', () => {
  const first = page('a');
  const pages = insertPage([first], page('b'));
  expect(pages[0]).toBe(first);
  expect(pages.map((p) => p.id)).toEqual(['a', 'b']);
  for (const [full, limit] of [
    [Array<Page>(100).fill(first), '100-page'],
    [[page('big', 128 * 1024 * 1024)], '128 MiB'],
  ] as const) {
    let message = '';
    try {
      insertPage([...full], first);
    } catch (error) {
      message = (error as Error).message;
    }
    expect(message.includes(limit)).toBe(true);
  }
});

test('portrait and landscape captures use intrinsic dimensions and independent edit state', async () => {
  const draws: unknown[] = [];
  const original = new Blob(['frame'], {type: 'image/jpeg'});
  const doc = {
    createElement: () => ({
      getContext: () => ({drawImage: (source: unknown) => draws.push(source)}),
      toDataURL: () => 'data:image/jpeg;base64,YQ==',
      toBlob: (done: (blob: Blob) => void) => done(original),
    }),
  };
  const video = {
    videoWidth: 720,
    videoHeight: 1280,
    readyState: 4,
    ownerDocument: doc,
  } as unknown as HTMLVideoElement;
  const a = await capture(video, (canvas) => {
    expect([canvas.width, canvas.height]).toEqual([720, 1280]);
    expect(draws[0]).toBe(video);
    return [
      {x: 10, y: 100},
      {x: 700, y: 70},
      {x: 680, y: 1190},
      {x: 20, y: 1200},
    ];
  });
  if (!a) throw new Error('Manual capture rejected');
  expect(a.edits.corners?.[0]).toEqual({x: 10, y: 100});
  const b = await capture({...video, videoWidth: 1280, videoHeight: 720} as HTMLVideoElement);
  if (!b) throw new Error('Manual capture rejected');
  expect(b.edits.corners).toBeNull();
  expect(a.original).toBe(original);
  expect(a.thumbnail).toBe('data:image/jpeg;base64,YQ==');
  expect([a.width, a.height, b.width, b.height]).toEqual([720, 1280, 1280, 720]);
  expect(a.id === b.id).toBe(false);
  a.edits.rotation = 90;
  expect(b.edits.rotation).toBe(0);
});

test('a missing saved camera falls back, and a late stream is stopped on exit', async () => {
  const requests: MediaStreamConstraints[] = [];
  let stopped = false;
  const media = {
    async getUserMedia(options: MediaStreamConstraints) {
      requests.push(options);
      if (requests.length === 1) throw new DOMException('gone', 'NotFoundError');
      return {
        getTracks: () => [
          {
            stop: () => {
              stopped = true;
            },
          },
        ],
      };
    },
  } as unknown as MediaDevices;
  const session = new AbortController();
  const result = openCamera(media, 'usb', 'Default', false, session.signal);
  await Promise.resolve();
  session.abort();
  expect(await result).toBe(undefined);
  expect(stopped).toBe(true);
  expect(requests).toEqual([
    {video: {deviceId: {exact: 'usb'}}, audio: false},
    {video: {}, audio: false},
  ]);
});

test('rejecting an automatic exposure skips both encodings and releases the canvas', async () => {
  let encodings = 0;
  const canvas = {
    width: 0,
    height: 0,
    getContext: () => ({drawImage() {}}),
    toDataURL: () => encodings++,
    toBlob: () => encodings++,
  };
  const video = {
    videoWidth: 3840,
    videoHeight: 2160,
    readyState: 4,
    ownerDocument: {createElement: () => canvas},
  } as unknown as HTMLVideoElement;
  expect(await capture(video, () => false)).toBeNull();
  expect(encodings).toBe(0);
  expect([canvas.width, canvas.height]).toEqual([0, 0]);
});

test('capture releases the full frame after canvas allocation or encoding fails', async () => {
  for (const failure of ['context', 'thumbnail', 'jpeg']) {
    let encoded = false;
    const frame = {
      width: 0,
      height: 0,
      getContext: () => (failure === 'context' ? null : {drawImage() {}}),
      toBlob: (done: BlobCallback) => {
        encoded = true;
        done(null);
      },
    };
    const thumbnail = {
      getContext: () => ({drawImage() {}}),
      toDataURL: () => (failure === 'thumbnail' ? 'data:,' : 'data:image/jpeg;base64,YQ=='),
    };
    const canvases = [frame, thumbnail];
    const video = {
      videoWidth: 3840,
      videoHeight: 2160,
      readyState: 4,
      ownerDocument: {createElement: () => canvases.shift()},
    } as unknown as HTMLVideoElement;
    const result = await capture(video).catch((error: Error) => error.message);
    expect(result).toBe('Capture failed. Try a lower resolution.');
    expect(canvases.length).toBe(failure === 'context' ? 1 : 0);
    expect(encoded).toBe(failure === 'jpeg');
    expect([frame.width, frame.height]).toEqual([0, 0]);
  }
});
