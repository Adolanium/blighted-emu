// SPDX-License-Identifier: AGPL-3.0-or-later
//! A player's body as the server keeps it: the player's script ([`crate::slayer_script`]) gives
//! the step of each input record, and the level's physics put it on the level's floors
//! ([`crate::character`]). The client's camera gives only the look direction; no camera place,
//! camera boom or client place ever moves, lifts or floors the body. Where the client's body parts
//! from the server's, the server's own place pulls the client back: each such pull is a gap of the
//! server's movement, to find from the client's own trace.

use crate::character::{
    CapsuleShape, Character, CharacterInput, MountNow, MountPaces, Posture, ScriptedStep,
};
use crate::equip_load::EquipLoad;
use crate::movement::{Ground, Position};

/// How far from the edge of its target's capsule an attack's `Homing` clip leaves the middle of
/// the body, m. Observed, attack motion study 2026-12-01 (`attackmotion` over 284 retail ledgers,
/// attacks retail's own slayer state confirms, no movement key, the nearest mob within 30
/// degrees of the view): from a gap of 1.5 to 4.25 m to the mob's capsule, retail's own place
/// went in until a median 0.59 to 0.76 m was left (0.69 or 0.70 m in five of the seven 0.5 m
/// bins, great sword and spear alike), farther than the animation's root motion goes (2.97 m
/// from 3.5 to 4 m, where the root motion is 1.77 m) and less far than it from a short gap
/// (0.56 m from 1 to 1.5 m); from under 0.5 m it did not move (median 0.00 m, n 60).
pub const HOMING_STOP_GAP_M: f32 = 0.7;

/// What one record did to a tracked body.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tracked {
    /// Where the body is.
    pub position: Position,
    /// The body stands on a floor: not in a jump or a fall.
    pub on_floor: bool,
}

/// A player's body.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackedBody {
    character: Character,
}

impl TrackedBody {
    /// A body standing at `at`.
    pub const fn new(at: Position) -> Self {
        Self {
            character: Character::new(at),
        }
    }

    /// Where it is.
    pub const fn position(&self) -> Position {
        self.character.position()
    }

    /// Its velocity in the ground plane, m/s.
    pub fn velocity(&self) -> [f32; 2] {
        self.character.velocity()
    }

    /// The yaw its body faces ([`Character::body_yaw`]).
    pub const fn body_yaw(&self) -> Option<f32> {
        self.character.body_yaw()
    }

    /// Its equip load category changes to `load` ([`Character::set_equip_load`]).
    pub const fn set_equip_load(&mut self, load: EquipLoad) {
        self.character.set_equip_load(load);
    }

    /// The angle at which a scripted step stops at what it meets ([`Character::set_halt_arc`]).
    pub fn set_halt_arc(&mut self, degrees: Option<f32>) {
        self.character.set_halt_arc(degrees);
    }

    /// Whether it faces the camera and strafes ([`Character::set_faces_camera`]).
    pub const fn set_faces_camera(&mut self, faces_camera: bool) {
        self.character.set_faces_camera(faces_camera);
    }

    /// Its equip load category.
    pub const fn equip_load(&self) -> EquipLoad {
        self.character.equip_load()
    }

    /// It gets on a mount with `paces` ([`Character::mount`]).
    pub const fn mount(&mut self, paces: MountPaces) {
        self.character.mount(paces);
    }

    /// It gets off its mount ([`Character::dismount`]).
    pub const fn dismount(&mut self) {
        self.character.dismount();
    }

    /// The mount under it.
    pub fn mount_now(&self) -> Option<MountNow> {
        self.character.mount_now()
    }

    /// Whether it rides a mount.
    pub const fn is_mounted(&self) -> bool {
        self.character.is_mounted()
    }

    /// Its mount dashes, or stops dashing ([`Character::set_mount_dash`]).
    pub const fn set_mount_dash(&mut self, dashing: bool) {
        self.character.set_mount_dash(dashing);
    }

    /// The walk key gives its mount's slow walk, or its walk.
    pub const fn set_mount_slow_walk(&mut self, slow_walk: bool) {
        self.character.set_mount_slow_walk(slow_walk);
    }

    /// Whether it stands on a floor: not in a jump or a fall (the landing of a fall, for its
    /// damage).
    pub const fn is_grounded(&self) -> bool {
        self.character.is_grounded()
    }

    /// whether gravity turns its scripted step along the floor under it
    /// ([`Character::follows_floor`])
    pub fn follows_floor(&self, ground: &(impl Ground + ?Sized)) -> bool {
        self.character.follows_floor(ground)
    }

    /// Whether it is off its floor: lifted in a jump or falling ([`Character::is_lifted`]).
    pub const fn is_lifted(&self) -> bool {
        self.character.is_lifted()
    }

    /// Whether it swims.
    pub const fn is_swimming(&self) -> bool {
        self.character.is_swimming()
    }

    /// How it holds itself: standing, crouching or prone.
    pub const fn posture(&self) -> Posture {
        self.character.posture()
    }

    /// The shape of its capsule now ([`Character::capsule_shape`]).
    pub const fn capsule_shape(&self) -> CapsuleShape {
        self.character.capsule_shape()
    }

    /// Turns its body to face `yaw` ([`Character::face`]).
    pub const fn face(&mut self, yaw: f32) {
        self.character.face(yaw);
    }

    /// The server puts it at `at` (a spawn, a teleport, a push): it stands there.
    pub const fn stand_at(&mut self, at: Position) {
        self.character.stand_at(at);
    }

    /// The body as a handoff carries it to the next sim: its motion, facing, jump and
    /// mount pace go on there ([`Self::go_on_as`]).
    pub const fn carried(&self) -> Character {
        self.character
    }

