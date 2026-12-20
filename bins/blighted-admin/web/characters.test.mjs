// SPDX-License-Identifier: AGPL-3.0-or-later
import { test } from 'node:test';
import assert from 'node:assert/strict';

import { characterCells, mayMove, pageSpan, PAGE_ROWS, stateWord } from './characters.js';

const PLACE = { level: 'newworld_vitaeeterna', x: 7131.725, y: 2392.5615, z: 80.686615, saved_at_ms: 0 };

test('a character row shows its state and its saved place', () => {
  assert.equal(stateWord(true), 'in the game');
  assert.equal(stateWord(false), 'offline');
  assert.equal(stateWord(null), 'not known');
  const cells = characterCells({ name: 'Mara', online: false, place: PLACE });
  assert.deepEqual(cells.slice(0, 5), ['Mara', 'offline', '7131.7', '2392.6', '80.7']);
  assert.deepEqual(characterCells({ name: 'Nell', online: false, place: null }),
    ['Nell', 'offline', '', '', '', 'never in the world']);
});

test('only an offline character with a saved place can be moved', () => {
  assert.equal(mayMove({ online: false, place: PLACE }), true);
  assert.equal(mayMove({ online: true, place: PLACE }), false);
  assert.equal(mayMove({ online: null, place: PLACE }), false);
  assert.equal(mayMove({ online: false, place: null }), false);
});

test('the list asks one page at a time and stays inside its pages', () => {
  assert.equal(PAGE_ROWS, 25);
  const first = pageSpan(60, 0, PAGE_ROWS);
  assert.deepEqual([first.offset, first.first, first.last, first.pages], [0, 1, 25, 3]);
  const last = pageSpan(60, 2, PAGE_ROWS);
  assert.deepEqual([last.offset, last.first, last.last], [50, 51, 60]);
  assert.equal(pageSpan(60, 9, PAGE_ROWS).page, 2, 'a page past the end is the last page');
  assert.equal(pageSpan(60, -1, PAGE_ROWS).page, 0);
  assert.deepEqual(pageSpan(0, 0, PAGE_ROWS), { page: 0, pages: 1, offset: 0, first: 0, last: 0 });
});

test('a world of 40,000 characters reaches its last character (owner report 2026-12-13)', () => {
  const total = 40_119;
  const lastPage = pageSpan(total, Number.MAX_SAFE_INTEGER, PAGE_ROWS);
  assert.equal(lastPage.pages, 1605);
  assert.deepEqual([lastPage.offset, lastPage.first, lastPage.last], [40_100, 40_101, total]);
});
