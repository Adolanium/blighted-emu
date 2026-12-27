// SPDX-License-Identifier: AGPL-3.0-or-later
//! The gates, doors, light bridges, portal stones, switches and arena blockers of the instance
//! levels (dungeon gates note 2026-11-11). What opens and closes them is the level's own script
//! ([`crate::level_scripts`]).
//!
//! Observed (retail captures): each of these is a slice that a spawner entity of the level
//! script (`slices/dungeon/levelscripts/<x>.dynamicslice`) places, and a network entity of its
//! own: a card of the slice asset, its position, its `GatherableControllerReplicatedState`
//! (4 closed, 8 open) and one `TimelineComponentReplicatedState` per timeline entity of the
//! slice, each on the component number its slice gives it (the replica index). An arena blocker
//! (Starstone `BossArenaBlockerInivs`) has a card and a position only: it is spawned when the
//! boss fight starts and its slot stops at the boss encounter's success.
//!
//! The gates file ([`DungeonGates`], `content-tool dungeon-gates`, from the game paks) holds,
//! per level script, every such spawner: its entity name, place, slice asset and component
//! numbers, and each timeline's name and length; and, per encounter slice, the component numbers
//! of its own timelines, delayed events and placement obstructions (the targets of its stages'
//! entity events).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::layout::{ContentLayout, DUNGEON_GATES, write_atomic};
use crate::town_props::ASSET_ID_LEN;

/// The name parts of a gate's open and close timelines (Observed: `Timeline_Open` and
/// `Timeline_Close` of the ancient gates, `TimelineToDepleted` and `TimelineToHealthy` of the
/// Dynasty boss door; lower case).
const OPEN_TIMELINE_PARTS: [&str; 2] = ["open", "todepleted"];
const CLOSE_TIMELINE_PARTS: [&str; 2] = ["close", "tohealthy"];

/// A bad gates file.
#[derive(Debug, thiserror::Error)]
pub enum DungeonGatesError {
    /// The file cannot be read or written.
    #[error("dungeon gates file {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table.
    #[error("dungeon gates file: {0}")]
    Json(#[from] serde_json::Error),
}

/// The hex form of an asset id in the files.
mod hex_asset {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    use super::ASSET_ID_LEN;

    pub(super) fn serialize<S: Serializer>(
        asset: &[u8; ASSET_ID_LEN],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(asset))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<[u8; ASSET_ID_LEN], D::Error> {
        let text = String::deserialize(deserializer)?;
        let bytes = hex::decode(&text).map_err(D::Error::custom)?;
        <[u8; ASSET_ID_LEN]>::try_from(bytes.as_slice())
            .map_err(|_| D::Error::custom(format!("an asset id of {} bytes", bytes.len())))
    }
}

/// What a gate's timeline plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineRole {
    /// It plays when the gate opens (gatherable 4 to 8).
    Open,
    /// It plays when the gate closes (8 to 4).
    Close,
    /// Another timeline: it does not play on a state change.
    Other,
}

/// One timeline of a gate slice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateTimeline {
    /// The name of its entity in the slice.
    pub name: String,
    /// The component of its 1647 state.
    pub component: u64,
    /// Its length, seconds: the latest clip end of its `.timeline` asset (Inferred; Observed
    /// equal to the retail end bodies: Amrine 8.0, Starstone 7.0, Dynasty 2.125 and 1.5).
    pub length_s: f32,
    /// It starts again at its end (`LOOP`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loops: bool,
}

impl GateTimeline {
    /// Whether it opens or closes its gate, by its name.
    pub fn role(&self) -> TimelineRole {
        let name = self.name.to_lowercase();
        if OPEN_TIMELINE_PARTS.iter().any(|part| name.contains(part)) {
            TimelineRole::Open
        } else if CLOSE_TIMELINE_PARTS.iter().any(|part| name.contains(part)) {
            TimelineRole::Close
        } else {
            TimelineRole::Other
        }
    }
}

