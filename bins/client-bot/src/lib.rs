// SPDX-License-Identifier: AGPL-3.0-or-later
//! `client-bot`, the light client bot (plan `2026-12-09-light-client-bot.md` of the research
//! repo): it acts as the retail client acts and uses no server code. [`scan`] reads the client
//! side of a recorded retail connection; [`recipe`] holds the action recipes, each checked
//! against its retail stretch (plan step 3); [`body`] sends the inputs and reads the server's
//! answers (step 4); [`brain`] picks the next recipe or target (step 5); [`fleet`] runs many
//! bots in one process and reports their memory and CPU (step 6); [`pairs`] gives each bot its
//! partner for a duel or a group invite; [`answers`] holds the server's answers to a recipe
//! against retail's, in kind; [`build`] picks each bot's weapons, armor, tree nodes and abilities
//! by the client's own rules; [`setup`] gives a bot with a build its level, weapon ranks and
//! items with game master lines before its course.

pub mod answers;
pub mod body;
pub mod bot;
pub mod brain;
pub mod build;
pub mod camera;
pub mod config;
pub mod detour;
pub mod dress;
pub mod dungeon;
pub mod fight;
pub mod fleet;
pub mod loot;
pub mod pairs;
pub mod quest;
pub mod recipe;
pub mod rng;
pub mod scan;
pub mod sends;
pub mod setup;
pub mod world;
