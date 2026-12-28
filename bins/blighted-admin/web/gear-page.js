// SPDX-License-Identifier: AGPL-3.0-or-later
// The gear page: pick a player, see what they wear and carry and remove from it, or give them
// any item of the game, found by name, id and group.

import {
  familiesOf, gearFilters, heldFacts, heldGroups, iconUrl, itemFacts, itemStats, itemsUrl, pageLabel,
  playerChoices, playerItemsUrl, rarityName, removeQuestion, removeRequest, removeResult, slotsWarning, withPresence,
} from '/web/gear.js';
import { RANK_NAMES, itemRequest, sendGm, sendGmAndSay } from '/web/gm.js';
import { charactersUrl } from '/web/staff.js';

const ME_URL = '/api/auth/me';
const GROUPS_URL = '/api/gm/item-groups';
const VIEW_URL = '/api/live/view';
const GIVE_PATH = 'give-item';
const TAKE_PATH = 'take-item';
/** How often the players list is read again. */
const PLAYERS_REFRESH_MS = 5000;
/** The players list is read this long after the last key of its search, ms. */
const SEARCH_DELAY_MS = 250;
/** Most characters of the world one search of the players list reads. */
const CHARACTER_ROWS = 25;
/** The answers of a site that keeps no character list for this viewer (no `[staff]`, or a rank). */
const NO_CHARACTER_LIST = Object.freeze([403, 404]);

const byId = (id) => document.getElementById(id);
const status = byId('status');
const playerSearch = byId('player-search');
const heldText = byId('held-text');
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
/** The last live view, and the characters the last search found. */
let view = {};
let characters = [];
/** Whether the site lists the world's characters: until it says it does not. */
let listsCharacters = true;
/** The picked player, and what the last read says they wear and carry. */
let chosen = null;
let held = null;
/** Why their items are not shown. */
let heldProblem = '';
/** The number of the last read of their items: an older answer is dropped. */
let heldRead = 0;
let showsHeld = false;
let searchTimer = null;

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
  showGiveState();
}

/** A give and a take all need the player in the game: says why when they cannot run. */
function showGiveState() {
  const ready = Boolean(chosen?.online);
  byId('give').querySelector('button[type="submit"]').disabled = !ready;
  byId('take').disabled = !ready;
  let note = '';
  if (!chosen) {
    note = 'Pick a player first.';
  } else if (!chosen.online) {
    note = `${chosen.name} is not in the game: a give needs the player in the game.`;
  }
  byId('give-note').textContent = note;
}

/** The icon box of an item; empty (and marked so) when the game has no icon for it. */
function iconBox(item) {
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
  return icon;
}

