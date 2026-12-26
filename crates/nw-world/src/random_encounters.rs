// SPDX-License-Identifier: AGPL-3.0-or-later
//! The random encounter spawners of the open world (`open-world/random-encounters.json`, written
//! by `content-tool random-encounters`, read by the open world sims): each capital of a
//! master slice ([`is_master_slice`]) that spawns scenes, with every choice it may spawn: a scene
//! slice at one of its locations, the scene's weight, and the world place and vitals row of each
//! mob of the scene there.
//!
//! The level metadata lists the mobs of many choices of such a spawner at once, so without this
//! file the sim stands all of them.
//!
//! Observed (data, build 25810808, open world): 242 master capitals. A master slice holds one
//! area spawner with live count 1, a respawn of 120 s (some 60 s), five locations (`sp01` to
//! `sp05`) and an alias of category slices with a `Percent` each
//! (`alias_randomencounter_16bs06`); a category slice holds one point spawner whose alias lists
//! scene slices (`randomencounter_category_16bs_sandelemental`: `randomencounter_dryad01_16bs_generic`
//! and others); a scene slice holds point spawners of one vitals row each
//! (`Sand_Elemental_Soldier`, level 60) at offsets of up to 12 m. The level lists 20 to 69 vitals
//! spawns within 15 m of each master: the mobs of all its scenes.
//!
//! Observed (retail captures, 1,221 ledgers): at the 12 masters with a retail player within
//! 40 m, retail showed 0 to 6 mobs at a time within 40 m, ambient mobs included.
//!
//! Observed (data, build 25810808, open world): the level lists the mobs of 6,529 of the 16,670
//! choices (scene and location) of the 212 masters with a readable alias, and none of the mobs of
//! the others (for example every `randomencounter_dunephantom01_16bs_generic` choice): the sims
//! add those ([`RandomEncounters::add_unlisted_spawns`]), so that every choice can come up.
//!
//! Not in the file as a master: the spawner of Ebonscale Reach ([`MASTER_PREFIXES`] says why), and
//! the 30 `WorldEvent_RandomEncounter_Spawner_Darkness_Hunt` masters. Their
//! alias (`alias_randomencounter_darknesshunt_09fl`, stored by file name only) lists
//! staged encounter slices (`enc_worldevent_09fl_darkness_hunt_*`), not scenes, and their
//! locations lie 50 to 370 m from the capital; nor its `..._Master_Hunt_The_Hunter` masters.
//! The level lists mobs on the places of 17 of those 30 too; the sims hold back every spawn on
//! a master's place ([`master_place_spawns`]). The hunts and the encounters of Weaver's Fen are in
//! the dungeon scripts ([`crate::dungeon_scripts::AreaChoice`]).
//!
//! Observed (data, build 25810808, live 2026-12-12): the level also lists the mobs of every scene
//! of a master at the master spawner's own place ([`RandomEncounter::listed`]): 44 mobs of two
//! masters stood piled there. The sims hold those spawns back with the choices' own.
//!
//! Inferred: as many choices stand per master as its live count says, each at a location of its
//! own ([`RandomEncounter::live_count`]), and its mobs come back by their
//! own spawners' times. Unknown: what ends a scene so that the master spawns another.
//!
//! Observed (data, build 25810808): the spawners of a scene hold constraints of their own: a luck
//! ([`SceneMob::luck_percent`]) or a time of day ([`SceneMob::time_of_day`]). Observed (retail
//! captures, 61 views of `randomencounter_jackal01_16bs_generic`): 2.70 of its ten coyotes stood
//! in the mean, and its lucks sum to 2.70; the day ghost and the night ghost on one place of
//! `randomencounter_ghosts00_16bs_generic` stood in turn (148 views).
//!
//! Observed (the same): the spawners of `randomencounter_sulfurpool01_16bs_generic`, `02` and
//! `05` are not active as the level loads; a player who enters `encounter_trigger_volume` starts
//! them. Retail sent their 16 mobs with the player 1 m to 6 m away, and the mobs of the active
//! spawners of `03` with the player 50 m to 100 m away. So such a mob waits for that player
//! ([`SceneMob::waits_for`], [`RandomEncounters::waiting_scenes`]).
//!
//! A scene can hold a scorpion nest too: an object with its scorpion inside
//! ([`EncounterChoice::objects`]).
//!
//! The file also holds the spawners of the other capitals that hold their spawns back as the
//! level loads ([`HeldSpawner`]): the level lists their mobs too, and the sims leave those spawns
//! out ([`RandomEncounters::held_spawns`]).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use nw_content::layout::{ContentLayout, RANDOM_ENCOUNTERS, write_atomic};
use nw_formats::objectstream::lowercase_crc32;
use serde::{Deserialize, Serialize};

use crate::alias_spawners::{NEXT_CELLS, cell_of, on_place};
use crate::dungeon_scripts::Detector;
use crate::records::{Position, SpawnAi, SpawnerRespawn, VitalsSpawn, WorldFile};
use crate::refresh_zones::set_refresh_zones;
use crate::time_of_day::{TimeOfDay, TimedPoint};

/// One mob of a choice.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SceneMob {
    /// Its vitals row.
    pub vitals_id: String,
    /// Its vitals category row; empty for none.
    pub category_id: String,
    /// Its level; 0 takes the level of the level's spawns of its row.
    pub level: u32,
    /// takes the level of its area; the file already holds that level in `level`
    #[serde(skip)]
    pub takes_area_level: bool,
    /// takes the category postfix of its area; the file already holds it in `category_id`
    #[serde(skip)]
    pub takes_area_postfix: bool,
    /// Its world place.
    pub position: Position,
    /// The way it faces ([`crate::level_script::Transform::facing_rad`]).
    #[serde(default)]
    pub yaw_rad: f32,
    /// The chance, percent, that its spawner spawns it
    /// ([`crate::level_script::LUCK_CONSTRAINT_TYPE`]); `None` for always.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub luck_percent: Option<f32>,
    /// The day phases it exists in; `None` for always.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_of_day: Option<TimeOfDay>,
    /// The respawn times of its spawner; its refresh zones are not known here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub respawn: Option<SpawnerRespawn>,
    /// The volume whose first player starts its spawner; `None` for a spawner that spawns with
    /// its scene.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits_for: Option<Detector>,
}

