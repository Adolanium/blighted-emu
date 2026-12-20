// SPDX-License-Identifier: AGPL-3.0-or-later
// The parts of the Issues page: the tabs, the coverage list (one row per message type and side)
// and the record-next list, each with the map of where retail saw the picked type. Coverage
// loads the first time its tab opens.

import { ALL, classTotals, firstFilter, firstMap, foundText, mapButtonText, nearText, pinsLine, replayUrl, shortName, classWord, judgeWord, ourText, rowsIn, sideWord, sourceLines, spotsLine } from '/web/coverage-model.js';
import { WorldMap } from '/web/map.js';
import { SIGNAL } from '/web/palette.js';
import { boxAround } from '/web/view.js';

const COVERAGE_URL = '/api/coverage';
const SPOTS_URL = '/api/coverage/spots';
const PLAN_URL = '/api/coverage/plan';
const WORLD_INFO_URL = '/api/world/info';
/** How often a page asks again while the spots are read. */
const SPOTS_POLL_MS = 4_000;
/** Room around the pins when the open-world map fits them, metres. */
const PIN_MARGIN_M = 200;
const KNOWN_PIN = SIGNAL.ORANGE;
const UNKNOWN_PIN = SIGNAL.STONE;
/** The most rows drawn at once; a filter shows the rest. */
const ROWS_DRAWN = 400;
const COLUMNS = Object.freeze(['Type', 'Side', 'Retail recordings', 'Our server', 'State', 'Proof']);

const tabs = [...document.querySelectorAll('[data-part]')];
const bodies = [...document.querySelectorAll('[data-part-body]')];
const elements = {
  filter: document.getElementById('coverage-filter'),
  source: document.getElementById('coverage-source'),
  table: document.getElementById('coverage-table'),
  next: document.getElementById('next-list'),
  nextSpots: document.getElementById('next-spots'),
};
/** The world map facts, fetched once for both maps. */
let worldInfo = null;

/** Opens the recording of a pin at its time in a new tab. */
function openReplay(session, atMs) {
  window.open(replayUrl(session, atMs), '_blank', 'noopener');
}

/** The map of where retail saw one type, beside a list. */
class SpotsPanel {
  constructor(root) {
    this.root = root;
    this.split = root.closest('.coverage-split');
    this.title = root.querySelector('[data-spots-title]');
    this.line = root.querySelector('[data-spots-line]');
    this.mapList = root.querySelector('[data-spots-maps]');
    this.mapList.addEventListener('change', () => this.showMap(this.view.maps[Number(this.mapList.value)]));
    this.canvas = root.querySelector('[data-spots-map]');
    this.near = root.querySelector('[data-spots-near]');
    this.map = null;
    this.view = null;
    this.request = 0;
    this.timer = null;
  }

  async worldMap() {
    if (this.map) return this.map;
    worldInfo ??= fetch(WORLD_INFO_URL).then((response) => response.json());
    this.map = new WorldMap(this.canvas, await worldInfo);
    this.map.onSelect((item) => {
      if (item?.session) openReplay(item.session, item.at_ms);
    });
    return this.map;
  }

  /** Shows where retail saw type `index` of `side`; asks again while the spots are read. */
  async show(side, index, name) {
    clearTimeout(this.timer);
    const request = ++this.request;
    this.root.hidden = false;
    this.split.classList.add('with-spots');
    this.title.textContent = `Where retail saw ${index} ${shortName(name)} · ${sideWord(side)}`;
    const response = await fetch(`${SPOTS_URL}?${new URLSearchParams({ side, index: String(index) })}`);
    if (request !== this.request) return;
    if (!response.ok) {
      this.line.textContent = `The spots did not load: ${response.status}. Click the type again.`;
      return;
    }
    const view = await response.json();
    if (request !== this.request) return;
    if (!view.available) {
      this.line.textContent = view.next_step;
      return;
    }
    this.view = view;
    if (!view.spots.ready) {
      this.timer = setTimeout(() => this.show(side, index, name), SPOTS_POLL_MS);
    }
    this.mapList.parentElement.hidden = view.maps.length < 2;
    this.mapList.replaceChildren(...view.maps.map((map, number) => (
      Object.assign(document.createElement('option'), { value: String(number), textContent: mapButtonText(map) })
    )));
    await this.showMap(firstMap(view.maps));
  }

  /** Draws the pins of `shown`, one map of the type shown, on its own map. */
  async showMap(shown) {
    const view = this.view;
    this.line.textContent = pinsLine(view, shown);
    this.line.title = foundText(view);
    if (shown) this.mapList.value = String(view.maps.indexOf(shown));
    const map = await this.worldMap();
    if (this.view !== view) return;
    const pins = shown?.pins ?? [];
    const points = pins.map((pin, number) => ({
      key: `pin-${number}`,
      x: pin.x,
      y: pin.y,
      color: pin.known ? KNOWN_PIN : UNKNOWN_PIN,
      session: pin.session,
      at_ms: pin.at_ms,
    }));
    const plan = shown?.plan;
    if (plan) {
      const box = { minX: plan.min_x, minY: plan.min_y, maxX: plan.max_x, maxY: plan.max_y };
      map.setBackdrop({ url: `${PLAN_URL}?${new URLSearchParams({ level: shown.level })}`, box });
      map.setPoints(points);
      map.fit(box);
    } else {
      map.setBackdrop(null);
      map.setPoints(points);
      const box = boxAround(points, PIN_MARGIN_M);
      if (box) map.fit(box);
      else map.fit();
    }
    const near = shown?.level === null ? view.near : [];
    this.near.replaceChildren(
      ...near.map((place) => Object.assign(document.createElement('li'), { textContent: `Near ${nearText(place)}` })),
    );
  }
}

