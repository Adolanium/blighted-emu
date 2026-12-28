// SPDX-License-Identifier: AGPL-3.0-or-later
// The gear page model: the item list query, the filters, the item facts, the players to pick
// from and what one of them wears and carries. The page itself is gear-page.js; a give and a
// remove go through gm.js (`give-item`, `take-item`).

const ITEMS_URL = '/api/gm/items';
const PLAYER_ITEMS_URL = '/api/gm/player-items';
const ICON_PREFIX = '/api/gm/item-icons/';
/** Items one page of the list shows. */
export const PER_PAGE = 60;
/** Bag slots one give fills before the page asks again. */
export const MANY_SLOTS = 5;
/** The name of each rarity, from 0 (the game's rarity steps). */
export const RARITY_NAMES = Object.freeze(['Common', 'Uncommon', 'Rare', 'Epic', 'Legendary']);

/**
 * The name of each worn paperdoll slot (the client enum `PaperdollSlotAlias`, build 25810808).
 * Slot 41 is left out: the sim wears a heart rune there, and the enum names it the mandolin.
 */
const SLOT_NAMES = Object.freeze({
  0: 'Head', 1: 'Chest', 2: 'Hands', 3: 'Legs', 4: 'Feet', 5: 'Amulet', 6: 'Earring', 7: 'Ring', 9: 'Gathering hand',
  14: 'Quick slot 1', 15: 'Quick slot 2', 16: 'Quick slot 3', 17: 'Quick slot 4', 18: 'Quick slot 5', 19: 'Quick slot 6',
  24: 'Weapon 1', 25: 'Weapon 2', 26: 'Weapon 3', 27: 'Off hand 1', 28: 'Off hand 2', 29: 'Off hand 3',
  30: 'Bag 1', 31: 'Bag 2', 32: 'Bag 3',
  33: 'Logging tool', 34: 'Skinning tool', 35: 'Harvesting tool', 36: 'Mining tool', 37: 'Fishing pole', 38: 'Azoth staff',
  39: 'Flute', 40: 'Guitar', 41: 'Mandolin', 42: 'Upright bass', 43: 'Drums', 45: 'Heart rune', 48: 'Mount gear 1', 49: 'Mount gear 2',
});

/** The name of rarity `rarity`: its game name, else `Rarity <n>`. */
export function rarityName(rarity) {
  return RARITY_NAMES[rarity] ?? `Rarity ${rarity}`;
}

/** The whole number of `text` of 0 or more, null for an empty text, NaN for another. */
function optionalWhole(text) {
  const trimmed = String(text ?? '').trim();
  if (trimmed === '') {
    return null;
  }
  const value = Number(trimmed);
  return Number.isSafeInteger(value) && value >= 0 ? value : Number.NaN;
}

/**
 * The filters of the form texts `{ text, category, family, tier, rarity, minGearScore,
 * maxGearScore }`, or an error text.
 */
export function gearFilters(form) {
  const minGearScore = optionalWhole(form.minGearScore);
  const maxGearScore = optionalWhole(form.maxGearScore);
  if (Number.isNaN(minGearScore) || Number.isNaN(maxGearScore)) {
    return { error: 'A gear score must be a whole number of 0 or more.' };
  }
  if (minGearScore !== null && maxGearScore !== null && minGearScore > maxGearScore) {
    return { error: 'The lowest gear score is above the highest.' };
  }
  return {
    filters: {
      text: String(form.text ?? '').trim(),
      category: form.category ?? '',
      family: form.family ?? '',
      tier: optionalWhole(form.tier),
      rarity: optionalWhole(form.rarity),
      minGearScore,
      maxGearScore,
    },
  };
}

/** The items URL of `filters` (from gearFilters) at `page` (from 0); empty filters are left out. */
export function itemsUrl(filters, page) {
  const values = [
    ['text', filters.text],
    ['category', filters.category],
    ['family', filters.family],
    ['tier', filters.tier],
    ['rarity', filters.rarity],
    ['min_gear_score', filters.minGearScore],
    ['max_gear_score', filters.maxGearScore],
    ['page', page],
    ['per_page', PER_PAGE],
  ].filter(([, value]) => value !== null && value !== undefined && value !== '');
  return `${ITEMS_URL}?${new URLSearchParams(values.map(([key, value]) => [key, String(value)]))}`;
}

/** The families of `category` in `groups` (from `/api/gm/item-groups`), as [name, count]. */
export function familiesOf(groups, category) {
  return groups.categories.find((group) => group.name === category)?.families ?? [];
}

/** The URL of the icon of `item`, or null when it has none. */
export function iconUrl(item) {
  return item.icon ? `${ICON_PREFIX}${encodeURIComponent(item.icon)}` : null;
}

/** The gear score text of `item`: `200`, `200–300`, or '' when it has none. */
function gearScoreText(item) {
  if (item.gear_score === null || item.gear_score === undefined) {
    return '';
  }
  const top = item.max_gear_score;
  return top !== null && top !== undefined && top !== item.gear_score ? `${item.gear_score}–${top}` : String(item.gear_score);
}

