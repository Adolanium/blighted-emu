// SPDX-License-Identifier: AGPL-3.0-or-later
// The capture viewer page (admin tools spec section 4.5): the recordings, a replay of one on the
// map or in 3D with a timeline, and its messages, linked to the timeline both ways.

import { hexRows } from './hex.js';
import { WorldMap } from './map.js';
import { SERIES, SIGNAL } from './palette.js';
import { openOutcome } from './slots.js';
import { factElements } from './tiles.js';
import {
  PLAY_SPEEDS,
  buildReplay,
  clockText,
  decodeReplay,
  pathUntil,
  play,
  sceneOf,
  seek,
  startState,
  trackLabel,
  trackPath,
} from './replay.js';
import { boxAround } from './view.js';
import {
  directionText,
  formatBytes,
  formatRate,
  largest,
  ratioText,
  sortRows,
} from './tables.js';

const ADMIN_HEADERS = { 'X-Blighted-Admin': '1', 'Content-Type': 'application/json' };
const POLL_MS = 500;
const SEARCH_DELAY_MS = 200;
const MESSAGES_PAGE = 300;
const PLAYER_TRACK = 0;
const PLAYER_COLOUR = SIGNAL.YELLOW;
/** Track colours: the series without yellow, which is the player's. */
const TRACK_COLOURS = SERIES.filter((colour) => colour !== PLAYER_COLOUR);
const SELECTED_COLOUR = SIGNAL.WHITE;
const FIT_MARGIN_M = 50;
/** The message list is read again when the replay moved this far from its last read, in ms. */
const MESSAGES_REFRESH_MS = 1000;
/** The message list starts this long before the replay time, in ms. */
const MESSAGES_BEFORE_MS = 1000;
const MS_PER_SECOND = 1000;
const NO_SESSION_LINE = 'Pick a recording on the left to watch it again.';
const READY_LINE = 'Press Play, or drag the time bar. Click a message below to jump to it.';

const $ = (id) => document.getElementById(id);
const api = (path) => fetch(path).then((response) => {
  if (!response.ok) {
    throw new Error(`${path}: ${response.status}`);
  }
  return response.json();
});

const page = {
  map: null,
  sessions: [],
  summary: null,
  types: [],
  typeSort: { column: 'count', descending: true },
  replay: null,
  state: null,
  playing: false,
  speed: PLAY_SPEEDS[0],
  paths: new Map(),
  selected: null,
  view3d: null,
  showing3d: false,
  messages: [],
  messagesAtMs: null,
  messagesLoading: false,
  bytes: null,
};

function cell(row, text, className) {
  const element = document.createElement(row.parentElement?.tagName === 'THEAD' ? 'th' : 'td');
  element.textContent = text;
  if (className) {
    element.className = className;
  }
  row.append(element);
  return element;
}

/** Fills a table: columns [{ key, label, format, numeric }], rows of objects; returns the rows. */
function fillTable(table, columns, rows, onRow, sort, emptyText = 'Nothing here.') {
  table.replaceChildren();
  const head = table.createTHead().insertRow();
  for (const column of columns) {
    const th = cell(head, column.label, column.numeric ? 'num' : '');
    if (sort) {
      th.classList.add('sortable');
      if (sort.state.column === column.key) {
        th.dataset.sorted = sort.state.descending ? 'down' : 'up';
      }
      th.addEventListener('click', () => sort.change(column.key));
    }
  }
  const body = table.createTBody();
  const made = [];
  if (rows.length === 0) {
    const row = body.insertRow();
    row.className = 'empty';
    cell(row, emptyText).colSpan = columns.length;
  }
  for (const item of rows) {
    const row = body.insertRow();
    for (const column of columns) {
      const value = item[column.key];
      cell(row, column.format ? column.format(value, item) : String(value ?? '—'), column.numeric ? 'num' : '');
    }
    if (onRow) {
      row.classList.add('clickable');
      row.addEventListener('click', () => onRow(item, row));
    }
    made.push(row);
  }
  return made;
}