/// One gate-like object of a level script.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Gate {
    /// The level-script entity that spawns it (`ObeliskEntryDoor`).
    pub name: String,
    /// That entity's id.
    pub entity: u64,
    /// The pak path of the slice it spawns.
    pub slice: String,
    /// The slice asset's id (the card's asset).
    #[serde(with = "hex_asset")]
    pub asset: [u8; ASSET_ID_LEN],
    /// Its world place, metres.
    pub position: [f32; 3],
    /// Its yaw, degrees counter-clockwise from the x axis.
    pub yaw_deg: f32,
    /// the scale of its spawner's place, which the areas of its slice take; `None` for 1
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
    /// The component of its position state.
    pub position_component: Option<u64>,
    /// Its timelines.
    pub timelines: Vec<GateTimeline>,
    /// The component of its interact state (a switch's); `None` for a gate without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interact_component: Option<u64>,
    /// Its gatherable parts: a door and its trigger, or the plates of a group, which a level
    /// script names one by one. A blocker has none.
    pub parts: Vec<GatePart>,
    /// The script that spawns it, by its place in [`GateLevel::scripts`].
    #[serde(default, skip_serializing_if = "is_main")]
    pub script: usize,
    /// Its spawner spawns it when the level starts (`m_spawnOnInitialize`, `m_spawnOnEnable`): no
    /// script brings it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stands: bool,
    /// How the players destroy it; `None` for a gate that takes no hits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breaks: Option<GateBreak>,
    /// the triggers of its slice that start a timeline, which a fight sends by name
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<GateTrigger>,
    /// The variant its slice shows, for a gathering node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variation: Option<GateVariation>,
    /// The vitals row of the creature it is; `None` for an object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creature: Option<String>,
    /// The script its slice runs on it; `None` without one, or with a [`SIDE_SCRIPTS`] one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object: Option<Box<ObjectScript>>,
}

/// The scripts of objects that no level script waits for: they give achievements, lock loot and
/// animate NPCs. The others are the pillars, the fountains and the maze pieces of the Cutlass Keys
/// raid (Observed: `FUN_140f9bc30` waits until the scripts of two pillars lock them).
pub const SIDE_SCRIPTS: [&str; 3] = ["AchievementEvents", "LootLockEvents", "NpcAnimationManager"];

/// The script that the slice of a gate runs on the gate itself, with what it reaches there.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ObjectScript {
    /// The script's name.
    pub script: String,
    /// The slice entity that runs it: the script names it as the whole object.
    pub entity: String,
    /// The component of its replicated state; `None` when the clients do not get it.
    pub component: Option<u64>,
    /// The numbers the slice gives it (`m_scriptData`), by field: the bits of each.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub numbers: BTreeMap<String, u32>,
    /// Its volumes that markers enter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub areas: Vec<ObjectArea>,
    /// Its spawners of markers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<ObjectMarker>,
    /// The names of its spawners of encounters. The level's encounter has the name
    /// [`object_child`] makes of the gate and the spawner.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub encounters: Vec<String>,
    /// The entities that a trigger of another one switches on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub switches: Vec<ObjectSwitch>,
    /// What the players' hits on it meet and trigger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hits: Option<ObjectHits>,
}

/// The name of the spawner `child` of the gate `gate` in its level.
#[must_use]
pub fn object_child(gate: &str, child: &str) -> String {
    format!("{gate}/{child}")
}

/// A round volume of an object, in the world.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ObjectArea {
    /// The name of its entity.
    pub name: String,
    /// Its middle, metres.
    pub centre: [f32; 3],
    /// Its radius, metres.
    pub radius_m: f32,
}

/// A spawner of an object that spawns a marker: an unseen ball that the volumes for markers
/// notice, those of other objects too.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ObjectMarker {
    /// The ball, with the name of the spawner.
    pub ball: ObjectArea,
    /// How long the marker stands, seconds; `None` for one that stays.
    pub seconds: Option<f32>,
    /// A trigger spawns it (`m_spawnOnTrigger`).
    pub on_trigger: bool,
    /// It spawns only while none of its own stands (`m_spawnOnlyOnce`; Observed:
    /// `FUN_143bf3e40` spawns then only with an empty list of its spawns).
    pub alone: bool,
}

