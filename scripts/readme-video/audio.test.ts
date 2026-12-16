import { expect, test } from 'bun:test';
import { mkdtempSync, readFileSync, rmSync, statSync, utimesSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { cachedAudio } from './audio';

test.skipIf(!Bun.which('ffmpeg'))('audio cache preserves FLAC credits and refreshes stale or missing clips', () => {
  const root = mkdtempSync(path.join(tmpdir(), 'castle-audio-'));
  const fresh = process.env.READMEVIDEO_FRESH;
  try {
    delete process.env.READMEVIDEO_FRESH;
    const dir = path.join(root, 'audio');
    const generated = cachedAudio(dir);
    const files = [...new Bun.Glob('Users/sam/**/*').scanSync({ cwd: dir, onlyFiles: true })];
    expect(files).toHaveLength(7);
    expect(generated.toSorted()).toEqual(files.map(file => path.join(dir, file)).sort());
    writeFileSync(path.join(dir, 'Users/sam/notes.txt'), 'unrelated');
    expect(cachedAudio(dir)).toEqual(generated);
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

    // An interrupted copy can leave every path present but lose the tags.
    writeFileSync(duet, bytes.subarray(0, 120));
    cachedAudio(dir);
    expect(readFileSync(duet)).toEqual(bytes);

    const list = path.join(dir, 'clips.json');
    const manifest = readFileSync(list, 'utf8');
    const stale = JSON.parse(manifest);
    stale.clips[0].tags.genre = 'Old genre';
    writeFileSync(list, JSON.stringify(stale));
    utimesSync(duet, 100, 100);
    cachedAudio(dir);
    expect(readFileSync(list, 'utf8')).toBe(manifest);
    expect(statSync(duet).mtimeMs).not.toBe(100000);

    utimesSync(duet, 100, 100);
    process.env.READMEVIDEO_FRESH = '1';
    cachedAudio(dir);
    expect(statSync(duet).mtimeMs).not.toBe(100000);
  } finally {
    if (fresh === undefined) delete process.env.READMEVIDEO_FRESH;
    else process.env.READMEVIDEO_FRESH = fresh;
    rmSync(root, { recursive: true, force: true });
  }
});
