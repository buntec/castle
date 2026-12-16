import { expect, test } from 'bun:test';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { storeExists } from './seed';

test('only a supported store marker makes seeding a no-op', () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'castle-seed-'));
  try {
    expect(storeExists(dir)).toBe(false);
    writeFileSync(path.join(dir, 'other'), 'keep');
    expect(() => storeExists(dir)).toThrow('non-empty');
    const marker = path.join(dir, 'castle-store.json');
    for (const text of ['invalid', '{"castle_store_format":2}', '{"castle_store_format":1,"castle_store_format":1}']) {
      writeFileSync(marker, text);
      expect(() => storeExists(dir)).toThrow('marker');
      expect(readFileSync(marker, 'utf8')).toBe(text);
    }
    for (const text of ['{"castle_store_format": 1}\n', '{"castle_store":1}', '{"castle_store":2}']) {
      writeFileSync(marker, text);
      expect(storeExists(dir)).toBe(true);
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
