import { expect, test } from 'bun:test';
import { mkdtempSync, readFileSync, rmSync, statSync, utimesSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { cachedAudio } from './audio';

test.skipIf(!Bun.which('ffmpeg'))('audio cache preserves FLAC credits and rebuilds missing clips', () => {
  const root = mkdtempSync(path.join(tmpdir(), 'castle-audio-'));
  try {
    const dir = path.join(root, 'audio');
    cachedAudio(dir);
    const files = [...new Bun.Glob('Users/sam/**/*').scanSync({ cwd: dir, onlyFiles: true })];
    expect(files).toHaveLength(7);
    const duet = path.join(dir, files.find(file => file.endsWith('02 Encre à flot.flac'))!);
    const bytes = readFileSync(duet);
    expect(bytes.includes('ARTIST=Rémi Pluvier')).toBe(true);
    expect(bytes.includes('COMMENT=Recorded at the paper lighthouse')).toBe(true);

    utimesSync(duet, 100, 100);
    cachedAudio(dir);
    expect(statSync(duet).mtimeMs).toBe(100000);
    rmSync(duet);
    cachedAudio(dir);
    expect(readFileSync(duet)).toEqual(bytes);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
