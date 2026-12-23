// SPDX-License-Identifier: AGPL-3.0-or-later
import { test } from 'node:test';
import assert from 'node:assert/strict';

import { KINDS, mobEntity, onThisMap, playerEntity, selectionRows, simLabel, spawnText } from './entity.js';

const player = (overrides) => ({
  entity: 7,
  name: 'Ada',
  bot: false,
  sim: 'sim-a',
  x: 1.25,
  y: -2,
  z: 300.04,
  dead: false,
  frozen: false,
  ...overrides,
});

test('a player and a bot are told apart and get their rows', () => {
  const ada = playerEntity(player({}));
  assert.equal(ada.kind, KINDS.PLAYER);
  assert.deepEqual(selectionRows(ada), [
    ['Name', 'Ada'],
    ['Kind', 'Player'],
    ['Entity', '7'],
    ['Sim', 'sim-a'],
    ['Position', '1.3, -2.0, 300.0'],
    ['State', 'alive'],
  ]);
  const bot = playerEntity(player({ name: 'Adminbotab', bot: true, frozen: true }));
  assert.equal(bot.kind, KINDS.BOT);
  assert.deepEqual(selectionRows(bot).slice(0, 2), [['Name', 'Adminbotab'], ['Kind', 'Bot']]);
  assert.equal(bot.state, 'frozen');
  assert.equal(playerEntity(player({ dead: true, frozen: true })).state, 'dead', 'dead wins');
});

test('a dead player of an instance sim shows the sim with its game mode (owner report 2026-12-19)', () => {
  const trial = playerEntity(player({ sim: 'inst-3', game_mode: 'QuestGawain', dead: true }));
  assert.equal(trial.at, 'inst-3 · QuestGawain');
  assert.equal(trial.state, 'dead');
  assert.deepEqual(selectionRows(trial)[3], ['Sim', 'inst-3 · QuestGawain']);
  assert.equal(simLabel('sim-1', null, 1), 'sim-1');
  assert.equal(simLabel('sim-5', null, 2), 'sim-5 · layer 2');
});

test('only sims of the map level and the shown layer are drawn on the map', () => {
  const sims = [
    { id: 'sim-1', level: 'newworld_vitaeeterna', layer: 1 },
    { id: 'sim-5', level: 'newworld_vitaeeterna', layer: 2 },
    { id: 'inst-3', level: 'newworld_vitaeeterna', layer: null },
    { id: 'inst-5', level: 'nw_dungeon_windsward_00', layer: null },
  ];
  const ids = ['sim-1', 'sim-5', 'inst-3', 'inst-5', 'sim-9'];
  assert.deepEqual(ids.map(onThisMap(sims, 'NewWorld_VitaeEterna', 1)), [true, false, true, false, true]);
  assert.deepEqual(ids.map(onThisMap(sims, 'NewWorld_VitaeEterna', 2)), [false, true, true, false, true]);
});

test('a mob shows its state name and health', () => {
  const mob = mobEntity({ entity: 17179869184, sim: 'sim-b', x: 10, y: 20, state: 3, health: 40, max_health: 90 });
  assert.deepEqual(selectionRows(mob), [
    ['Kind', 'Mob'],
    ['Entity', '17179869184'],
    ['Sim', 'sim-b'],
    ['Position', '10.0, 20.0'],
    ['State', 'attack'],
    ['Health', '40 / 90'],
  ]);
  assert.equal(mobEntity({ entity: 1, state: 9 }).state, '9', 'an unknown state shows its number');
});

test('spawnText names a picked spawn point in plain words', () => {
  assert.equal(spawnText({ kind: 'vitals', id: 'Wolf_Grey', level: 5, x: 10.04, y: 20 }), 'Mob spawn Wolf_Grey level 5 at 10.0, 20.0');
  assert.equal(spawnText({ kind: 'landmarks', id: 'Shrine', level: null, x: 1, y: 2 }), 'Landmark Shrine at 1.0, 2.0');
});
