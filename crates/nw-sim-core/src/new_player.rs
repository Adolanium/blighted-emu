// SPDX-License-Identifier: AGPL-3.0-or-later
//! The new-player start (new-player-start note, from the retail "Soul Survivor" capture): a new
//! character starts in the private tutorial level, walks to its exit, and enters the open world
//! at the beach start.

use nw_messages::{MONARCHS_BLUFFS_BEACH_AREA, WINDSWARD_BEACH_AREA};
use serde::{Deserialize, Serialize};

use crate::movement::Position;

/// The world-file folder name of the tutorial level (`FTUE_V2` on the client).
pub const TUTORIAL_FOLDER: &str = "ftue_v2";

/// Where a new character appears in the tutorial: retail's `worldPosAbs` in the first own state
/// (Observed: the entry bundle of the newchar capture of 2026-09-18 and of the Soul Survivor
/// capture). The client's first input point after the tutorial `LevelInfoChangedMsg`, 480.57,
/// 850.16, 91.26, is its camera, 1.67 m higher; a body held there hung over the deck (run 13).
pub const TUTORIAL_START: Position = Position {
    x: 478.5,
    y: 849.7,
    z: 89.586,
};

/// The ship's deck under [`TUTORIAL_START`] (Observed: the newchar own places after the start,
/// 89.508, 89.414 and 89.382 in the first own states that moved it, before any key). The deck is
/// not in the level's height map (the terrain there is at 50 m); the level collision's deck (the
/// galleon's `galleon_body.rnr`) is at 89.38 m here.
pub const TUTORIAL_START_FLOOR: Position = Position {
    z: 89.38,
    ..TUTORIAL_START
};

/// The tutorial's end: the client's last position before the server changed the level to the
/// open world. Retail ends the tutorial by its quest (the client asks to leave after the last
/// video); reaching this point ends it only for a player whose tutorial quest does not run (the
/// content has no tutorial quest).
pub const TUTORIAL_EXIT: Position = Position {
    x: 491.63,
    y: 210.79,
    z: 25.45,
};

/// How close (horizontally, in metres) a player must come to [`TUTORIAL_EXIT`] to leave. Our
/// engineering limit, not a retail value: retail has no exit area (Unknown), and 20 m is a
/// margin around the one exit point the capture holds.
pub const TUTORIAL_EXIT_RADIUS_M: f32 = 20.0;

/// A beach where a new character enters the open world after the tutorial. Retail has two
/// (Observed: the Soul Survivor capture enters at Monarch's Bluffs with `12_getoffbeach`; the
/// newchar capture of 2026-09-18 enters at Windsward with `06_getoffbeach` at 448.481 s). Retail
/// picks one by the player's friends and the players on each ([`choose_start_beach`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StartBeach {
    /// The beach south of Monarch's Bluffs.
    MonarchsBluffs,
    /// The beach south of Windsward.
    Windsward,
}

impl StartBeach {
    /// Every start beach.
    pub const ALL: [Self; 2] = [Self::MonarchsBluffs, Self::Windsward];

    /// Where a player appears on the beach: retail's `worldPosAbs` in the first own state after
    /// the open-world `LevelInfoChangedMsg` (Observed; the Monarch's Bluffs terrain there is at
    /// 40.125 m). The client's first input point at Monarch's Bluffs, 7278.91, 3143.20, 41.45,
    /// is its camera.
    pub const fn start(self) -> Position {
        match self {
            Self::MonarchsBluffs => Position {
                x: 7280.4863,
                y: 3141.4854,
                z: 40.121,
            },
            Self::Windsward => Position {
                x: 9625.99,
                y: 2310.47,
                z: 40.17,
            },
        }
    }

    /// The phasing area of the beach (the `starterbeach` area of `Territories`, 9009 and 9011):
    /// the area the level change from the tutorial names, and the sector retail's beach pick
    /// counts players in (beach note A.3, A.4).
    pub const fn area(self) -> u32 {
        match self {
            Self::MonarchsBluffs => MONARCHS_BLUFFS_BEACH_AREA,
            Self::Windsward => WINDSWARD_BEACH_AREA,
        }
    }

    /// The first open-world quest (`Objectives`), which a player gets when it leaves the
    /// tutorial onto this beach (retail: in the first open-world state).
    pub const fn objective(self) -> &'static str {
        match self {
            Self::MonarchsBluffs => "12_GetOffBeach",
            Self::Windsward => "06_GetOffBeach",
        }
    }

    /// The beach whose first quest is `objective` (any case).
    pub fn of_objective(objective: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|beach| beach.objective().eq_ignore_ascii_case(objective))
    }

    /// The level entity of the beach's watchtower home point (retail kind 8: a new character's
    /// recall point before its first inn; Observed, `Make_Characters` and
    /// `own/newchar-retail-2026-09-18`: `[10093799988565398083]0`, `[2250018344340155867]0`).
    pub const fn home_entity(self) -> u64 {
        match self {
            Self::MonarchsBluffs => 10_093_799_988_565_398_083,
            Self::Windsward => 2_250_018_344_340_155_867,
        }
    }

    /// The name of that home point (Observed).
    pub const fn home_name(self) -> &'static str {
        match self {
            Self::MonarchsBluffs => "@MonarchsBluffs",
            Self::Windsward => "@Windsward",
        }
    }

    /// The position of that home point, where a recall to it lands (Observed; the landing is
    /// Inferred: the retail player came into the watchtower's point of interest after it).
    pub const fn home_position(self) -> [f32; 3] {
        match self {
            Self::MonarchsBluffs => [7301.87, 3092.48, 44.94],
            Self::Windsward => [9608.18, 2366.53, 44.64],
        }
    }

    /// The beach whose start is nearest to `position`: the beach of a player who enters the
    /// open world there.
    pub fn nearest(position: Position) -> Self {
        let distance = |beach: Self| beach.start().horizontal_distance(position);
        if distance(Self::Windsward) < distance(Self::MonarchsBluffs) {
            Self::Windsward
        } else {
            Self::MonarchsBluffs
        }
    }
}