/// One choice of a master: a scene slice at one of the master's locations.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EncounterChoice {
    /// The pak path of the scene slice.
    pub scene: String,
    /// The index of the master's location it stands at.
    pub location: usize,
    /// Its weight in the pick: the category's `Percent` times the scene's.
    pub percent: u32,
    /// Its mobs.
    pub mobs: Vec<SceneMob>,
    /// The objects it stands that hold a spawner until a player breaks them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<HeldSpawner>,
}

/// One random encounter master of the open world.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RandomEncounter {
    /// The world place of its capital.
    pub capital: Position,
    /// Its choices.
    pub choices: Vec<EncounterChoice>,
    /// How many of its choices stand at a time, each at a location of its own (`m_liveCount`: 1
    /// for the 212 masters of build 25810808); 0 counts as 1.
    #[serde(default)]
    pub live_count: u32,
    /// The mobs of all its scenes at its spawner's own place: where the level lists them
    /// ([`EncounterSpawns::of`] holds those spawns back).
    #[serde(default)]
    pub listed: Vec<SceneMob>,
}

/// A spawner of the level that holds its spawns back as the level loads, with the mobs it may
/// spawn: it or an entity above it in its slice does not activate then
/// ([`crate::level_script::ScriptEntity::inactive_at_load`]) or spawns only while a schedule is
/// open, or it spawns a random encounter scene outside a master.
///
/// Observed (data, build 25810808, open world): each world boss master
/// (`WorldBoss_SpawnGroup_<zone>_LotusScarab`, schedule `LotusScarab`) spawns its
/// encounter slice, whose spawners place the arena's palm and plant props
/// (`lotusscarab_terrainsnap_palma`, creature row `WB_TreeSoftwoodMedium`); the level lists
/// those props as 6,121 vitals spawns in five squares of 73 m. Observed (retail captures, 1,221
/// ledgers): 1,281 of them had a retail player within 40 m, and the row's cards came only in one
/// ledger, six cards within 0.15 s.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HeldSpawner {
    /// The world place of its capital; of its scene, for one of [`EncounterChoice::objects`].
    pub capital: Position,
    /// Its entity name.
    pub name: String,
    /// The mobs of every slice it may spawn, at each of its locations. For an object
    /// ([`Self::object`]): first the mob that comes out, then what else the level lists for it.
    pub mobs: Vec<SceneMob>,
    /// The object whose destruction starts it; `None` for a spawner of the capital itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object: Option<HoldingObject>,
}

/// An object that holds a spawner until a player destroys it.
///
/// Observed (data, build 25810808): the death event of `spidergimmick_cocoon_damageable_small`
/// and `_large` triggers `DestroyDelay`, which triggers `Spawn` 0.1 s later; `Spawn` picks a rat
/// (a wolf for the large one) or a loot container, 50 each.
///
/// Observed (the same): the death event of `totem_scorpion_nest_sm` activates `AI_Spawner`, whose
/// live count is 1: one `Desert_Scorpion_Small`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HoldingObject {
    /// Its slice.
    pub slice: String,
    /// Its world place.
    pub position: Position,
    /// Its turn, a quaternion x, y, z, w.
    pub turn: [f32; 4],
    /// The turn of what its spawner spawns.
    pub content_turn: [f32; 4],
    /// The time from its end to its next one, seconds; `None` for one that does not come again
    /// ([`crate::spawner_mobs::respawn_of`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub respawn_s: Option<f32>,
}

/// The mobs of picked scenes that wait for the first player in one volume.
#[derive(Debug, Clone, PartialEq)]
pub struct WaitingScene {
    /// The volume.
    pub volume: Detector,
    /// The level's vitals spawns of the mobs.
    pub spawns: Vec<VitalsSpawn>,
}

/// The random encounter masters of one level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RandomEncounters {
    /// The level folder they stand in.
    pub level: String,
    /// The masters, in capital order.
    pub encounters: Vec<RandomEncounter>,
    /// The spawners that hold their spawns back as the level loads, in capital order.
    #[serde(default)]
    pub held: Vec<HeldSpawner>,
}

/// Why the file cannot be read or written.
#[derive(Debug, thiserror::Error)]
pub enum RandomEncountersError {
    /// The file cannot be read or written.
    #[error("{path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not random encounters.
    #[error("{path}: {source}")]
    Json {
        /// The file.
        path: PathBuf,
        /// Why.
        source: serde_json::Error,
    },
}

impl RandomEncounters {
    /// Reads the file of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`RandomEncountersError`] when the file is missing, cannot be read or is not
    /// random encounters.
    pub fn load(layout: &ContentLayout) -> Result<Self, RandomEncountersError> {
        let path = layout.file(RANDOM_ENCOUNTERS);
        let bytes = std::fs::read(&path).map_err(|source| RandomEncountersError::Io {
            path: path.clone(),
            source,
        })?;
        serde_json::from_slice(&bytes)
            .map_err(|source| RandomEncountersError::Json { path, source })
    }

    /// Writes the file to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`RandomEncountersError`] when a value cannot be written or the file cannot be.
    pub fn write(&self, path: &Path) -> Result<(), RandomEncountersError> {
        let text =
            serde_json::to_string_pretty(self).map_err(|source| RandomEncountersError::Json {
                path: path.to_path_buf(),
                source,
            })?;
        write_atomic(path, text.as_bytes()).map_err(|source| RandomEncountersError::Io {
            path: path.to_path_buf(),
            source,
        })
    }
}

