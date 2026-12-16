import {expect, test} from 'bun:test';
import {audioDetails, takenAt, takenLabel, unixDate} from './format';

test('unixDate is local time shaped like takenAt', () => {
  const seconds = new Date(2019, 5, 4, 9, 5, 7).getTime() / 1000;
  expect(unixDate(seconds)).toBe('2019-06-04 09:05:07');
  expect(unixDate(seconds)).toBe(takenAt('2019-06-04T09:05:07'));
});

test('unixDate shows years before 0 with a sign, and times a Date cannot hold as they are', () => {
  const seconds = new Date(-2, 11, 17, 14, 47, 28).setFullYear(-2) / 1000;
  expect(unixDate(seconds)).toBe('-0002-12-17 14:47:28');
  expect(unixDate(9_000_000_000_000)).toBe('9000000000000 (unix)');
});

test('documents and audio have a date, a photo or video a capture time', () => {
  expect(takenLabel('document')).toBe('Date');
  expect(takenLabel('audio')).toBe('Date');
  expect(takenLabel('image')).toBe('Taken');
  expect(takenLabel('video')).toBe('Taken');
});

const untagged = {
  title: null,
  artists: [],
  album: null,
  album_artist: null,
  track: null,
  track_total: null,
  disc: null,
  disc_total: null,
  released: null,
  genres: [],
  composers: [],
  comment: null,
  duration_ms: 65090,
};

test('audio details show ordered credits, positions and duration including hours', () => {
  expect(audioDetails({
    title: 'Blue Arc',
    artists: ['Sage, Reed', 'Robin'],
    album: 'Sun & Sky',
    album_artist: 'Solar Band',
    track: 3,
    track_total: 12,
    disc: 1,
    disc_total: 2,
    released: '2020-07-01',
    genres: ['Jazz', 'Folk'],
    composers: ['Orion', 'Robin'],
    comment: 'Live take',
    duration_ms: 3723000,
  })).toEqual([
    ['Title', 'Blue Arc'],
    ['Artists', 'Sage, Reed; Robin'],
    ['Album', 'Sun & Sky'],
    ['Album artist', 'Solar Band'],
    ['Track', '3 of 12'],
    ['Disc', '1 of 2'],
    ['Released', '2020-07-01'],
    ['Genres', 'Jazz, Folk'],
    ['Composers', 'Orion; Robin'],
    ['Comment', 'Live take'],
    ['Duration', '1:02:03'],
  ]);
});

test('audio details use singular labels for one artist, genre or composer', () => {
  const audio = {...untagged, artists: ['Robin'], genres: ['Jazz'], composers: ['Orion']};
  expect(audioDetails(audio)).toEqual([
    ['Artist', 'Robin'],
    ['Genre', 'Jazz'],
    ['Composer', 'Orion'],
    ['Duration', '1:05'],
  ]);
});

test('partial audio details keep release precision and independent numbers and totals', () => {
  expect(audioDetails({...untagged, track: 4, disc_total: 2, released: '2018-05', duration_ms: null}))
    .toEqual([['Track', '4'], ['Disc total', '2'], ['Released', '2018-05']]);
});

test('short audio clips keep a nonzero duration below one second', () => {
  expect(audioDetails({...untagged, duration_ms: 375})).toEqual([['Duration', '375 ms']]);
  expect(audioDetails({...untagged, duration_ms: 1000})).toEqual([['Duration', '0:01']]);
});

test('untagged audio can have just a duration or no details', () => {
  expect(audioDetails(untagged)).toEqual([['Duration', '1:05']]);
  expect(audioDetails(null)).toEqual([]);
});