/// What a start beach holds for a player who leaves the tutorial: the input of
/// [`choose_start_beach`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeachLoad {
    /// The player's friends on the beach.
    pub friends: u32,
    /// The players on the beach.
    pub players: u32,
}

/// The place in `shuffled` (the candidate beaches in a random order) of the beach a player who
/// leaves the tutorial goes to; `None` when there is no candidate.
///
/// Retail's rule (Observed, client `FUN_1445b2320`, `PhaseSelectionHandler::RequestBeachSelection`,
/// beach note A.3): the beach with the most of the player's friends wins, the first in the
/// shuffled order on a tie; when no beach has a friend, the beach with the fewest players wins,
/// the first on a tie. Two parts are our own choice, as retail's are Unknown: retail takes a
/// per-beach value of its server-only `BEACH` config off each player count, which is not used
/// here; and retail gives no beach for a player with no friends at all (its caller's fallback is
/// not in the function), which gets the fewest-players beach here too.
pub fn choose_start_beach(shuffled: &[BeachLoad]) -> Option<usize> {
    let most_friends = shuffled.iter().enumerate().fold(
        None,
        |best: Option<(usize, u32)>, (at, load)| match best {
            _ if load.friends == 0 => best,
            Some((_, friends)) if load.friends <= friends => best,
            _ => Some((at, load.friends)),
        },
    );
    let fewest_players = shuffled.iter().enumerate().fold(
        None,
        |best: Option<(usize, u32)>, (at, load)| match best {
            Some((_, players)) if load.players >= players => best,
            _ => Some((at, load.players)),
        },
    );
    most_friends.or(fewest_players).map(|(at, _)| at)
}

/// Whether `position` is at the tutorial's exit.
pub fn at_tutorial_exit(position: Position) -> bool {
    let (dx, dy) = (position.x - TUTORIAL_EXIT.x, position.y - TUTORIAL_EXIT.y);
    dx.hypot(dy) <= TUTORIAL_EXIT_RADIUS_M
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exit_is_near_its_point_and_not_at_the_start() {
        assert!(at_tutorial_exit(TUTORIAL_EXIT));
        assert!(at_tutorial_exit(Position {
            x: TUTORIAL_EXIT.x + TUTORIAL_EXIT_RADIUS_M - 1.0,
            ..TUTORIAL_EXIT
        }));
        assert!(!at_tutorial_exit(Position {
            x: TUTORIAL_EXIT.x + TUTORIAL_EXIT_RADIUS_M + 1.0,
            ..TUTORIAL_EXIT
        }));
        assert!(!at_tutorial_exit(TUTORIAL_START));
    }

    #[test]
    fn the_beach_with_the_most_friends_wins_then_the_one_with_the_fewest_players() {
        const BUSY_BEACH_PLAYERS: u32 = 40;
        const QUIET_BEACH_PLAYERS: u32 = 3;
        let busy_with_friend = BeachLoad {
            friends: 1,
            players: BUSY_BEACH_PLAYERS,
        };
        let quiet = BeachLoad {
            friends: 0,
            players: QUIET_BEACH_PLAYERS,
        };
        assert_eq!(choose_start_beach(&[quiet, busy_with_friend]), Some(1));
        assert_eq!(
            choose_start_beach(&[
                BeachLoad {
                    friends: 2,
                    ..quiet
                },
                busy_with_friend
            ]),
            Some(0),
            "more friends win over more players"
        );
        let busy = BeachLoad {
            friends: 0,
            ..busy_with_friend
        };
        assert_eq!(
            choose_start_beach(&[busy, quiet]),
            Some(1),
            "no friends: fewest players"
        );
        assert_eq!(choose_start_beach(&[quiet, busy]), Some(0));
        assert_eq!(
            choose_start_beach(&[busy_with_friend, busy_with_friend]),
            Some(0),
            "a tie goes to the first in the shuffled order"
        );
        assert_eq!(choose_start_beach(&[quiet, quiet]), Some(0));
        assert_eq!(choose_start_beach(&[]), None);
    }

    #[test]
    fn each_beach_names_its_retail_area() {
        assert_eq!(StartBeach::MonarchsBluffs.area(), 0x2331);
        assert_eq!(StartBeach::Windsward.area(), 0x2333);
    }

    #[test]
    fn a_player_who_enters_at_a_beach_start_is_on_that_beach() {
        for beach in StartBeach::ALL {
            assert_eq!(StartBeach::nearest(beach.start()), beach);
        }
        assert_eq!(
            StartBeach::MonarchsBluffs.objective(),
            "12_GetOffBeach",
            "the saved quest id of every character so far"
        );
    }
}