const coverageSpots = new SpotsPanel(document.getElementById('coverage-spots'));
const nextSpots = new SpotsPanel(document.getElementById('next-map'));
/** The coverage view, once loaded. */
let view = null;
/** True once the first load started. */
let loadStarted = false;

function cell(row, text) {
  const td = document.createElement('td');
  td.textContent = text;
  row.append(td);
}

function drawRows() {
  const shown = rowsIn(view.rows, elements.filter.value);
  const head = document.createElement('tr');
  for (const name of COLUMNS) {
    const th = document.createElement('th');
    th.textContent = name;
    head.append(th);
  }
  const lines = shown.slice(0, ROWS_DRAWN).map((row) => {
    const line = document.createElement('tr');
    line.className = 'clickable';
    line.tabIndex = 0;
    const showSpots = () => coverageSpots.show(row.side, row.index, row.name);
    line.addEventListener('click', showSpots);
    line.addEventListener('keydown', (event) => {
      if (event.key === 'Enter') showSpots();
    });
    cell(line, `${row.index} ${shortName(row.name)}`);
    line.firstChild.title = row.name ?? '';
    cell(line, sideWord(row.side));
    cell(line, String(row.sessions));
    cell(line, ourText(row));
    cell(line, classWord(row.class));
    cell(line, judgeWord(row.judge));
    return line;
  });
  elements.table.replaceChildren(head, ...lines);
  if (shown.length === 0) {
    const empty = document.createElement('tr');
    cell(empty, 'No type is in this state. Pick another state above.');
    elements.table.append(empty);
  } else if (shown.length > ROWS_DRAWN) {
    const more = document.createElement('tr');
    cell(more, `Showing ${ROWS_DRAWN} of ${shown.length}. Pick one state above to see the rest.`);
    elements.table.append(more);
  }
}

function drawNext() {
  if (view.next.length === 0) {
    const empty = document.createElement('li');
    empty.className = 'empty';
    empty.textContent = 'Every type has enough retail recordings. Nothing to record now.';
    elements.next.replaceChildren(empty);
    return;
  }
  elements.next.replaceChildren(...view.next.flatMap((step, number) => {
    const item = document.createElement('li');
    const title = document.createElement('b');
    title.textContent = `${step.index} ${shortName(step.name)} · ${sideWord(step.side)} · ${step.sessions} recordings now`;
    const text = document.createElement('p');
    text.className = 'issue-text';
    text.textContent = step.steps;
    item.append(title, text);
    if (step.go_to) {
      const go = document.createElement('p');
      go.className = 'next-go';
      go.textContent = step.go_to;
      item.append(go);
    }
    if (step.sessions > 0) {
      const show = document.createElement('button');
      show.type = 'button';
      show.textContent = 'Show on the map';
      show.addEventListener('click', () => nextSpots.show(step.side, step.index, step.name));
      item.append(show);
    }
    const groupStarts = number === 0 || (view.next[number - 1].sessions === 0) !== (step.sessions === 0);
    return groupStarts ? [groupHead(step.sessions === 0), item] : [item];
  }));
  drawSpotsState();
}

/** The head of a Record next group: the types no retail recording has, or the few-seen ones. */
function groupHead(neverSeen) {
  const head = document.createElement('li');
  head.className = 'next-group';
  head.textContent = neverSeen
    ? 'No retail recording has these yet.'
    : 'Seen in only one or two retail recordings: record them again where retail saw them.';
  return head;
}

/** The line over Record next while the spots are read; asks again until they are. */
function drawSpotsState() {
  elements.nextSpots.hidden = view.spots.ready;
  elements.nextSpots.textContent = view.spots.ready ? '' : spotsLine(view.spots);
  if (!view.spots.ready) setTimeout(refreshNext, SPOTS_POLL_MS);
}

/** Reads the coverage again and draws Record next with the new "go to" lines. */
async function refreshNext() {
  const response = await fetch(COVERAGE_URL);
  if (!response.ok) return;
  const fresh = await response.json();
  if (!fresh.available) return;
  view = fresh;
  drawNext();
}

function lines(texts) {
  return texts.map((text) => {
    const item = document.createElement('li');
    item.textContent = text;
    return item;
  });
}

async function load() {
  const response = await fetch(COVERAGE_URL);
  if (!response.ok) {
    elements.source.replaceChildren(...lines([`The coverage did not load: ${response.status}. Reload the page.`]));
    return;
  }
  view = await response.json();
  if (!view.available) {
    elements.source.replaceChildren(...lines([view.next_step]));
    elements.next.replaceChildren(...lines([view.next_step]));
    elements.table.replaceChildren();
    return;
  }
  elements.source.replaceChildren(...lines(sourceLines(view, Date.now())));
  const totals = classTotals(view.rows);
  elements.filter.replaceChildren(
    ...totals.map(({ name, word, count }) => new Option(`${word} (${count})`, name)),
    new Option(`All (${view.rows.length})`, ALL),
  );
  elements.filter.value = firstFilter(totals);
  drawRows();
  drawNext();
}

function open(part) {
  for (const tab of tabs) {
    tab.classList.toggle('active', tab.dataset.part === part);
  }
  for (const body of bodies) {
    body.hidden = body.dataset.partBody !== part;
  }
  if (part !== 'issues' && !loadStarted) {
    loadStarted = true;
    load();
  }
}

for (const tab of tabs) {
  tab.addEventListener('click', () => open(tab.dataset.part));
}
elements.filter.addEventListener('change', drawRows);