/** Text of a session time (Unix ms) as minutes and seconds after the start. */
function timeText(ms) {
  return page.summary ? clockText(ms - page.summary.first_ms) : '—';
}

// Sessions -------------------------------------------------------------------------------------

async function loadSessions() {
  const query = encodeURIComponent($('search').value);
  const nonRetail = $('non-retail').checked ? '&non_retail=true' : '';
  page.sessions = await api(`/api/captures/sessions?q=${query}${nonRetail}`);
  const list = $('sessions');
  list.replaceChildren();
  if (page.sessions.length === 0) {
    const item = document.createElement('li');
    item.className = 'muted';
    item.textContent = 'No recording matches. Clear the search, or pick a captures folder on the Settings page.';
    list.append(item);
  }
  for (const session of page.sessions) {
    const item = document.createElement('li');
    item.className = 'clickable';
    const title = document.createElement('strong');
    title.textContent = session.post_title ?? session.name ?? session.id;
    const facts = document.createElement('span');
    facts.className = 'muted';
    facts.textContent = `${session.id} · ${formatBytes(session.bytes)}`;
    item.append(title, facts);
    if (!session.retail) {
      const tag = document.createElement('span');
      tag.className = 'tag';
      tag.textContent = 'not retail';
      title.append(tag);
    }
    item.addEventListener('click', () => openSession(session));
    list.append(item);
  }
  const ids = $('compare-ids');
  ids.replaceChildren(...page.sessions.map((session) => {
    const option = document.createElement('option');
    option.value = session.id;
    return option;
  }));
}

async function openSlot(id, slot) {
  const response = await fetch('/api/captures/open', {
    method: 'POST',
    headers: ADMIN_HEADERS,
    body: JSON.stringify({ id, slot }),
  });
  if (!response.ok) {
    throw new Error(`open: ${response.status}`);
  }
  for (;;) {
    const state = await api(`/api/captures/${slot}/state`);
    const outcome = openOutcome(state, id);
    if (outcome !== 'wait') {
      return { ...state, replaced: outcome === 'replaced' };
    }
    await new Promise((resolve) => setTimeout(resolve, POLL_MS));
  }
}

async function openSession(session) {
  pause();
  $('session-title').textContent = `Reading ${session.id}`;
  $('page-line').textContent = 'Reading the recording. A large one takes a few seconds.';
  const state = await openSlot(session.id, 'main');
  if (state.replaced) {
    // A later click opened another session; that open shows it.
    return;
  }
  if (state.state !== 'ready') {
    $('session-title').textContent = `${session.id}: ${state.error ?? state.state}`;
    $('page-line').textContent = 'This recording cannot be read. Pick another one.';
    return;
  }
  $('session-title').textContent = session.post_title ?? session.name ?? session.id;
  const [summary, types, coverage, replay] = await Promise.all([
    api('/api/captures/main/summary'),
    api('/api/captures/main/types'),
    api('/api/captures/main/coverage'),
    fetch('/api/captures/main/replay').then((response) => {
      if (!response.ok) throw new Error(`replay: ${response.status}`);
      return response.arrayBuffer();
    }),
  ]);
  Object.assign(page, {
    summary,
    types,
    replay: buildReplay(decodeReplay(replay)),
    paths: new Map(),
    selected: null,
    messagesAtMs: null,
  });
  page.state = startState();
  showSummary();
  showTypes();
  showEntities();
  showCoverage(coverage);
  const time = $('time');
  time.min = 0;
  time.max = page.replay.endMs;
  time.disabled = false;
  $('play').disabled = false;
  $('page-line').textContent = READY_LINE;
  seekTo(0);
  fitToPlayer();
  if (page.showing3d) await lookAtPlayer();
}

