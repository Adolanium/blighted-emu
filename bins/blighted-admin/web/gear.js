// SPDX-License-Identifier: AGPL-3.0-or-later
// The gear page model: the item list query, the filters, the item facts and the players to give
// to. The page itself is gear-page.js; a give goes through gm.js (`give-item`).

const ITEMS_URL = '/api/gm/items';
const ICON_PREFIX = '/api/gm/item-icons/';
/** Items one page of the list shows. */
export const PER_PAGE = 60;
/** Bag slots one give fills before the page asks again. */
export const MANY_SLOTS = 5;
/** The name of each rarity, from 0 (the game's rarity steps). */
export const RARITY_NAMES = Object.freeze(['Common', 'Uncommon', 'Rare', 'Epic', 'Legendary']);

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

/** The players of a live view (`/api/live/view`) to give to, by name; bots only when `withBots`. */
export function givePlayers(view, withBots) {
  return (view.players ?? [])
    .filter((player) => withBots || !player.bot)
    .map((player) => ({ entity: player.entity, name: player.name, sim: player.sim, bot: Boolean(player.bot) }))
    .sort((a, b) => a.name.localeCompare(b.name));
}
