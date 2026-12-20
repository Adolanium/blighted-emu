// SPDX-License-Identifier: AGPL-3.0-or-later
// The record editor's files: the fields a user changed against the client record, written as an
// override of the record or as a new record from it (`base`). Design files never copy client
// values (admin studio spec section 5.1).

import { badId, header, isWritableNumber, quoted } from './design.js';

const TRUE_TEXT = 'true';
const FALSE_TEXT = 'false';

/** The text a user sees and types for a client value; empty for no value. */
export function valueText(value) {
  return value === null || value === undefined ? '' : String(value);
}

/** The value of `text` for a field whose client value is `client`, or { error }. */
function parsed(name, text, client) {
  const trimmed = text.trim();
  const number = Number(trimmed);
  switch (typeof client) {
    case 'number':
      return isWritableNumber(number) && trimmed !== '' ? { value: number } : { error: `${name} must be a number, whole numbers up to ${Number.MAX_SAFE_INTEGER}.` };
    case 'boolean':
      return trimmed === TRUE_TEXT || trimmed === FALSE_TEXT
        ? { value: trimmed === TRUE_TEXT }
        : { error: `${name} must be true or false.` };
    case 'string':
      return { value: text };
    default:
      if (trimmed === TRUE_TEXT || trimmed === FALSE_TEXT) {
        return { value: trimmed === TRUE_TEXT };
      }
      return isWritableNumber(number) ? { value: number } : { value: text };
  }
}

/**
 * The changes of `inputs` (field name to typed text) against `client` (the client fields): a
 * field whose text is empty or shows the client value is no change. { ok: changes } or { error }.
 */
export function changedFields(client, inputs) {
  const changes = {};
  for (const [name, text] of Object.entries(inputs)) {
    if (text.trim() === '' || text === valueText(client[name])) {
      continue;
    }
    const result = parsed(name, text, client[name]);
    if (result.error) {
      return { error: result.error };
    }
    if (result.value !== client[name]) {
      changes[name] = result.value;
    }
  }
  return { ok: changes };
}

function valueLine(name, value) {
  return `${name} = ${typeof value === 'string' ? quoted(value) : String(value)}`;
}

function file(path, lines, changes) {
  return { path, text: `${[...lines, ...Object.entries(changes).map(([name, value]) => valueLine(name, value))].join('\n')}\n` };
}

/** Most rolls of one simulation (the server's limit). */
/**
 * The fields shown first for each record kind, in this order; every other field is under
 * "All fields". Each name is a column of that kind's game table.
 */
export const MAIN_FIELDS = Object.freeze({
  item: ['name', 'item_type', 'item_class', 'tier', 'required_level', 'min_gear_score', 'max_gear_score', 'max_stack_size', 'weight', 'description'],
  weapon: ['base_damage', 'crit_chance', 'crit_damage_multiplier', 'base_stagger_damage', 'block_stamina_damage', 'tier_number', 'equip_type'],
  armor: ['weight_class', 'armor_rating_scale_factor', 'max_health_mod', 'health_rate'],
  consumable: ['cooldown_duration', 'damage', 'use_count', 'add_status_effects'],
  perk: ['display_name', 'description', 'perk_type', 'tier', 'item_class', 'category'],
  loot_table: ['and_or', 'max_roll', 'conditions', 'roll_bonus_setting'],
  mob: ['display_name', 'creature_type', 'health_base_max', 'health_mod', 'damage_mod', 'difficulty_tier_override', 'loot_table_id', 'loot_tags', 'can_drop_loot'],
  npc: ['generic_name', 'title', 'shop_id', 'conversation_state_id', 'location1'],
  objective: ['title', 'type', 'required_level', 'difficulty_level', 'experience_reward', 'objective_reward', 'item_reward_name', 'item_reward_qty', 'description'],
  objective_task: ['type', 'target_qty', 'kill_enemy_type', 'item_name', 'loot_tag', 'required_level', 'duration'],
});

/** Splits the field names of a `kind` record: the main fields it has (in their order), then the rest. */
export function splitFields(kind, fieldNames) {
  const present = new Set(fieldNames);
  const main = (MAIN_FIELDS[kind] ?? []).filter((name) => present.has(name));
  const shown = new Set(main);
  return { main, rest: fieldNames.filter((name) => !shown.has(name)) };
}

export const MAX_ROLLS = 100000;

/** The drop simulator request of a loot table and the form texts (tags split by commas), or { error }. */
export function simulationRequest(table, rollsText, enemyText, contentText, tagsText = '') {
  const [rolls, enemy, content] = [rollsText, enemyText, contentText].map((text) => Number(String(text).trim()));
  if (!Number.isInteger(rolls) || rolls < 1 || rolls > MAX_ROLLS) {
    return { error: `Rolls must be 1 to ${MAX_ROLLS}.` };
  }
  if (![enemy, content].every((level) => Number.isInteger(level) && level >= 0)) {
    return { error: 'Levels must be whole numbers.' };
  }
  const tags = String(tagsText).split(',').map((tag) => tag.trim()).filter((tag) => tag !== '');
  return { request: { table, rolls, enemy_level: enemy, content_level: content, tags } };
}

/** The rows of a quest task tree (`/api/studio/quest-tree/...`), depth first, with their depth. */
export function treeRows(node, depth = 0) {
  return [{ id: node.id, kind: node.kind, repeat: node.repeat, depth }, ...node.children.flatMap((child) => treeRows(child, depth + 1))];
}

/** The override file of `record` (`/api/studio/records/...`) with `changes`. */
export function overrideFile(record, changes) {
  return file(`${record.folder}/${record.id}.toml`, header(record.kind, 'override', record.id), changes);
}

/** The file of a new record `newId` made from `record` with `changes`, or { error }. */
export function addFile(record, newId, changes) {
  const error = badId(newId);
  if (error) {
    return { error };
  }
  return file(`${record.folder}/${newId}.toml`, header(record.kind, 'add', newId, { base: record.id }), changes);
}
