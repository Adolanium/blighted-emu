// SPDX-License-Identifier: AGPL-3.0-or-later
import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
  MANY_SLOTS, PER_PAGE, RARITY_NAMES, familiesOf, gearFilters, givePlayers, iconUrl, itemFacts, itemStats, itemsUrl, pageLabel,
  rarityName, slotsFilled, slotsWarning,
} from './gear.js';

const SWORD = {
  id: '1hSwordT2', name: 'Iron Sword', category: 'Weapons', family: 'OneHandedWeapons', group: 'Swords',
  item_type: 'Weapon', tier: 2, gear_score: 200, max_gear_score: 300, rarity: 1, max_stack: 1, icon: '1hswordt2', housing: false,
};
const CHAIR = {
  id: 'House_HousingItem_Chair_A', name: 'Settler Chair', category: 'Furniture', family: null, group: null,
  item_type: 'HousingItem', tier: 3, gear_score: null, max_gear_score: null, rarity: 0, max_stack: 5, icon: null, housing: true,
};

function query(url) {
  return Object.fromEntries(new URL(url, 'http://admin').searchParams);
}

test('the filters take whole gear scores in order and leave empty fields empty', () => {
  assert.deepEqual(gearFilters({}).filters, {
    text: '', category: '', family: '', tier: null, rarity: null, minGearScore: null, maxGearScore: null,
  });
  const { filters } = gearFilters({
    text: ' sword ', category: 'Weapons', family: 'OneHandedWeapons', tier: '2', rarity: '0', minGearScore: '100', maxGearScore: ' 700 ',
  });
  assert.deepEqual(filters, {
    text: 'sword', category: 'Weapons', family: 'OneHandedWeapons', tier: 2, rarity: 0, minGearScore: 100, maxGearScore: 700,
  });
  for (const bad of [{ minGearScore: '-1' }, { maxGearScore: '2.5' }, { minGearScore: 'high' }]) {
    assert.ok(gearFilters(bad).error, JSON.stringify(bad));
  }
  assert.match(gearFilters({ minGearScore: '600', maxGearScore: '500' }).error, /above/);
});

test('the items URL holds only the set filters, the page and the page size', () => {
  const empty = query(itemsUrl(gearFilters({}).filters, 0));
  assert.deepEqual(empty, { page: '0', per_page: String(PER_PAGE) });
  const { filters } = gearFilters({ text: 'iron & co', category: 'Weapons', rarity: '0', minGearScore: '100' });
  assert.deepEqual(query(itemsUrl(filters, 3)), {
    text: 'iron & co', category: 'Weapons', rarity: '0', min_gear_score: '100', page: '3', per_page: String(PER_PAGE),
  });
  assert.ok(itemsUrl(filters, 0).startsWith('/api/gm/items?'));
});

test('the families come from the picked category', () => {
  const groups = { categories: [{ name: 'Weapons', count: 2, families: [['OneHandedWeapons', 2]] }] };
  assert.deepEqual(familiesOf(groups, 'Weapons'), [['OneHandedWeapons', 2]]);
  assert.deepEqual(familiesOf(groups, ''), []);
  assert.deepEqual(familiesOf(groups, 'Furniture'), []);
});

test('an item shows its icon, facts and rarity', () => {
  assert.equal(iconUrl(SWORD), '/api/gm/item-icons/1hswordt2');
  assert.equal(iconUrl(CHAIR), null);
  assert.equal(itemFacts(SWORD), 'Weapons › OneHandedWeapons · Tier 2 · Gear score 200–300 · Uncommon · Stack 1');
  assert.equal(itemFacts(CHAIR), 'Furniture · Tier 3 · Common · Stack 5 · Housing');
  assert.equal(itemFacts({ ...SWORD, max_gear_score: 200 }).includes('Gear score 200 ·'), true);
  assert.equal(rarityName(RARITY_NAMES.length - 1), 'Legendary');
  assert.equal(rarityName(100), 'Rarity 100');
});

test('an item shows its perks and numbers, and says when the game has no name for it', () => {
  assert.equal(itemStats({ ...SWORD, perks: ['of the Soldier'], stats: ['Base damage 63'] }), 'of the Soldier · Base damage 63');
  assert.equal(itemStats(CHAIR), '');
  assert.equal(itemFacts({ ...SWORD, named: true }).includes('No name'), false);
  assert.match(itemFacts({ ...SWORD, named: false }), /No name in the game$/);
});

test('a give that fills many bag slots gets a warning first', () => {
  assert.equal(slotsFilled(SWORD, 50), 50);
  assert.equal(slotsFilled(CHAIR, 11), 3);
  assert.equal(slotsFilled({ ...SWORD, max_stack: null }, 50), null);
  assert.match(slotsWarning(SWORD, 50), /fills 50 bag slots/);
  assert.equal(slotsWarning(SWORD, MANY_SLOTS), '');
  assert.equal(slotsWarning(CHAIR, 25), '');
});

test('the page line counts from 1', () => {
  assert.equal(pageLabel({ page: 0, pages: 9, total: 512 }), 'Page 1 of 9 · 512 items');
  assert.equal(pageLabel({ page: 0, pages: 1, total: 1 }), 'Page 1 of 1 · 1 item');
});

test('the players to give to are sorted by name, bots only when asked', () => {
  const view = {
    players: [
      { entity: 3, name: 'Zulu', sim: 'sim-1', bot: false },
      { entity: 1, name: 'Bot1', sim: 'sim-2', bot: true },
      { entity: 2, name: 'Alpha', sim: 'sim-1' },
    ],
  };
  assert.deepEqual(givePlayers(view, false).map((player) => player.entity), [2, 3]);
  assert.deepEqual(givePlayers(view, true).map((player) => player.name), ['Alpha', 'Bot1', 'Zulu']);
  assert.deepEqual(givePlayers({}, true), []);
});