function showSummary() {
  const summary = page.summary;
  const facts = [
    ['Length', timeText(summary.last_ms)],
    ['Datagrams', summary.records.toLocaleString()],
    ['Messages', summary.messages.toLocaleString()],
    ['Bytes', formatBytes(summary.bytes)],
    ['Things with places', (page.replay.tracks.length - 1).toLocaleString()],
    ['Player points', summary.player_points.toLocaleString()],
    ['Stream stops', summary.failure_count.toString()],
  ];
  if (summary.error) {
    facts.push(['Ledger error', summary.error]);
  }
  $('summary').replaceChildren(...factElements(facts));
}

// Types ----------------------------------------------------------------------------------------

function showTypes() {
  const columns = [
    { key: 'type_index', label: 'idx', numeric: true },
    { key: 'name', label: 'Name' },
    { key: 'catalog_status', label: 'Catalog' },
    { key: 'direction', label: 'Direction', format: directionText },
    { key: 'count', label: 'Count', numeric: true, format: (value) => value.toLocaleString() },
    { key: 'bytes', label: 'Bytes', numeric: true, format: formatBytes },
    { key: 'per_second', label: 'Per second', numeric: true, format: formatRate },
  ];
  const sort = {
    state: page.typeSort,
    change: (column) => {
      const descending = page.typeSort.column === column ? !page.typeSort.descending : true;
      page.typeSort = { column, descending };
      showTypes();
    },
  };
  const rows = sortRows(page.types, page.typeSort.column, page.typeSort.descending);
  fillTable($('types-table'), columns, rows, showRate, sort);
}

async function showRate(type) {
  const bars = await api(`/api/captures/main/types/${type.type_index}/rate?direction=${type.direction}`);
  const canvas = $('rate');
  const context = canvas.getContext('2d');
  canvas.width = canvas.clientWidth;
  const height = canvas.height;
  const top = largest(bars, 1);
  const width = canvas.width / Math.max(bars.length, 1);
  context.clearRect(0, 0, canvas.width, height);
  context.fillStyle = getComputedStyle(document.body).getPropertyValue('--accent');
  bars.forEach((count, index) => {
    const barHeight = (count / top) * (height - 12);
    context.fillRect(index * width, height - barHeight, Math.max(width - 1, 1), barHeight);
  });
  context.fillText(`${type.name ?? type.type_index}: up to ${top} per second`, 4, 10);
  page.messageType = type.type_index;
  await loadMessages();
}

// The replay: the list, the map, the 3D view and the timeline ------------------------------------

function trackColour(track) {
  if (track === page.selected) return SELECTED_COLOUR;
  return track === PLAYER_TRACK ? PLAYER_COLOUR : TRACK_COLOURS[track % TRACK_COLOURS.length];
}

function showEntities() {
  $('entities-head').hidden = false;
  const list = $('entities');
  list.hidden = false;
  list.replaceChildren();
  page.replay.tracks.forEach((track, index) => {
    if (track.count === 0) return;
    const { times, gapMs } = page.replay;
    const item = document.createElement('li');
    item.className = 'clickable';
    const first = times[track.offset];
    const last = times[track.offset + track.count - 1];
    item.textContent = `${trackLabel(index)} · ${clockText(first)} to ${clockText(last)}`;
    item.title = `${track.count} points; key ${track.key}, appearance ${track.appearance}; keyframe every ${gapMs / MS_PER_SECOND} s`;
    item.addEventListener('click', () => selectTrack(index, true));
    list.append(item);
  });
  if (list.childElementCount === 0) {
    const item = document.createElement('li');
    item.className = 'muted';
    item.textContent = 'Nothing in this recording has a place. Its messages are in the tabs below.';
    list.append(item);
  }
}

/** Picks `track`: its path shows, the views follow it, and with `jump` the time goes to its start. */
function selectTrack(track, jump) {
  page.selected = track;
  const row = page.replay.tracks[track];
  const first = page.replay.times[row.offset];
  const last = page.replay.times[row.offset + row.count - 1];
  $('selection').textContent = [
    trackLabel(track),
    `from ${clockText(first)} to ${clockText(last)}`,
    `${row.count} points`,
    `key ${row.key}, appearance ${row.appearance}`,
  ].join('\n');
  if (jump && (page.state.atMs < first || page.state.atMs > last)) seekTo(first);
  page.map.follow(trackLabel(track));
  page.view3d?.setFocus(track);
  render();
}

