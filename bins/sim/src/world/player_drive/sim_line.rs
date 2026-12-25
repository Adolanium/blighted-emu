// SPDX-License-Identifier: AGPL-3.0-or-later
//! A player goes through the fire cannon cave with its keys, over the line that the real map cut
//! puts through it: the open world of the content folder on two sims that hand the player on and
//! tell each other of the cannons, as two sims of the server do.

use nw_bus::CellTable;
use nw_content::map_cut::MapCutTable;
use nw_messages::InteractionRequest;
use nw_messages::entity_ids::gde_ref_of;
use nw_sim_core::map_cut::MapCut;
use nw_sim_core::{CapsuleShape, is_deep_in_solid};

use super::*;
use crate::quest_walk::offline_world;
use crate::quest_walk::tests::retail_config_and_world;
use crate::run::LoadedLevel;
use crate::server::SERVER_EPOCH_UNIX_MS;
use crate::world::HandoffEnd;
use crate::world::tests::{admit_at, slot};

const CANNON_KIND: &str = "Gimmick_BreakingWallsCannon_Vignette";
/// Where the retail player fires the north cannon, and its way in from there to where it fires
/// the south one (retail recording of the cannon quest, 15.0 to 23.5 s and 38.5 s).
const NORTH_SHOT: [f32; 3] = [7809.146, 3614.155, 187.17];
const WAY_IN: [[f32; 2]; 8] = [
    [7809.512, 3611.013],
    [7811.915, 3607.888],
    [7813.59, 3605.705],
    [7815.237, 3603.537],
    [7816.725, 3601.377],
    [7817.488, 3593.526],
    [7817.664, 3584.142],
    [7814.508, 3570.565],
];
/// The way out through the south wall (live, 2026-12-21).
const WAY_OUT: [[f32; 2]; 3] = [
    [7809.847, 3571.415],
    [7800.409, 3565.863],
    [7788.313, 3562.259],
];
/// Inside the south wall, on the way out.
const SOUTH_GAP: [f32; 2] = [7801.756, 3566.655];
/// Where a place of the way counts as reached, m.
const REACHED_M: f32 = 0.6;
/// The most records for one leg of the way: a crawl at 1 m/s has time for it.
const LEG_RECORDS: usize = 600;
/// The records of a wait that shows a closed wall holds the player.
const PUSH_RECORDS: usize = 90;
/// The time of a shot until its wall is open and until the cannon is ready again, records.
const OPEN_RECORDS: usize = 80;
const READY_RECORDS: usize = 960;
const TWO_SIMS: [&str; 2] = ["sim-a", "sim-b"];
/// No mob wakes for a player this far from it, m: a mob of the cave would kill the one who waits
/// for the wall and does not fight back.
const MOBS_ASLEEP_M: f32 = 0.01;

/// The two sims by the real map cut: `sim-b` has the block of the cave's middle, `sim-a` every
/// other one.
fn real_table() -> CellTable {
    let file = MapCutTable::load(&repo_layout()).expect("the cut of the map");
    let bounds = retail_config_and_world("cut-bounds").2.settings.bounds;
    let cut = MapCut::from_table(&file, (bounds.max_x, bounds.max_y)).expect("a cut");
    let block = |[x, y]: [f32; 2]| cut.block_at(Position { x, y, z: 0.0 }).expect("on the map");
    let cave = block(WAY_IN[6]);
    CellTable {
        cell_size_m: cut.grid().cell_size_m(),
        columns: cut.grid().columns(),
        rows: cut.grid().rows(),
        blocks: cut.cells().to_vec(),
        layers: vec![nw_bus::LayerTable {
            layer: nw_bus::LayerId::FIRST,
            owners: (0..cut.blocks().len())
                .map(|index| Some(u16::from(index == usize::from(cave))))
                .collect(),
            closed: Vec::new(),
            full: false,
            players: 0,
        }],
        ..table(&TWO_SIMS)
    }
}