/// An entity of an object that a trigger of another entity switches on.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ObjectSwitch {
    /// The entity that gets the trigger.
    pub trigger: String,
    /// The entity that comes on.
    pub entity: String,
    /// How long after the trigger, seconds.
    pub delay_s: f32,
    /// The entity is off at the start.
    pub off: bool,
}

/// What the players' hits on an object do.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ObjectHits {
    /// The entity a hit triggers (`m_onDamageEvents`).
    pub trigger: String,
    /// The shortest time between two triggers, seconds (`m_onDamageEventsCooldownSeconds`).
    pub cooldown_s: f32,
    /// The balls a hit meets.
    pub balls: Vec<HitBall>,
}

/// A ball that takes hits while its entity is on.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HitBall {
    /// The ball, with the name of its entity.
    pub ball: ObjectArea,
    /// The entities above it, the nearest first: a switch of one switches it too.
    pub above: Vec<String>,
    /// It is off at the start.
    pub off: bool,
}

/// The variant that a gathering node shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateVariation {
    /// The component of its variation state.
    pub component: u64,
    /// The row of its variation table.
    pub row: u16,
}

/// Whether `script` is the level's main script.
#[allow(clippy::trivially_copy_pass_by_ref, reason = "the form serde calls")]
const fn is_main(script: &usize) -> bool {
    *script == 0
}

/// How a gate that takes hits breaks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateBreak {
    /// The component of its vitals state.
    pub component: u64,
    /// Its vitals row, which gives its health.
    pub vitals: String,
    /// The box a hit meets; `None` when its slice gives none.
    pub hit_box: Option<GateBox>,
    /// The timelines its death starts.
    pub plays: Vec<UsePlay>,
}

/// The upright box of a gate that takes hits, in the world.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GateBox {
    /// Its middle, metres.
    pub centre: [f32; 3],
    /// Its half size along its own x, y and z, metres.
    pub half_extents: [f32; 3],
    /// Its turn, degrees counter-clockwise from the x axis.
    pub yaw_deg: f32,
}

/// A named entity of a level script slice that only marks a place.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScriptPlace {
    /// The script it stands under, by its place in [`GateLevel::scripts`].
    pub script: usize,
    /// Its name.
    pub name: String,
    /// Its world place, metres.
    pub position: [f32; 3],
    /// The names of the spawners under it: a script that spawns the group spawns them all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub group: Vec<String>,
}

/// An entity of a level script slice that runs a script.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScriptOwner {
    /// The script's name ([`crate::level_scripts::LevelScripts::module`] by the CRC-32).
    pub script: String,
    /// The entity's name: how the script above it names it.
    pub name: String,
    /// The script above it, by its place in [`GateLevel::scripts`]; `None` for one that stands
    /// alone.
    pub parent: Option<usize>,
    /// The component of its replicated state on the level's own object; `None` when the clients
    /// do not get it.
    pub component: Option<u64>,
    /// The component of its interact state; `None` for one no player uses.
    pub interact_component: Option<u64>,
    /// Its world place, metres.
    pub position: [f32; 3],
}

/// A gatherable part of a gate slice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GatePart {
    /// The name of its entity in the slice.
    pub name: String,
    /// Its world place, metres.
    pub position: [f32; 3],
    /// The component of its gatherable state.
    pub component: u64,
    /// The gatherable it is (`javelindata_gatherables`): how long its use takes, by how many
    /// players, and when it comes back.
    pub gatherable: Option<String>,
    /// Its first state, unless a script sets another at its spawn.
    pub first: u8,
    /// The timelines each change of its state starts.
    pub plays: Vec<StatePlay>,
    /// The looped timelines each change of its state stops.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stops: Vec<StateStop>,
    /// The timelines the start of a player's use starts.
    pub use_plays: Vec<UsePlay>,
    /// A pressure plate's radius, metres: a player on it uses it. `None` for a part that a
    /// player uses by hand.
    pub plate_radius_m: Option<f32>,
}