function pathOf(track) {
  if (!page.paths.has(track)) page.paths.set(track, trackPath(page.replay, track));
  return page.paths.get(track);
}

/** Draws the replay at its current time on the map, the 3D view and the timeline. */
function render() {
  const now = page.state.atMs;
  const scene = sceneOf(page.replay, page.state);
  const pathTracks = new Set([PLAYER_TRACK, page.selected].filter((track) => track !== null));
  page.map.setPaths([...pathTracks].map((track) => ({
    key: trackLabel(track),
    track,
    color: trackColour(track),
    points: pathUntil(pathOf(track), now),
  })));
  page.map.setPoints(scene.map((entity) => ({
    key: entity.label,
    track: entity.entity,
    x: entity.x,
    y: entity.y,
    color: trackColour(entity.entity),
    label: entity.label,
  })));
  if (page.showing3d) page.view3d?.showState(scene);
  $('time').value = String(now);
  $('time-label').textContent = `${clockText(now)} / ${clockText(page.replay.endMs)}`;
  if (page.messagesAtMs === null || Math.abs(now - page.messagesAtMs) >= MESSAGES_REFRESH_MS) {
    loadMessages();
  }
}

/** Rebuilds the state at `timeMs` (ms after the start) and shows it. */
function seekTo(timeMs) {
  page.state = seek(page.replay, Math.min(Math.max(0, timeMs), page.replay.endMs));
  render();
}

let lastFrameAt = null;
function frame(now) {
  if (!page.playing) return;
  const elapsed = lastFrameAt === null ? 0 : now - lastFrameAt;
  lastFrameAt = now;
  const time = page.state.atMs + elapsed * page.speed;
  page.state = play(page.replay, page.state, Math.min(time, page.replay.endMs));
  render();
  if (time >= page.replay.endMs) {
    pause();
    return;
  }
  requestAnimationFrame(frame);
}

function pause() {
  page.playing = false;
  $('play').textContent = 'Play';
}

function togglePlay() {
  if (page.playing) {
    pause();
    return;
  }
  if (page.state.atMs >= page.replay.endMs) seekTo(0);
  page.playing = true;
  $('play').textContent = 'Pause';
  lastFrameAt = null;
  requestAnimationFrame(frame);
}

function showSpeeds() {
  const group = $('speeds');
  group.replaceChildren(...PLAY_SPEEDS.map((speed) => {
    const button = document.createElement('button');
    button.type = 'button';
    button.textContent = `${speed}×`;
    button.classList.toggle('active', speed === page.speed);
    button.addEventListener('click', () => {
      page.speed = speed;
      for (const other of group.children) other.classList.toggle('active', other === button);
    });
    return button;
  }));
}

function fitToPlayer() {
  const player = pathOf(PLAYER_TRACK).points;
  const points = player.length > 0
    ? player
    : page.replay.tracks.flatMap((track, index) => (track.count > 0 ? pathOf(index).points : []));
  const box = boxAround(points, FIT_MARGIN_M);
  if (box) {
    page.map.fit(box);
  }
}

/** The 3D view looks at the player (or the first thing with a place) and follows it. */
async function lookAtPlayer() {
  const scene = sceneOf(page.replay, page.state);
  const first = scene.find((entity) => entity.entity === PLAYER_TRACK) ?? scene[0];
  if (!first) return;
  await page.view3d.lookAt(first.x, first.y);
  page.view3d.showState(scene);
  page.view3d.setFocus(page.selected ?? first.entity);
}

