// SPDX-License-Identifier: AGPL-3.0-or-later
import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  POINT_WORDS,
  REPLAY_HEADER_WORDS,
  TRACK_WORDS,
  buildReplay,
  clockText,
  pathUntil,
  decodeReplay,
  placeOf,
  play,
  sceneOf,
  seek,
  startState,
  trackLabel,
  trackPath,
} from './replay.js';

/** A replay answer of `tracks`, each { key, appearance, points: [[ms, x, y, z], ...] }. */
function answer(tracks) {
  const points = tracks.flatMap((track) => track.points);
  const words = REPLAY_HEADER_WORDS + tracks.length * TRACK_WORDS + points.length * POINT_WORDS;
  const buffer = new ArrayBuffer(words * 4);
  const view = new DataView(buffer);
  let at = 0;
  const put = (value) => { view.setUint32(at, value, true); at += 4; };
  const putFloat = (value) => { view.setFloat32(at, value, true); at += 4; };
  put(tracks.length);
  put(points.length);
  for (const track of tracks) {
    put(Number(BigInt(track.key) % 2n ** 32n));
    put(Number(BigInt(track.key) / 2n ** 32n));
    put(track.appearance);
    put(track.points.length);
  }
  for (const [ms, x, y, z] of points) {
    put(ms);
    putFloat(x);
    putFloat(y);
    putFloat(z);
  }
  return buffer;
}

/** A made-up session: the player walks east; thing 1 comes and goes; thing 2 comes late. */
const SESSION = [
  { key: '0', appearance: 0, points: [[0, 0, 0, 0], [1000, 10, 0, 0], [2000, 20, 0, 0], [9000, 90, 0, 0]] },
  { key: String(2n ** 40n + 5n), appearance: 1, points: [[500, 5, 5, 1], [1500, 5, 15, 1], [2500, 5, 25, 1]] },
  { key: '7', appearance: 0, points: [[4000, 40, 40, 2], [6000, 60, 40, 2]] },
];

test('the answer is read back with its keys and points', () => {
  const decoded = decodeReplay(answer(SESSION));
  assert.equal(decoded.tracks.length, 3);
  assert.equal(decoded.tracks[1].key, String(2n ** 40n + 5n));
  assert.deepEqual(decoded.tracks.map((track) => [track.offset, track.count]), [[0, 4], [4, 3], [7, 2]]);
  assert.equal(decoded.times[5], 1500);
  assert.equal(decoded.places[5 * 3 + 1], 15);
});

test('an answer of the wrong length is refused', () => {
  const bytes = answer(SESSION);
  assert.throws(() => decodeReplay(bytes.slice(0, bytes.byteLength - 4)));
});

test('a seek gives the same tracks and points as a play to the same time', () => {
  for (const gapMs of [1000, 3000]) {
    const replay = buildReplay(decodeReplay(answer(SESSION)), gapMs);
    for (let time = 0; time <= 9500; time += 250) {
      let played = startState();
      for (let step = 0; step <= time; step += 100) played = play(replay, played, step);
      played = play(replay, played, time);
      assert.deepEqual([...seek(replay, time).tracks].sort(), [...played.tracks].sort(), `${gapMs} ms gap, ${time} ms`);
    }
  }
});

test('a track is present from its first point to its last', () => {
  const replay = buildReplay(decodeReplay(answer(SESSION)), 1000);
  assert.deepEqual([...seek(replay, 499).tracks.keys()].sort(), [0]);
  assert.deepEqual([...seek(replay, 2500).tracks.keys()].sort(), [0, 1]);
  assert.deepEqual([...seek(replay, 2501).tracks.keys()].sort(), [0]);
  assert.deepEqual([...seek(replay, 5000).tracks.keys()].sort(), [0, 2]);
});

test('playing back in time seeks', () => {
  const replay = buildReplay(decodeReplay(answer(SESSION)), 1000);
  const state = play(replay, startState(), 6000);
  assert.deepEqual([...play(replay, state, 1000).tracks.keys()].sort(), [0, 1]);
});

test('a place is between the last point and the next one', () => {
  const replay = buildReplay(decodeReplay(answer(SESSION)), 1000);
  assert.deepEqual(placeOf(replay, 0, 1, 1500), { x: 15, y: 0, z: 0 });
  assert.deepEqual(placeOf(replay, 0, 3, 9500), { x: 90, y: 0, z: 0 });
});

test('the scene names the player and numbers the rest, no names', () => {
  const replay = buildReplay(decodeReplay(answer(SESSION)), 1000);
  const scene = sceneOf(replay, seek(replay, 1000));
  assert.deepEqual(scene.map((entity) => [entity.label, entity.kind]).sort(), [['player 1', 'player'], ['thing 1', 'thing']]);
  assert.equal(trackLabel(2), 'thing 2');
});

test('times read as minutes and seconds', () => {
  assert.equal(clockText(0), '0:00');
  assert.equal(clockText(61_500), '1:01');
  assert.equal(clockText(3_725_000), '62:05');
});

test('a map path skips points closer than the step and is cut at a time', () => {
  const replay = buildReplay(decodeReplay(answer([
    { key: '0', appearance: 0, points: [[0, 0, 0, 0], [100, 0.5, 0, 0], [200, 3, 0, 0], [300, 3, 1, 0], [400, 6, 0, 0]] },
  ])), 1000);
  const path = trackPath(replay, 0, 2);
  assert.deepEqual(path.times, [0, 200, 400]);
  assert.deepEqual(pathUntil(path, 399), [{ x: 0, y: 0 }, { x: 3, y: 0 }]);
  assert.deepEqual(pathUntil(path, -1), []);
});
