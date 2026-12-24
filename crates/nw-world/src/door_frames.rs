// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where a door pass lands: the other side of a teleport door or a war gate's door (interaction
//! 67, `TeleportToOtherSideOfDoor` and `TeleportToOtherSideOfDoor_FortGate`).
//!
//! **The pass** (Observed, 11 retail uses of 7 door slices, both directions: the crown chamber
//! door in `12a_msq_20_collectcrown` 337.881 s and 469.224 s, `Master_SimpleDoor_Teleport_A` in
//! `quest_16020` 295.263 s and `NH-MSQ-9` 269.465 s, two Dunwood gates in `NH-MSQ-5-2` 468.980 s
//! and 475.244 s, `Master_Door_Swapped_3m` in `99g_msq_sm_freeprisoner` 346.930 s, two
//! `CustomMQ_0517_AncientTowerDoor_01` in `99g_msq_sm_excavateartifacts` 118.447 s and 270.194 s,
//! `Template_Quest_TeleportDoor_3m_NC` in `MSQ10-lv40` 814.839 s): the server accepts the
//! request (3743) and 44 to 80 ms after the request its own state puts the player on the other
//! side. In the frame of the door's capital (its place and its turn about the up axis) the
//! player keeps its place along the door (local x) and its height, and lands
//! [`DOOR_PASS_M`] from the door plane (local y) on the side it did not stand on: local y 1.49
//! to -3.00, -2.48 to 3.00, -1.50 to 3.00 and so on, each within 0.01 m. The door component of
//! the crown chamber and the one-way door slices holds the same 3.0 (`f1d1158b`).
//!
//! The client does not move on its own: its input records carry the camera's place, not the
//! body's. Bug, game VM 2026-11-29 20:24:09Z: the server waited for a move of the client and
//! took a record's camera place (6.47 m from the body) as that move, so the player went to its
//! camera, 6.4 m up and away from the door.
//!
//! **A war gate's door** (Observed, 20 retail uses of 9 gates, interaction 67
//! `TeleportToOtherSideOfDoor_FortGate`, both directions: `joining_defending_war_2` 100.942,
//! 112.061, 1562.794, 1704.486 and 1844.934 s, `arvaysa_ES_attacker_war_45vs45` 927.167 and
//! 1026.000 s, `CK_offensive_war` 944.159 and 994.336 s, `CK_offensive_war_2` 34.820 s,
//! `everfall_war_2` 39.266, 42.199 and 44.482 s, `invasion` 1125.352 s, `nighthaven_defensive_war`
//! 1172.159 s, `Reekwater_Invasion` 544.926, 644.490, 673.233 and 760.112 s, `RS_offensive_war`
//! 847.357 s): the same pass in the frame of the gate (its place and its facing,
//! [`DoorFrame::of_turn`]): local y 0.63 to 2.11 m on one side to 3.00 on the other, local x
//! kept within 0.04 m, the height kept; the server's own state puts the player there 67 to 113 ms
//! after the first request. Each use got one 3743 (status 1, 14 to 52 ms after the first of the
//! client's four or five repeats), the player's interactor names the gate, and no state of the
//! gate changed. All uses of one gate in one ledger carry one interaction id, and each got its
//! answer.
//!
//! Observed: `Gimmick_Door_Varlaam_A` landed 3.46 m from its capital's plane (`NH-MSQ-2.1`
//! 271.709 s): its door entity stands 0.46 m from the capital. Inferred: such a slice's own
//! offset is not read; its pass lands 3.0 m from the capital's plane.

use std::collections::{HashMap, HashSet};

use nw_content::level_doors::LevelDoors;
pub use nw_messages::client_input::DOOR_PASS_KIND;
use nw_messages::entity_ids::gde_ref_of;

use crate::capitals::capital_id;
use crate::position::Position;
use crate::records::Capital;

/// How far from the door plane a pass lands, metres (Observed: module doc).
pub const DOOR_PASS_M: f32 = 3.0;
/// A rotation quaternion turns by twice the angle of its (z, w) pair.
const QUATERNION_HALF_ANGLES: f32 = 2.0;
/// The z and the w of a capital's rotation quaternion (x, y, z, w).
const ROTATION_Z: usize = 2;
const ROTATION_W: usize = 3;

/// The frame of a teleport door: the place and the turn of its capital.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DoorFrame {
    at: Position,
    /// The turn about the up axis, radians.
    yaw: f32,
}

impl DoorFrame {
    /// The frame of a door whose capital stands at `position` with the rotation quaternion
    /// `rotation` (its turn about the up axis counts; Observed: the door capitals' x and y are
    /// 0 within 2e-7).
    pub fn of_capital(position: [f32; 3], rotation: [f32; 4]) -> Self {
        Self::of_turn(
            position,
            QUATERNION_HALF_ANGLES * rotation[ROTATION_Z].atan2(rotation[ROTATION_W]),
        )
    }

