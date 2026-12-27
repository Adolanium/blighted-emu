// SPDX-License-Identifier: AGPL-3.0-or-later
//! A run through the catacombs, as the retail players of five ledgers (`CATACOMBS*`) play one.
//! The server makes the level of tiles for each run; its [`RunMap`] says which tile stands where,
//! and the shape of a tile says on which sides it is open ([`doors`]). In each room the bot
//!
//! 1. fights what is there;
//! 2. pulls the levers, uses the open locks, closes the portals and summoning circles with its
//!    azoth staff and gathers the chests ([`THINGS`]);
//! 3. in a boss room starts the extraction, and holds out until the exit opens (Observed: 60.1
//!    and 60.2 s later);
//! 4. stands in the exit, which ends its run.
//!
//! With nothing left in the room it goes to the nearest one it did not see yet. A gate with a lock
//! stays shut until the lever of its key room, or the lever of its own room, was pulled.
//!
//! The retail players also leave a boss and look for the next one, for more loot at a higher
//! difficulty. The bot takes the first way out.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use nw_formats::quest_guide::GuideGatherable;
use nw_messages::{HEALTHY_GATHERABLE, RAW_ID_LEN};

use crate::brain::distance;
use crate::errand::{Errands, OBJECT_MATCH_M, Scene};
use crate::quest::{QuestNext, flat};
use crate::run_map::{RunMap, RunTile};
use crate::wardrobe::AZOTH_STAFF_SLOT;
use crate::world::World;

/// The sides of a tile, clockwise from north: the bit of each in [`doors`].
const SIDES: [[isize; 2]; 4] = [[0, 1], [1, 0], [0, -1], [-1, 0]];
const NORTH: u8 = 1;
const EAST: u8 = 1 << 1;
const SOUTH: u8 = 1 << 2;
const WEST: u8 = 1 << 3;
/// The map pictures of each shape of tile, with its open sides before the tile's turns
/// (`Connections` of `javelindata_dungeontiles`; the pictures by the client's file name table).
const SHAPES: [(u8, [u8; 6]); 5] = [
    (NORTH | SOUTH, [31, 47, 56, 57, 58, 59]),
    (EAST | SOUTH, [13, 32, 43, 44, 45, 46]),
    (NORTH | EAST | SOUTH, [14, 52, 53, 54, 55, 60]),
    (SOUTH, [33, 34, 35, 36, 37, 38]),
    (NORTH | EAST | SOUTH | WEST, [10, 24, 25, 26, 27, 29]),
];
/// The pictures of the tiles that a player crosses by jumps (`SupportedRoomTypes` `Parkour`).
const JUMP_TILES: [u8; 5] = [10, 31, 32, 38, 60];

/// `interactobject_gate_wood_catacombs_requirekey`.
const LOCKED_GATE: [u8; RAW_ID_LEN] = 0x2635_5804_dfe8_5382_a26a_ca3d_aad9_186c_u128.to_be_bytes();
/// `catacombs_gate_hidden`: the wall before a hidden chest.
const HIDDEN_GATE: [u8; RAW_ID_LEN] = 0x56ec_acd2_c5fe_51bd_9ab6_efec_2fbf_ae5a_u128.to_be_bytes();
/// `interactobject_gate_wood_catacombs` and `interactobject_gate_iron_catacombs`: shut while a
/// fight of their room runs.
const FIGHT_GATES: [[u8; RAW_ID_LEN]; 2] = [
    0x409b_aa08_afbe_58f6_b8bc_5141_0d50_41c5_u128.to_be_bytes(),
    0x710c_c0a9_86c3_5c4a_84a6_0bf4_66dd_3e99_u128.to_be_bytes(),
];
/// `catacombs_extraction_exit`.
const EXIT: [u8; RAW_ID_LEN] = 0x3d44_4336_fc27_5052_ad97_762f_a576_1eb3_u128.to_be_bytes();
/// The state of an open gate, of a pulled lever and of an emptied chest.
const OPEN_STATE: u8 = 8;
/// The state of a lever that does not move yet: the room is not won.
const LOCKED_STATE: u8 = 128;

/// The key a power-up takes: the place of `Catacombs_PowerupChestKey` among the client's 4,517
/// sorted effect ids.
const POWER_KEY: u16 = 654;

/// The client item index of `Catacombs_Currency_Souls`, and how many a level takes (Observed: 24
/// losses of 100, each with a level-up use).
const SOULS: u32 = 2_884;
const LEVEL_UP_SOULS: u32 = 100;

/// How near a foe outside the room of the bot is before the bot fights it, m.
const FOE_NEAR_M: f32 = 15.0;
/// How long a foe that loses no health stays the bot's aim, ms.
const FOE_TRY_MS: u64 = 60_000;
/// How long a thing or a room stays the bot's aim with no fight, ms.
const AIM_TRY_MS: u64 = 60_000;
/// How long the bot waits in a room that is not won with no foe in it, ms.
const QUIET_MS: u64 = 15_000;
/// Half the width of the passage between two rooms, m (Observed: the gates stand 0 to 0.2 m off
/// its middle, and the other gates of a room 16.5 m off).
const PASSAGE_M: f32 = 4.0;
/// How near the centre of a tile the bot saw the room, m.
const SEEN_M: f32 = 8.0;
/// How near the centre of the exit the bot stands, m.
const EXIT_REACH_M: f32 = 2.0;
/// How near the extraction the bot stays while it runs, m.
const HOLD_REACH_M: f32 = 6.0;
/// The longest wait for the exit once the extraction started, ms (Observed: 60.2 s).
const EXTRACTION_TIMEOUT_MS: u64 = 120_000;

