// SPDX-License-Identifier: AGPL-3.0-or-later
//! `client-bot`, the light client bot (plan `2026-12-09-light-client-bot.md` of the research
//! repo): it acts as the retail client acts and uses no server code. [`scan`] reads the client
//! side of a recorded retail connection; [`recipe`] holds the action recipes, each checked against
//! its retail stretch (plan step 3); [`body`] sends the inputs and reads the server's answers
//! (step 4); [`brain`] picks the next recipe or target (step 5); [`fleet`] runs many bots in one
//! process and reports their memory and CPU (step 6); [`pairs`] gives each bot its partner for a
//! duel or a group invite; [`duet`] lets the two play with each other (trades, a company, a group
//! and more) and [`social`] holds what they see of it; [`answers`] holds the server's answers to a
//! recipe against retail's, in kind; [`build`] picks each bot's weapons, armor, tree nodes and
//! abilities by the client's own rules; [`setup`] gives a bot with a build its level, weapon ranks
//! and items with game master lines before its course; [`verdict`] holds what each action must
//! bring against what the bot then sees: pass, fail or Unknown.

pub mod answers;
pub mod areas;
pub mod armory;
pub mod army;
pub mod boards;
pub mod body;
pub mod body_state;
pub mod bot;
pub mod brain;
pub mod build;
pub mod camera;
pub mod camp;
pub mod catacombs;
pub mod chests;
pub mod claims;
pub mod climb;
pub mod config;
pub mod deaths_door;
pub mod detour;
pub mod diary;
pub mod dress;
pub mod duet;
pub mod dungeon;
pub mod errand;
pub mod events;
pub mod fight;
pub mod fish;
pub mod flags;
pub mod fleet;
pub mod gates;
pub mod governor;
pub mod growth;
pub mod gunner;
pub mod hang;
pub mod holdings;
pub mod instance_chests;
pub mod last_lines;
pub mod leave_vote;
pub mod loot;
pub mod matches;
pub mod musician;
pub mod options;
pub mod outpost;
pub mod pairs;
pub mod pick;
pub mod quest;
pub mod recipe;
pub mod rescue;
pub mod rng;
pub mod run_map;
pub mod scan;
pub mod sends;
pub mod setup;
pub mod sight;
pub mod social;
pub mod spectator;
pub mod spread;
pub mod store;
pub mod territories;
pub mod tour;
pub mod travel;
pub mod turret_slices;
pub mod verdict;
pub mod wall_cannon;
pub mod war;
pub mod wardrobe;
pub mod ways;
pub mod world;