async function showView(name) {
  for (const button of document.querySelectorAll('.view-switch button')) {
    button.classList.toggle('active', button.dataset.view === name);
  }
  page.showing3d = name === '3d';
  $('map').hidden = page.showing3d;
  $('scene').hidden = !page.showing3d;
  if (!page.showing3d) {
    page.map.resize();
    return;
  }
  if (!page.view3d) {
    $('page-line').textContent = 'Loading the 3D world. The first time takes a few seconds.';
    const [THREE, controls] = await Promise.all([
      import('three'),
      import('three/addons/controls/OrbitControls.js'),
    ]);
    const { createWorldView } = await import('./live3d.js');
    const say = (text, isError) => {
      if (isError) $('page-line').textContent = text;
    };
    page.view3d = createWorldView(THREE, controls, { canvas: $('scene'), info: page.info, say });
    page.view3d.onPick((track) => selectTrack(track, false));
  }
  if (page.replay) {
    await lookAtPlayer();
    $('page-line').textContent = READY_LINE;
  } else {
    $('page-line').textContent = NO_SESSION_LINE;
  }
}

// Messages and bytes ---------------------------------------------------------------------------

async function loadMessages() {
  if (!page.summary || page.messagesLoading) {
    return;
  }
  page.messagesLoading = true;
  const atMs = page.state.atMs;
  page.messagesAtMs = atMs;
  const from = page.summary.first_ms + Math.max(atMs - MESSAGES_BEFORE_MS, 0);
  const type = page.messageType === undefined ? '' : `&type=${page.messageType}`;
  try {
    page.messages = await api(`/api/captures/main/messages?from_ms=${from}&limit=${MESSAGES_PAGE}${type}`);
  } finally {
    page.messagesLoading = false;
  }
  const columns = [
    { key: 'n', label: '#', numeric: true },
    { key: 'time_ms', label: 'Time', numeric: true, format: timeText },
    { key: 'direction', label: 'Direction', format: directionText },
    { key: 'channel', label: 'Ch', numeric: true },
    { key: 'type_index', label: 'idx', numeric: true },
    { key: 'name', label: 'Name' },
    { key: 'size', label: 'Bytes', numeric: true },
    { key: 'members', label: 'Members', numeric: true },
    { key: 'stopped_at', label: 'Stopped at', numeric: true },
  ];
  const rows = fillTable($('messages-table'), columns, page.messages, (message) => {
    seekTo(message.time_ms - page.summary.first_ms);
    showBytes(message);
  }, null, 'No message from this time on.');
  const now = page.summary.first_ms + atMs;
  rows[page.messages.findIndex((message) => message.time_ms >= now)]?.classList.add('now');
}

async function showBytes(message) {
  $('selection').textContent = JSON.stringify(message, null, 2);
  page.bytes = await api(`/api/captures/main/messages/${message.n}/bytes`);
  const members = $('members');
  members.replaceChildren();
  page.bytes.members.forEach((member, index) => {
    const item = document.createElement('li');
    item.className = 'clickable';
    item.textContent = `${member.key} · ${member.name ?? member.class} · ${member.start}–${member.end}`;
    item.addEventListener('click', () => drawHex(index));
    members.append(item);
  });
  if (page.bytes.failed_class !== null) {
    const item = document.createElement('li');
    item.className = 'muted';
    item.textContent = `failed at ${page.bytes.failed_name ?? page.bytes.failed_class}: ${page.bytes.failed_reason}`;
    members.append(item);
  }
  if (page.bytes.stopped_at !== null) {
    const item = document.createElement('li');
    item.className = 'muted';
    item.textContent = `stopped at ${page.bytes.stopped_name ?? page.bytes.stopped_at}`;
    members.append(item);
  }
  drawHex(null);
  switchTab('bytes');
}