/// When the bot uses a thing of a room, first to last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Turn {
    /// It opens a way.
    Lever,
    /// It gives something.
    Loot,
    /// It leads on: into the boss room, or out of the run.
    Onward,
}

/// What a player needs for a thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Needs {
    Nothing,
    /// The effect [`POWER_KEY`].
    PowerKey,
    /// [`LEVEL_UP_SOULS`] of the item [`SOULS`].
    Souls,
    /// The hidden gate of the room open.
    OpenSecret,
    /// An azoth staff worn (`Restriction` `ToolRequired`, `Tradeskill` `AzothStaff`).
    Staff,
}

/// A thing of a room that a player uses.
#[derive(Debug, PartialEq, Eq)]
struct Thing {
    /// The slice asset its card names.
    asset: [u8; RAW_ID_LEN],
    /// Its `GatherableID`, as the slice holds it.
    gatherable: &'static str,
    /// The name its use gives; most give none.
    name: &'static str,
    /// `BaseGatherTime`, ms.
    gather_ms: u64,
    turn: Turn,
    needs: Needs,
    /// How many times the bot uses it: once where its state stays the same after the use.
    tries: u32,
}

const fn thing(asset: u128, gatherable: &'static str, gather_ms: u64, turn: Turn) -> Thing {
    Thing {
        asset: asset.to_be_bytes(),
        gatherable,
        name: "",
        gather_ms,
        turn,
        needs: Needs::Nothing,
        tries: 3,
    }
}

/// A thing that looks the same after its use.
const fn once(asset: u128, gatherable: &'static str, gather_ms: u64) -> Thing {
    let mut thing = thing(asset, gatherable, gather_ms, Turn::Loot);
    thing.tries = 1;
    thing
}

/// A chest whose use gives the name `name`.
const fn named(
    asset: u128,
    gatherable: &'static str,
    name: &'static str,
    gather_ms: u64,
    needs: Needs,
) -> Thing {
    let mut thing = thing(asset, gatherable, gather_ms, Turn::Loot);
    thing.name = name;
    thing.needs = needs;
    thing
}

const fn power_up(asset: u128, gatherable: &'static str) -> Thing {
    let mut thing = thing(asset, gatherable, 1_500, Turn::Loot);
    thing.needs = Needs::PowerKey;
    thing
}

/// A thing that only an azoth staff ends; the gates of its room open after it.
const fn corruption(asset: u128, gatherable: &'static str, gather_ms: u64) -> Thing {
    let mut thing = thing(asset, gatherable, gather_ms, Turn::Lever);
    thing.needs = Needs::Staff;
    thing
}

/// `catacombs_gatherable_levelup`: it stays, and each use takes the souls.
const LEVEL_UP: Thing = {
    let mut thing = thing(
        0xe8e9_0e09_72cb_57ce_ba99_9764_5cc7_9d70,
        "Catacombs_LevelUp",
        4_000,
        Turn::Loot,
    );
    thing.needs = Needs::Souls;
    thing.tries = 10;
    thing
};
const LEVER: &str = "Raid_CutlassKeys00_SplitSwitch";

