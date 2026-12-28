// SPDX-License-Identifier: AGPL-3.0-or-later
//! World simulation rules of M4 (M4 spec section 7), with no I/O and no clock reads: the caller
//! passes positions and times in. `sim` runs them. The one exception is the way search pool
//! ([`way_search::PathPool`]): it searches on threads of its own and drops asks older than its
//! life by the monotonic clock.

pub mod among;
pub mod brain;
pub mod camera_check;
pub mod cells;
pub mod character;
pub mod combat;
pub mod equip_load;
pub mod footing;
pub mod grid;
pub mod hit_tests;
pub mod interest;
pub mod level_ground;
pub mod map_cut;
mod mount_ride;
pub mod movement;
pub mod new_player;
mod round_bottom;
pub mod slayer_script;
pub mod standing_solids;
pub mod steering;
#[cfg(any(test, feature = "test-util"))]
pub mod test_support;
pub mod tick;
pub mod tracking;
pub mod traversal;
pub mod walk_map;
pub mod way_search;

pub use among::{AmongCharacters, CharacterBody};
pub use brain::{
    BrainAction, ChaseBrain, ChaseSettings, Gait, MobState, Seen, step_toward, walk_within,
};
pub use camera_check::CameraView;
pub use cells::{CellGrid, CellGridError, CellId, CellOwners, MAX_CELLS, level_bounds};
pub use character::{
    CapsuleShape, Character, CharacterInput, Intent, MountPace, MountPaces, Posture,
    is_deep_in_solid, landing_place, out_of_solid,
};
pub use combat::{
    Damage, Dice, Health, Hit, MIN_HIT, MobAttack, PlayerAttack, Threat, armor_rating, armor_share,
    mob_base_hit, mob_hit, mob_hit_armor_share, mob_max_health, mob_start_health, player_hit,
    player_max_health, weapon_damage_scale, weighted,
};
pub use equip_load::{EquipLoad, EquipLoadLimits};
pub use footing::{Footing, WaterDepth};
pub use grid::SpatialGrid;
pub use interest::{Interest, InterestChanges};
pub use level_ground::{LevelGround, StatedGround, player_level_ground};
pub use movement::{
    CapsuleContact, CellBounds, Ground, GroundCheck, Jump, Motion, MotionState, MoveLimits,
    MoveLimitsError, MoveRefusal, NoGround, Position,
};
pub use new_player::{
    BeachLoad, StartBeach, TUTORIAL_EXIT, TUTORIAL_EXIT_RADIUS_M, TUTORIAL_FOLDER, TUTORIAL_START,
    TUTORIAL_START_FLOOR, at_tutorial_exit, choose_start_beach,
};
pub use standing_solids::{StandingGround, StandingSolids};
pub use steering::{Mover, Steering, turn_toward, yaw_gap, yaw_toward};
pub use tick::{DueTicks, TICKS_PER_SECOND, TickClock};
pub use tracking::{Tracked, TrackedBody};