/// A player on `world` that came in at `place` and stood for [`REST`] records.
pub(super) fn drive_at(mut world: SimWorld, [x, y, z]: [f32; 3]) -> Drive {
    let mut admit = admit_at(PLAYER, x, true);
    admit.position = nw_bus::Point { x, y, z };
    world
        .admit(&admit, NOW, SERVER_AHEAD_MS + NOW)
        .expect("admit");
    let entity = world.player_by_number(PLAYER).expect("player");
    world
        .world
        .get_mut::<Vitals>(entity)
        .expect("vitals")
        .spawned = true;
    let mut drive = Drive::of(world, entity);
    drive.hold(&[], REST);
    drive
}

/// The player and the two sims.
struct Crossing {
    drive: Drive,
    /// The sim without the player.
    other: SimWorld,
    level: Arc<LoadedLevel>,
    handoffs: usize,
}

impl Crossing {
    /// The player stands where it fires the north cannon.
    fn new() -> Self {
        let (mut config, level, _) = retail_config_and_world("cannon-cave");
        config.combat.wake_radius_m = Some(MOBS_ASLEEP_M);
        let cut = real_table();
        let [world, other] = TWO_SIMS.map(|name| {
            let mut world = offline_world(&config, &level, false).expect("world");
            world.me = slot(name);
            world.settings.layer = Some(nw_bus::LayerId::FIRST);
            world.set_table(&cut).expect("table");
            world
        });
        Self {
            drive: drive_at(world, NORTH_SHOT),
            other,
            level,
            handoffs: 0,
        }
    }

    /// One record with `keys` down, then what the sims have to tell each other.
    fn step(&mut self, keys: &[ClientKey]) {
        self.drive.hold(keys, 1);
        let now_ms = self.drive.now_ms;
        self.other
            .tick(now_ms, SERVER_AHEAD_MS + now_ms)
            .expect("tick");
        let unix_ms = SERVER_EPOCH_UNIX_MS + SERVER_AHEAD_MS + now_ms;
        for (_, news) in self.drive.world.take_node_news() {
            self.other.node_news_arrived(&news, now_ms, unix_ms);
        }
        for (_, news) in self.other.take_node_news() {
            self.drive.world.node_news_arrived(&news, now_ms, unix_ms);
        }
        for start in std::mem::take(&mut self.drive.handoffs) {
            assert_eq!(start.target, self.other.me);
            self.other
                .take(&start.offer, now_ms, SERVER_AHEAD_MS + now_ms)
                .expect("taken");
            let taker = Some(&start.target.id);
            let end = self
                .drive
                .world
                .handoff_done(&connection(PLAYER), taker, now_ms);
            assert_eq!(end, HandoffEnd::Moved);
            std::mem::swap(&mut self.drive.world, &mut self.other);
            self.drive.entity = self.drive.world.player_by_number(PLAYER).expect("player");
            self.handoffs += 1;
        }
    }

    fn wait(&mut self, records: usize) {
        for _ in 0..records {
            self.step(&[]);
        }
    }

    /// The player looks at `to` and goes there; whether it came there in `records`.
    fn goes_to(&mut self, [x, y]: [f32; 2], records: usize) -> bool {
        for _ in 0..records {
            let at = self.drive.at();
            if (x - at.x).hypot(y - at.y) <= REACHED_M {
                return true;
            }
            self.drive.view = LookDir {
                yaw: (at.x - x).atan2(y - at.y),
                pitch: 0.0,
            };
            self.step(&[ClientKey::Forward]);
        }
        false
    }

    fn goes_along(&mut self, way: &[[f32; 2]], what: &str) {
        for place in way {
            assert!(
                self.goes_to(*place, LEG_RECORDS),
                "{what}: stopped at {:?} on the way to {place:?}",
                self.drive.at()
            );
        }
    }