/// A timeline that a change of a part's state starts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StatePlay {
    /// The state before.
    pub from: u8,
    /// The state after.
    pub to: u8,
    /// The timeline's component.
    pub component: u64,
    /// How long after the change it starts, seconds.
    pub delay_s: f32,
    /// How long after each start it starts again, seconds: a lap of the looped timeline whose
    /// clip starts it; `None` for one that starts once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_s: Option<f32>,
    /// It goes on from where it paused (the timeline action `Play`, not `Reset and Play`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resumes: bool,
}

/// A looped timeline that a change of a part's state stops.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StateStop {
    /// The state before.
    pub from: u8,
    /// The state after.
    pub to: u8,
    /// The timeline's component.
    pub component: u64,
    /// How long after the change it stops, seconds.
    pub delay_s: f32,
    /// Where it stops.
    pub at: StopPlace,
}

/// Where a timeline stops: the timeline actions 2 and 4 to 6 (Observed: `FUN_145cbc400` names
/// them), or none of them when its entity goes off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopPlace {
    /// Its entity goes off, and its state does not change.
    Off,
    /// Where it is (`Pause`).
    Here,
    /// At its start (`Reset and Pause`).
    Start,
    /// At its end (`Reset to End and Pause`, `Simulate to End and Pause`).
    End,
}

/// A timeline that the start of a use, a death or a trigger starts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct UsePlay {
    /// The timeline's component.
    pub component: u64,
    /// How long after that it starts, seconds.
    pub delay_s: f32,
}

/// a trigger of a gate's slice (`TriggerEntityComponent`), and the timelines it starts
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateTrigger {
    /// its name (`m_triggerName`)
    pub name: String,
    /// the timelines
    pub plays: Vec<UsePlay>,
}

impl Gate {
    /// The vitals row of the creature it is or of the thing the players break.
    pub fn vitals(&self) -> Option<&str> {
        let breaks = || self.breaks.as_ref().map(|breaks| breaks.vitals.as_str());
        self.creature.as_deref().or_else(breaks)
    }

    /// Its timeline that plays at `role`.
    pub fn timeline(&self, role: TimelineRole) -> Option<&GateTimeline> {
        self.timelines
            .iter()
            .find(|timeline| timeline.role() == role)
    }
}

/// The gates of one level script.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GateLevel {
    /// The level script's pak path.
    pub script_slice: String,
    /// The level folder.
    pub level: String,
    /// The game modes that run it.
    pub game_modes: Vec<String>,
    /// Its gate-like spawners, in level-script order.
    pub gates: Vec<Gate>,
    /// The entity id of the capital that places the script slice, the level's own object; 0
    /// when no capital does.
    #[serde(default)]
    pub capital: u64,
    /// Its scripts, the main one first.
    #[serde(default)]
    pub scripts: Vec<ScriptOwner>,
    /// The named places its scripts can move a player to: its entities that spawn nothing.
    #[serde(default)]
    pub places: Vec<ScriptPlace>,
    /// The name lists the slice gives its scripts (`m_scriptData`), by field.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub script_names: BTreeMap<String, Vec<String>>,
    /// The slice lists it gives them, by field: each slice as a gate at the origin, for the
    /// gates the script spawns with a slice of its own.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub script_slices: BTreeMap<String, Vec<Gate>>,
}

impl GateLevel {
    /// The gate spawned by level-script entity `name`.
    pub fn gate(&self, name: &str) -> Option<(usize, &Gate)> {
        self.gates
            .iter()
            .enumerate()
            .find(|(_, gate)| gate.name == name)
    }
}

