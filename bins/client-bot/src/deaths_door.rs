// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a bot does at death's door: it lies there while another player may raise it, and else it
//! presses the give up key, as a player does who wants to respawn. The client takes the key from
//! 3 s after the fall on ([`TAKEN_FROM_MS`]); then the bot is dead and asks to live again.

use crate::brain::distance;
use crate::rescue::RESCUE_M;
use crate::world::World;

/// The recipe of the give up key.
pub const GIVE_UP_RECIPE: &str = "give_up";
/// From when after the fall the client takes the key, ms (Observed: `FUN_1419250a0` sets
/// 3,000,000 us; retail: 193 of 195 earlier presses did nothing).
const TAKEN_FROM_MS: u64 = 3_000;
/// How much later the bot presses, ms: the client's time starts later than the fall the bot sees
/// (retail: 26 of 200 presses close after 3 s did nothing).
const LATE_MS: u64 = 500;
/// How long the bot waits for a player who may raise it, ms (our choice: the way of
/// [`RESCUE_M`] and the 3.3 s of the held key take under 10 s; a fight may come first).
const HELP_WAIT_MS: u64 = 20_000;
/// From one press to the next while the bot still lies there, ms (Observed: 1.1 s between two
/// notices of the client).
const PRESS_AGAIN_MS: u64 = 1_100;

/// The stay of the bot at death's door.
#[derive(Debug, Default)]
pub struct DeathsDoor {
    fell_ms: Option<u64>,
    pressed_ms: Option<u64>,
}

impl DeathsDoor {
    /// Whether the bot presses the key at `now_ms`: it is `downed`, long enough, and no player
    /// comes to raise it (`help_near`) in time.
    pub fn due(&mut self, downed: bool, help_near: bool, now_ms: u64) -> bool {
        if !downed {
            *self = Self::default();
            return false;
        }
        let fell_ms = *self.fell_ms.get_or_insert(now_ms);
        let wait_ms = if help_near {
            HELP_WAIT_MS
        } else {
            TAKEN_FROM_MS + LATE_MS
        };
        now_ms.saturating_sub(fell_ms) >= wait_ms
            && self
                .pressed_ms
                .is_none_or(|pressed_ms| now_ms.saturating_sub(pressed_ms) >= PRESS_AGAIN_MS)
    }

    /// The bot pressed the key at `now_ms`.
    pub const fn pressed(&mut self, now_ms: u64) {
        self.pressed_ms = Some(now_ms);
    }
}

/// Whether a living player who is no opponent is so near the own place that they may raise the
/// bot.
pub fn help_near(world: &World) -> bool {
    let Some(own) = world.own_place() else {
        return false;
    };
    world
        .fellow_players()
        .filter_map(|(_, seen)| seen.place)
        .any(|place| distance([own.x, own.y], [place.x, place.y]) <= RESCUE_M)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FELL_MS: u64 = 10_000;
    const ALONE_MS: u64 = FELL_MS + TAKEN_FROM_MS + LATE_MS;

    #[test]
    fn a_bot_alone_gives_up_once_the_client_takes_the_key() {
        let mut door = DeathsDoor::default();
        assert!(!door.due(true, false, FELL_MS));
        assert!(!door.due(true, false, ALONE_MS - 1));
        assert!(door.due(true, false, ALONE_MS));
        door.pressed(ALONE_MS);
        assert!(!door.due(true, false, ALONE_MS + PRESS_AGAIN_MS - 1));
        assert!(door.due(true, false, ALONE_MS + PRESS_AGAIN_MS));
    }

    #[test]
    fn a_bot_waits_for_a_player_who_may_raise_it() {
        let mut door = DeathsDoor::default();
        assert!(!door.due(true, true, FELL_MS));
        assert!(!door.due(true, true, FELL_MS + HELP_WAIT_MS - 1));
        assert!(door.due(true, true, FELL_MS + HELP_WAIT_MS));
    }

    #[test]
    fn a_bot_that_goes_down_again_waits_again() {
        let mut door = DeathsDoor::default();
        door.due(true, false, FELL_MS);
        door.pressed(ALONE_MS);
        assert!(!door.due(false, false, ALONE_MS), "raised or dead");
        assert!(!door.due(true, false, ALONE_MS + PRESS_AGAIN_MS));
    }

    #[test]
    fn no_player_in_view_is_no_help() {
        assert!(!help_near(&World::default()));
    }
}