    /// The player fires the cannon whose wall stands between `before` and `behind`.
    fn fires(&mut self, before: [f32; 2], behind: [f32; 2], what: &str) {
        const CHEST_M: f32 = 1.0;
        let ground = &self.level.ground;
        let z = self.drive.at().z;
        let chest = |[x, y]: [f32; 2]| Position {
            x,
            y,
            z: z + CHEST_M,
        };
        let states = ground.collision().entity_states();
        let cannon = ground
            .first_solid(chest(before), chest(behind))
            .and_then(|(_, entity)| entity)
            .filter(|entity| states.timeline_of(*entity).is_some())
            .expect("the cannon's wall");
        let request = InteractionRequest {
            target: gde_ref_of(cannon),
            gatherable: Some(lowercase_crc32(CANNON_KIND)),
            ..request(cannon, 0, CANNON_KIND)
        };
        let (entity, now_ms) = (self.drive.entity, self.drive.now_ms);
        let world = &mut self.drive.world;
        world.gather_open_world(entity, PLAYER, request, &[], now_ms);
        assert_eq!(world.open_gathers.len(), 1, "{what}: the cannon is usable");
        while !self.drive.world.open_gathers.is_empty() {
            self.step(&[]);
        }
    }

    /// The player is in no solid of its sim.
    fn assert_free(&self, what: &str) {
        let at = self.drive.at();
        assert!(
            !is_deep_in_solid(&*self.drive.world.ground, at, CapsuleShape::Default),
            "{what}: in a solid at {at:?}"
        );
    }
}

/// In through the north wall and out through the south one, standing, crouched and crawling. A
/// closed wall holds the player in each stance; the shot on one sim opens the wall on the other;
/// the cannon is ready again on the sim that has the player. Live 2026-12-23 22:12:02 UTC the
/// player stood before a closed wall 5.2 s after its shot.
#[test]
fn a_player_gets_in_and_out_of_the_cannon_cave_in_each_stance() {
    for (stance, key) in [
        ("standing", None),
        ("crouched", Some(ClientKey::Crouch)),
        ("crawling", Some(ClientKey::Prone)),
    ] {
        let mut crossing = Crossing::new();
        if let Some(key) = key {
            for _ in 0..TAP {
                crossing.step(&[key]);
            }
            crossing.wait(REST);
        }
        let (north, south) = ([WAY_IN[2], WAY_IN[4]], [WAY_OUT[0], WAY_OUT[1]]);
        crossing.goes_along(&WAY_IN[..2], stance);
        assert!(
            !crossing.goes_to(WAY_IN[5], PUSH_RECORDS * 2),
            "{stance}: the closed north wall holds the player"
        );
        crossing.fires(north[0], north[1], stance);
        crossing.wait(OPEN_RECORDS);
        crossing.goes_along(&WAY_IN[2..], stance);
        assert_eq!(
            crossing.handoffs, 1,
            "{stance}: in the cave on the second sim"
        );
        assert!(
            !crossing.goes_to(WAY_OUT[2], PUSH_RECORDS * 2),
            "{stance}: the closed south wall holds the player"
        );
        crossing.goes_along(&WAY_OUT[..1], stance);
        crossing.fires(south[0], south[1], stance);
        crossing.wait(OPEN_RECORDS);
        crossing.goes_along(&WAY_OUT[1..], stance);
        assert_eq!(crossing.handoffs % 2, 0, "{stance}: back on the first sim");
        crossing.assert_free(stance);
        assert_no_error(&crossing.drive.errors);
    }
}

/// A player who stands in the south gap until the wall comes back is sent out of it, on the sim
/// that did not see the shot, and can go on; then the cannon is ready again.
#[test]
fn the_wall_that_comes_back_lets_the_player_in_its_gap_go() {
    let mut crossing = Crossing::new();
    crossing.goes_along(&WAY_IN[..2], "to the north wall");
    crossing.fires(WAY_IN[2], WAY_IN[4], "north");
    crossing.wait(OPEN_RECORDS);
    crossing.goes_along(&WAY_IN[2..], "in");
    crossing.fires(WAY_OUT[0], WAY_OUT[1], "south");
    crossing.wait(OPEN_RECORDS);
    crossing.goes_along(&WAY_OUT[..1], "to the south wall");
    assert!(crossing.goes_to(SOUTH_GAP, LEG_RECORDS), "in the gap");
    crossing.wait(READY_RECORDS);
    let sent = crossing.drive.at();
    crossing.assert_free("the wall is back");
    let moves = [WAY_OUT[2], WAY_OUT[0]]
        .into_iter()
        .any(|place| crossing.goes_to(place, LEG_RECORDS));
    assert!(moves, "it goes on from {sent:?}");
}
