// SPDX-License-Identifier: AGPL-3.0-or-later
// Staff actions of the admin pages: the request of each form, the list addresses, and the
// sending.

const STAFF_PREFIX = '/api/staff/';
const ADMIN_HEADERS = Object.freeze({ 'X-Blighted-Admin': '1', 'Content-Type': 'application/json' });
/** The ranks from lowest to highest: a higher rank does all a lower one does. */
export const RANK_ORDER = Object.freeze(['csr', 'game_master', 'head_admin']);
/** Longest reason, outcome and warning, in characters (the server's limit). */
export const MAX_TEXT_CHARS = 500;
/** Longest mute and jail, in minutes: 30 days (the server's limit). */
export const MAX_HOLD_MINUTES = 30 * 24 * 60;
/** Longest temporary ban, in hours: 365 days (the server's limit). */
export const MAX_BAN_HOURS = 365 * 24;
/** Most rows one rollback takes back (the server's limit). */
export const MAX_ROLLBACK_ROWS = 100;
/** Coin values are hundredths of a coin. */
const HUNDREDTHS = 100;
const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** Whether `rank` reaches the lowest rank of `action` in `roles` (the rows of `/api/staff/roles`). */
export function mayDo(rank, action, roles) {
  const role = roles.find((row) => row.action === action);
  return role !== undefined && RANK_ORDER.indexOf(rank) >= RANK_ORDER.indexOf(role.rank);
}

/** The trimmed character id of `text`, or null when it is no id. */
export function characterId(text) {
  const trimmed = String(text).trim();
  return UUID_PATTERN.test(trimmed) ? trimmed.toLowerCase() : null;
}

/** The error text of a reason, an outcome or a warning `text` named `what`, or null. */
function textError(what, text) {
  const trimmed = String(text).trim();
  if (trimmed === '') return `Write ${what}.`;
  if (trimmed.length > MAX_TEXT_CHARS) return `The text of ${what} is longer than ${MAX_TEXT_CHARS} characters.`;
  return null;
}

/** The whole number of `text` from `lowest` to `highest`, or null. */
function wholeNumber(text, lowest, highest) {
  const trimmed = String(text).trim();
  const value = Number(trimmed);
  return trimmed !== '' && Number.isSafeInteger(value) && value >= lowest && value <= highest ? value : null;
}

/** The checks of every action on a character: its id and the reason. */
function target(characterText, reasonText) {
  const character = characterId(characterText);
  if (!character) return { error: 'Pick a report or a row, or type a character id.' };
  const error = textError('a reason', reasonText);
  return error ? { error } : { character, reason: String(reasonText).trim() };
}

/** The warn request, or an error text. */
export function warnRequest(characterText, warningText, reasonText) {
  const checked = target(characterText, reasonText);
  if (checked.error) return checked;
  const error = textError('the warning', warningText);
  return error ? { error } : { request: { ...checked, text: String(warningText).trim() } };
}

/** The kick request, or an error text. */
export function kickRequest(characterText, reasonText) {
  const checked = target(characterText, reasonText);
  return checked.error ? checked : { request: checked };
}

/** The mute or jail request for `minutesText` minutes (0 lifts it), or an error text. */
export function holdRequest(characterText, minutesText, reasonText) {
  const checked = target(characterText, reasonText);
  if (checked.error) return checked;
  const minutes = wholeNumber(minutesText, 0, MAX_HOLD_MINUTES);
  return minutes === null
    ? { error: `The minutes must be a whole number from 0 (lift) to ${MAX_HOLD_MINUTES}.` }
    : { request: { ...checked, minutes } };
}

/** The ban request: for `hoursText` hours, or for good when it is empty; or an error text. */
export function banRequest(characterText, hoursText, reasonText) {
  const checked = target(characterText, reasonText);
  if (checked.error) return checked;
  if (String(hoursText).trim() === '') return { request: { ...checked, hours: null } };
  const hours = wholeNumber(hoursText, 1, MAX_BAN_HOURS);
  return hours === null
    ? { error: `The hours must be a whole number from 1 to ${MAX_BAN_HOURS}, or empty for a ban for good.` }
    : { request: { ...checked, hours } };
}

/** The rollback request of the picked economy row ids, or an error text. */
export function rollbackRequest(characterText, rowIds, reasonText) {
  const checked = target(characterText, reasonText);
  if (checked.error) return checked;
  if (rowIds.length === 0 || rowIds.length > MAX_ROLLBACK_ROWS) {
    return { error: `Pick 1 to ${MAX_ROLLBACK_ROWS} economy rows.` };
  }
  return { request: { ...checked, rows: [...rowIds] } };
}