    /// It goes on at `at` as `character`, the body a handoff carried from the sim before
    /// ([`Self::carried`]): with its speed and facing, not standing as after a server move
    /// ([`Self::stand_at`]).
    pub fn go_on_as(&mut self, mut character: Character, at: Position) {
        character.go_on_at(at);
        self.character = character;
    }

    /// The server puts it at `at` in the air (a teleport, a respawn): it falls from there to the
    /// floor it finds.
    pub const fn drop_at(&mut self, at: Position) {
        self.character.drop_at(at);
    }

    /// Moves it by one input record of a player whose script ran it
    /// ([`Character::step_scripted`]).
    pub fn record_scripted(
        &mut self,
        input: CharacterInput,
        step: ScriptedStep,
        ground: &(impl Ground + ?Sized),
        sea_level_m: f32,
    ) -> Tracked {
        self.character
            .step_scripted(input, step, ground, sea_level_m);
        Tracked {
            position: self.character.position(),
            on_floor: self.character.is_grounded(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::Intent;
    use crate::test_support::sprint_step;

    /// The tutorial galleon's upper deck ([`deck_triangles`]) over the `ftue_v2` terrain.
    fn galleon() -> crate::LevelGround<crate::test_support::FlatGround> {
        use nw_world::collision::{Body, Geometry, IDENTITY_AFFINE, LevelCollision};
        use nw_world::collision_index::CollisionIndex;
        /// The `ftue_v2` terrain under the ship, m.
        const SHIP_TERRAIN_M: f32 = 50.0;
        let triangles = deck_triangles();
        let points: Vec<[f32; 3]> = triangles.iter().flatten().copied().collect();
        let corners = (0..triangles.len())
            .map(|index| {
                let first = u16::try_from(index * 3).expect("a few triangles");
                [first, first + 1, first + 2]
            })
            .collect();
        let collision = CollisionIndex::new(LevelCollision {
            level: "ftue_v2".to_owned(),
            geometries: vec![Geometry::Mesh {
                points,
                triangles: corners,
            }],
            bodies: vec![Body {
                geometry: 0,
                place: IDENTITY_AFFINE,
            }],
            ..LevelCollision::default()
        });
        crate::LevelGround::new(
            crate::test_support::FlatGround(SHIP_TERRAIN_M),
            std::sync::Arc::new(collision),
        )
    }

    /// The triangles of `testdata/ftue-galleon-deck.txt`.
    fn deck_triangles() -> Vec<[[f32; 3]; 3]> {
        include_str!("testdata/ftue-galleon-deck.txt")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| {
                let v: Vec<f32> = line
                    .split_whitespace()
                    .map(|value| value.parse().expect("number"))
                    .collect();
                [[v[0], v[1], v[2]], [v[3], v[4], v[5]], [v[6], v[7], v[8]]]
            })
            .collect()
    }

    /// The tutorial start: retail's own place before any key.
    const RETAIL_START: Position = Position {
        x: 478.5,
        y: 849.7,
        z: 89.382,
    };

    #[test]
    fn the_retail_start_stands_on_the_galleon_deck() {
        /// The own place's step: 4/255 m.
        const PLACE_STEP_M: f32 = 4.0 / 255.0;
        let deck = galleon()
            .floor_at(RETAIL_START.x, RETAIL_START.y, RETAIL_START.z)
            .expect("deck");
        assert!((deck - RETAIL_START.z).abs() < PLACE_STEP_M, "{deck}");
    }

    /// the start place and the inputs of `testdata/run14-ship-fight.txt`: an empty grid line, the
    /// start line, then one line per record: frame time and yaw, then the keys forward, back,
    /// left, right
    fn ship_fight() -> (Position, Vec<CharacterInput>) {
        let mut lines = include_str!("testdata/run14-ship-fight.txt")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| {
                line.split_whitespace()
                    .filter_map(|word| word.parse().ok())
                    .collect::<Vec<f32>>()
            });
        let start = lines.nth(1).expect("start");
        let down = |key: f32| key > 0.5;
        let inputs = lines
            .map(|v| CharacterInput {
                intent: Intent::of_keys(down(v[2]), down(v[3]), down(v[4]), down(v[5])),
                yaw: v[1],
                dt_s: v[0],
            })
            .collect();
        let start = Position {
            x: start[0],
            y: start[1],
            z: start[2],
        };
        (start, inputs)
    }

    /// Run 14 (2026-09-20): in the first sailor fight a body that took the camera's height went
    /// through the deck (89.38 to 88.84 m in these records, then 82.1 m). The deck of the level's
    /// collision is the body's floor.
    #[test]
    fn the_run_14_ship_fight_keeps_the_body_on_the_deck() {
        const TUTORIAL_SEA_M: f32 = 20.0;
        /// The deck's lowest point in the fight's area, m.
        const DECK_LOW_M: f32 = 89.27;
        /// how far over the deck the body goes, m: the client goes up to this far over a floor it
        /// touches (client traces of 2026-12-23)
        const ON_DECK_M: f32 = 0.012;
        let (start, inputs) = ship_fight();
        let ground = galleon();
        let mut body = TrackedBody::new(start);
        for (record, input) in inputs.into_iter().enumerate() {
            let step = sprint_step(input, body.velocity());
            let tracked = body.record_scripted(input, step, &ground, TUTORIAL_SEA_M);
            let deck = ground
                .floor_at(tracked.position.x, tracked.position.y, tracked.position.z)
                .expect("deck");
            assert!(
                (tracked.position.z - deck).abs() < ON_DECK_M && deck >= DECK_LOW_M,
                "record {record}: {tracked:?}"
            );
        }
    }
}
