// SPDX-License-Identifier: AGPL-3.0-or-later
// The gear page: every item of the game, found by name, id and group, given to a player in the
// game through the GM give route.

import {
  familiesOf, gearFilters, givePlayers, iconUrl, itemFacts, itemStats, itemsUrl, pageLabel, rarityName,
  slotsWarning,
} from '/web/gear.js';
import { RANK_NAMES, itemRequest, sendGmAndSay } from '/web/gm.js';

const ME_URL = '/api/auth/me';
const GROUPS_URL = '/api/gm/item-groups';
const VIEW_URL = '/api/live/view';
const GIVE_PATH = 'give-item';
const TAKE_PATH = 'take-item';
/** How often the players list is read again. */
const PLAYERS_REFRESH_MS = 5000;

const byId = (id) => document.getElementById(id);
const status = byId('status');
const playerSelect = byId('player');
const showBots = byId('show-bots');
const category = byId('category');
const family = byId('family');

/** The filters of the last search, and the page shown. */
let filters = gearFilters({}).filters;
let page = { page: 0, pages: 1, total: 0, items: [] };
/** The item picked to give. */
let pickedItem = null;
/** The give the page warned about: the same one sent again goes out. */
let warnedGive = '';
let groups = { total: 0, categories: [], tiers: [], rarities: [] };

function say(text) {
  status.textContent = text;
}

function option(value, text) {
  const element = document.createElement('option');
  element.value = String(value);
  element.textContent = text;
  return element;
}

/** Puts `options` after the first ("every ...") option of `select`. */
function fillSelect(select, options) {
  select.replaceChildren(select.options[0], ...options);
}

function fillFamilies() {
  const families = familiesOf(groups, category.value);
  fillSelect(family, families.map(([name, count]) => option(name, `${name} (${count})`)));
  family.disabled = families.length === 0;
}

async function loadGroups() {
  const response = await fetch(GROUPS_URL);
  if (!response.ok) {
    say(`Item groups: ${response.status} ${await response.text()}`);
    return;
  }
  groups = await response.json();
  byId('item-total').textContent = `${groups.total} items`;
  fillSelect(category, groups.categories.map((group) => option(group.name, `${group.name} (${group.count})`)));
  fillSelect(byId('tier'), groups.tiers.map((tier) => option(tier, `Tier ${tier}`)));
  fillSelect(byId('rarity'), groups.rarities.map((rarity) => option(rarity, rarityName(rarity))));
  fillFamilies();
}

function showPicked() {
  byId('picked').hidden = !pickedItem;
  if (!pickedItem) {
    return;
  }
  byId('picked-name').textContent = pickedItem.name;
  byId('picked-facts').textContent = `${pickedItem.id} · ${itemFacts(pickedItem)}`;
  byId('picked-stats').textContent = itemStats(pickedItem);
}

function itemRow(item) {
  const row = document.createElement('li');
  const button = document.createElement('button');
  button.type = 'button';
  button.className = 'gear-item';
  button.setAttribute('aria-pressed', String(pickedItem?.id === item.id));
  const url = iconUrl(item);
  const icon = document.createElement('span');
  icon.className = 'gear-icon';
  if (url) {
    const image = document.createElement('img');
    image.src = url;
    image.alt = '';
    image.loading = 'lazy';
    image.addEventListener('error', () => image.remove());
    icon.append(image);
  }
  const text = document.createElement('span');
  const name = document.createElement('b');
  name.textContent = item.name;
  const facts = document.createElement('small');
  facts.textContent = `${item.id} · ${itemFacts(item)}`;
  text.append(name, facts);
  const stats = itemStats(item);
  if (stats) {
    const line = document.createElement('small');
    line.textContent = stats;
    line.title = stats;
    text.append(line);
  }
  button.append(icon, text);
  button.addEventListener('click', () => {
    pickedItem = item;
    showPicked();
    showItems();
  });
  row.append(button);
  return row;
}

function showItems() {
  byId('page-label').textContent = pageLabel(page);
  byId('previous').disabled = page.page === 0;
  byId('next').disabled = page.page + 1 >= page.pages;
  if (page.items.length === 0) {
    const empty = document.createElement('li');
    empty.className = 'empty';
    empty.textContent = 'No item matches.';
    byId('items').replaceChildren(empty);
    return;
  }
  byId('items').replaceChildren(...page.items.map(itemRow));
}