function drawHex(memberIndex) {
  const hex = page.bytes.hex;
  const bytes = new Uint8Array(hex.length / 2);
  for (let index = 0; index < bytes.length; index += 1) {
    bytes[index] = parseInt(hex.slice(index * 2, index * 2 + 2), 16);
  }
  const member = memberIndex === null ? null : page.bytes.members[memberIndex];
  const view = $('hex');
  view.replaceChildren();
  for (const row of hexRows(bytes, member ? { start: member.start, end: member.end } : null)) {
    const line = document.createElement('div');
    const offset = document.createElement('span');
    offset.className = 'muted';
    offset.textContent = `${row.offset}  `;
    line.append(offset);
    for (const byte of row.cells) {
      const span = document.createElement('span');
      span.textContent = `${byte.hex} `;
      if (byte.inside) {
        span.className = 'mark';
      }
      line.append(span);
    }
    view.append(line);
  }
  if (member) {
    $('selection').textContent = JSON.stringify(member, null, 2);
  }
}

// Coverage and compare -------------------------------------------------------------------------

function showCoverage(rows) {
  fillTable($('coverage-table'), [
    { key: 'class', label: 'Class', numeric: true },
    { key: 'name', label: 'Name' },
    { key: 'count', label: 'Walks stopped here', numeric: true, format: (value) => value.toLocaleString() },
  ], sortRows(rows, 'count', true));
}

async function compare() {
  const id = $('compare-search').value;
  $('compare-status').textContent = `Reading ${id}`;
  const state = await openSlot(id, 'compare');
  if (state.replaced) {
    return;
  }
  if (state.state !== 'ready') {
    $('compare-status').textContent = `${id}: ${state.error ?? state.state}`;
    return;
  }
  $('compare-status').textContent = `Comparing with ${id}`;
  const rows = await api('/api/captures/compare');
  fillTable($('compare-table'), [
    { key: 'type_index', label: 'idx', numeric: true },
    { key: 'name', label: 'Name' },
    { key: 'direction', label: 'Direction', format: directionText },
    { key: 'main_per_second', label: 'This session /s', numeric: true, format: formatRate },
    { key: 'compare_per_second', label: 'Other /s', numeric: true, format: formatRate },
    { key: 'ratio', label: 'Other ÷ this', numeric: true, format: ratioText },
  ], sortRows(rows, 'main_per_second', true));
}

// Page -----------------------------------------------------------------------------------------

function switchTab(name) {
  for (const button of $('tabs').querySelectorAll('button')) {
    button.classList.toggle('active', button.dataset.tab === name);
  }
  for (const panel of document.querySelectorAll('[data-panel]')) {
    panel.hidden = panel.dataset.panel !== name;
  }
}

async function start() {
  page.info = await api('/api/world/info');
  page.map = new WorldMap($('map'), page.info);
  page.map.onSelect((item) => {
    if (item?.track !== undefined) selectTrack(item.track, false);
  });
  let searchTimer = null;
  $('search').addEventListener('input', () => {
    clearTimeout(searchTimer);
    searchTimer = setTimeout(loadSessions, SEARCH_DELAY_MS);
  });
  $('non-retail').addEventListener('change', loadSessions);
  $('time').addEventListener('input', (event) => seekTo(Number(event.target.value)));
  $('play').addEventListener('click', togglePlay);
  for (const button of document.querySelectorAll('.view-switch button')) {
    button.addEventListener('click', () => showView(button.dataset.view).catch((error) => {
      $('page-line').textContent = `The 3D view cannot start: ${error.message}`;
    }));
  }
  $('compare-open').addEventListener('click', compare);
  for (const button of $('tabs').querySelectorAll('button')) {
    button.addEventListener('click', () => switchTab(button.dataset.tab));
  }
  showSpeeds();
  await loadSessions();
  await openAsked();
}

/** Opens the recording and time the address asks for (a pin of the Issues page). */
async function openAsked() {
  const asked = new URLSearchParams(location.search);
  const id = asked.get('session');
  if (!id) return;
  const session = page.sessions.find((listed) => listed.id === id) ?? { id };
  await openSession(session);
  const atMs = Number(asked.get('at'));
  if (page.replay && Number.isFinite(atMs)) seekTo(atMs);
}

start().catch((error) => {
  $('session-title').textContent = `The page cannot start: ${error}`;
});