function itemRow(item) {
  const row = document.createElement('li');
  const button = document.createElement('button');
  button.type = 'button';
  button.className = 'gear-item';
  button.setAttribute('aria-pressed', String(pickedItem?.id === item.id));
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
  button.append(iconBox(item), text);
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

function showPlayers() {
  const choices = playerChoices(view, characters, playerSearch.value, showBots.checked);
  const online = choices.filter((choice) => choice.online).length;
  byId('player-count').textContent = `${online} in the game`;
  byId('player-hint').textContent = listsCharacters
    ? 'Players in the game come first. Type a name to find anyone.'
    : 'Only players in the game now are listed.';
  if (choices.length === 0) {
    const empty = document.createElement('li');
    empty.className = 'empty';
    empty.textContent = playerSearch.value.trim() === '' ? 'No one is in the game now.' : 'No player has that name.';
    byId('players').replaceChildren(empty);
    return;
  }
  byId('players').replaceChildren(...choices.map((choice) => {
    const row = document.createElement('li');
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'player-choice';
    button.setAttribute('aria-pressed', String(chosen?.name === choice.name));
    const name = document.createElement('b');
    name.textContent = choice.name;
    const state = document.createElement('small');
    state.textContent = choice.online ? `In the game · ${choice.sim}` : 'Not in the game';
    button.append(name, state);
    button.addEventListener('click', () => pickPlayer(choice));
    row.append(button);
    return row;
  }));
}

/** The players in the game and, where the site has them, the characters the search finds. */
async function loadPlayers() {
  const response = await fetch(VIEW_URL);
  if (!response.ok) {
    say(`Players: ${response.status} ${await response.text()}`);
    return;
  }
  view = await response.json();
  if (listsCharacters) {
    const found = await fetch(charactersUrl(playerSearch.value.trim(), CHARACTER_ROWS, 0));
    if (found.ok) {
      characters = (await found.json()).rows;
    } else if (NO_CHARACTER_LIST.includes(found.status)) {
      listsCharacters = false;
    } else {
      say(`Characters: ${found.status} ${await found.text()}`);
    }
  }
  if (chosen) {
    const now = withPresence(chosen, view);
    const changed = now.online !== chosen.online || now.entity !== chosen.entity;
    chosen = now;
    if (changed) {
      showGiveState();
      await loadHeld();
    }
  }
  showPlayers();
}

/** Loads the players list; a failure is said on the page. */
function refreshPlayers() {
  return loadPlayers().catch((failure) => say(String(failure.message ?? failure)));
}

function showView(wantsHeld) {
  showsHeld = wantsHeld;
  byId('held-panel').hidden = !showsHeld;
  byId('catalog-panel').hidden = showsHeld;
  byId('filter-panel').hidden = showsHeld;
  byId('picked').hidden = showsHeld || !pickedItem;
  byId('view-held').setAttribute('aria-pressed', String(showsHeld));
  byId('view-give').setAttribute('aria-pressed', String(!showsHeld));
}

async function pickPlayer(choice) {
  chosen = choice;
  held = null;
  say('');
  showPlayers();
  showGiveState();
  showView(true);
  await loadHeld();
}

/** One held stack: its icon, name and facts, and its remove. */
function heldRow(item) {
  const row = document.createElement('li');
  row.className = 'held-item';
  row.title = item.item;
  const text = document.createElement('span');
  const name = document.createElement('b');
  name.textContent = item.name;
  const facts = document.createElement('small');
  facts.textContent = heldFacts(item);
  text.append(name, facts);
  const actions = document.createElement('span');
  actions.className = 'held-actions';
  let count = null;
  if (item.quantity > 1) {
    count = document.createElement('input');
    count.type = 'number';
    count.min = '1';
    count.max = String(item.quantity);
    count.value = String(item.quantity);
    count.setAttribute('aria-label', `how many ${item.name} to remove`);
    actions.append(count);
  }
  const remove = document.createElement('button');
  remove.type = 'button';
  remove.className = 'danger';
  remove.textContent = 'Remove';
  remove.addEventListener('click', () => removeHeld(item, count ? count.value : String(item.quantity), remove));
  actions.append(remove);
  row.append(iconBox(item), text, actions);
  return row;
}

function heldSection(title, items) {
  if (items.length === 0) {
    return [];
  }
  const heading = document.createElement('h3');
  heading.textContent = `${title} (${items.length})`;
  const list = document.createElement('ul');
  list.className = 'list held-items';
  list.append(...items.map(heldRow));
  return [heading, list];
}

/** A line where the held list has nothing to show. */
function heldEmpty(text) {
  const line = document.createElement('p');
  line.className = 'hint';
  line.textContent = text;
  byId('held').replaceChildren(line);
}

function showHeld() {
  byId('held-title').textContent = chosen ? `Items of ${chosen.name}` : 'Their items';
  byId('held-count').textContent = held?.items ? `${held.items.length} stacks` : '';
  byId('held-note').textContent = held && !held.online
    ? 'Not in the game: these are the saved items. A remove changes the save.'
    : '';
  if (!chosen) {
    heldEmpty('Pick a player to see what they wear and carry.');
    return;
  }
  if (!held) {
    heldEmpty(heldProblem || 'Reading their items…');
    return;
  }
  if (held.items === null) {
    heldEmpty('No items are saved for this character yet.');
    return;
  }
  const { worn, bag } = heldGroups(held.items, heldText.value);
  const sections = [...heldSection('Equipped', worn), ...heldSection('Bags', bag)];
  if (sections.length === 0) {
    heldEmpty(held.items.length === 0 ? 'They have no items.' : 'No item of theirs matches.');
    return;
  }
  byId('held').replaceChildren(...sections);
}

/** Reads the picked player's items again. */
async function loadHeld() {
  heldRead += 1;
  const read = heldRead;
  heldProblem = '';
  showHeld();
  if (!chosen) {
    return;
  }
  let answer = null;
  let problem = '';
  try {
    const response = await fetch(playerItemsUrl(chosen));
    if (response.ok) {
      answer = await response.json();
    } else {
      problem = `Their items were not read: ${await response.text()}`;
    }
  } catch (failure) {
    problem = `Their items were not read: ${failure.message ?? failure}`;
  }
  if (read !== heldRead) {
    return;
  }
  held = answer;
  heldProblem = problem;
  showHeld();
}

async function removeHeld(item, quantityText, button) {
  const { request, error } = removeRequest(chosen, item, quantityText);
  if (error) {
    say(error);
    return;
  }
  const { quantity } = request.stack;
  const { name } = chosen;
  if (!window.confirm(removeQuestion(item, quantity, name))) {
    return;
  }
  button.disabled = true;
  say('Removing…');
  try {
    say(removeResult(await sendGm(TAKE_PATH, request), quantity, item, name));
  } catch (failure) {
    say(`Not sent: ${failure.message ?? failure}`);
  }
  await loadHeld();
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
showBots.addEventListener('change', refreshPlayers);
byId('player-form').addEventListener('submit', (event) => {
  event.preventDefault();
  refreshPlayers();
});
playerSearch.addEventListener('input', () => {
  showPlayers();
  clearTimeout(searchTimer);
  searchTimer = setTimeout(refreshPlayers, SEARCH_DELAY_MS);
});
byId('view-give').addEventListener('click', () => showView(false));
byId('view-held').addEventListener('click', () => {
  showView(true);
  loadHeld();
});
byId('held-reload').addEventListener('click', loadHeld);
byId('held-form').addEventListener('submit', (event) => event.preventDefault());
heldText.addEventListener('input', showHeld);

byId('give').addEventListener('submit', async (event) => {
  event.preventDefault();
  if (!chosen?.online) {
    showGiveState();
    return;
  }
  const { request, error } = itemRequest(chosen.entity, pickedItem.id, byId('quantity').value);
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
  const player = chosen.name;
  await sendGmAndSay(GIVE_PATH, request, (text) => say(`${request.quantity} × ${name} to ${player}: ${text}`));
  await loadHeld();
});
byId('take').addEventListener('click', async () => {
  if (!chosen?.online) {
    showGiveState();
    return;
  }
  const { id, name } = pickedItem;
  const player = chosen.name;
  if (!window.confirm(`Take every ${name} from ${player}, worn ones too?`)) {
    return;
  }
  await sendGmAndSay(TAKE_PATH, { entity: chosen.entity, item: id }, (text) => say(`${name} from ${player}: ${text}`));
  await loadHeld();
});

const meResponse = await fetch(ME_URL);
if (meResponse.ok) {
  const me = await meResponse.json();
  byId('me').textContent = `${me.actor.username} · ${RANK_NAMES[me.actor.rank]} · ${me.mode} mode`;
}
showHeld();
showGiveState();
await Promise.all([loadGroups(), loadItems(0), loadPlayers()]);
// `/gear?player=<entity>` from the gm controls opens that player
const linked = Number(new URLSearchParams(window.location.search).get('player'));
const linkedPlayer = (view.players ?? []).find((player) => player.entity === linked);
if (linkedPlayer) {
  const choice = playerChoices(view, characters, '', true).find((found) => found.name === linkedPlayer.name);
  await pickPlayer(choice ?? withPresence({ name: linkedPlayer.name }, view));
}
setInterval(refreshPlayers, PLAYERS_REFRESH_MS);