/// A replicated component of an encounter slice's own entity.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityComponent {
    /// A timeline (1647) of `length_s` seconds.
    Timeline {
        /// Its component.
        component: u64,
        /// Its length, seconds (as [`GateTimeline::length_s`]).
        length_s: f32,
        /// It starts again at its end (as [`GateTimeline::loops`]).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        loops: bool,
    },
    /// A delayed event (3139) of `delay_s` seconds.
    DelayedEvent {
        /// Its component.
        component: u64,
        /// Its delay, seconds.
        delay_s: f32,
    },
    /// A placement obstruction (2187).
    PlacementObstruction {
        /// Its component.
        component: u64,
    },
}

/// An entity of an encounter slice with replicated components.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SliceEntity {
    /// Its id (the id a stage's entity event names).
    pub entity: u64,
    /// Its name.
    pub name: String,
    /// Its replicated components.
    pub components: Vec<EntityComponent>,
}

#[derive(Serialize, Deserialize)]
struct GatesFile {
    source: String,
    levels: Vec<GateLevel>,
    encounter_entities: BTreeMap<String, Vec<SliceEntity>>,
}

/// The gates file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DungeonGates {
    /// Where it was built from.
    pub source: String,
    /// Each level script's gates.
    pub levels: Vec<GateLevel>,
    /// The replicated entities of each encounter slice, by pak path.
    pub encounter_entities: BTreeMap<String, Vec<SliceEntity>>,
    by_mode: HashMap<String, usize>,
}

impl DungeonGates {
    /// The file of `levels` and `encounter_entities`, built from `source`.
    pub fn new(
        source: String,
        levels: Vec<GateLevel>,
        encounter_entities: BTreeMap<String, Vec<SliceEntity>>,
    ) -> Self {
        let by_mode = levels
            .iter()
            .enumerate()
            .flat_map(|(index, level)| {
                level
                    .game_modes
                    .iter()
                    .map(move |mode| (mode.clone(), index))
            })
            .collect();
        Self {
            source,
            levels,
            encounter_entities,
            by_mode,
        }
    }

    /// The gates file of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`DungeonGatesError`] when the file cannot be read or is not the table.
    pub fn load(layout: &ContentLayout) -> Result<Self, DungeonGatesError> {
        Self::parse(&read(&layout.file(DUNGEON_GATES))?)
    }

    /// The file in `text`.
    ///
    /// # Errors
    ///
    /// Returns [`DungeonGatesError`] when the text is not the table.
    pub fn parse(text: &str) -> Result<Self, DungeonGatesError> {
        let file: GatesFile = serde_json::from_str(text)?;
        Ok(Self::new(file.source, file.levels, file.encounter_entities))
    }

    /// Writes it to `path`.
    ///
    /// # Errors
    ///
    /// Returns [`DungeonGatesError`] when the file cannot be written.
    pub fn write(&self, path: &Path) -> Result<(), DungeonGatesError> {
        let file = GatesFile {
            source: self.source.clone(),
            levels: self.levels.clone(),
            encounter_entities: self.encounter_entities.clone(),
        };
        write(path, &serde_json::to_string_pretty(&file)?)
    }

    /// The gates of game mode `game_mode`'s level script.
    pub fn of_mode(&self, game_mode: &str) -> Option<&GateLevel> {
        self.by_mode
            .get(game_mode)
            .and_then(|index| self.levels.get(*index))
    }

    /// The replicated entities of encounter slice `slice`.
    pub fn slice_entities(&self, slice: &str) -> &[SliceEntity] {
        self.encounter_entities
            .get(slice)
            .map_or(&[], Vec::as_slice)
    }

    /// How many gates all levels hold.
    pub fn gate_count(&self) -> usize {
        self.levels.iter().map(|level| level.gates.len()).sum()
    }
}

fn read(path: &Path) -> Result<String, DungeonGatesError> {
    std::fs::read_to_string(path).map_err(|source| DungeonGatesError::Io {
        path: path.to_owned(),
        source,
    })
}