async function loadItems(pageIndex) {
  const response = await fetch(itemsUrl(filters, pageIndex));
  if (!response.ok) {
    say(`Items: ${response.status} ${await response.text()}`);
    return;
  }
  page = await response.json();
  showItems();
}

/** The players in the game, kept picked across reads. */
async function loadPlayers() {
  const response = await fetch(VIEW_URL);
  if (!response.ok) {
    say(`Players: ${response.status} ${await response.text()}`);
    return;
  }
  const players = givePlayers(await response.json(), showBots.checked);
  const chosen = playerSelect.value;
  byId('player-count').textContent = players.length === 1 ? '1 in the game' : `${players.length} in the game`;
  if (players.length === 0) {
    playerSelect.replaceChildren(option('', 'No one is in the game now'));
    playerSelect.disabled = true;
    return;
  }
  playerSelect.disabled = false;
  playerSelect.replaceChildren(...players.map((player) => option(player.entity, `${player.name} · ${player.sim}`)));
  if (players.some((player) => String(player.entity) === chosen)) {
    playerSelect.value = chosen;
  }
}

function search() {
  const read = gearFilters({
    text: byId('text').value,
    category: category.value,
    family: family.value,
    tier: byId('tier').value,
    rarity: byId('rarity').value,
    minGearScore: byId('min-gear-score').value,
    maxGearScore: byId('max-gear-score').value,
  });
  if (read.error) {
    say(read.error);
    return;
  }
  filters = read.filters;
  loadItems(0);
}

byId('filters').addEventListener('submit', (event) => {
  event.preventDefault();
  search();
});
for (const select of [category, family, byId('tier'), byId('rarity')]) {
  select.addEventListener('change', () => {
    if (select === category) {
      fillFamilies();
    }
    search();
  });
}
byId('clear').addEventListener('click', () => {
  byId('filters').reset();
  fillFamilies();
  search();
});
byId('previous').addEventListener('click', () => loadItems(page.page - 1));
byId('next').addEventListener('click', () => loadItems(page.page + 1));
showBots.addEventListener('change', loadPlayers);

/** The name of the picked player; says so and gives null when none is picked. */
function pickedPlayer() {
  if (playerSelect.disabled || playerSelect.value === '') {
    say('Pick a player in the game first.');
    return null;
  }
  return playerSelect.selectedOptions[0].textContent;
}

byId('give').addEventListener('submit', (event) => {
  event.preventDefault();
  const player = pickedPlayer();
  if (player === null) {
    return;
  }
  const { request, error } = itemRequest(Number(playerSelect.value), pickedItem.id, byId('quantity').value);
  if (error) {
    say(error);
    return;
  }
  const warning = slotsWarning(pickedItem, request.quantity);
  const give = JSON.stringify(request);
  if (warning && warnedGive !== give) {
    warnedGive = give;
    say(warning);
    return;
  }
  warnedGive = '';
  const { name } = pickedItem;
  sendGmAndSay(GIVE_PATH, request, (text) => say(`${request.quantity} × ${name} to ${player}: ${text}`));
});
byId('take').addEventListener('click', () => {
  const player = pickedPlayer();
  if (player === null) {
    return;
  }
  const { id, name } = pickedItem;
  if (!window.confirm(`Take every ${name} from ${player}, worn ones too?`)) {
    return;
  }
  sendGmAndSay(TAKE_PATH, { entity: Number(playerSelect.value), item: id }, (text) => say(`${name} from ${player}: ${text}`));
});

const meResponse = await fetch(ME_URL);
if (meResponse.ok) {
  const me = await meResponse.json();
  byId('me').textContent = `${me.actor.username} · ${RANK_NAMES[me.actor.rank]} · ${me.mode} mode`;
}
await Promise.all([loadGroups(), loadItems(0), loadPlayers()]);
setInterval(() => loadPlayers().catch((failure) => say(String(failure.message ?? failure))), PLAYERS_REFRESH_MS);
