// SPDX-License-Identifier: AGPL-3.0-or-later
// The "All characters" tab of the Live page's players drawer: every character of the world, in
// the game or not, found by a part of its name, one page read from the server at a time (a world
// can hold tens of thousands), and the move of one that is not in the game to
// another place (a player locked out by its place comes back somewhere else). A character in the
// game is handed to the Live page, which selects it with its GM controls.

import { placeGroups } from './gm.js';
import { charactersUrl, moveOfflineRequest, sendStaff } from './staff.js';

const PLACES_URL = '/api/world/places';
const MOVE_PATH = 'move-offline';
/** The list is asked again this long after the last key of the search, ms. */
const SEARCH_DELAY_MS = 250;
const POSITION_DECIMALS = 1;
const COLUMNS = 6;
/** The rows of one page of the list. */
export const PAGE_ROWS = 25;
const AXES = ['x', 'y', 'z'];
const MARKUP = `
  <div class="place-filter">
    <input type="search" data-field="search" aria-label="Find a character by a part of its name" placeholder="Character name">
    <span class="status" data-count="characters"></span>
  </div>
  <p class="status" data-status role="status"></p>
  <section class="teleport" data-move hidden aria-label="Move a character that is not in the game">
    <form class="gm" data-form="move">
      <strong data-move-name></strong>
      <input type="text" name="x" inputmode="decimal" aria-label="x (metres)" placeholder="x">
      <input type="text" name="y" inputmode="decimal" aria-label="y (metres)" placeholder="y">
      <input type="text" name="z" inputmode="decimal" aria-label="z (metres)" placeholder="z">
      <input type="text" name="reason" aria-label="reason, for the audit log" placeholder="reason" class="wide">
      <button type="submit">Move</button>
    </form>
    <p class="hint">Only a character that is not in the game moves here. Click a place to fill x, y and z, then press Move.</p>
    <div class="place-filter">
      <input type="search" data-field="place-query" aria-label="Find a place by name or region" placeholder="Place name or region">
      <span class="status" data-count="places"></span>
    </div>
    <div class="place-groups" data-list="places"></div>
  </section>
  <div class="table-scroll">
    <table class="grid">
      <thead><tr><th>Name</th><th>State</th><th class="num">x</th><th class="num">y</th><th class="num">z</th><th>Saved</th></tr></thead>
      <tbody data-list="characters"></tbody>
    </table>
  </div>
  <div class="place-chips" role="group" aria-label="Pages of the list">
    <button type="button" class="chip" data-page="previous">Previous</button>
    <span class="status" data-count="page"></span>
    <button type="button" class="chip" data-page="next">Next</button>
  </div>
`;

/**
 * Page `page` (from 0) of a list of `total` rows, `size` rows a page: the page it is after the
 * bounds of the list, the count of pages, the rows before it, and the first and last row numbers
 * it shows (from 1; 0 for an empty list).
 */
export function pageSpan(total, page, size) {
  const pages = Math.max(1, Math.ceil(total / size));
  const shown = Math.min(Math.max(page, 0), pages - 1);
  const offset = shown * size;
  return {
    page: shown,
    pages,
    offset,
    first: total === 0 ? 0 : offset + 1,
    last: Math.min(offset + size, total),
  };
}

/** The word of a row's state: in the game, not in the game, or not known (no link to the sims). */
export function stateWord(online) {
  if (online === true) return 'in the game';
  return online === false ? 'offline' : 'not known';
}

/** The cells of a character row: name, state, x, y, z and when its place was saved. */
export function characterCells(row) {
  const place = row.place;
  const metres = (value) => (place ? value.toFixed(POSITION_DECIMALS) : '');
  return [
    row.name,
    stateWord(row.online),
    metres(place?.x),
    metres(place?.y),
    metres(place?.z),
    place ? new Date(place.saved_at_ms).toLocaleString() : 'never in the world',
  ];
}

/** Whether the move form is for `row`: a character with a saved place that is not in the game. */
export function mayMove(row) {
  return row.online === false && Boolean(row.place);
}

function element(tag, className, text) {
  const made = document.createElement(tag);
  if (className) made.className = className;
  if (text !== undefined) made.textContent = text;
  return made;
}

/**
 * Fills `box` with the character list and its move form. The list is read when `show` runs and
 * at each change of the search text. A character that is in the game goes to `onInGame` (its
 * name): the Live page selects it there.
 */