/// The things of the rooms. The retail uses are of interaction kind 14 with the gatherable of
/// the slice; only the silver chests give a name. The hazard lever, the key chest and the power-ups
/// that no ledger uses are read from the client's slices and sheets in the same way.
const THINGS: [Thing; 32] = [
    // interactobject_catacombs_lever_locked
    thing(
        0x1388_1b16_c2d9_58fc_8862_27e1_2b5c_21bd,
        LEVER,
        2_000,
        Turn::Lever,
    ),
    // interactobject_catacombs_lever: starts the hazard of the room, whose end opens the gate
    thing(
        0x0728_d6a9_b2a5_5fa2_b6ad_2d9d_3d50_647e,
        LEVER,
        2_000,
        Turn::Lever,
    ),
    // catacombs_lever_wall_torch: opens the hidden gate
    thing(
        0x4daa_0303_9608_5439_97ad_8be1_2c27_f017,
        LEVER,
        2_000,
        Turn::Lever,
    ),
    // catacombs_gatherable_summoningcircle: its end calls the named foe of the room, whose death
    // opens the gates (`CATACOMBS6` 1790420045501, 1790420052653 and 1790420075251 ms; 4 of 4 uses
    // end after 7.15 s)
    corruption(
        0x62c0_37e9_927d_5091_9a8c_171a_ba2d_3c97,
        "DarknessMinorSummoningCircleDT1",
        7_000,
    ),
    // darkness_core_minor_portal_dt1 (`CATACOMBS6` 1790420766639 ms: 5.15 s, and the gate opens
    // 3.5 s after it)
    corruption(
        0xbfe8_fc92_b687_53b2_9cd1_16c5_1dd7_7035,
        "DarknessMinorPortalDT1",
        5_000,
    ),
    // interactobject_gate_wood_catacombs_requirekey
    thing(
        u128::from_be_bytes(LOCKED_GATE),
        "Catacombs_LockedGate",
        2_000,
        Turn::Onward,
    ),
    // catacombs_extraction_initiator_a
    thing(
        0x3553_1dba_67a4_50d9_95e1_1975_45ae_9b59,
        INITIATOR,
        2_000,
        Turn::Onward,
    ),
    named(
        0x4f02_cd28_5a91_5193_bb49_a98e_5ca0_ab49,
        "DG_Catacombs_CursedSilver_Chest_S",
        "@DG_Catacombs_CursedSilver_Chest_S_DisplayName",
        1_000,
        Needs::Nothing,
    ),
    named(
        0xc24b_6bbe_5e3e_506f_9039_dbe5_03ee_27ef,
        "DG_Catacombs_CursedSilver_Chest_L",
        "@DG_Catacombs_CursedSilver_Chest_L_DisplayName",
        2_000,
        Needs::OpenSecret,
    ),
    // chest_catacombs_key: chest_catacombs_key_locked is a shell with no use of its own, and spawns
    // this one when its state goes from locked to healthy
    named(
        0xd08c_f767_a5c9_5729_a7e8_0415_d862_9415,
        "AmrineDungeon_HallowedCandle",
        "@dungeon_everfall00_chestobeliskkey",
        10_000,
        Needs::Nothing,
    ),
    // catacombs_lootcontainer_gold_stack_500
    thing(
        0xd7f9_b10b_3400_5d3b_b61d_9b7d_4b60_4b26,
        "Catacombs_LootChest_Gold",
        1_000,
        Turn::Loot,
    ),
    LEVEL_UP,
    once(
        0x7028_0837_1b98_5b2f_8d41_a0aa_bc4b_90b3,
        "Catacombs_Potion_RemoveErosion_Chest",
        1_000,
    ),
    once(
        0x73d8_dde6_75d6_552d_958a_b12e_b6b0_c72a,
        "Catacombs_HealthChest",
        1_500,
    ),
    power_up(
        0x50c2_1683_3dd8_5f68_be93_40ae_c081_3356,
        "Catacombs_DeathBattle",
    ),
    power_up(
        0x2898_ae44_b031_5781_a787_630c_d4c4_1854,
        "Catacombs_LivingArmor",
    ),
    power_up(
        0x77d1_ec04_69e5_5052_bb98_0753_554d_377d,
        "Catacombs_GlassCannon",
    ),
    power_up(
        0xf94b_fba4_20d6_5444_94a3_3c7e_2fed_8874,
        "Catacombs_ShieldSlam",
    ),
    power_up(
        0x551e_8cc9_b778_5421_9853_4d85_6e18_6cb4,
        "Catacombs_ManaArmor",
    ),
    power_up(
        0x5f9f_178b_e489_532b_bd18_1502_5ad6_8c52,
        "Catacombs_HallowedEyes",
    ),
    power_up(
        0x3d55_bf0b_5d4e_5f65_8748_9dcc_aced_7ebb,
        "Catacombs_TurretSummon",
    ),
    power_up(
        0x561e_756e_30fe_5ffc_8516_0157_efe8_53d0,
        "Catacombs_HolyCharge",
    ),
    power_up(
        0x3337_e62e_11c9_5e11_8289_c216_8329_f80a,
        "Catacombs_DefenderTurret",
    ),
    power_up(
        0xb031_c24f_fe15_5610_947d_18cb_012a_6ec8,
        "Catacombs_HunterMark",
    ),
    power_up(
        0x8b24_74b2_d500_5465_80b8_7e60_669e_7669,
        "Catacombs_Revitalize",
    ),
    power_up(
        0x941a_0b55_79b1_530d_bdee_c291_c4aa_ad57,
        "Catacombs_ImmortalRally",
    ),
    power_up(
        0x916b_3a76_26f0_5d15_81f6_d6ef_14cd_8aad,
        "Catacombs_KillJump",
    ),
    power_up(
        0x0ed2_2c57_a5bb_5b39_b97c_6f81_f9b1_bef2,
        "Catacombs_FirstAid",
    ),
    power_up(
        0x57df_12ba_82bd_597e_ae08_aab6_a571_8667,
        "Catacombs_HealBomb",
    ),
    power_up(
        0xfdb0_945d_3095_5c44_a5ec_46cf_6548_058e,
        "Catacombs_LifeBurst",
    ),
    power_up(
        0x6b44_f67d_498f_5b7e_9a7d_777a_3469_3460,
        "Catacombs_ManaWard",
    ),
    // the battle focus slice names this one
    power_up(
        0x7f78_d93e_5705_5791_a7bf_9c5d_55d4_de47,
        "Catacombs_Netherbloom",
    ),
];
const INITIATOR: &str = "DG_Catacombs_Extraction_Initiator";