impl RandomEncounters {
    /// Adds to `world` a vitals spawn (with no AI profile or path) for each mob of a master of
    /// its level that no spawn of its row stands for, in the territories of the master's first
    /// listed spawn. A mob of level 0 takes the level of the first spawn of its row; one whose
    /// row has no spawn is left out. The spawn of a mob, added or listed, takes the mob's category
    /// and its time of day, when it has one; an added one takes its spawner's respawn times too.
    /// Gives the number of spawns added.
    ///
    /// The level lists a mob with the category of its spawner, without the postfix of its area
    /// ([`crate::area_levels::AreaPostfixes`]). Of the mobs without that switch, every listed spawn
    /// (21,555, build 25810808) has the category of its scene's mob already.
    pub fn add_unlisted_spawns(&self, world: &mut WorldFile) -> usize {
        if self.level != world.level.name {
            return 0;
        }
        let mut row_levels: HashMap<u32, u32> = HashMap::new();
        for spawn in &world.vitals {
            row_levels.entry(spawn.vitals_id).or_insert(spawn.level);
        }
        let mut index = SpawnIndex::of(&world.vitals);
        let mut timed: HashSet<u32> = world
            .time_of_day
            .vitals
            .iter()
            .map(|point| point.index)
            .collect();
        let added_from = world.vitals.len();
        for encounter in &self.encounters {
            let mobs = encounter.choices.iter().flat_map(|choice| &choice.mobs);
            let territory_ids = mobs
                .clone()
                .find_map(|mob| index.on_place(&world.vitals, mob).first().copied())
                .map(|first| world.vitals[first].territory_ids.clone())
                .unwrap_or_default();
            for mob in mobs {
                if let Some(listed) = index.on_place(&world.vitals, mob).first() {
                    if !mob.category_id.is_empty() {
                        world.vitals[*listed].category_id = lowercase_crc32(&mob.category_id);
                    }
                    take_time_of_day(world, *listed, mob, &mut timed);
                    continue;
                }
                let vitals_id = lowercase_crc32(&mob.vitals_id);
                let level = match mob.level {
                    0 => row_levels.get(&vitals_id).copied(),
                    level => Some(level),
                };
                let Some(level) = level else {
                    continue;
                };
                let added = world.vitals.len();
                index.add(added, vitals_id, &mob.position);
                world.vitals.push(VitalsSpawn {
                    vitals_id,
                    category_id: if mob.category_id.is_empty() {
                        VitalsSpawn::default().category_id
                    } else {
                        lowercase_crc32(&mob.category_id)
                    },
                    level,
                    position: mob.position,
                    yaw_rad: mob.yaw_rad,
                    is_encounter: false,
                    territory_ids: territory_ids.clone(),
                    respawn: mob.respawn.clone(),
                    luck: None,
                });
                world.vitals_ai.push(SpawnAi::default());
                take_time_of_day(world, added, mob, &mut timed);
            }
        }
        set_refresh_zones(&mut world.vitals[added_from..], &world.refresh_zones);
        world.vitals.len() - added_from
    }

    /// The indexes of the vitals spawns of `vitals` (of level `level`) that stand for a mob of a
    /// spawner that holds its spawns back as the level loads ([`Self::held`]); none for another
    /// level.
    pub fn held_spawns(&self, level: &str, vitals: &[VitalsSpawn]) -> HashSet<usize> {
        if self.level != level {
            return HashSet::new();
        }
        let index = SpawnIndex::of(vitals);
        self.held
            .iter()
            .flat_map(|spawner| &spawner.mobs)
            .flat_map(|mob| index.on_place(vitals, mob))
            .collect()
    }

    /// The scenes that wait for a player, of the choices that stand: those with a mob whose spawn
    /// of `vitals` (of level `level`) is one of the indexes `stand`. Mobs of one volume wait
    /// together; none for another level.
    pub fn waiting_scenes(
        &self,
        level: &str,
        vitals: &[VitalsSpawn],
        stand: &HashSet<usize>,
    ) -> Vec<WaitingScene> {
        let mut scenes: Vec<WaitingScene> = Vec::new();
        for (_, mobs) in self.standing_choices(level, vitals, stand) {
            for (index, mob) in mobs {
                let Some(volume) = &mob.waits_for else {
                    continue;
                };
                let spawn = vitals[index].clone();
                match scenes.iter_mut().find(|scene| scene.volume == *volume) {
                    Some(scene) => scene.spawns.push(spawn),
                    None => scenes.push(WaitingScene {
                        volume: volume.clone(),
                        spawns: vec![spawn],
                    }),
                }
            }
        }
        scenes
    }

    /// The spawners in an object ([`HeldSpawner::object`]) that stand: the capitals' own and those
    /// of the choices that stand ([`Self::waiting_scenes`]); none for another level.
    pub fn standing_objects(
        &self,
        level: &str,
        vitals: &[VitalsSpawn],
        stand: &HashSet<usize>,
    ) -> Vec<&HeldSpawner> {
        if self.level != level {
            return Vec::new();
        }
        let of_choices = self
            .standing_choices(level, vitals, stand)
            .into_iter()
            .flat_map(|(choice, _)| &choice.objects);
        self.held
            .iter()
            .filter(|held| held.object.is_some())
            .chain(of_choices)
            .collect()
    }

    /// The choices with a mob whose spawn of `vitals` is one of `stand`, each with those mobs and
    /// their spawns. Two locations of a master can share a place (4 of the 165 of
    /// `randomencounter_scorplings_16bs_generic`): the spawn there counts for the first choice.
    fn standing_choices(
        &self,
        level: &str,
        vitals: &[VitalsSpawn],
        stand: &HashSet<usize>,
    ) -> Vec<(&EncounterChoice, Vec<(usize, &SceneMob)>)> {
        if self.level != level {
            return Vec::new();
        }
        let index = SpawnIndex::of(vitals);
        let mut counted = HashSet::new();
        let mut standing = Vec::new();
        for choice in self.encounters.iter().flat_map(|master| &master.choices) {
            let mobs: Vec<(usize, &SceneMob)> = choice
                .mobs
                .iter()
                .filter_map(|mob| Some((*index.on_place(vitals, mob).first()?, mob)))
                .filter(|(spawn, _)| stand.contains(spawn) && counted.insert(*spawn))
                .collect();
            if !mobs.is_empty() {
                standing.push((choice, mobs));
            }
        }
        standing
    }
}