/** The facts line of `item`: category, family, tier, gear score, rarity, stack size, housing. */
export function itemFacts(item) {
  const score = gearScoreText(item);
  return [
    item.family ? `${item.category} › ${item.family}` : item.category,
    item.tier !== null && item.tier !== undefined ? `Tier ${item.tier}` : '',
    score ? `Gear score ${score}` : '',
    rarityName(item.rarity),
    item.max_stack ? `Stack ${item.max_stack}` : '',
    item.housing ? 'Housing' : '',
    item.named === false ? 'No name in the game' : '',
  ].filter(Boolean).join(' · ');
}

/** The perks and numbers line of `item`, '' when it has none. */
export function itemStats(item) {
  return [...(item.perks ?? []), ...(item.stats ?? [])].join(' · ');
}

/** The bag slots that `quantity` of `item` fills; null for an item with no stack size. */
export function slotsFilled(item, quantity) {
  return item.max_stack ? Math.ceil(quantity / item.max_stack) : null;
}

/** The warning for a give of `quantity` of `item` that fills many bag slots, else ''. */
export function slotsWarning(item, quantity) {
  const slots = slotsFilled(item, quantity);
  return slots !== null && slots > MANY_SLOTS
    ? `${quantity} × ${item.name} fills ${slots} bag slots (stack size ${item.max_stack}). Press Give again to do it.`
    : '';
}

/** The page line of an items page: `Page 2 of 9 · 512 items`. */
export function pageLabel(page) {
  const items = page.total === 1 ? '1 item' : `${page.total} items`;
  return `Page ${page.page + 1} of ${page.pages} · ${items}`;
}

/**
 * `choice` with its presence in the live view (`/api/live/view`): the entity and sim of the
 * player of that name, when one is in the game.
 */
export function withPresence(choice, view) {
  const live = (view.players ?? []).find((player) => player.name.toLowerCase() === choice.name.toLowerCase());
  return { ...choice, entity: live?.entity, sim: live?.sim, online: Boolean(live) };
}

/**
 * The players to pick from, those in the game first, each part by name: the characters of the
 * world that the server found (`/api/staff/characters`, where the site has them) and the players
 * of the live view whose name holds `search`; bots only when `withBots`.
 */
export function playerChoices(view, characters, search, withBots) {
  const wanted = String(search).trim().toLowerCase();
  const byName = new Map(characters.map((row) => [
    row.name.toLowerCase(),
    { name: row.name, character: row.character, online: false },
  ]));
  for (const player of view.players ?? []) {
    const key = player.name.toLowerCase();
    if (player.bot && !withBots) {
      byName.delete(key);
    } else if (key.includes(wanted)) {
      byName.set(key, withPresence(byName.get(key) ?? { name: player.name }, view));
    }
  }
  return [...byName.values()].sort((a, b) => b.online - a.online || a.name.localeCompare(b.name));
}

/** Who a request means: the character where the site knows it, else the player in the game. */
function holderOf(choice) {
  return choice.character ? { character: choice.character } : { entity: choice.entity };
}

/** The address of what the picked player wears and carries. */
export function playerItemsUrl(choice) {
  return `${PLAYER_ITEMS_URL}?${new URLSearchParams(holderOf(choice))}`;
}

/** The slot name of a worn item's place; '' for a place in the bag. */
export function slotName(place) {
  return place.Worn === undefined ? '' : SLOT_NAMES[place.Worn] ?? 'Worn';
}

/**
 * The stacks of `items` whose name or id holds `text`: the worn ones in slot order and the bag's
 * by name.
 */
export function heldGroups(items, text) {
  const wanted = String(text).trim().toLowerCase();
  const found = items.filter((item) => item.name.toLowerCase().includes(wanted) || item.item.toLowerCase().includes(wanted));
  return {
    worn: found.filter((item) => item.place.Worn !== undefined).sort((a, b) => a.place.Worn - b.place.Worn),
    bag: found.filter((item) => item.place.Worn === undefined).sort((a, b) => a.name.localeCompare(b.name)),
  };
}

/** The facts line of a held stack: slot, tier, gear score, count and lock. */
export function heldFacts(item) {
  return [
    slotName(item.place),
    item.tier !== null && item.tier !== undefined ? `Tier ${item.tier}` : '',
    item.gear_score !== null && item.gear_score !== undefined ? `Gear score ${item.gear_score}` : '',
    `×${item.quantity}`,
    item.locked ? 'Locked' : '',
  ].filter(Boolean).join(' · ');
}

/** The request that removes `quantityText` of a held stack from the picked player, or an error text. */
export function removeRequest(choice, item, quantityText) {
  const quantity = optionalWhole(quantityText);
  if (quantity === null || Number.isNaN(quantity) || quantity < 1 || quantity > item.quantity) {
    return { error: `The number to remove must be from 1 to ${item.quantity}.` };
  }
  return { request: { ...holderOf(choice), item: item.item, stack: { place: item.place, quantity } } };
}

/** The question the page asks before it removes `quantity` of a held stack from `name`. */
export function removeQuestion(item, quantity, name) {
  const slot = slotName(item.place);
  return `Remove ${quantity} × ${item.name} from ${name}${slot ? ` (worn: ${slot})` : ''}?`;
}

/** The line that says what a remove did: `answer` is `{ ok, text }` of `sendGm`. */
export function removeResult(answer, quantity, item, name) {
  return answer.ok
    ? `Removed ${quantity} × ${item.name} from ${name}.`
    : `Not removed: ${answer.text.replace(/^failed: /, '')}`;
}
