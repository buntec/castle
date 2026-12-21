import {expect, test} from 'bun:test';
import {frame} from './geometry';
import type {Page} from './pages';
import {newSecret, scanKey, seal, unseal} from './transfer';

function synthetic(width = 800, height = 1200): Page {
  // Only the header is needed for the bounds check before browser decode.
  const data = new Uint8Array([
    0xff,
    0xd8,
    0xff,
    0xe0,
    0,
    4,
    0,
    0,
    0xff,
    0xc0,
    0,
    17,
    8,
    height >> 8,
    height,
    width >> 8,
    width,
    3,
    1,
    0x22,
    0,
    2,
    0x11,
    1,
    3,
    0x11,
    1,
    0xff,
    0xda,
  ]);
  const corners = frame({width, height});
  return {
    id: 'phone',
    width,
    height,
    thumbnail: 'local only',
    original: new Blob([data], {type: 'image/jpeg'}),
    detectedCorners: corners,
    edits: {rotation: 90, brightness: 20, contrast: 40, preset: 'colour', corners},
  };
}

test('pairing sends only the original and outline bound to this scan, capture mode and receipt', async () => {
  const key = await scanKey(newSecret());
  const page = synthetic();
  const data = (await seal(page, key, 2, 3)).buffer;
  const result = await unseal(data, key, 2, 3);
  expect(result).toEqual({
    width: 800,
    height: 1200,
    original: page.original,
    corners: page.detectedCorners!,
  });
  expect(await result.original.arrayBuffer()).toEqual(await page.original.arrayBuffer());
  await expect(unseal(data, key, 1, 3)).rejects.toThrow();
  await expect(unseal(data, key, 2, 4)).rejects.toThrow();
  await expect(unseal(data, await scanKey(newSecret()), 2, 3)).rejects.toThrow();
  new Uint8Array(data)[20] ^= 1;
  await expect(unseal(data, key, 2, 3)).rejects.toThrow();
});

test('validate the phone frame before decoding and ignore an invalid crop', async () => {
  const key = await scanKey(newSecret());
  async function receive(page: Page) {
    return unseal((await seal(page, key, 1, 1)).buffer, key, 1, 1);
  }
  await expect(receive(synthetic(5000, 4000))).rejects.toThrow();
  await expect(
    receive({...synthetic(), original: new Blob(['bad'], {type: 'image/jpeg'})}),
  ).rejects.toThrow();
  expect((await receive({...synthetic(), detectedCorners: null})).corners).toBeNull();
  expect(
    (await receive({...synthetic(), detectedCorners: frame({width: 2000, height: 2000})})).corners,
  ).toBeNull();
});

test('only ordinary three-component JPEGs with no EXIF transform can become originals', async () => {
  const key = await scanKey(newSecret());
  const page = synthetic();
  async function receive(original: Blob) {
    return unseal((await seal({...page, original}, key, 1, 1)).buffer, key, 1, 1);
  }
  const type = {type: 'image/jpeg'};
  const gray = new Uint8Array(await page.original.arrayBuffer());
  gray[17] = 1;
  await expect(receive(new Blob([gray], type))).rejects.toThrow();
  function oriented(value: number) {
    // APP1 containing a big-endian TIFF directory with one Orientation tag.
    const metadata = new Uint8Array([
      255,
      225,
      0,
      34,
      69,
      120,
      105,
      102,
      0,
      0,
      77,
      77,
      0,
      42,
      0,
      0,
      0,
      8,
      0,
      1,
      1,
      18,
      0,
      3,
      0,
      0,
      0,
      1,
      0,
      value,
      0,
      0,
      0,
      0,
      0,
      0,
    ]);
    return new Blob([page.original.slice(0, 2), metadata, page.original.slice(2)], type);
  }
  expect((await receive(oriented(1))).width).toBe(800);
  await expect(receive(oriented(3))).rejects.toThrow();
});
