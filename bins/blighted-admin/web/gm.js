// SPDX-License-Identifier: AGPL-3.0-or-later
// GM commands of the admin pages: checks what the forms hold and sends it.

const GM_PREFIX = '/api/gm/';
/** The name each admin rank shows on the pages. */
export const RANK_NAMES = Object.freeze({ csr: 'CSR', game_master: 'Game master', head_admin: 'Head admin' });
const ADMIN_HEADERS = Object.freeze({ 'X-Blighted-Admin': '1', 'Content-Type': 'application/json' });
/** Most GM mobs one spawn makes (the sim's limit). */
export const MAX_SPAWN = 50;
/** Lowest and highest creature level. */
export const LOWEST_LEVEL = 1;
export const HIGHEST_LEVEL = 65;

function numbers(texts) {
  const trimmed = texts.map((text) => String(text).trim());
  const values = trimmed.map(Number);
  const bad = trimmed.some((text) => text === '') || values.some((value) => !Number.isFinite(value));
  return bad ? null : values;
}

/** The suffix of every weapon mastery id (`GreatSwordAbilityTable`). */
const MASTERY_SUFFIX = 'AbilityTable';
/** The largest experience or rank amount the server takes (`u32`). */
const MAX_AMOUNT = 4294967295;
/** The largest map block number the server takes (`u16`). */
const MAX_BLOCK = 65535;

/** The whole number of `text` from `lowest` to `highest`, or null. */
function wholeNumber(text, lowest, highest) {
  const trimmed = String(text).trim();
  const value = Number(trimmed);
  return trimmed !== '' && Number.isSafeInteger(value) && value >= lowest && value <= highest ? value : null;
}

/** The name a page shows for a weapon mastery id: `GreatSword` for `GreatSwordAbilityTable`. */
export function masteryName(id) {
  return id.endsWith(MASTERY_SUFFIX) ? id.slice(0, -MASTERY_SUFFIX.length) : id;
}

/** The give-experience request for a player and an amount text, or an error text. */
export function experienceRequest(entity, amountText) {
  const amount = wholeNumber(amountText, 1, MAX_AMOUNT);
  return amount === null ? { error: 'The experience must be a whole number of 1 or more.' } : { request: { entity, amount } };
}

/** The set-level request for a player and a level text (1 to `maxLevel`), or an error text. */
export function levelRequest(entity, levelText, maxLevel) {
  const level = wholeNumber(levelText, 1, maxLevel);
  return level === null ? { error: `The level must be a whole number from 1 to ${maxLevel}.` } : { request: { entity, level } };
}

/** The give-mastery request for a player, a mastery id and an amount text, or an error text. */
export function masteryRequest(entity, mastery, amountText) {
  if (mastery === '') {
    return { error: 'Pick one weapon to give mastery experience to.' };
  }
  const amount = wholeNumber(amountText, 1, MAX_AMOUNT);
  return amount === null
    ? { error: 'The mastery experience must be a whole number of 1 or more.' }
    : { request: { entity, mastery, amount } };
}

/**
 * The set-mastery-rank request for a player, a mastery id ('' for every weapon) and a rank text
 * (1 to `maxRank`), or an error text.
 */
export function masteryRankRequest(entity, mastery, rankText, maxRank) {
  const rank = wholeNumber(rankText, 1, maxRank);
  return rank === null
    ? { error: `The rank must be a whole number from 1 to ${maxRank}.` }
    : { request: { entity, mastery: mastery === '' ? null : mastery, rank } };
}

/** The maintenance request for a minutes text (0 closes at once), or an error text. */
export function maintenanceRequest(minutesText) {
  const minutes = wholeNumber(minutesText, 0, MAX_AMOUNT);
  return minutes === null ? { error: 'The minutes must be a whole number of 0 or more.' } : { request: { minutes } };
}

/** The set-coins request for a player and a coins text, or an error text. */
export function coinsRequest(entity, coinsText) {
  const coins = wholeNumber(coinsText, 0, Number.MAX_SAFE_INTEGER);
  return coins === null ? { error: 'The coins must be a whole number of 0 or more.' } : { request: { entity, coins } };
}

/** The request that moves a player to its own place on another layer. */
export function layerMoveRequest(player, layer) {
  return { entity: player.entity, x: player.x, y: player.y, z: player.z, layer };
}

/** The request that gives a map block of a layer to another sim, or an error text. */
export function moveBlockRequest(layer, blockText, to) {
  const block = wholeNumber(blockText, 0, MAX_BLOCK);
  if (block === null) {
    return { error: 'Pick a map block.' };
  }
  return to ? { request: { layer, block, to } } : { error: 'Pick the sim that takes the block.' };
}

/** The teleport request for a player and the x, y and z field texts, or an error text. */
export function teleportRequest(entity, xText, yText, zText) {
  const values = numbers([xText, yText, zText]);
  if (!values) {
    return { error: 'x, y and z must be numbers (metres).' };
  }
  const [x, y, z] = values;
  return { request: { entity, x, y, z } };
}

/** The kinds of `/api/world/places`, in list order, with the word a place button shows. */
export const PLACE_KINDS = Object.freeze([
  ['settlement', 'Settlement'],
  ['outpost', 'Outpost'],
  ['fort', 'Fort'],
  ['shrine', 'Shrine'],
  ['expedition', 'Expedition'],
  ['raid', 'Raid'],
  ['trial', 'Trial'],
]);

/** How many places of each kind `places` holds, by kind. */
export function placeKindCounts(places) {
  const counts = new Map(PLACE_KINDS.map(([kind]) => [kind, 0]));
  for (const place of places) {
    counts.set(place.kind, (counts.get(place.kind) ?? 0) + 1);
  }
  return counts;
}

