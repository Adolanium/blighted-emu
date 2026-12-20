// SPDX-License-Identifier: AGPL-3.0-or-later
// The replay of a capture session: reads the binary answer of /api/captures/{slot}/replay and
// rebuilds which tracks are present, and where, at any time. A seek starts from the nearest
// keyframe (a saved state every KEYFRAME_GAP_MS) and walks forward; a play walks forward from the
// last state. Both use the same walk, so a seek to T gives the same state as a play to T.

/** Words before the track table, of one track row and of one point (the route's layout). */
export const REPLAY_HEADER_WORDS = 2;
export const TRACK_WORDS = 4;
export const POINT_WORDS = 4;
const WORD_BYTES = 4;
const KEY_HALF = 2n ** 32n;

/**
 * Milliseconds between keyframes. Measured on the largest retail capture (3 h, 248 tracks with
 * places, 541,678 points), 2,000 random seeks each: 10 s took 0.001 ms a seek on average and
 * about 0.25 MB; 60 s took 0.002 ms and under 0.1 MB. Both are far under a frame; 10 s is picked
 * for the faster seek.
 */
export const KEYFRAME_GAP_MS = 10_000;

/** The play speeds of the timeline. */
export const PLAY_SPEEDS = Object.freeze([1, 3, 7, 12, 20]);

/**
 * The tracks of a replay answer. Track 0 is the recording player. Each track has its key (a
 * decimal string), appearance, the offset of its first point and its point count; `times` (ms
 * after the session start) and `places` (x, y, z per point) hold every point.
 */
export function decodeReplay(buffer) {
  const words = new Uint32Array(buffer);
  const floats = new Float32Array(buffer);
  const [trackCount, pointCount] = words;
  const tracks = [];
  let offset = 0;
  for (let row = 0; row < trackCount; row += 1) {
    const at = REPLAY_HEADER_WORDS + row * TRACK_WORDS;
    const key = (BigInt(words[at + 1]) * KEY_HALF + BigInt(words[at])).toString();
    tracks.push({ key, appearance: words[at + 2], offset, count: words[at + 3] });
    offset += words[at + 3];
  }
  const pointsAt = REPLAY_HEADER_WORDS + trackCount * TRACK_WORDS;
  const times = new Uint32Array(pointCount);
  const places = new Float32Array(pointCount * 3);
  for (let point = 0; point < pointCount; point += 1) {
    const at = pointsAt + point * POINT_WORDS;
    times[point] = words[at];
    places[point * 3] = floats[at + 1];
    places[point * 3 + 1] = floats[at + 2];
    places[point * 3 + 2] = floats[at + 3];
  }
  if (buffer.byteLength !== (pointsAt + pointCount * POINT_WORDS) * WORD_BYTES) {
    throw new Error('The replay answer has the wrong length.');
  }
  return { tracks, times, places };
}

const firstTime = (replay, track) => replay.times[replay.tracks[track].offset];
const lastTime = (replay, track) => {
  const { offset, count } = replay.tracks[track];
  return replay.times[offset + count - 1];
};

/**
 * Walks `state` (a Map of track to the index of its last point at or before `fromMs`) forward
 * to `toMs`: tracks that start after `fromMs` and by `toMs` come in, every point up to `toMs` is
 * taken, and tracks that ended before `toMs` go.
 */
function walk(replay, state, fromMs, toMs) {
  const { starts } = replay;
  let low = 0;
  let high = starts.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (firstTime(replay, starts[middle]) <= fromMs) low = middle + 1;
    else high = middle;
  }
  for (let at = low; at < starts.length && firstTime(replay, starts[at]) <= toMs; at += 1) {
    state.set(starts[at], 0);
  }
  for (const [track, cursor] of state) {
    if (lastTime(replay, track) < toMs) {
      state.delete(track);
      continue;
    }
    const { offset, count } = replay.tracks[track];
    let next = cursor;
    while (next + 1 < count && replay.times[offset + next + 1] <= toMs) next += 1;
    if (next !== cursor) state.set(track, next);
  }
}