/// The sides on which `tile` is open, by the bits of [`SIDES`].
fn doors(tile: &RunTile) -> u8 {
    let side_count = SIDES.len() as u32;
    let whole = (1 << side_count) - 1;
    SHAPES
        .iter()
        .find(|(_, pictures)| pictures.contains(&tile.picture))
        .map_or(0, |(open, _)| {
            let turns = u32::from(tile.turns) % side_count;
            (open << turns | open >> (side_count - turns)) & whole
        })
}

/// A place by the bits of its metres.
type PlaceKey = [u32; 3];
type Cell = [usize; 2];

fn key_of(place: [f32; 3]) -> PlaceKey {
    place.map(f32::to_bits)
}

/// What the bot goes for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Aim {
    /// A foe, by its entity.
    Foe(u64),
    Thing(PlaceKey),
    Room(Cell),
}

/// A bot's run through the catacombs.
#[derive(Debug)]
pub struct Delve {
    errands: Errands,
    /// The things that can be used, as the bot saw them last.
    things: BTreeMap<PlaceKey, (&'static Thing, [f32; 3])>,
    /// How many times the bot used each thing.
    uses: BTreeMap<PlaceKey, u32>,
    /// The locked and the hidden gates that are shut, by asset and place.
    shut: BTreeMap<PlaceKey, ([u8; RAW_ID_LEN], [f32; 2])>,
    /// The rooms the bot saw.
    seen: BTreeSet<Cell>,
    /// Whether the bot tried the rooms it did not come to again since it last saw a new one.
    retried: bool,
    /// What the bot does not go for any more.
    dropped: Vec<Aim>,
    /// What it goes for, since when, and the health of that foe, ms.
    aim: Option<(Aim, u64, Option<f32>)>,
    /// The room the bot is in, and since when no foe was near, ms.
    room: Option<Cell>,
    quiet_since_ms: u64,
    /// When the extraction started, ms, and where.
    extraction: Option<(u64, [f32; 2])>,
    used: u32,
    /// The report lines of the runs before this one.
    before: Vec<String>,
}

impl Delve {
    /// Interaction ids from the seed `seed`.
    pub fn new(seed: u64) -> Self {
        Self::after(Errands::new(Arc::default(), seed), Vec::new())
    }

    /// A new run after the ones with the report lines `before`.
    const fn after(errands: Errands, before: Vec<String>) -> Self {
        Self {
            errands,
            things: BTreeMap::new(),
            uses: BTreeMap::new(),
            shut: BTreeMap::new(),
            seen: BTreeSet::new(),
            retried: false,
            dropped: Vec::new(),
            aim: None,
            room: None,
            quiet_since_ms: 0,
            extraction: None,
            used: 0,
            before,
        }
    }

    /// Whether the bot came into a run.
    pub const fn has_begun(&self) -> bool {
        self.room.is_some()
    }

    /// The bot is out of its run: the next one has another map.
    #[must_use]
    pub fn leave(self) -> Self {
        let lines = self.lines();
        Self::after(self.errands, lines)
    }

    /// One report line for each run in which the bot saw a room.
    pub fn lines(&self) -> Vec<String> {
        self.before.iter().cloned().chain(self.line()).collect()
    }

    fn line(&self) -> Option<String> {
        (!self.seen.is_empty()).then(|| {
            format!(
                "catacombs: saw {} rooms, used {} things{}",
                self.seen.len(),
                self.used,
                if self.extraction.is_some() {
                    ", started the extraction"
                } else {
                    ""
                }
            )
        })
    }

    /// The bot's next step in its run.
    ///
    /// # Errors
    ///
    /// Returns why the bot finds no way on.
    pub fn step(&mut self, scene: &Scene<'_>) -> Result<QuestNext, String> {
        let world = scene.world;
        let map = world.run_map();
        let Some(room) = map.tile_at(scene.here) else {
            return Ok(QuestNext::Stand);
        };
        self.look(scene, map, &room);
        if let Some(exit) = world.nearest_of_asset(EXIT, scene.here) {
            let to = flat(exit.place);
            return Ok(if distance(scene.here, to) > EXIT_REACH_M {
                QuestNext::Race { to, mounted: false }
            } else {
                QuestNext::Stand
            });
        }
        if let Some(at) = self.foe(scene, map, &room) {
            return Ok(QuestNext::Fight { at });
        }
        if let Some(next) = self.hold_out(scene)? {
            return Ok(next);
        }
        if let Some(next) = self.use_thing(scene, map, &room) {
            return Ok(next);
        }
        let not_won = Self::not_won(world, map, &room);
        if not_won && scene.now_ms.saturating_sub(self.quiet_since_ms) < QUIET_MS {
            return Ok(QuestNext::Stand);
        }
        self.go_on(scene, map, &room)
    }

