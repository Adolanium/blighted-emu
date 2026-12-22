// SPDX-License-Identifier: AGPL-3.0-or-later
// What the live page says about one player, bot or mob: its kind, its state and the rows of the
// Selection box.

import { FIRST_LAYER } from './layers.js';

/** Mob state names, in `MobState` order. */
export const MOB_STATES = ['asleep', 'idle', 'chase', 'attack', 'return', 'dead'];
/** Kinds of entity on the live map. */
export const KINDS = Object.freeze({ PLAYER: 'player', BOT: 'bot', MOB: 'mob' });

const KIND_NAMES = { [KINDS.PLAYER]: 'Player', [KINDS.BOT]: 'Bot', [KINDS.MOB]: 'Mob' };
/** The plain name of each spawn layer kind. */
const SPAWN_NAMES = { vitals: 'Mob spawn', gatherables: 'Gatherable', landmarks: 'Landmark' };
const POSITION_DECIMALS = 1;

/** A player's state word: dead, frozen (in a handoff) or alive. */
export function playerState(player) {
  if (player.dead) {
    return 'dead';
  }
  return player.frozen ? 'frozen' : 'alive';
}

/**
 * A sim's name with the game mode of the instance it runs, or the layer it runs when that is not
 * the first one: `inst-3 · QuestGawain`, `sim-5 · layer 2`.
 */
export function simLabel(sim, gameMode, layer) {
  if (gameMode) {
    return `${sim} · ${gameMode}`;
  }
  return layer && layer !== FIRST_LAYER ? `${sim} · layer ${layer}` : sim;
}

/**
 * Whether the entities of a sim stand on the map of `level` and the shown `layer`: a sim of
 * another level (an expedition or trial instance) has places of its own level. A sim that all
 * layers share is on every layer; a sim without a heartbeat counts as on the map.
 */
export function onThisMap(sims, level, layer) {
  const known = new Map(sims.map((sim) => [sim.id, sim]));
  const wanted = level?.toLowerCase();
  return (simId) => {
    const sim = known.get(simId);
    if (sim?.layer && sim.layer !== layer) {
      return false;
    }
    const simLevel = sim?.level?.toLowerCase();
    return !simLevel || !wanted || simLevel === wanted;
  };
}

/** A player view as an entity: kind (player or bot), state word and where it is (`at`) added. */
export function playerEntity(player) {
  return {
    ...player,
    kind: player.bot ? KINDS.BOT : KINDS.PLAYER,
    state: playerState(player),
    at: simLabel(player.sim, player.game_mode, player.layer),
  };
}

/** A mob view as an entity: kind and state name added. */
export function mobEntity(mob) {
  return { ...mob, kind: KINDS.MOB, state: MOB_STATES[mob.state] ?? String(mob.state) };
}

function position(...metres) {
  return metres.map((value) => value.toFixed(POSITION_DECIMALS)).join(', ');
}

/** The [label, value] rows of the Selection box for an entity of playerEntity or mobEntity. */
export function selectionRows(entity) {
  if (entity.kind === KINDS.MOB) {
    return [
      ['Kind', KIND_NAMES[KINDS.MOB]],
      ['Entity', String(entity.entity)],
      ['Sim', entity.sim],
      ['Position', position(entity.x, entity.y)],
      ['State', entity.state],
      ['Health', `${entity.health} / ${entity.max_health}`],
    ];
  }
  return [
    ['Name', entity.name],
    ['Kind', KIND_NAMES[entity.kind]],
    ['Entity', String(entity.entity)],
    ['Sim', entity.at],
    ['Position', position(entity.x, entity.y, entity.z)],
    ['State', entity.state],
  ];
}

/** The status line of a picked spawn point of the map layers (mob spawn, gatherable, landmark). */
export function spawnText(spawn) {
  const level = spawn.level === null || spawn.level === undefined ? '' : ` level ${spawn.level}`;
  return `${SPAWN_NAMES[spawn.kind] ?? spawn.kind} ${spawn.id}${level} at ${spawn.x.toFixed(1)}, ${spawn.y.toFixed(1)}`;
}