/// Gives the vitals spawn `spawn` of `world` the time of day of `mob`, when it has one and the
/// spawn is not in `timed` (the spawns with a time of day).
fn take_time_of_day(world: &mut WorldFile, spawn: usize, mob: &SceneMob, timed: &mut HashSet<u32>) {
    let (Some(window), Ok(index)) = (mob.time_of_day, u32::try_from(spawn)) else {
        return;
    };
    if timed.insert(index) {
        world.time_of_day.vitals.push(TimedPoint { index, window });
    }
}

/// The vitals spawns of a level by row and by metre square of their place.
struct SpawnIndex {
    by_cell: HashMap<(u32, [i32; 2]), Vec<usize>>,
}

impl SpawnIndex {
    fn of(vitals: &[VitalsSpawn]) -> Self {
        let mut index = Self {
            by_cell: HashMap::new(),
        };
        for (at, spawn) in vitals.iter().enumerate() {
            index.add(at, spawn.vitals_id, &spawn.position);
        }
        index
    }

    fn add(&mut self, at: usize, row: u32, position: &Position) {
        self.by_cell
            .entry((row, cell_of(position)))
            .or_default()
            .push(at);
    }

    /// The indexes of the spawns of `vitals` of `mob`'s row on its place, in spawn order.
    fn on_place(&self, vitals: &[VitalsSpawn], mob: &SceneMob) -> Vec<usize> {
        let row = lowercase_crc32(&mob.vitals_id);
        let [x, y] = cell_of(&mob.position);
        let mut found: Vec<usize> = NEXT_CELLS
            .iter()
            .flat_map(|dx| NEXT_CELLS.iter().map(move |dy| [x + dx, y + dy]))
            .filter_map(|cell| self.by_cell.get(&(row, cell)))
            .flatten()
            .copied()
            .filter(|at| on_place(&vitals[*at].position, &mob.position))
            .collect();
        found.sort_unstable();
        found
    }
}

/// The vitals spawn that stands for a mob of a choice.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MobSpawn {
    /// Its index in the level's vitals spawns.
    pub index: usize,
    /// The mob's luck ([`SceneMob::luck_percent`]).
    pub luck_percent: Option<f32>,
}

/// One choice laid over the level's vitals spawns.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChoiceSpawns {
    /// Its weight ([`EncounterChoice::percent`]).
    pub percent: u32,
    /// The location it stands at ([`EncounterChoice::location`]).
    pub location: usize,
    /// The vitals spawn that stands for each of its mobs.
    pub spawns: Vec<MobSpawn>,
}

/// One master laid over the level's vitals spawns.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EncounterSpawns {
    /// Its choices whose every mob has a vitals spawn.
    pub choices: Vec<ChoiceSpawns>,
    /// How many of them stand at a time ([`RandomEncounter::live_count`]).
    pub live_count: u32,
    /// The indexes of all the vitals spawns of its mobs (a place may hold the same row more than
    /// once).
    pub held: HashSet<usize>,
}

impl EncounterSpawns {
    /// The masters of `encounters` laid over `vitals`, the vitals spawns of level `level`; none
    /// for another level. Gives the masters with a whole choice and the number of choices with a
    /// mob that no spawn stands for.
    pub fn of(
        encounters: &RandomEncounters,
        level: &str,
        vitals: &[VitalsSpawn],
    ) -> (Vec<Self>, usize) {
        let mut unmatched = 0;
        if encounters.level != level {
            return (Vec::new(), unmatched);
        }
        let index = SpawnIndex::of(vitals);
        let mut masters = Vec::new();
        for encounter in &encounters.encounters {
            let mut master = Self {
                live_count: encounter.live_count,
                ..Self::default()
            };
            for choice in &encounter.choices {
                let mut spawns = Vec::with_capacity(choice.mobs.len());
                for mob in &choice.mobs {
                    let on_place = index.on_place(vitals, mob);
                    master.held.extend(&on_place);
                    if let Some(first) = on_place.first() {
                        spawns.push(MobSpawn {
                            index: *first,
                            luck_percent: mob.luck_percent,
                        });
                    }
                }
                if spawns.len() == choice.mobs.len() {
                    master.choices.push(ChoiceSpawns {
                        percent: choice.percent,
                        location: choice.location,
                        spawns,
                    });
                } else {
                    unmatched += 1;
                }
            }
            for mob in &encounter.listed {
                master.held.extend(index.on_place(vitals, mob));
            }
            if !master.choices.is_empty() {
                masters.push(master);
            }
        }
        (masters, unmatched)
    }

    /// The indexes of the vitals spawns that go when only the spawns `kept` stand: all held ones
    /// but those.
    pub fn dropped_but<'a>(&'a self, kept: &'a HashSet<usize>) -> impl Iterator<Item = usize> {
        self.held.difference(kept).copied()
    }
}

/// The starts of the slice file names (lower case) of the random encounter masters' capitals: the
/// 242 of the zones and the two of Weaver's Fen (`DynamicEvent_SpawnGroup_RandomeEncounters_WeaversFen`). Observed (data, build 25810808): the
/// level lists the mobs of every encounter of a Weaver's Fen group on the group's own place too, 18
/// on each. Observed (retail captures, 11 visits): its encounters stood at its locations only.
///
/// One named exception: `worldevent_randomencounter_spawner_15ec_all_` (Ebonscale Reach, 12430 5759;
/// ten scenes, seven locations, live count 5) is no master here, so its scenes stand nowhere and the
/// 25 spawns the level lists for them go ([`RandomEncounters::held_spawns`]). Observed (retail
/// captures): no mob of its scenes in 9 visits to its locations in 6 recordings; the masters of
/// Brimstone Sands showed a scene in 923 of 1,291 visits. The cause is Unknown: no value of its slice
/// tells it from the masters that do spawn (the loot goblins' spawners have its 26 m
/// `m_sliceSpawnRadius` too, and retail showed goblins 158 m to 432 m from the player).
const MASTER_PREFIXES: [&str; 2] = [
    "worldevent_randomencounter_spawner_master_",
    "dynamicevent_spawngroup_randomeencounters_weaversfen_",
];