    /// Keeps what the bot sees of the run.
    fn look(&mut self, scene: &Scene<'_>, map: &RunMap, room: &RunTile) {
        for seen in scene.world.entities().values() {
            let (Some(asset), Some(state), Some(place)) = (seen.asset, seen.gatherable, seen.place)
            else {
                continue;
            };
            let place = [place.x, place.y, place.z()];
            let key = key_of(place);
            if [LOCKED_GATE, HIDDEN_GATE].contains(&asset) {
                if state == OPEN_STATE {
                    self.shut.remove(&key);
                } else {
                    self.shut.insert(key, (asset, flat(place)));
                }
            }
            if let Some(thing) = THINGS.iter().find(|thing| thing.asset == asset) {
                if thing.gatherable == INITIATOR && state == OPEN_STATE {
                    self.extraction.get_or_insert((scene.now_ms, flat(place)));
                }
                if state == HEALTHY_GATHERABLE {
                    self.things.insert(key, (thing, place));
                } else {
                    self.things.remove(&key);
                }
            }
        }
        if self.room != Some(room.cell) {
            self.room = Some(room.cell);
            self.quiet_since_ms = scene.now_ms;
            self.go_on_trying(scene.now_ms);
        }
        if distance(scene.here, map.centre(room)) <= SEEN_M && self.seen.insert(room.cell) {
            self.retried = false;
        }
    }

    /// The time of the aim starts over.
    fn go_on_trying(&mut self, now_ms: u64) {
        if let Some((_, since_ms, _)) = &mut self.aim {
            *since_ms = now_ms;
        }
    }

    /// Whether the bot still goes for `aim` at `now_ms`, for at most `most_ms` with the same
    /// `health`.
    fn goes_for(&mut self, aim: Aim, health: Option<f32>, now_ms: u64, most_ms: u64) -> bool {
        match self.aim {
            Some((known, since_ms, at)) if known == aim && at == health => {
                if now_ms.saturating_sub(since_ms) < most_ms {
                    return true;
                }
                self.aim = None;
                self.dropped.push(aim);
                false
            }
            _ => {
                self.aim = Some((aim, now_ms, health));
                true
            }
        }
    }

    /// The place of the foe the bot fights now.
    fn foe(&mut self, scene: &Scene<'_>, map: &RunMap, room: &RunTile) -> Option<[f32; 2]> {
        let (entity, at, health) = scene
            .world
            .enemies()
            .filter(|(entity, _)| !self.dropped.contains(&Aim::Foe(*entity)))
            .filter_map(|(entity, seen)| {
                let place = seen.place?;
                Some((entity, [place.x, place.y], seen.health))
            })
            .filter(|(_, at, _)| {
                distance(scene.here, *at) <= FOE_NEAR_M || map.tile_at(*at) == Some(*room)
            })
            .min_by(|(_, a, _), (_, b, _)| {
                distance(scene.here, *a).total_cmp(&distance(scene.here, *b))
            })?;
        self.quiet_since_ms = scene.now_ms;
        self.goes_for(Aim::Foe(entity), health, scene.now_ms, FOE_TRY_MS)
            .then_some(at)
    }

    /// The step while the extraction runs: near it, with nothing to fight.
    fn hold_out(&self, scene: &Scene<'_>) -> Result<Option<QuestNext>, String> {
        let Some((started_ms, to)) = self.extraction else {
            return Ok(None);
        };
        if scene.now_ms.saturating_sub(started_ms) >= EXTRACTION_TIMEOUT_MS {
            return Err("the exit did not open after the extraction".to_owned());
        }
        Ok(Some(if distance(scene.here, to) > HOLD_REACH_M {
            QuestNext::Walk {
                to: to.into(),
                arrive_m: HOLD_REACH_M,
            }
        } else {
            QuestNext::Stand
        }))
    }

    /// Whether the bot uses `thing` at `place` now, in the room `room`.
    fn wants(&self, world: &World, map: &RunMap, thing: &Thing, place: [f32; 3]) -> bool {
        let key = key_of(place);
        self.uses.get(&key).is_none_or(|uses| *uses < thing.tries)
            && !self.dropped.contains(&Aim::Thing(key))
            && match thing.needs {
                Needs::Nothing => true,
                Needs::PowerKey => world.growth().has_effect(POWER_KEY),
                Needs::Souls => world
                    .held_items()
                    .get(&SOULS)
                    .is_some_and(|souls| *souls >= LEVEL_UP_SOULS),
                Needs::Staff => world.worn(AZOTH_STAFF_SLOT).is_some(),
                Needs::OpenSecret => {
                    let room = map.tile_at(flat(place));
                    !self
                        .shut
                        .values()
                        .any(|(asset, at)| *asset == HIDDEN_GATE && map.tile_at(*at) == room)
                }
            }
    }

    /// The use of the next thing of the room.
    fn use_thing(&mut self, scene: &Scene<'_>, map: &RunMap, room: &RunTile) -> Option<QuestNext> {
        loop {
            let (key, (thing, place)) = self
                .things
                .iter()
                .filter(|(_, (_, place))| map.tile_at(flat(*place)) == Some(*room))
                .filter(|(_, (thing, place))| self.wants(scene.world, map, thing, *place))
                .min_by(|(_, (a, at_a)), (_, (b, at_b))| {
                    let off = |at: &[f32; 3]| distance(scene.here, flat(*at));
                    a.turn.cmp(&b.turn).then(off(at_a).total_cmp(&off(at_b)))
                })
                .map(|(key, thing)| (*key, *thing))?;
            if !self.goes_for(Aim::Thing(key), None, scene.now_ms, AIM_TRY_MS) {
                continue;
            }
            let object = GuideGatherable {
                id: thing.gatherable.to_owned(),
                name: Some(thing.name.to_owned()),
                gather_ms: thing.gather_ms,
                ..GuideGatherable::default()
            };
            match self.errands.gather_object(scene, &object, place) {
                Ok(next) => {
                    if matches!(next, QuestNext::Play { .. }) {
                        *self.uses.entry(key).or_default() += 1;
                        self.used += 1;
                        // it may open the way to them
                        self.dropped.retain(|aim| !matches!(aim, Aim::Room(_)));
                    }
                    return Some(next);
                }
                Err(_) => self.dropped.push(Aim::Thing(key)),
            }
        }
    }