fn write(path: &Path, text: &str) -> Result<(), DungeonGatesError> {
    write_atomic(path, text.as_bytes()).map_err(|source| DungeonGatesError::Io {
        path: path.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up level shaped as Amrine: one tall gate and one encounter slice entity.
    const GATES: &str = r#"{
        "source": "test",
        "levels": [{
            "script_slice": "slices/dungeon/levelscripts/testdungeon.dynamicslice",
            "level": "nw_dungeon_test_00",
            "game_modes": ["DungeonTest", "DungeonTestMutated"],
            "gates": [{
                "name": "ObeliskEntryDoor", "entity": 1324, "slice": "slices/test/gate.dynamicslice",
                "asset": "00112233445566778899aabbccddeeff", "position": [899.7, 861.6, 141.8],
                "yaw_deg": 90.0, "position_component": 1,
                "timelines": [
                    {"name": "Timeline_Close", "component": 3, "length_s": 8.0},
                    {"name": "Timeline_Open", "component": 4, "length_s": 8.0}
                ],
                "parts": [{
                    "name": "Gate", "position": [899.7, 861.6, 141.8], "component": 2,
                    "gatherable": null, "first": 4,
                    "plays": [{"from": 4, "to": 8, "component": 4, "delay_s": 0.0}],
                    "use_plays": [], "plate_radius_m": null
                }]
            }]
        }],
        "encounter_entities": {
            "slices/test/encounter.dynamicslice": [{
                "entity": 3951, "name": "DeathEvent",
                "components": [{"delayed_event": {"component": 5, "delay_s": 3.5}}]
            }]
        }
    }"#;

    #[test]
    fn a_game_mode_finds_its_level_s_gates_and_their_timelines() {
        let gates = DungeonGates::parse(GATES).expect("gates");
        assert_eq!(gates.gate_count(), 1);
        let level = gates.of_mode("DungeonTestMutated").expect("level");
        let (index, door) = level.gate("ObeliskEntryDoor").expect("door");
        assert_eq!(index, 0);
        assert_eq!(door.asset[..2], [0x00, 0x11]);
        assert_eq!(
            door.timeline(TimelineRole::Open).map(|t| t.component),
            Some(4)
        );
        assert_eq!(
            door.timeline(TimelineRole::Close).map(|t| t.component),
            Some(3)
        );
        assert_eq!(door.parts[0].plays[0].component, 4);
        assert!(gates.of_mode("DungeonOther").is_none());
        assert_eq!(
            gates.slice_entities("slices/test/encounter.dynamicslice")[0].components,
            [EntityComponent::DelayedEvent {
                component: 5,
                delay_s: 3.5
            }]
        );
        assert!(gates.slice_entities("slices/other.dynamicslice").is_empty());
    }

    #[test]
    fn the_gates_file_writes_and_reads_back() {
        let gates = DungeonGates::parse(GATES).expect("gates");
        let dir = tempfile::tempdir().expect("dir");
        let layout = ContentLayout::new(dir.path(), "1");
        gates.write(&layout.file(DUNGEON_GATES)).expect("write");
        assert_eq!(DungeonGates::load(&layout).expect("load"), gates);
    }

    #[test]
    fn timeline_roles_follow_the_retail_names() {
        let timeline = |name: &str| GateTimeline {
            name: name.to_owned(),
            component: 3,
            length_s: 1.5,
            loops: false,
        };
        assert_eq!(timeline("TimelineToDepleted").role(), TimelineRole::Open);
        assert_eq!(timeline("TimelineToHealthy").role(), TimelineRole::Close);
        assert_eq!(timeline("Timeline_Death").role(), TimelineRole::Other);
    }

    #[test]
    fn a_bad_asset_id_is_an_error() {
        let bad = GATES.replace("00112233445566778899aabbccddeeff", "0011");
        assert!(matches!(
            DungeonGates::parse(&bad),
            Err(DungeonGatesError::Json(_))
        ));
    }
}