    /// The frame of a door that stands at `position`, turned `yaw` radians about the up axis
    /// (yaw 0 faces +y and grows toward -x, as a war fort structure's facing).
    pub fn of_turn([x, y, z]: [f32; 3], yaw: f32) -> Self {
        Self {
            at: Position { x, y, z },
            yaw,
        }
    }

    /// Where its door capital stands.
    pub const fn at(&self) -> Position {
        self.at
    }

    /// Where a player at `from` lands when it passes the door: the same place along the door
    /// and the same height, [`DOOR_PASS_M`] from the door plane on the other side.
    pub fn other_side(&self, from: Position) -> Position {
        let (sin, cos) = self.yaw.sin_cos();
        let (dx, dy) = (from.x - self.at.x, from.y - self.at.y);
        let along = dx.mul_add(cos, dy * sin);
        let before = dy.mul_add(cos, -dx * sin);
        let after = if before < 0.0 {
            DOOR_PASS_M
        } else {
            -DOOR_PASS_M
        };
        Position {
            x: self.at.x + along.mul_add(cos, -after * sin),
            y: self.at.y + along.mul_add(sin, after * cos),
            z: from.z,
        }
    }
}

/// The frames of a level's door capitals, by the `GdeRef` of their level card.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DoorFrames {
    frames: HashMap<[u8; nw_messages::RAW_ID_LEN], DoorFrame>,
}

impl DoorFrames {
    /// The frames of `doors`, each from its capital among `capitals` (the level's world file).
    pub fn of_level(doors: &LevelDoors, capitals: &[Capital]) -> Self {
        let wanted: HashSet<u64> = doors.doors.iter().map(|door| door.capital).collect();
        let frames = capitals
            .iter()
            .filter_map(|capital| {
                let id = capital_id(&capital.id).filter(|id| wanted.contains(id))?;
                Some((
                    gde_ref_of(id),
                    DoorFrame::of_capital(capital.position, capital.rotation),
                ))
            })
            .collect();
        Self { frames }
    }

    /// How many doors have a frame.
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Whether no door has a frame.
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// The frame of the door whose card names `gde_ref`.
    pub fn of(&self, gde_ref: &[u8; nw_messages::RAW_ID_LEN]) -> Option<DoorFrame> {
        self.frames.get(gde_ref).copied()
    }

    /// Every door: the `GdeRef` of its level card and its frame.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8; nw_messages::RAW_ID_LEN], &DoorFrame)> {
        self.frames.iter()
    }
}

#[cfg(test)]
mod tests {
    use nw_content::level_doors::LevelDoor;

    use super::*;

    /// How near a retail landing the rule must land, metres (the capture's place steps).
    const NEAR_M: f32 = 0.02;
    /// How near a retail gate landing the rule must land, metres (the gate passes kept the place
    /// along the gate within 0.04 m, module doc).
    const GATE_NEAR_M: f32 = 0.05;

    fn place(x: f32, y: f32, z: f32) -> Position {
        Position { x, y, z }
    }

    fn lands(frame: DoorFrame, from: Position, retail: Position) {
        lands_near(frame, from, retail, NEAR_M);
    }

    fn lands_near(frame: DoorFrame, from: Position, retail: Position, near_m: f32) {
        let to = frame.other_side(from);
        assert!(
            to.horizontal_distance(retail) <= near_m && (to.z - from.z).abs() < f32::EPSILON,
            "{to:?} is not {retail:?}"
        );
    }

    #[test]
    fn a_pass_lands_where_retail_put_the_player() {
        // The crown chamber door (`12a_msq_20_collectcrown`): in at 337.881 s, out at 469.224 s.
        let half = -std::f32::consts::FRAC_PI_4;
        let crown = DoorFrame::of_capital(
            [7927.443, 2749.6392, 92.4478],
            [0.0, 0.0, half.sin(), half.cos()],
        );
        lands(
            crown,
            place(7928.93, 2749.46, 92.56),
            place(7924.443, 2749.4614, 92.56),
        );
        lands(
            crown,
            place(7924.96, 2749.80, 92.57),
            place(7930.44, 2749.80, 92.57),
        );
        // `Master_SimpleDoor_Teleport_A` (`quest_16020` 295.263 s), turned 74.4 degrees.
        let turned = DoorFrame::of_capital(
            [3719.6494, 5369.426, 138.96094],
            [0.0, 0.0, 0.604_839_56, 0.796_347_4],
        );
        lands(
            turned,
            place(3721.09, 5369.02, 139.03),
            place(3716.76, 5370.23, 139.03),
        );
        // `Master_Door_Swapped_3m` (`99g_msq_sm_freeprisoner` 346.930 s), turned -21.8 degrees.
        let swapped = DoorFrame::of_capital(
            [9525.052, 8791.277, 517.2284],
            [0.0, 0.0, -0.189_013_15, 0.981_974_54],
        );
        lands(
            swapped,
            place(9524.30, 8790.05, 516.75),
            place(9525.93, 8794.16, 516.75),
        );
    }