/**
 * The places of `kind` ('' for every kind) whose name or region holds `query` (any case), in
 * groups by region in the order they come: `[{ region, places }]`.
 */
export function placeGroups(places, query, kind) {
  const wanted = String(query).trim().toLowerCase();
  const groups = new Map();
  for (const place of places) {
    if (kind !== '' && place.kind !== kind) continue;
    if (wanted !== '' && !`${place.name} ${place.region}`.toLowerCase().includes(wanted)) continue;
    if (!groups.has(place.region)) groups.set(place.region, []);
    groups.get(place.region).push(place);
  }
  return [...groups].map(([region, members]) => ({ region, places: members }));
}

/** The teleport request that sends a player to a place. */
export function placeTeleportRequest(entity, place) {
  return { entity, x: place.x, y: place.y, z: place.z };
}

/** The distance on the map between two points of `x` and `y` metres, in metres. */
export function mapDistance(a, b) {
  return Math.hypot(a.x - b.x, a.y - b.y);
}

/**
 * The teleport-to-player requests that bring every other player that is no bot to `target`
 * (bots walk their own plan).
 */
export function bringAllRequests(target, players) {
  return players
    .filter((player) => player.entity !== target && !player.bot)
    .map((player) => ({ entity: player.entity, to_entity: target }));
}

/** The give-item request for a player, an item id and a quantity text, or an error text. */
export function itemRequest(entity, itemText, quantityText) {
  const item = String(itemText).trim();
  const quantity = Number(String(quantityText).trim() || '1');
  if (item === '') {
    return { error: 'Name an item id.' };
  }
  if (!Number.isInteger(quantity) || quantity < 1) {
    return { error: 'The quantity must be a whole number of 1 or more.' };
  }
  return { request: { entity, item, quantity } };
}

/** The quest start request for a player and the objective field text, or an error text. */
export function questRequest(entity, objectiveText) {
  const objective = String(objectiveText).trim();
  return objective === '' ? { error: 'Name an objective id.' } : { request: { entity, objective } };
}

/** The unlock request for a player and a quest or achievement id text, or an error text. */
export function unlockRequest(entity, idText) {
  const id = String(idText).trim();
  return id === '' ? { error: 'Name a quest id or an achievement id.' } : { request: { entity, id } };
}

/** Hours of a day and minutes of an hour, as `!time` takes them. */
const HOURS_PER_DAY = 24;
const MINUTES_PER_HOUR = 60;
/** The time-of-day read request: no time to set. */
export const TIME_OF_DAY_READ = Object.freeze({ set: null });
/** The time of day the Day and Night buttons set: noon and midnight. */
export const DAY_TIME = '12:00';
export const NIGHT_TIME = '0:00';

/** The time-of-day set request for an `hh:mm` text (0:00 to 23:59), or an error text. */
export function timeOfDayRequest(timeText) {
  const parts = String(timeText).trim().split(':');
  const [hour, minute] = parts.length === 2
    ? [wholeNumber(parts[0], 0, HOURS_PER_DAY - 1), wholeNumber(parts[1], 0, MINUTES_PER_HOUR - 1)]
    : [null, null];
  return hour === null || minute === null
    ? { error: 'The time is hh:mm, from 0:00 to 23:59.' }
    : { request: { set: { hour, minute } } };
}

/** The event start request for an event id, the point field texts and a layer, or an error text. */
export function eventStartRequest(eventText, xText, yText, zText, layer) {
  const event = String(eventText).trim();
  const values = numbers([xText, yText, zText]);
  if (event === '') {
    return { error: 'Pick an event.' };
  }
  if (!values) {
    return { error: 'Right-click the map, or type x, y and z, for the event point.' };
  }
  const [x, y, z] = values;
  return { request: { event, x, y, z, layer } };
}

/** The stop request of the picked event, or an error text. */
export function eventStopRequest(eventText) {
  const event = String(eventText).trim();
  return event === '' ? { error: 'Pick the event to stop.' } : { request: { event } };
}

/** The spawn request of the spawn form's field texts on a layer, or an error text. */
export function spawnRequest({ vitals, level, count, x, y, z }, layer) {
  const id = String(vitals).trim();
  const values = numbers([level, count, x, y, z]);
  if (id === '' || !values) {
    return { error: 'Name a vitals id; level, count, x, y and z must be numbers.' };
  }
  const [levelValue, countValue, xValue, yValue, zValue] = values;
  if (!Number.isInteger(levelValue) || levelValue < LOWEST_LEVEL || levelValue > HIGHEST_LEVEL) {
    return { error: `The level must be ${LOWEST_LEVEL} to ${HIGHEST_LEVEL}.` };
  }
  if (!Number.isInteger(countValue) || countValue < 1 || countValue > MAX_SPAWN) {
    return { error: `The count must be 1 to ${MAX_SPAWN}.` };
  }
  return { request: { vitals: id, level: levelValue, count: countValue, x: xValue, y: yValue, z: zValue, layer } };
}

/** Sends a GM command to `/api/gm/<path>`; gives the answer text and whether it worked. */
export async function sendGm(path, body) {
  const response = await fetch(`${GM_PREFIX}${path}`, {
    method: 'POST',
    headers: ADMIN_HEADERS,
    body: JSON.stringify(body),
  });
  return { ok: response.ok, text: await response.text() };
}

/** Sends a GM command and tells `say` what happens: sending, done (with the answer) or the failure. */
export async function sendGmAndSay(path, body, say) {
  say('Sending…');
  try {
    const answer = await sendGm(path, body);
    say(answer.ok ? `Done: ${answer.text}` : answer.text);
  } catch (failure) {
    say(`Not sent: ${failure.message ?? failure}`);
  }
}