/** The close request of a report, or an error text. */
export function closeRequest(outcomeText) {
  const error = textError('what staff did', outcomeText);
  return error ? { error } : { request: { outcome: String(outcomeText).trim() } };
}

/** `path` with the query of the non-empty values of `params`. */
function withQuery(path, params) {
  const query = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value !== null && value !== undefined && String(value).trim() !== '') query.set(key, String(value).trim());
  }
  const text = query.toString();
  return text === '' ? path : `${path}?${text}`;
}

/** The address of the reports queue with its filters. */
export function reportsUrl({ state, reason, reported, before }) {
  return withQuery(`${STAFF_PREFIX}reports`, { state, reason, reported, before });
}

/** The address of the world audit log with its filters. */
export function worldAuditUrl({ kind, character, before }) {
  return withQuery(`${STAFF_PREFIX}world-audit`, { kind, character, before });
}

/** The kinds of a login ban, as the server names them. */
export const LOGIN_BAN_KINDS = Object.freeze(['address', 'email', 'discord']);

/**
 * The request of a new login ban of `kind`: the typed value, or the value of the account of
 * the character when the value is empty; or an error text.
 */
export function loginBanRequest(kind, valueText, characterText, reasonText) {
  if (!LOGIN_BAN_KINDS.includes(kind)) return { error: 'Pick the kind of the ban.' };
  const error = textError('a reason', reasonText);
  if (error) return { error };
  const reason = String(reasonText).trim();
  const value = String(valueText).trim();
  if (value !== '') return { request: { kind, value, reason } };
  const character = characterId(characterText);
  if (!character) return { error: 'Type the value, or type or pick a character id.' };
  return { request: { kind, character, reason } };
}

/** The request that removes the login ban `ban` (a row of the list), or an error text. */
export function removeLoginBanRequest(ban, reasonText) {
  const error = textError('a reason', reasonText);
  return error ? { error } : { request: { kind: ban.kind, key: ban.key, reason: String(reasonText).trim() } };
}

/** The request of an action on the account of a character with a reason, or an error text. */
export function accountRequest(characterText, reasonText) {
  const checked = target(characterText, reasonText);
  return checked.error ? checked : { request: checked };
}

/** The address of the opened contact data of the account of a character. */
export function contactUrl(character) {
  return withQuery(`${STAFF_PREFIX}contact`, { character });
}

/** The address of the economy rows of a character. */
export function economyUrl(character) {
  return withQuery(`${STAFF_PREFIX}economy`, { character });
}

/**
 * The address of one page of the character list for a part of a name (every character for an
 * empty text): `limit` rows after the first `offset`.
 */
export function charactersUrl(search, limit, offset) {
  return withQuery(`${STAFF_PREFIX}characters`, { search, limit, offset });
}

/**
 * The request that moves a character that is not in the game to the x, y and z of `placeTexts`
 * (metres), or an error text.
 */
export function moveOfflineRequest(characterText, placeTexts, reasonText) {
  const checked = target(characterText, reasonText);
  if (checked.error) return checked;
  const values = placeTexts.map((text) => (String(text).trim() === '' ? Number.NaN : Number(text)));
  if (!values.every(Number.isFinite)) return { error: 'x, y and z must be numbers (metres).' };
  const [x, y, z] = values;
  return { request: { ...checked, x, y, z } };
}

/** Coins of `hundredths` as the game shows them, with the sign of a change. */
export function coinsText(hundredths) {
  const sign = hundredths < 0 ? '-' : '';
  return `${sign}${(Math.abs(hundredths) / HUNDREDTHS).toFixed(2)}`;
}

/** What an economy row changed for its character: coins and the item count, by `itemName`
 * where the game names the item. */
export function economyChange(row, itemName) {
  const parts = [];
  if (row.coins !== 0) parts.push(`${coinsText(row.coins)} coins`);
  if (row.item && row.quantity !== 0) parts.push(`${row.quantity > 0 ? '+' : ''}${row.quantity} ${itemName ?? row.item}`);
  return parts.join(', ') || 'nothing';
}

/** Sends a staff action to `/api/staff/<path>`; gives the answer text and whether it worked. */
export async function sendStaff(path, body) {
  const response = await fetch(`${STAFF_PREFIX}${path}`, {
    method: 'POST',
    headers: ADMIN_HEADERS,
    body: JSON.stringify(body),
  });
  return { ok: response.ok, text: await response.text() };
}