    /// Whether a lever or a gate of `room` waits for the end of a fight there.
    fn not_won(world: &World, map: &RunMap, room: &RunTile) -> bool {
        world.entities().values().any(|seen| {
            let (Some(asset), Some(state), Some(place)) = (seen.asset, seen.gatherable, seen.place)
            else {
                return false;
            };
            let waits = match state {
                LOCKED_STATE => THINGS
                    .iter()
                    .any(|thing| thing.asset == asset && thing.gatherable == LEVER),
                HEALTHY_GATHERABLE => FIGHT_GATES.contains(&asset),
                _ => false,
            };
            waits && map.tile_at([place.x, place.y]) == Some(*room)
        })
    }

    /// The step to the nearest room with something to see or to use.
    fn go_on(
        &mut self,
        scene: &Scene<'_>,
        map: &RunMap,
        room: &RunTile,
    ) -> Result<QuestNext, String> {
        loop {
            let to = [false, true]
                .into_iter()
                .find_map(|jumps| self.next_room(scene.world, map, room, jumps));
            if let Some((cell, to)) = to {
                if self.goes_for(Aim::Room(cell), None, scene.now_ms, AIM_TRY_MS) {
                    return Ok(QuestNext::Walk {
                        to: to.into(),
                        arrive_m: OBJECT_MATCH_M,
                    });
                }
                continue;
            }
            let missed = self
                .dropped
                .extract_if(.., |aim| matches!(aim, Aim::Room(_)))
                .count();
            if self.retried || missed == 0 {
                return Err(format!(
                    "no way on after {} rooms, with {} gates shut",
                    self.seen.len(),
                    self.shut.len()
                ));
            }
            // a gate may be open by now
            self.retried = true;
        }
    }

    /// The room with the fewest rooms before it that the bot did not see yet or that has a thing
    /// to use, and the place to go to there; the way there goes over tiles with `jumps` or not.
    fn next_room(
        &self,
        world: &World,
        map: &RunMap,
        from: &RunTile,
        jumps: bool,
    ) -> Option<(Cell, [f32; 2])> {
        let tiles: BTreeMap<Cell, RunTile> = map.tiles().map(|tile| (tile.cell, tile)).collect();
        let mut known = BTreeSet::from([from.cell]);
        let mut queue = VecDeque::from([*from]);
        while let Some(tile) = queue.pop_front() {
            if !self.dropped.contains(&Aim::Room(tile.cell)) {
                let thing = self
                    .things
                    .values()
                    .filter(|(_, place)| map.tile_at(flat(*place)) == Some(tile))
                    .find(|(thing, place)| self.wants(world, map, thing, *place));
                if let Some((_, place)) = thing {
                    return Some((tile.cell, flat(*place)));
                }
                if !self.seen.contains(&tile.cell) {
                    return Some((tile.cell, map.centre(&tile)));
                }
            }
            for next in self.neighbours(map, &tiles, &tile) {
                if (jumps || !JUMP_TILES.contains(&next.picture)) && known.insert(next.cell) {
                    queue.push_back(next);
                }
            }
        }
        None
    }

