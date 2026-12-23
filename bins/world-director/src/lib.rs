// SPDX-License-Identifier: AGPL-3.0-or-later
//! `world-director` (M5 spec section 6): one per world. It shares the blocks of the open map over
//! the live sims of each layer, chooses the layer of each join and routes it to the sim that
//! runs the player's place there, takes the entity numbers, and reports the free player slots to
//! the login queue.

pub mod blocks;
pub mod config;
pub mod economy_check;
pub mod hot_blocks;
pub mod instance_loop;
pub mod instances;
pub mod invasions;
pub mod join;
pub mod layers;
pub mod matchmaking;
pub mod run;
pub mod server;
pub mod sims;
pub mod trading_post;
pub mod war_instances;
