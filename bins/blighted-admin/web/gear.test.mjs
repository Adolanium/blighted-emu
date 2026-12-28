// SPDX-License-Identifier: AGPL-3.0-or-later
import { test } from 'node:test';
import assert from 'node:assert/strict';

import {
  MANY_SLOTS, PER_PAGE, RARITY_NAMES, familiesOf, gearFilters, heldFacts, heldGroups, iconUrl, itemFacts, itemStats,
  itemsUrl, pageLabel, playerChoices, playerItemsUrl, rarityName, removeQuestion, removeRequest, removeResult, slotName,
  slotsFilled, slotsWarning, withPresence,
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

const VIEW = {
  players: [
    { entity: 1, name: 'Bot1', sim: 'sim-a', bot: true },
    { entity: 2, name: 'Zulu', sim: 'sim-a', bot: false },
    { entity: 3, name: 'Alpha', sim: 'sim-b', bot: false },
  ],
};

test('the players to pick from are those in the game first, by name, bots only when asked', () => {
  const names = (choices) => choices.map((choice) => choice.name);
  assert.deepEqual(names(playerChoices(VIEW, [], '', false)), ['Alpha', 'Zulu']);
  assert.deepEqual(names(playerChoices(VIEW, [], '', true)), ['Alpha', 'Bot1', 'Zulu']);
  assert.deepEqual(names(playerChoices(VIEW, [], ' zu ', false)), ['Zulu']);
  assert.deepEqual(playerChoices({}, [], '', true), []);
  const characters = [
    { character: 'c-offline', name: 'Away' },
    { character: 'c-zulu', name: 'zulu' },
    { character: 'c-bot', name: 'Bot1' },
  ];
  const choices = playerChoices(VIEW, characters, '', false);
  assert.deepEqual(names(choices), ['Alpha', 'zulu', 'Away'], 'a known bot is left out');
  assert.deepEqual(choices[1], { name: 'zulu', character: 'c-zulu', entity: 2, sim: 'sim-a', online: true });
  assert.deepEqual(choices[2], { name: 'Away', character: 'c-offline', online: false });
});

test('a picked player follows the live view', () => {
  const picked = { name: 'alpha', character: 'c-alpha', online: false };
  assert.deepEqual(withPresence(picked, VIEW), { ...picked, entity: 3, sim: 'sim-b', online: true });
  assert.equal(withPresence({ name: 'Zulu', entity: 2, online: true }, {}).online, false);
});

test('a request names the character where the site knows it, else the entity', () => {
  assert.equal(playerItemsUrl({ name: 'Zulu', entity: 2 }), '/api/gm/player-items?entity=2');
  assert.equal(playerItemsUrl({ name: 'Zulu', entity: 2, character: 'c-zulu' }), '/api/gm/player-items?character=c-zulu');
});

const HELD = [
  { place: { Bag: 1 }, item: 'PotionHealthT1', name: 'Potion', quantity: 5, tier: 1, gear_score: null, locked: false },
  { place: { Worn: 24 }, item: '1hSwordT2', name: 'Iron Sword', quantity: 1, tier: 2, gear_score: 590, locked: true },
  { place: { Bag: 0 }, item: 'OreT1', name: 'Iron Ore', quantity: 40, tier: null, gear_score: null, locked: false },
  { place: { Worn: 0 }, item: 'HatT1', name: 'Hat', quantity: 1, tier: 1, gear_score: 100, locked: false },
];

test('the held stacks are the worn ones in slot order and the bag by name', () => {
  const all = heldGroups(HELD, '');
  assert.deepEqual(all.worn.map((item) => item.name), ['Hat', 'Iron Sword']);
  assert.deepEqual(all.bag.map((item) => item.name), ['Iron Ore', 'Potion']);
  const iron = heldGroups(HELD, ' IRON ');
  assert.deepEqual([iron.worn.length, iron.bag.length], [1, 1]);
  assert.equal(heldGroups(HELD, 'potionhealth').bag.length, 1);
});

test('a held stack shows its slot, tier, gear score, count and lock', () => {
  assert.equal(slotName({ Worn: 24 }), 'Weapon 1');
  assert.equal(slotName({ Worn: 41 }), 'Mandolin');
  assert.equal(slotName({ Worn: 45 }), 'Heart rune');
  assert.equal(slotName({ Worn: 44 }), 'Worn');
  assert.equal(slotName({ Bag: 0 }), '');
  assert.equal(heldFacts(HELD[1]), 'Weapon 1 · Tier 2 · Gear score 590 · ×1 · Locked');
  assert.equal(heldFacts(HELD[2]), '×40');
});

test('a remove takes from one stack, asks first and says what it did', () => {
  const choice = { name: 'Zulu', entity: 2 };
  assert.deepEqual(removeRequest(choice, HELD[2], '10').request, {
    entity: 2, item: 'OreT1', stack: { place: { Bag: 0 }, quantity: 10 },
  });
  for (const bad of ['0', '41', '', 'all', '1.5']) {
    assert.ok(removeRequest(choice, HELD[2], bad).error, bad);
  }
  assert.equal(removeQuestion(HELD[2], 10, 'Zulu'), 'Remove 10 × Iron Ore from Zulu?');
  assert.equal(removeQuestion(HELD[1], 1, 'Zulu'), 'Remove 1 × Iron Sword from Zulu (worn: Weapon 1)?');
  assert.equal(removeResult({ ok: true, text: 'done' }, 10, HELD[2], 'Zulu'), 'Removed 10 × Iron Ore from Zulu.');
  assert.equal(removeResult({ ok: false, text: 'failed: the bag is full' }, 1, HELD[2], 'Zulu'), 'Not removed: the bag is full');
});