/// The starts of the slice file names (lower case) of the capitals of the other event spawners that
/// stand their mob at a location of their own near a player, and of a season's encounters: the loot
/// goblins (15), the mega turkeys (8), Stinky (2), the yeti of Great Cleave and the encounters of
/// the Rafflebones season (14).
///
/// Observed (data, build 25810808): the level lists one mob of the event, and no other mob, on each
/// of these 40 places. The slices name the event of each: the turkeys' spawners have the schedule
/// `TurkeyTerror`; the season's spawn `encounter_rafflebones_portal`, which has the schedule
/// `FortunesOfTheBold` (it ended 2023-08-30); the goblins', Stinky's and the yeti's
/// (`WorldEvent_GreatCleave_Yeti_Spawner`) have locations that wait for a player. Of these only the
/// goblins' spawner at 6241.8 7526.4 and Stinky's night spawner at 11626.5 4571.0 have a location on
/// their own place. Observed (retail captures): a goblin (1 play) and Stinky (2 plays, both by
/// night) stood on these two; of the 38 others, players came within 40 m of 18 in 73 visits, and
/// none saw the mob of the place. The dungeon scripts stand the encounters
/// ([`crate::dungeon_scripts::AreaChoice`]), but for the season's.
const EVENT_PREFIXES: [&str; 5] = [
    "worldevent_lootgoblin_spawner_",
    "worldevent_megaturkey_spawner_",
    "worldevent_stinky_spawner",
    "worldevent_greatcleave_yeti_spawner_",
    "fortunesofthebold_rafflebones_encounter_",
];

/// The separators of the folders of a capital's slice path (the level writes `\`).
const SLICE_PATH_SEPARATORS: [char; 2] = ['\\', '/'];

/// Whether the slice path `slice` names the slice of a random encounter master
/// ([`MASTER_PREFIXES`]).
pub fn is_master_slice(slice: &str) -> bool {
    file_starts_with(slice, &MASTER_PREFIXES)
}

/// Whether the file name of the slice path `slice` starts with one of `prefixes`.
fn file_starts_with(slice: &str, prefixes: &[&str]) -> bool {
    slice
        .rsplit(SLICE_PATH_SEPARATORS)
        .next()
        .is_some_and(|file| {
            let file = file.to_lowercase();
            prefixes.iter().any(|prefix| file.starts_with(prefix))
        })
}

