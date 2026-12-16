// Dev store only. The README video uploads the separate demo-samples tree.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { lstatSync, mkdirSync, readFileSync, renameSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { HOME } from './samples';

export const audioDir = path.resolve(import.meta.dir, '../../target/dev-audio');

const albums = [
  {
    artist: 'Éline Brumelune',
    album: 'Marées de papier',
    genre: 'Ambient',
    date: '2022-05-14',
    tracks: [
      { title: 'Phare plié' },
      { title: 'Encre à flot', extra: { GUESTS: 'Rémi Pluvier', REMARKS: 'Recorded at the paper lighthouse' } },
      { title: 'Le quai des lettres' },
    ],
    format: 'flac',
  },
  {
    artist: 'The Thimble Orbits',
    album: 'Pocket Orrery Club',
    genre: 'Electronic',
    date: '2018',
    tracks: [{ title: 'Brass Eclipse' }, { title: 'Button Moonrise' }, { title: 'Velvet Epicycle' }],
    format: 'mp3',
  },
];

type Clip = { file: string; tags: Record<string, string> };

const clips: Clip[] = albums.flatMap(({ artist, album, genre, date, tracks, format }) =>
  tracks.map((track, i): Clip => ({
    file: path.join(HOME, 'Music', artist, album, `0${i + 1} ${track.title}.${format}`),
    tags: {
      artist, album, genre, date,
      title: track.title,
      ...('extra' in track ? track.extra : {}),
      album_artist: artist,
      track: `${i + 1}/${tracks.length}`,
      disc: '1/1',
      composer: artist,
    },
  })),
);
clips.push({
  file: path.join(HOME, 'Recordings', 'Voice memo 2024-08-17.m4a'),
  tags: {},
});

function makeClip(file: string, tags: Clip['tags'], index: number) {
  mkdirSync(path.dirname(file), { recursive: true });
  const result = spawnSync('ffmpeg', [
    '-loglevel', 'error', '-f', 'lavfi', '-i', `sine=frequency=${220 + index * 55}:duration=3`,
    '-bitexact', ...Object.entries(tags).flatMap(([key, value]) => ['-metadata', `${key}=${value}`]),
    file,
  ], { stdio: 'inherit' });
  if (result.status !== 0) throw new Error(`Making ${file} requires a working ffmpeg`);

  // FFmpeg overwrites repeated keys and maps COMMENT to DESCRIPTION.
  // Rename equal-length Vorbis fields in place to preserve block sizes.
  if (tags.GUESTS) {
    const bytes = readFileSync(file);
    for (const [from, to] of [['GUESTS', 'ARTIST'], ['REMARKS', 'COMMENT']]) {
      const offset = bytes.indexOf(`${from}=${tags[from]}`);
      if (offset < 0) throw new Error(`Missing FLAC field ${from}`);
      bytes.write(to, offset);
    }
    writeFileSync(file, bytes);
  }
  const modified = new Date('2024-08-19T12:00:00Z');
  utimesSync(file, modified, modified);
}

// Bump the version when makeClip changes how it encodes the same inputs.
function manifest(dir: string) {
  const hashes = clips.map(({ file }) =>
    createHash('sha256').update(readFileSync(path.join(dir, file))).digest('hex'),
  );
  return JSON.stringify({ version: 1, clips, hashes });
}

export function cachedAudio(dir = audioDir) {
  const files = clips.map(({ file }) => path.join(dir, file));
  const list = path.join(dir, 'clips.json');
  if (
    !process.env.READMEVIDEO_FRESH &&
    lstatSync(list, { throwIfNoEntry: false })?.isFile() &&
    files.every(file => lstatSync(file, { throwIfNoEntry: false })?.isFile()) &&
    readFileSync(list, 'utf8') === manifest(dir)
  ) return files;

  const tmp = dir + '.tmp';
  rmSync(tmp, { recursive: true, force: true });
  clips.forEach(({ file, tags }, i) => makeClip(path.join(tmp, file), tags, i));
  writeFileSync(path.join(tmp, 'clips.json'), manifest(tmp));
  rmSync(dir, { recursive: true, force: true });
  renameSync(tmp, dir);
  return files;
}
