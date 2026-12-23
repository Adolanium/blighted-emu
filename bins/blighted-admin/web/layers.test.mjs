// SPDX-License-Identifier: AGPL-3.0-or-later
import { test } from 'node:test';
import assert from 'node:assert/strict';

import { FIRST_LAYER, blockAt, blockRows, cellOwners, layerNumbers, layerText, shownLayer, simsOfLayer } from './layers.js';

const TABLE = {
  cell_size_m: 100,
  columns: 2,
  rows: 2,
  sims: [{ id: 'sim-a' }, { id: 'sim-b' }, { id: 'sim-c' }],
  blocks: [0, 0, 1, 1],
  layers: [
    { layer: 1, owners: [0, 1], closed: [], full: false, players: 7 },
    { layer: 2, owners: [2, null], closed: [0], full: true, players: 140 },
  ],
};

test('each layer has its own owners of the same cells', () => {
  assert.deepEqual(cellOwners(TABLE, 1), [0, 0, 1, 1]);
  assert.deepEqual(cellOwners(TABLE, 2), [2, 2, null, null]);
  assert.deepEqual(blockRows(TABLE, 2), [{ block: 0, sim: 'sim-c' }, { block: 1, sim: null }]);
});

test('a layer that is gone shows the first live one', () => {
  assert.deepEqual(layerNumbers(TABLE), [1, 2]);
  assert.equal(shownLayer(TABLE, 2), 2);
  assert.equal(shownLayer(TABLE, 9), 1);
  assert.deepEqual(layerNumbers(null), [FIRST_LAYER]);
});

test('a map point has its block and none outside the map', () => {
  assert.equal(blockAt(TABLE, 150, 50), 0);
  assert.equal(blockAt(TABLE, 50, 150), 1);
  assert.equal(blockAt(TABLE, 250, 50), null);
  assert.equal(blockAt(TABLE, -1, 50), null);
});

test('the sims of a layer leave the shared sims out', () => {
  const sims = [{ id: 'sim-a', layer: 1 }, { id: 'sim-c', layer: 2 }, { id: 'inst-1', layer: null }];
  assert.deepEqual(simsOfLayer(sims, 2), ['sim-c']);
});

test('a layer says its players and when it is full', () => {
  assert.equal(layerText(TABLE, 1), 'Layer 1 · 7 players');
  assert.equal(layerText(TABLE, 2), 'Layer 2 · 140 players · full');
  assert.equal(layerText(null, 1), 'Layer 1');
});