/// The indexes of the vitals spawns of `world` on the own place of the capital of a random
/// encounter master, the masters this file holds or not, or of an event spawner
/// ([`EVENT_PREFIXES`]), but for the spawns of the choices of `masters`.
///
/// Observed (data, build 25810808, open world): the level lists 946 vitals spawns on the
/// places of the 212 masters of the file, which their scenes' mobs already hold back, and 133
/// on the places of 17 of the 30 masters the file does not hold: 9 `FL_DH_*` named mobs on a
/// `WorldEvent_RandomEncounter_Spawner_Darkness_Hunt` master, or 4 `FL_Armored_Dragon`, 4
/// `FL_Beetle_Baby`, a rat and a rabbit on a `..._Master_Hunt_The_Hunter` one; live
/// 2026-12-19, 9 beetles stood piled at 9736.0 1278.0. Observed (retail captures, 1,256
/// ledgers): no card within 15 m of the Darkness hunt master at 9040.0 1147.0 (37 player
/// samples within 40 m) or at 9646.0 1028.0 (17); 14 cards of the hunt's named mobs stood 38 m
/// to 348 m from the nearest master, with their own minions (`MegaFlora_RazorLotus` round
/// `FL_DH_MegaFlora_RazorLotus` at 9070 1034). At the Hunt the Hunter master at 9245.0 1723.0
/// (70 samples), one `FL_Beetle_Baby` at a time stood on the place (two cards in turn, 0.1 m and
/// 0.2 m off): which listed mob stands there is Unknown, so none stands.
pub fn master_place_spawns(world: &WorldFile, masters: &[EncounterSpawns]) -> HashSet<usize> {
    let chosen: HashSet<usize> = masters
        .iter()
        .flat_map(|master| &master.choices)
        .flat_map(|choice| choice.spawns.iter().map(|spawn| spawn.index))
        .collect();
    let places: Vec<&Position> = world
        .capitals
        .iter()
        .filter(|capital| {
            is_master_slice(&capital.slice_name)
                || file_starts_with(&capital.slice_name, &EVENT_PREFIXES)
        })
        .map(|capital| &capital.position)
        .collect();
    world
        .vitals
        .iter()
        .enumerate()
        .filter(|(index, spawn)| {
            !chosen.contains(index) && places.iter().any(|place| on_place(&spawn.position, place))
        })
        .map(|(index, _)| index)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision::Geometry;
    use crate::level_script::SpawnerKind;
    use crate::records::Capital;
    use crate::refresh_zones::{RefreshZone, ZoneShape, ZoneUse};

    const LEVEL: &str = "newworld_vitaeeterna";
    const SOLDIER: &str = "Sand_Elemental_Soldier";
    const SHAMAN: &str = "Sand_Elemental_Shaman";
    const FIRST: Position = [100.25, 200.5, 30.75];
    const SECOND: Position = [101.5, 199.25, 30.75];
    const ROUNDING_M: f32 = 0.004;
    const CATEGORY: &str = "Sand_Elemental_Soldier_16BS01";
    const TERRITORY: u16 = 16;

    fn spawn(row: &str, position: Position) -> VitalsSpawn {
        VitalsSpawn {
            vitals_id: lowercase_crc32(row),
            level: 60,
            position,
            ..VitalsSpawn::default()
        }
    }

    fn mob(row: &str, position: Position) -> SceneMob {
        SceneMob {
            vitals_id: row.to_owned(),
            category_id: CATEGORY.to_owned(),
            level: 60,
            position,
            ..SceneMob::default()
        }
    }

    fn always(index: usize) -> MobSpawn {
        MobSpawn {
            index,
            luck_percent: None,
        }
    }

    fn spawns_of(choice: &ChoiceSpawns) -> HashSet<usize> {
        choice.spawns.iter().map(|spawn| spawn.index).collect()
    }

    fn table() -> RandomEncounters {
        RandomEncounters {
            level: LEVEL.to_owned(),
            encounters: vec![RandomEncounter {
                capital: FIRST,
                choices: vec![
                    EncounterChoice {
                        scene: "randomencounter_dryad01".to_owned(),
                        location: 0,
                        percent: 100,
                        mobs: vec![mob(SOLDIER, FIRST), mob(SOLDIER, SECOND)],
                        objects: Vec::new(),
                    },
                    EncounterChoice {
                        scene: "randomencounter_dryad04".to_owned(),
                        location: 0,
                        percent: 50,
                        mobs: vec![mob(SHAMAN, FIRST)],
                        objects: Vec::new(),
                    },
                ],
                live_count: 1,
                listed: Vec::new(),
            }],
            held: vec![HeldSpawner {
                capital: SECOND,
                name: "WorldEvent_RandomEncounter_LuckyRabbit_Spawner".to_owned(),
                mobs: vec![mob(SHAMAN, SECOND)],
                object: None,
            }],
        }
    }

    #[test]
    fn the_spawns_of_a_held_spawner_are_the_ones_of_its_rows_on_its_mobs_places() {
        let moved = [SECOND[0] + ROUNDING_M, SECOND[1], SECOND[2]];
        let vitals = vec![
            spawn(SHAMAN, FIRST),
            spawn(SHAMAN, moved),
            spawn(SOLDIER, SECOND),
        ];

        assert_eq!(table().held_spawns(LEVEL, &vitals), HashSet::from([1]));
        assert!(table().held_spawns("newworld_other", &vitals).is_empty());
    }

    /// The box of `encounter_trigger_volume` in `randomencounter_sulfurpool01_16bs_generic`: 2 m,
    /// scaled 1.5.
    fn volume_at([x, y, z]: Position) -> Detector {
        const HALF_M: f32 = 1.0;
        const SCALE: f32 = 1.5;
        Detector {
            shape: Geometry::Box {
                half_extents: [HALF_M; 3],
            },
            place: [
                [SCALE, 0.0, 0.0, x],
                [0.0, SCALE, 0.0, y],
                [0.0, 0.0, SCALE, z],
            ],
        }
    }

    /// Retail: the 16 mobs of sulfur pools 01, 02 and 05 came with the player 1 m to 6 m away.
    #[test]
    fn only_a_standing_choices_mob_with_a_volume_waits() {
        let mut table = table();
        for mob in &mut table.encounters[0].choices[0].mobs {
            mob.waits_for = Some(volume_at(FIRST));
        }
        let vitals = vec![
            spawn(SOLDIER, FIRST),
            spawn(SOLDIER, SECOND),
            spawn(SHAMAN, FIRST),
        ];
        let scenes = |level, stand: &[usize]| {
            table.waiting_scenes(level, &vitals, &stand.iter().copied().collect())
        };

        assert_eq!(
            scenes(LEVEL, &[0, 1]),
            [WaitingScene {
                volume: volume_at(FIRST),
                spawns: vitals[..2].to_vec(),
            }]
        );
        assert!(scenes(LEVEL, &[2]).is_empty(), "sulfur pool 03 stands");
        assert!(scenes("newworld_other", &[0, 1]).is_empty());
    }

    /// Two locations of one master can stand on one place: one nest there, not two.
    #[test]
    fn an_object_of_a_scene_stands_once_and_with_its_choice_only() {
        let nest = |capital| HeldSpawner {
            capital,
            object: Some(HoldingObject::default()),
            ..HeldSpawner::default()
        };
        let mut table = table();
        table.held.push(nest(SECOND));
        let mut twin = table.encounters[0].choices[1].clone();
        table.encounters[0].choices[1].objects = vec![nest(FIRST)];
        twin.location = 1;
        twin.objects = vec![nest(FIRST)];
        table.encounters[0].choices.push(twin);
        let vitals = vec![spawn(SOLDIER, FIRST), spawn(SHAMAN, FIRST)];
        let objects = |level, stand| -> Vec<Position> {
            table
                .standing_objects(level, &vitals, &HashSet::from([stand]))
                .iter()
                .map(|held| held.capital)
                .collect()
        };

        assert_eq!(objects(LEVEL, 0), [SECOND], "the scene was not picked");
        assert_eq!(objects(LEVEL, 1), [SECOND, FIRST]);
        assert!(objects("newworld_other", 1).is_empty());
    }

    /// The table of a build before these fields: nothing waits, no scene has an object.
    #[test]
    fn a_choice_without_the_new_fields_reads_as_none() {
        let choice: EncounterChoice = serde_json::from_str(
            r#"{"scene": "a", "location": 0, "percent": 1, "mobs": [{"vitals_id": "b",
                "category_id": "", "level": 1, "position": [0.0, 0.0, 0.0]}]}"#,
        )
        .expect("an old choice");
        assert_eq!(choice.mobs[0].waits_for, None);
        assert!(choice.objects.is_empty());
    }

    #[test]
    fn every_spawn_of_a_master_is_held_and_each_choice_names_one_spawn_per_mob() {
        let moved = [SECOND[0] + ROUNDING_M, SECOND[1], SECOND[2]];
        let vitals = vec![
            spawn(SOLDIER, FIRST),
            spawn(SOLDIER, FIRST),
            spawn(SOLDIER, moved),
            spawn(SHAMAN, FIRST),
            spawn(SHAMAN, [0.0, 0.0, 0.0]),
        ];

        let (masters, unmatched) = EncounterSpawns::of(&table(), LEVEL, &vitals);

        assert_eq!(unmatched, 0);
        let [master] = masters.as_slice() else {
            panic!("one master: {masters:?}");
        };
        assert_eq!(master.held, HashSet::from([0, 1, 2, 3]));
        assert_eq!(
            master.choices,
            vec![
                ChoiceSpawns {
                    percent: 100,
                    location: 0,
                    spawns: vec![always(0), always(2)],
                },
                ChoiceSpawns {
                    percent: 50,
                    location: 0,
                    spawns: vec![always(3)],
                },
            ]
        );
        let mut dropped: Vec<usize> = master.dropped_but(&spawns_of(&master.choices[0])).collect();
        dropped.sort_unstable();
        assert_eq!(
            dropped,
            vec![1, 3],
            "the picked choice keeps one spawn per mob"
        );
    }

    /// The level's spawns of a master's scenes at the spawner's own place are held back with
    /// the choices' own: they go whichever choice is picked (live 2026-12-12: 44 mobs piled on
    /// two masters' place).
    #[test]
    fn the_spawns_the_level_lists_at_the_masters_own_place_go_whichever_choice_stands() {
        const OWN_PLACE: Position = [50.0, 60.0, 30.75];
        let mut table = table();
        table.encounters[0].listed = vec![mob(SOLDIER, OWN_PLACE), mob(SHAMAN, OWN_PLACE)];
        let vitals = vec![
            spawn(SOLDIER, FIRST),
            spawn(SOLDIER, SECOND),
            spawn(SHAMAN, FIRST),
            spawn(SOLDIER, OWN_PLACE),
            spawn(SHAMAN, OWN_PLACE),
        ];

        let (masters, _) = EncounterSpawns::of(&table, LEVEL, &vitals);

        let [master] = masters.as_slice() else {
            panic!("one master: {masters:?}");
        };
        for picked in &master.choices {
            let dropped: HashSet<usize> = master.dropped_but(&spawns_of(picked)).collect();
            assert!(
                dropped.contains(&3) && dropped.contains(&4),
                "the listed spawns go: {dropped:?}"
            );
        }
    }

    /// A hunt master and a Weaver's Fen group the file does not hold, and a master it holds: the
    /// spawns on their capitals' place go, but for a choice's own; a spawn on another capital stays
    /// (live 2026-12-19: 9 beetles piled on the master at 9736.0 1278.0). The same for a loot goblin's
    /// spawner: two retail plays passed the one at 9211.7 3252.2 and saw no goblin.
    #[test]
    fn the_spawns_on_a_masters_own_place_go_but_a_choices_own() {
        const DARKNESS: Position = [9736.0, 1278.0, 60.91];
        const WEAVERS_FEN: Position = [11212.0, 4854.0, 45.0];
        const BEETLE: &str = "FL_Beetle_Baby";
        const GRAVEDIGGER: &str = "Undead_GraveDigger_32";
        const GHOST: &str = "Ghost_Charred_Named_01";
        const GOBLIN: &str = "Loot_Goblin";
        const GOBLIN_SPAWNER: Position = [9211.7, 3252.15, 77.43];
        let capital = |slice_name: &str, position| Capital {
            slice_name: slice_name.to_owned(),
            position,
            ..Capital::default()
        };
        let mut world = WorldFile::default();
        world.level.name = LEVEL.to_owned();
        world.capitals = vec![
            capital(
                "CoatGen\\2e031f4a\\WorldEvent_RandomEncounter_Spawner_Master_422624471.dynamicslice",
                DARKNESS,
            ),
            capital(
                "CoatGen\\37f5fcb\\WorldEvent_RandomEncounter_Spawner_Master_551533534.dynamicslice",
                FIRST,
            ),
            capital(
                "CoatGen\\8dbeafcc\\DynamicEvent_SpawnGroup_RandomeEncounters_WeaversFen_3526710220.dynamicslice",
                WEAVERS_FEN,
            ),
            capital(
                "CoatGen\\bfe3fdb9\\PointSpawner_1wp_Stand_1840994968.dynamicslice",
                SECOND,
            ),
            capital(
                "WorldEvents/RewardingExploration/LootGoblin/WorldEvent_LootGoblin_Spawner_06SW",
                GOBLIN_SPAWNER,
            ),
        ];
        world.vitals = vec![
            spawn(SOLDIER, FIRST),
            spawn(SOLDIER, SECOND),
            spawn(SHAMAN, FIRST),
            spawn(BEETLE, DARKNESS),
            spawn(BEETLE, [DARKNESS[0] + ROUNDING_M, DARKNESS[1], DARKNESS[2]]),
            spawn(GHOST, FIRST),
            spawn(GRAVEDIGGER, WEAVERS_FEN),
            spawn(GOBLIN, GOBLIN_SPAWNER),
        ];
        let (masters, _) = EncounterSpawns::of(&table(), LEVEL, &world.vitals);

        let held = master_place_spawns(&world, &masters);

        assert_eq!(held, HashSet::from([3, 4, 5, 6, 7]));
    }

    #[test]
    fn a_choice_with_a_mob_no_spawn_stands_for_is_left_out() {
        let vitals = vec![spawn(SOLDIER, FIRST), spawn(SHAMAN, FIRST)];

        let (masters, unmatched) = EncounterSpawns::of(&table(), LEVEL, &vitals);

        assert_eq!(unmatched, 1);
        assert_eq!(masters[0].choices.len(), 1);
        assert_eq!(masters[0].held, HashSet::from([0, 1]));
    }

    #[test]
    fn a_mob_the_level_does_not_list_gets_a_spawn_once_in_the_masters_territory() {
        let mut world = WorldFile::default();
        world.level.name = LEVEL.to_owned();
        world.vitals = vec![VitalsSpawn {
            territory_ids: vec![TERRITORY],
            ..spawn(SOLDIER, FIRST)
        }];
        world.vitals_ai = vec![SpawnAi::default()];
        let mut encounters = table();
        let mut twice = encounters.encounters[0].choices[1].clone();
        twice.location = 1;
        encounters.encounters[0].choices.push(twice);

        let added = encounters.add_unlisted_spawns(&mut world);

        assert_eq!(added, 2, "the second soldier and the shaman, once each");
        assert_eq!(
            world.vitals[0].category_id,
            lowercase_crc32(CATEGORY),
            "the listed soldier takes the category of its mob"
        );
        assert_eq!(world.vitals.len(), world.vitals_ai.len());
        assert_eq!(
            world.vitals[2],
            VitalsSpawn {
                vitals_id: lowercase_crc32(SHAMAN),
                category_id: lowercase_crc32(CATEGORY),
                level: 60,
                position: FIRST,
                yaw_rad: 0.0,
                is_encounter: false,
                territory_ids: vec![TERRITORY],
                respawn: None,
                luck: None,
            }
        );
        let (masters, unmatched) = EncounterSpawns::of(&encounters, LEVEL, &world.vitals);
        assert_eq!(unmatched, 0);
        assert_eq!(masters[0].choices.len(), 3);
        assert_eq!(
            encounters.add_unlisted_spawns(&mut world),
            0,
            "nothing twice"
        );
    }

    /// The day ghost and the night ghost on one place of `randomencounter_ghosts00_16bs_generic`:
    /// retail showed them in turn (148 views).
    #[test]
    fn a_mob_with_a_time_of_day_gives_it_to_its_own_spawn_listed_or_added() {
        const DAY_GHOST: &str = "Ghost_Charred_Named_01";
        const NIGHT_GHOST: &str = "Ghost_Frozen_Named_00";
        const BY_DAY: TimeOfDay = TimeOfDay {
            night: false,
            dawn: true,
            day: true,
            dusk: true,
            despawn_on_end: true,
        };
        const BY_NIGHT: TimeOfDay = TimeOfDay {
            night: true,
            dawn: false,
            day: false,
            dusk: false,
            despawn_on_end: true,
        };
        let mut world = WorldFile::default();
        world.level.name = LEVEL.to_owned();
        world.vitals = vec![spawn(DAY_GHOST, FIRST)];
        world.vitals_ai = vec![SpawnAi::default()];
        let mut encounters = table();
        encounters.encounters[0].choices = vec![EncounterChoice {
            percent: 100,
            mobs: vec![
                SceneMob {
                    time_of_day: Some(BY_DAY),
                    ..mob(DAY_GHOST, FIRST)
                },
                SceneMob {
                    time_of_day: Some(BY_NIGHT),
                    ..mob(NIGHT_GHOST, FIRST)
                },
            ],
            ..EncounterChoice::default()
        }];

        assert_eq!(encounters.add_unlisted_spawns(&mut world), 1);
        assert_eq!(encounters.add_unlisted_spawns(&mut world), 0);

        assert_eq!(
            world.time_of_day.vitals,
            vec![
                TimedPoint {
                    index: 0,
                    window: BY_DAY
                },
                TimedPoint {
                    index: 1,
                    window: BY_NIGHT
                },
            ]
        );
    }

    #[test]
    fn an_added_spawn_has_the_respawn_times_of_its_mobs_spawner_in_the_worlds_zones() {
        const HALF_SIDE_M: f32 = 5.0;
        let [x, y, z] = FIRST;
        let around = ZoneShape {
            corners: vec![
                [x - HALF_SIDE_M, y - HALF_SIDE_M],
                [x + HALF_SIDE_M, y - HALF_SIDE_M],
                [x + HALF_SIDE_M, y + HALF_SIDE_M],
                [x - HALF_SIDE_M, y + HALF_SIDE_M],
            ],
            heights: [z - HALF_SIDE_M, z + HALF_SIDE_M],
            ..ZoneShape::default()
        };
        let mut world = WorldFile::default();
        world.level.name = LEVEL.to_owned();
        world.refresh_zones = vec![RefreshZone {
            spawners: around,
            ..RefreshZone::default()
        }];
        let mut encounters = table();
        encounters.encounters[0].choices.truncate(1);
        let times = SpawnerRespawn {
            kind: SpawnerKind::Point,
            range_s: [360.0, 0.0],
            zone_use: ZoneUse::Refresh,
            zones: Vec::new(),
        };
        encounters.encounters[0].choices[0].mobs = vec![SceneMob {
            respawn: Some(times.clone()),
            ..mob(SOLDIER, FIRST)
        }];

        assert_eq!(encounters.add_unlisted_spawns(&mut world), 1);

        assert_eq!(
            world.vitals[0].respawn,
            Some(SpawnerRespawn {
                zones: vec![0],
                ..times
            })
        );
    }

    #[test]
    fn a_mob_of_level_zero_takes_the_level_of_its_rows_spawns() {
        let mut world = WorldFile::default();
        world.level.name = LEVEL.to_owned();
        world.vitals = vec![spawn(SOLDIER, SECOND)];
        world.vitals_ai = vec![SpawnAi::default()];
        let mut encounters = table();
        encounters.encounters[0].choices.truncate(1);
        for mob in &mut encounters.encounters[0].choices[0].mobs {
            mob.level = 0;
        }

        assert_eq!(encounters.add_unlisted_spawns(&mut world), 1);
        assert_eq!(world.vitals[1].level, 60);
        assert_eq!(world.vitals[1].position, FIRST);
    }

    #[test]
    fn another_level_has_no_masters() {
        let vitals = vec![spawn(SOLDIER, FIRST)];

        let (masters, unmatched) = EncounterSpawns::of(&table(), "newworld_other", &vitals);

        assert!(masters.is_empty());
        assert_eq!(unmatched, 0);
    }

    #[test]
    fn the_file_reads_back_as_written() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("random-encounters.json");
        table().write(&path).expect("write");

        let read: RandomEncounters =
            serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");

        assert_eq!(read, table());
    }
}