    /// The tiles beside `tile` that a player walks to: both are open on that side, and no locked
    /// gate is shut between their middles.
    fn neighbours(
        &self,
        map: &RunMap,
        tiles: &BTreeMap<Cell, RunTile>,
        tile: &RunTile,
    ) -> Vec<RunTile> {
        let opposite = SIDES.len() / 2;
        let centre = map.centre(tile);
        SIDES
            .iter()
            .enumerate()
            .filter(|(side, _)| doors(tile) >> side & 1 != 0)
            .filter_map(|(side, step)| {
                let column = tile.cell[0].checked_add_signed(step[0])?;
                let row = tile.cell[1].checked_add_signed(step[1])?;
                let next = tiles.get(&[column, row])?;
                let back = (side + opposite) % SIDES.len();
                (doors(next) >> back & 1 != 0).then_some(*next)
            })
            .filter(|next| {
                let end = map.centre(next);
                !self
                    .shut
                    .values()
                    .any(|(asset, at)| *asset == LOCKED_GATE && between(centre, end, *at))
            })
            .collect()
    }
}

/// Whether `at` stands in the passage from `from` to `to`, two places on one axis.
fn between(from: [f32; 2], to: [f32; 2], at: [f32; 2]) -> bool {
    (0..2).all(|axis| {
        let low = from[axis].min(to[axis]) - PASSAGE_M;
        let high = from[axis].max(to[axis]) + PASSAGE_M;
        (low..=high).contains(&at[axis])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matches::MatchView;

    /// The slice asset of a foe; the bot does not read it.
    const FOE: [u8; RAW_ID_LEN] = [1; RAW_ID_LEN];
    /// Two halls and a dead end from west to east: the pictures 47, 47 and 33 with their turns.
    const HALLS: [u8; 3] = [47 << 2 | 1, 47 << 2 | 1, 33 << 2 | 1];
    const FIRST: [f32; 2] = [64.0, 64.0];
    const SECOND: [f32; 2] = [128.0, 64.0];

    fn asset_of(gatherable: &str) -> [u8; RAW_ID_LEN] {
        THINGS
            .iter()
            .find(|thing| thing.gatherable == gatherable)
            .expect("a thing")
            .asset
    }

    /// A bot at `here` in the halls at `now_ms`, with `objects` in view.
    fn step(
        delve: &mut Delve,
        objects: &[([u8; RAW_ID_LEN], Option<u8>, [f32; 2])],
        here: [f32; 2],
        now_ms: u64,
    ) -> Result<QuestNext, String> {
        let map = RunMap::of([3, 1], &HALLS);
        let world = World::in_made_run(map, MatchView::default(), objects);
        step_in(delve, &world, here, now_ms)
    }

    /// A bot at `here` in `world` at `now_ms`.
    fn step_in(
        delve: &mut Delve,
        world: &World,
        here: [f32; 2],
        now_ms: u64,
    ) -> Result<QuestNext, String> {
        delve.step(&Scene {
            world,
            here,
            now_ms,
            near: &[],
        })
    }

    fn walk(to: [f32; 2]) -> QuestNext {
        QuestNext::Walk {
            to: to.into(),
            arrive_m: OBJECT_MATCH_M,
        }
    }

    #[test]
    fn the_next_run_starts_with_no_room_seen() {
        let mut delve = Delve::new(1);
        assert_eq!(step(&mut delve, &[], FIRST, 0), Ok(walk(SECOND)));
        assert_eq!(step(&mut delve, &[], SECOND, 1), Ok(walk([192.0, 64.0])));
        let mut delve = delve.leave().leave();
        assert_eq!(delve.lines(), ["catacombs: saw 2 rooms, used 0 things"]);
        assert_eq!(step(&mut delve, &[], FIRST, 2), Ok(walk(SECOND)));
        assert_eq!(delve.lines().len(), 2);
    }

    #[test]
    fn a_bot_goes_from_room_to_room_until_none_is_left() {
        let mut delve = Delve::new(1);
        assert_eq!(step(&mut delve, &[], FIRST, 0), Ok(walk(SECOND)));
        assert_eq!(
            step(&mut delve, &[], SECOND, 1),
            Ok(walk([192.0, 64.0])),
            "the room it saw is behind it"
        );
        let why = step(&mut delve, &[], [192.0, 64.0], 2).expect_err("no room is left");
        assert_eq!(why, "no way on after 3 rooms, with 0 gates shut");
    }

    #[test]
    fn a_foe_comes_first_and_one_that_keeps_its_health_is_left() {
        let mut delve = Delve::new(1);
        let foe = [70.0, 64.0];
        let objects = [(FOE, None, foe)];
        let fight = Ok(QuestNext::Fight { at: foe });
        assert_eq!(step(&mut delve, &objects, FIRST, 0), fight);
        assert_eq!(step(&mut delve, &objects, FIRST, FOE_TRY_MS - 1), fight);
        assert_eq!(
            step(&mut delve, &objects, FIRST, FOE_TRY_MS),
            Ok(walk(SECOND))
        );
    }

    #[test]
    fn a_locked_gate_shuts_the_way_until_it_is_open() {
        let gate = [80.5, 64.0];
        let mut delve = Delve::new(1);
        let shut = [(LOCKED_GATE, Some(LOCKED_STATE), gate)];
        let why = step(&mut delve, &shut, FIRST, 0).expect_err("no other way");
        assert!(why.ends_with("1 gates shut"), "{why}");
        // the lever moved: the lock can be used
        let ready = [(LOCKED_GATE, Some(HEALTHY_GATHERABLE), gate)];
        assert!(matches!(
            step(&mut delve, &ready, FIRST, 1),
            Ok(QuestNext::Walk { to, .. }) if to.place == gate
        ));
        let beside = [79.5, 64.0];
        assert!(matches!(
            step(&mut delve, &ready, beside, 2),
            Ok(QuestNext::Play { .. })
        ));
        let open = [(LOCKED_GATE, Some(OPEN_STATE), gate)];
        assert_eq!(step(&mut delve, &open, beside, 3), Ok(walk(SECOND)));
    }

    #[test]
    fn a_bot_waits_a_moment_in_a_room_that_is_not_won() {
        let mut delve = Delve::new(1);
        let lever = asset_of(LEVER);
        let objects = [(lever, Some(LOCKED_STATE), FIRST)];
        assert_eq!(step(&mut delve, &objects, FIRST, 0), Ok(QuestNext::Stand));
        assert_eq!(
            step(&mut delve, &objects, FIRST, QUIET_MS),
            Ok(walk(SECOND))
        );
    }

    #[test]
    fn a_power_up_and_a_level_wait_for_what_they_take() {
        let mut delve = Delve::new(1);
        let objects = [
            (
                asset_of("Catacombs_LifeBurst"),
                Some(HEALTHY_GATHERABLE),
                FIRST,
            ),
            (
                asset_of("Catacombs_LevelUp"),
                Some(HEALTHY_GATHERABLE),
                FIRST,
            ),
        ];
        assert_eq!(step(&mut delve, &objects, FIRST, 0), Ok(walk(SECOND)));
    }

    #[test]
    fn a_circle_and_a_portal_are_ended_with_the_staff_only() {
        for (gatherable, gather_ms) in [
            ("DarknessMinorSummoningCircleDT1", 7_000),
            ("DarknessMinorPortalDT1", 5_000),
        ] {
            let world = |state| {
                World::in_made_run(
                    RunMap::of([3, 1], &HALLS),
                    MatchView::default(),
                    &[(asset_of(gatherable), Some(state), FIRST)],
                )
            };
            let (whole, ended) = (HEALTHY_GATHERABLE, OPEN_STATE);
            let bare = step_in(&mut Delve::new(1), &world(whole), FIRST, 0);
            assert_eq!(bare, Ok(walk(SECOND)), "no staff is worn");
            let mut delve = Delve::new(1);
            let with_staff = |state| world(state).wearing(AZOTH_STAFF_SLOT, 1);
            assert!(matches!(
                step_in(&mut delve, &with_staff(whole), FIRST, 0),
                Ok(QuestNext::Play { hold_ms: Some(hold_ms), .. }) if hold_ms == gather_ms
            ));
            assert_eq!(
                step_in(&mut delve, &with_staff(ended), FIRST, 1),
                Ok(walk(SECOND))
            );
        }
    }

    #[test]
    fn the_key_chest_is_gathered_once_it_stands() {
        let mut delve = Delve::new(1);
        let objects = [(
            asset_of("AmrineDungeon_HallowedCandle"),
            Some(HEALTHY_GATHERABLE),
            FIRST,
        )];
        assert!(matches!(
            step(&mut delve, &objects, FIRST, 0),
            Ok(QuestNext::Play {
                hold_ms: Some(10_000),
                ..
            })
        ));
    }

    #[test]
    fn a_shrine_that_stays_whole_is_used_once() {
        let mut delve = Delve::new(1);
        let objects = [(
            asset_of("Catacombs_HealthChest"),
            Some(HEALTHY_GATHERABLE),
            FIRST,
        )];
        assert!(matches!(
            step(&mut delve, &objects, FIRST, 0),
            Ok(QuestNext::Play {
                hold_ms: Some(1_500),
                ..
            })
        ));
        assert_eq!(step(&mut delve, &objects, FIRST, 1), Ok(walk(SECOND)));
    }

    #[test]
    fn the_extraction_is_held_until_the_exit_opens() {
        let mut delve = Delve::new(1);
        let whole = [(asset_of(INITIATOR), Some(HEALTHY_GATHERABLE), FIRST)];
        assert!(matches!(
            step(&mut delve, &whole, FIRST, 0),
            Ok(QuestNext::Play { .. })
        ));
        let used = [(asset_of(INITIATOR), Some(OPEN_STATE), FIRST)];
        assert_eq!(step(&mut delve, &used, FIRST, 1), Ok(QuestNext::Stand));
        let away = [84.0, 64.0];
        assert!(matches!(
            step(&mut delve, &used, away, 2),
            Ok(QuestNext::Walk { to, .. }) if to.place == FIRST
        ));
        let exit = [(EXIT, None, FIRST)];
        assert_eq!(
            step(&mut delve, &exit, away, 3),
            Ok(QuestNext::Race {
                to: FIRST,
                mounted: false
            })
        );
        assert_eq!(step(&mut delve, &exit, FIRST, 4), Ok(QuestNext::Stand));
        let mut late = delve;
        assert!(step(&mut late, &used, FIRST, 1 + EXTRACTION_TIMEOUT_MS).is_err());
    }

    const fn tile(picture: u8, turns: u8) -> RunTile {
        RunTile {
            cell: [0, 0],
            picture,
            turns,
        }
    }

    #[test]
    fn the_doors_turn_with_the_tile() {
        // the dead end 33 is open to the south; a player of `CATACOMBS2` came into one turned once
        // from the west
        assert_eq!(doors(&tile(33, 0)), SOUTH);
        assert_eq!(doors(&tile(33, 1)), WEST);
        assert_eq!(doors(&tile(47, 3)), EAST | WEST);
        assert_eq!(doors(&tile(13, 1)), SOUTH | WEST);
        assert_eq!(doors(&tile(10, 2)), NORTH | EAST | SOUTH | WEST);
        assert_eq!(doors(&tile(0, 0)), 0, "a picture of no known tile is shut");
    }

    #[test]
    fn each_picture_and_each_slice_has_one_row() {
        let pictures: BTreeSet<u8> = SHAPES.iter().flat_map(|(_, pictures)| *pictures).collect();
        assert_eq!(pictures.len(), SHAPES.len() * SHAPES[0].1.len());
        assert!(JUMP_TILES.iter().all(|jump| pictures.contains(jump)));
        let assets: BTreeSet<_> = THINGS.iter().map(|thing| thing.asset).collect();
        assert_eq!(assets.len(), THINGS.len());
    }
}
