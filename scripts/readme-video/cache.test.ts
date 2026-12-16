import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { readSamples } from './cache';

test('a cache hit requires the manifest and every sample in this checkout', () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'castle-cache-'));
  try {
    const file = path.join(dir, 'Users/sam/example.txt');
    mkdirSync(path.dirname(file), { recursive: true });
    writeFileSync(file, 'example');
    expect(readSamples(dir)).toBeUndefined();
    const sample = { file: '/old/checkout/example.txt', path: '/Users/sam/example.txt', modified: 0 };
    writeFileSync(path.join(dir, 'samples.json'), JSON.stringify([sample]));
    expect(readSamples(dir)).toEqual([{ ...sample, file }]);
    rmSync(file);
    expect(readSamples(dir)).toBeUndefined();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