    #[test]
    fn a_gate_pass_lands_where_retail_put_the_player() {
        // Each gate's place and facing (`war-forts.json`), the own place before the use and the
        // server's own place after it (`ownat`).
        let uses = [
            // `joining_defending_war_2` 100.942 s, `siege_fortgate_m_t2`, out of the fort.
            (
                ([13680.357, 6332.614, 45.351_35], -2.443_304),
                place(13680.44, 6331.85, 45.49),
                place(13678.08, 6334.62, 45.49),
            ),
            // The same gate, 112.061 s, back in.
            (
                ([13680.357, 6332.614, 45.351_35], -2.443_304),
                place(13680.32, 6333.40, 45.51),
                place(13682.65, 6330.62, 45.51),
            ),
            // `CK_offensive_war` 944.159 s, a war camp gate, from 2.11 m away.
            (
                ([6965.4214, 1233.521, 66.981], 0.855_146_9),
                place(6966.22, 1231.22, 66.96),
                place(6962.35, 1234.56, 66.99),
            ),
            // `everfall_war_2` 42.199 s, a fort gate turned 152 degrees.
            (
                ([8548.574, 5027.1416, 173.719_36], 2.652_732_6),
                place(8547.52, 5026.57, 173.73),
                place(8549.40, 5030.10, 173.73),
            ),
            // `Reekwater_Invasion` 544.926 s, an invasion's fort gate.
            (
                ([10956.426, 2328.2769, 48.235_306], -1.309_067),
                place(10957.15, 2328.53, 48.28),
                place(10953.52, 2327.55, 48.28),
            ),
        ];
        for ((at, yaw), from, retail) in uses {
            lands_near(DoorFrame::of_turn(at, yaw), from, retail, GATE_NEAR_M);
        }
    }

    #[test]
    fn a_level_door_takes_the_frame_of_its_capital() {
        const GUID: &str = "6ba512ee-59e3-4fe7-896b-9d24c2f1932e";
        let capital = Capital {
            id: GUID.into(),
            position: [10.0, 20.0, 5.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: None,
            slice_name: "door".into(),
            variant_name: None,
            slice_asset_id: String::new(),
        };
        let id = capital_id(GUID).expect("an id");
        let doors = LevelDoors {
            doors: vec![LevelDoor {
                capital: id,
                position: capital.position,
                slice: "door".into(),
                components: Vec::new(),
            }],
            ..LevelDoors::default()
        };
        let other = Capital {
            id: "00000000-0000-0000-0000-000000000010".into(),
            ..capital.clone()
        };
        let frames = DoorFrames::of_level(&doors, &[capital, other]);
        assert_eq!(frames.len(), 1);
        let frame = frames.of(&gde_ref_of(id)).expect("the door's frame");
        // No turn: the door plane is the x axis, a pass crosses it along y.
        assert_eq!(
            frame.other_side(place(11.0, 21.0, 5.5)),
            place(11.0, 17.0, 5.5)
        );
        assert!(frames.of(&[0; nw_messages::RAW_ID_LEN]).is_none());
    }
}

#[cfg(all(test, feature = "local-data"))]
mod retail_tests {
    use nw_content::layout::repo_layout;

    use crate::dungeon_scripts::OPEN_WORLD_LEVEL;
    use crate::records::WorldFile;

    use super::*;

    /// The capital id of the `Master_SimpleDoor_Teleport_A` door of `quest_16020`.
    const SIMPLE_DOOR: u64 = 0xe2a8_0296_aad6_08d3;

    #[test]
    fn every_level_door_has_a_frame_and_a_real_one_lands_as_retail() {
        let layout = repo_layout();
        let doors = LevelDoors::load(&layout, OPEN_WORLD_LEVEL).expect("level doors");
        let level = WorldFile::load(&layout, OPEN_WORLD_LEVEL).expect("world");
        let frames = DoorFrames::of_level(&doors, &level.capitals);
        assert_eq!(frames.len(), doors.doors.len());
        let frame = frames.of(&gde_ref_of(SIMPLE_DOOR)).expect("the door");
        // Retail `quest_16020`: the own place before the use (295.015 s) and after (295.345 s).
        let to = frame.other_side(Position {
            x: 3721.09,
            y: 5369.02,
            z: 139.03,
        });
        assert!(
            (to.x - 3716.76).abs() < 0.02 && (to.y - 5370.23).abs() < 0.02,
            "{to:?}"
        );
    }
}