/**
 * The replay with its keyframes: the tracks with points, sorted by start, and the state at
 * every `gapMs` from the start to the last point.
 */
export function buildReplay(decoded, gapMs = KEYFRAME_GAP_MS) {
  const replay = { ...decoded, gapMs, keyframes: [] };
  replay.starts = decoded.tracks
    .map((track, index) => index)
    .filter((index) => decoded.tracks[index].count > 0)
    .sort((left, right) => firstTime(replay, left) - firstTime(replay, right));
  const end = replay.starts.reduce((latest, track) => Math.max(latest, lastTime(replay, track)), 0);
  replay.endMs = end;
  const state = new Map();
  let from = -1;
  for (let time = 0; time <= end; time += gapMs) {
    walk(replay, state, from, time);
    replay.keyframes.push(new Map(state));
    from = time;
  }
  return replay;
}

/** A fresh state at the start of `replay`: nothing present yet. */
export function startState() {
  return { atMs: -1, tracks: new Map() };
}

/** The state of `replay` at `timeMs`, rebuilt from the nearest keyframe at or before it. */
export function seek(replay, timeMs) {
  const time = Math.max(0, timeMs);
  const index = Math.min(Math.floor(time / replay.gapMs), replay.keyframes.length - 1);
  const state = { atMs: index * replay.gapMs, tracks: new Map(replay.keyframes[index]) };
  return play(replay, state, time);
}

/** `state` played forward to `timeMs`; a time before the state's is a seek. */
export function play(replay, state, timeMs) {
  if (timeMs < state.atMs) return seek(replay, timeMs);
  walk(replay, state.tracks, state.atMs, timeMs);
  state.atMs = timeMs;
  return state;
}

/** The place of `track` at `timeMs`, between its last point and the next one. */
export function placeOf(replay, track, cursor, timeMs) {
  const { offset, count } = replay.tracks[track];
  const at = offset + cursor;
  const { times, places } = replay;
  const here = { x: places[at * 3], y: places[at * 3 + 1], z: places[at * 3 + 2] };
  if (cursor + 1 >= count) return here;
  const share = (timeMs - times[at]) / (times[at + 1] - times[at]);
  return {
    x: here.x + (places[at * 3 + 3] - here.x) * share,
    y: here.y + (places[at * 3 + 4] - here.y) * share,
    z: here.z + (places[at * 3 + 5] - here.z) * share,
  };
}

/** Map paths keep a point only this far, in metres, from the last kept one (our choice: a
 * standing player sends many points at one place, and fewer points keep the map smooth). */
export const PATH_STEP_M = 2;

/** The map path of `track`: its points at least `stepM` apart (the first always), with times. */
export function trackPath(replay, track, stepM = PATH_STEP_M) {
  const { offset, count } = replay.tracks[track];
  const path = { times: [], points: [] };
  let last = null;
  for (let at = offset; at < offset + count; at += 1) {
    const point = { x: replay.places[at * 3], y: replay.places[at * 3 + 1] };
    if (last && Math.hypot(point.x - last.x, point.y - last.y) < stepM) continue;
    path.times.push(replay.times[at]);
    path.points.push(point);
    last = point;
  }
  return path;
}

/** The points of `path` up to `timeMs`. */
export function pathUntil(path, timeMs) {
  let low = 0;
  let high = path.times.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (path.times[middle] <= timeMs) low = middle + 1;
    else high = middle;
  }
  return path.points.slice(0, low);
}

/** The label of a track: the recording player is player 1; the others are numbered things. */
export function trackLabel(track) {
  return track === 0 ? 'player 1' : `thing ${track}`;
}

/** What the 3D view shows of `state`: each present track with its place and label. */
export function sceneOf(replay, state) {
  const entities = [];
  for (const [track, cursor] of state.tracks) {
    entities.push({
      entity: track,
      kind: track === 0 ? 'player' : 'thing',
      label: trackLabel(track),
      ...placeOf(replay, track, cursor, state.atMs),
    });
  }
  return entities;
}

/** Text of a time in the session: minutes and seconds after its start. */
export function clockText(ms) {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
}