export function mountCharacters(box, onInGame) {
  box.innerHTML = MARKUP;
  const list = (name) => box.querySelector(`[data-list="${name}"]`);
  const count = (name) => box.querySelector(`[data-count="${name}"]`);
  const search = box.querySelector('[data-field="search"]');
  const placeQuery = box.querySelector('[data-field="place-query"]');
  const moveBox = box.querySelector('[data-move]');
  const moveForm = box.querySelector('[data-form="move"]');
  const status = box.querySelector('[data-status]');
  const state = { rows: [], total: 0, picked: null, places: null, timer: null, page: 0 };
  const say = (text) => {
    status.textContent = text;
  };

  function showPlaces() {
    const all = state.places ?? [];
    const groups = placeGroups(all, placeQuery.value, '');
    const shown = groups.reduce((sum, group) => sum + group.places.length, 0);
    count('places').textContent = `${shown} of ${all.length}`;
    list('places').replaceChildren(...groups.flatMap(({ region, places }) => {
      const grid = element('div', 'place-grid');
      grid.append(...places.map((place) => {
        const made = element('button', `place place-${place.kind}`);
        made.type = 'button';
        made.append(element('span', 'place-name', place.name), element('span', 'place-at', region));
        made.addEventListener('click', () => {
          for (const axis of AXES) {
            moveForm.elements.namedItem(axis).value = place[axis].toFixed(POSITION_DECIMALS);
          }
        });
        return made;
      }));
      return [element('h4', 'place-region', `${region} (${places.length})`), grid];
    }));
  }

  async function loadPlaces() {
    if (state.places) return;
    try {
      const response = await fetch(PLACES_URL);
      state.places = response.ok ? await response.json() : [];
    } catch {
      state.places = [];
    }
    showPlaces();
  }

  function pick(row) {
    state.picked = row;
    moveBox.hidden = !mayMove(row);
    if (mayMove(row)) {
      box.querySelector('[data-move-name]').textContent = `Move ${row.name}`;
      for (const axis of AXES) {
        moveForm.elements.namedItem(axis).value = row.place[axis].toFixed(POSITION_DECIMALS);
      }
      loadPlaces();
      say('');
      moveBox.scrollIntoView({ block: 'nearest' });
    } else if (row.online === true) {
      say(`${row.name} is in the game: it is selected with its GM controls.`);
      onInGame(row.name);
    } else {
      say(row.online === false
        ? `${row.name} was never in the world: it has no place to move.`
        : `${row.name}: the sims do not say if it is in the game.`);
    }
    showRows();
  }

  function showRows() {
    const shown = pageSpan(state.total, state.page, PAGE_ROWS);
    count('characters').textContent = `${state.total}`;
    count('page').textContent = `${shown.first} to ${shown.last} of ${state.total}`;
    box.querySelector('[data-page="previous"]').disabled = shown.page === 0;
    box.querySelector('[data-page="next"]').disabled = shown.page >= shown.pages - 1;
    if (state.rows.length === 0) {
      const row = element('tr', 'empty');
      const cell = element('td', '', 'No character has that name.');
      cell.colSpan = COLUMNS;
      row.append(cell);
      list('characters').replaceChildren(row);
      return;
    }
    list('characters').replaceChildren(...state.rows.map((row) => {
      const made = element('tr', 'clickable');
      if (state.picked?.character === row.character) made.setAttribute('aria-selected', 'true');
      characterCells(row).forEach((text, index) => {
        made.append(element('td', index >= 2 && index <= 4 ? 'num' : '', text));
      });
      made.addEventListener('click', () => pick(row));
      return made;
    }));
  }

  async function load() {
    try {
      state.page = Math.max(state.page, 0);
      const response = await fetch(charactersUrl(search.value, PAGE_ROWS, state.page * PAGE_ROWS));
      if (!response.ok) {
        say(await response.text());
        return;
      }
      const answer = await response.json();
      const shown = pageSpan(answer.total, state.page, PAGE_ROWS);
      if (shown.page !== state.page) {
        // The list got shorter than the page asked: read its last page.
        state.page = shown.page;
        await load();
        return;
      }
      state.rows = answer.rows;
      state.total = answer.total;
      // A picked character on another page stays picked.
      state.picked = state.rows.find((row) => row.character === state.picked?.character) ?? state.picked;
      moveBox.hidden = !(state.picked && mayMove(state.picked));
      showRows();
    } catch (failure) {
      say(`Not read: ${failure.message ?? failure}`);
    }
  }

  search.addEventListener('input', () => {
    clearTimeout(state.timer);
    state.page = 0;
    state.timer = setTimeout(load, SEARCH_DELAY_MS);
  });
  for (const [name, step] of [['previous', -1], ['next', 1]]) {
    box.querySelector(`[data-page="${name}"]`).addEventListener('click', () => {
      state.page += step;
      load();
    });
  }
  placeQuery.addEventListener('input', showPlaces);
  moveForm.addEventListener('submit', async (event) => {
    event.preventDefault();
    const field = (name) => moveForm.elements.namedItem(name).value;
    const { request, error } = moveOfflineRequest(state.picked?.character ?? '', AXES.map(field), field('reason'));
    if (error) {
      say(error);
      return;
    }
    say('Sending…');
    try {
      const answer = await sendStaff(MOVE_PATH, request);
      say(answer.ok ? `Done: ${answer.text}` : answer.text);
      if (answer.ok) await load();
    } catch (failure) {
      say(`Not sent: ${failure.message ?? failure}`);
    }
  });
  return { show: load };
}
