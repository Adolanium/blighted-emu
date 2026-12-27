// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool mob-prefabs`: the mob prefab table from the creature slices of the paks, a
//! prefab for each kind of each slice a server can spawn ([`nw_world::prefab_slices`]).
//!
//! A slice gives a prefab to the vitals row its vitals component names, to each row whose
//! spawners or encounter stages spawn it, alone or as an entry of an alias
//! ([`SpawnerSlices::every_row`]), and to the minion row of each creature that summons it
//! ([`minion_rows`]). Its card names the slice's asset in the asset catalog. Its members are the
//! slice's replicated components at their `m_replicationIndex`:
//!
//! - the ALC: a mob at rest at the origin ([`AlcState::mob_at_rest`]) with the stamina segments
//!   of its slice and row ([`SliceStamina`]); the sim writes each mob's place, time and
//!   animation over it;
//! - the paperdoll: the slice's items by client item index, both hands sheathed (a mouth weapon
//!   active), then drawn right after the card ([`paperdoll_first`], [`paperdoll_drawn`]);
//! - the boss phase: phase 0;
//! - the temporary affiliations: the slice's `m_affiliationsToApplyOnInstantiation`, each the
//!   CRC-32 of its group name and its kind; a slice without one has the side that its area gives
//!   it ([`measured_side`]), or sends none;
//! - the marker of a boss ([`measured_marker`]);
//! - the variation of a kind that stands: the row of its variant in the variation table;
//! - a turret nobody uses, which the sim turns to its mob's facing;
//! - every other class with a state at rest ([`rest_state`]).
//!
//! The vitals state of a mob is the sim's own, and so are the status effects: a mob sends them
//! only when it has some, so the prefab gives their component alone, and that of its look target.
//! An object, whose health the
//! sim never changes, has its row's vitals here: a kind that stands and has no damage receiver, or
//! that retail never hurt ([`is_measured_object`]). At death the delayed events of the slice's
//! [`ON_DEATH_ENTITY`] start with their delay; when the body goes: [`crate::body_times`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use nw_content::Tables;
use nw_content::layout::{ContentLayout, MOB_PREFABS, write_atomic};
use nw_content::measured::prefabs::{
    MEASURED_LOOKS, MEASURED_MARKERS, MEASURED_OBJECTS, MEASURED_SIDES, TREE_SUMMONS,
    is_measured_look, is_measured_object, measured_marker, measured_side,
};
use nw_content::starter::StarterKits;
use nw_content::variation_rows::VariationRows;
use nw_formats::asset_catalog::{ASSET_CATALOG_ENTRY, slice_assets_in};
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_messages::paperdoll::slot::{MAIN_HAND_OPTION_1, OFF_HAND_OPTION_1};
use nw_messages::temporary_affiliation::TEMPORARY_AFFILIATION_TYPE_INDEX;
use nw_messages::{
    AlcState, BOSS_PHASE_TYPE_INDEX, DelayedEventState, FullList, ItemVisual, MemberState,
    PaperdollPublic, PaperdollState, ReplicatedList, SlotBits, VitalsState, stamina_segments,
};
use nw_world::level_script::{SliceScript, VARIATION_DATA_TYPE, slice_script};
use nw_world::prefab_slices::{
    ALC, DELAYED_EVENT, LOOK_TARGETING, ON_DEATH_ENTITY, PAPERDOLL, PrefabSlice, STAT_MULTIPLIERS,
    STATUS_EFFECTS, SlicePlace, SliceStamina, VITALS,
};
use nw_world::slice_components::ReplicatedComponent;
use serde::Serialize;

use crate::body_times::{BodyRule, BodyTimes};
use crate::collision::PakIndex;
use crate::creature_animations::{AssetId, SpawnerSlices, object_root, read_entries};
use crate::dungeon_scripts::PakSlices;
use crate::encounter_slices::object_vitals;
use crate::error::ToolError;
use crate::minions::minion_rows;
use crate::slice_events::{EventSlice, SliceTimelines};
use crate::slice_states::{
    BOSS_PHASE, INTERACT, MARKER, MARKER_TYPE_INDEX, TEMPORARY_AFFILIATION, marker, rest_state,
    temporary_affiliations, variation,
};
use crate::source::GameSource;
use crate::war_forts::{TURRET, resting_turret};

/// The pak folder of the slices read.
const SLICE_FOLDER: &str = "slices/";
/// The extension of a dynamic slice in the paks.
const DYNAMIC_SLICE_SUFFIX: &str = ".dynamicslice";
/// A boss in its phase 0: slot 0, the phase and its second child, both 0.
const FIRST_BOSS_PHASE: [u8; 7] = [0x01, 0x03, 0, 0, 0, 0, 0x01];
/// The affiliations a slice gives its entity: pairs of a group name and a kind.
const AFFILIATIONS_FIELD: &str = "m_affiliationsToApplyOnInstantiation";
const GROUP_NAME_FIELD: &str = "Value1";
const GROUP_KIND_FIELD: &str = "Value2";
/// The facing of a turret before its mob has one.
const NO_YAW: f32 = 0.0;
/// The paperdoll slots retail never shows on a creature: its ammunition (12, 13) and its quick
/// slots (14 to 17; [`nw_messages::paperdoll::slot::QUICK_SLOTS`]).
const HIDDEN_SLOTS: std::ops::RangeInclusive<u32> = 12..=17;
/// The client item index of a paperdoll item without an item row.
const NO_ITEM_INDEX: u32 = 0;
/// A visible paperdoll item: its slot and its client item index.
pub type PaperdollItem = (u32, u32);
/// The list version of a fresh creature's paperdoll lists.
const FRESH_LIST_VERSION: u64 = 2;
/// The `CategoryStaminaMod` of a creature type without a `VitalsModifierData` row.
const PLAIN_STAMINA_MOD: f64 = 1.0;

/// A mob prefab table that cannot be made.
#[derive(Debug, thiserror::Error)]
pub enum MobPrefabsError {
    /// The table cannot be written.
    #[error("{path}: {source}")]
    Io {
        /// The table.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The table cannot be written as JSON.
    #[error("mob prefab JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// The asset catalog cannot be read.
    #[error("asset catalog: {0}")]
    Catalog(#[from] nw_formats::asset_catalog::AssetCatalogError),
    /// A creature slice has a part of a wrong form.
    #[error("{path}: {source}")]
    Script {
        /// The slice.
        path: String,
        /// Why.
        source: nw_world::level_script::LevelScriptError,
    },
    /// A state of a prefab cannot be written.
    #[error("slice prefab state: {0}")]
    State(#[from] nw_messages::MessageError),
    /// The measured facts that the prefabs of the paks do not bear out.
    #[error("measured facts without their prefab: {}", .0.join(", "))]
    Measured(Vec<String>),
}

/// One state of a table entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemberEntry {
    /// The component index.
    pub component: u64,
    /// The class type index.
    pub class: u64,
    /// The body bytes, as lowercase hex.
    pub body: String,
}

/// One entry of the table: one vitals id and asset ([`nw_content::mob_prefabs`] reads it).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PrefabEntry {
    /// The CRC-32 of the lowercase vitals row id.
    pub vitals_id: u32,
    /// The vitals row id.
    pub vitals_name: String,
    /// The asset GUID, as lowercase hex.
    pub asset: String,
    /// The asset sub id.
    pub sub_id: u32,
    /// The component of the ALC state; none for a mob that stands.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alc_component: Option<u64>,
    /// The component of the position state of a mob that stands.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position_component: Option<u64>,
    /// The component of the vitals state.
    pub vitals_component: u64,
    /// The component of the status effects state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effects_component: Option<u64>,
    /// The component of the stat multipliers state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats_component: Option<u64>,
    /// the component of its look target; always written, its absence marks an older table
    pub look_component: Option<u64>,
    /// The states of the spawn card, less the vitals.
    pub first_members: Vec<MemberEntry>,
    /// The states of the death group.
    pub death_members: Vec<MemberEntry>,
    /// The paperdoll state right after the card.
    pub drawn_members: Vec<MemberEntry>,
    /// The vitals row is the slice's own.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub own_row: bool,
    /// The point spawners that spawn the slice with the row.
    pub spawners: u32,
    /// It is an object: it stands, and it has no damage receiver or retail never hurt it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub object: bool,
    /// It is the slice that retail showed most for its row.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub measured_look: bool,
    /// How long its body stands after its death, s.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_s: Option<f32>,
    /// How long its body stands after it is skinned, s.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skinned_body_s: Option<f32>,
}

/// A creature slice of the paks.
struct CreatureSlice<'a> {
    path: String,
    asset: AssetId,
    sub_id: u32,
    slice: PrefabSlice<'a>,
    body: BodyTimes,
}

/// The slice at `path` with the root element `root`, as a creature; `timelines` reads the
/// timelines its events start.
fn creature_slice<'a>(
    path: &str,
    root: &'a Element,
    (asset, sub_id): (AssetId, u32),
    slice: PrefabSlice<'a>,
    timelines: &mut SliceTimelines<'_>,
) -> Result<CreatureSlice<'a>, ToolError> {
    let script = script_of(path, root)?;
    timelines.read(&script)?;
    let events = EventSlice::new(root, &script, &timelines.layers);
    Ok(CreatureSlice {
        path: path.to_owned(),
        asset,
        sub_id,
        slice,
        body: BodyTimes::of(path, &events),
    })
}

/// What the members of the prefabs are made with.
struct Rules {
    /// The client item index of each item.
    kits: StarterKits,
    /// The full stamina of each vitals row, by vitals id.
    stamina: HashMap<u32, f64>,
    /// The `Stamina` cell of each status effect that has one, by lowercase id.
    stamina_effects: HashMap<String, f64>,
    /// The first vitals of an object of each vitals row, by lowercase id.
    object_vitals: HashMap<String, VitalsState>,
    /// The rows of the variation tables.
    variants: VariationRows,
}

impl Rules {
    fn of(tables: &Tables) -> Result<Self, ToolError> {
        Ok(Self {
            object_vitals: object_vitals(tables, None)?,
            variants: VariationRows::from_tables(tables),
            kits: StarterKits::from_tables(tables),
            stamina: full_stamina(tables),
            stamina_effects: tables
                .status_effect_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| Some((row.status_id.to_lowercase(), row.stamina?)))
                .collect(),
        })
    }

    /// The stamina segments of a new mob of vitals id `vitals_id` with the stamina component
    /// `stamina`: its full stamina, or the slice's start value, less what its start effects
    /// take (`Armadillo_RemoveStamina`). A slice without the component has none.
    fn segments(&self, vitals_id: u32, stamina: Option<&SliceStamina>) -> u8 {
        let Some(stamina) = stamina else {
            return 0;
        };
        let of_row = self
            .stamina
            .get(&vitals_id)
            .filter(|full| stamina.of_row && **full > 0.0);
        let full = of_row.map_or(f64::from(stamina.max), |full| *full);
        let start = stamina.start.map_or(full, f64::from);
        let taken: f64 = stamina
            .effects
            .iter()
            .filter_map(|effect| self.stamina_effects.get(&effect.to_lowercase()))
            .sum();
        // A stamina of some hundreds.
        #[allow(clippy::cast_possible_truncation, reason = "a few hundred points")]
        let (now, full) = ((start + taken).max(0.0) as f32, full as f32);
        stamina_segments(now, full)
    }
}

/// The full stamina of each vitals row of `tables`, by vitals id: `StaminaBaseMax` times the
/// `CategoryStaminaMod` of its creature type; a level row has its base row's.
fn full_stamina(tables: &Tables) -> HashMap<u32, f64> {
    let mods: HashMap<String, f64> = tables
        .vitals_modifier_data
        .iter()
        .flat_map(|table| &table.rows)
        .map(|row| (row.category_id.to_lowercase(), row.category_stamina_mod))
        .collect();
    let base: HashMap<String, f64> = tables
        .vitals_base_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let factor = row
                .creature_type
                .as_ref()
                .and_then(|kind| mods.get(&kind.to_lowercase()));
            // A stamina of some hundreds.
            #[allow(clippy::cast_precision_loss, reason = "a few hundred points")]
            let max = row.stamina_base_max? as f64;
            Some((
                row.vitals_id.to_lowercase(),
                max * factor.copied().unwrap_or(PLAIN_STAMINA_MOD),
            ))
        })
        .collect();
    let of_level_rows = tables
        .vitals_level_variant_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let max = base.get(&row.base_vitals_id.to_lowercase())?;
            Some((lowercase_crc32(&row.vitals_id), *max))
        });
    base.iter()
        .map(|(id, max)| (lowercase_crc32(id), *max))
        .chain(of_level_rows)
        .collect()
}

fn member(component: u8, state: &MemberState) -> Result<MemberEntry, MobPrefabsError> {
    Ok(MemberEntry {
        component: u64::from(component),
        class: state.type_index(),
        body: hex::encode(state.body()?),
    })
}

/// The first state of `component` of the prefab `creature` of a mob of vitals row `vitals_name`
/// with `segments` stamina segments (module doc); `None` for a class whose first state is the
/// sim's.
fn first_state(
    creature: &CreatureSlice<'_>,
    vitals_name: &str,
    component: &ReplicatedComponent<'_>,
    segments: u8,
    rules: &Rules,
) -> Option<MemberState> {
    let slice = &creature.slice;
    match component.class {
        ALC if slice.place == SlicePlace::Alc(component.index) => {
            Some(MemberState::Alc(AlcState::mob_at_rest(Some(segments))))
        }
        PAPERDOLL => Some(MemberState::Paperdoll(Box::new(paperdoll_first(
            &visible_items(slice, &rules.kits).0,
        )))),
        BOSS_PHASE => Some(MemberState::Recorded {
            class: BOSS_PHASE_TYPE_INDEX,
            body: FIRST_BOSS_PHASE.to_vec(),
        }),
        TEMPORARY_AFFILIATION => affiliations(component).or_else(|| {
            let side = measured_side(&creature.path, vitals_name)?;
            Some(temporary_affiliations(side.affiliations()))
        }),
        MARKER => measured_marker(&creature.path).map(marker),
        VARIATION_DATA_TYPE if slice.stands() => variation(component, &rules.variants),
        // The interact on an entity that starts inactive sends none (Observed: the `GatherBound`
        // entity of a boar has `IsRuntimeActive` 0, and no retail animal card has the state).
        INTERACT if !component.active => None,
        TURRET => Some(MemberState::Turret(resting_turret(NO_YAW))),
        _ => rest_state(component),
    }
}

/// The affiliations that `component` gives its entity; `None` for none.
fn affiliations(component: &ReplicatedComponent<'_>) -> Option<MemberState> {
    let groups: Vec<(u32, u32)> = component
        .field(AFFILIATIONS_FIELD)?
        .children
        .iter()
        .filter_map(|pair| {
            let group = pair.child(lowercase_crc32(GROUP_NAME_FIELD))?;
            let kind = pair.child(lowercase_crc32(GROUP_KIND_FIELD))?;
            Some((
                lowercase_crc32(group.as_string().ok()?),
                kind.as_u32().ok()?,
            ))
        })
        .collect();
    (!groups.is_empty()).then(|| temporary_affiliations(groups))
}

/// The death members of `slice`: each delayed event of its [`ON_DEATH_ENTITY`] starts with its
/// delay.
fn death_members(slice: &PrefabSlice<'_>) -> Result<Vec<MemberEntry>, MobPrefabsError> {
    slice
        .components
        .iter()
        .filter(|component| component.class == DELAYED_EVENT && component.entity == ON_DEATH_ENTITY)
        .map(|component| {
            member(
                component.index,
                &MemberState::DelayedEvent(DelayedEventState {
                    total_delay_s: component.float("m_timeDelaySeconds"),
                    completed: None,
                }),
            )
        })
        .collect()
}

/// The drawn members of `slice`: its paperdoll's draw of a main-hand weapon right after the card.
fn drawn_members(
    slice: &PrefabSlice<'_>,
    kits: &StarterKits,
) -> Result<Vec<MemberEntry>, MobPrefabsError> {
    let drawn = paperdoll_drawn(&visible_items(slice, kits).0);
    slice
        .component_of(PAPERDOLL)
        .zip(drawn)
        .map(|(component, drawn)| member(component, &MemberState::Paperdoll(Box::new(drawn))))
        .into_iter()
        .collect()
}

/// The visible paperdoll items of `slice` (slot, client item index), lowest slot first, and the
/// item ids without an item row, shown as index [`NO_ITEM_INDEX`]. Observed: the 3,621 retail
/// first paperdolls show items of slots 9, 21 and 24 to 29 only, while 170 creature slices of
/// the captured kinds hold items in [`HIDDEN_SLOTS`] (`Arrow_AI`, `Spell_Ball`, `ShotT2`,
/// `AI_Swamp_Archer_Trap`); the `Damned_Axeman` slices name the off-hand item `None`, and
/// retail shows that slot with item index 0.
fn visible_items(slice: &PrefabSlice<'_>, kits: &StarterKits) -> (Vec<PaperdollItem>, Vec<String>) {
    let mut visible = Vec::new();
    let mut unindexed = Vec::new();
    for (slot, item) in &slice.paperdoll_items {
        if HIDDEN_SLOTS.contains(slot) {
            continue;
        }
        let index = kits.item(item).map_or_else(
            || {
                unindexed.push(item.clone());
                NO_ITEM_INDEX
            },
            |kit| kit.item_index,
        );
        visible.push((*slot, index));
    }
    (visible, unindexed)
}

/// Whether `items` hold a main-hand weapon, and an off-hand item; a slot of item index
/// [`NO_ITEM_INDEX`] holds none (Observed: the `Damned_Axeman` kinds, off hand `None`, draw as
/// a main hand only on 928 of 928 retail draws).
fn hands(items: &[PaperdollItem]) -> (bool, bool) {
    let holds = |hand: u32| {
        items
            .iter()
            .any(|(slot, index)| *slot == hand && *index != NO_ITEM_INDEX)
    };
    (holds(MAIN_HAND_OPTION_1), holds(OFF_HAND_OPTION_1))
}

/// The first paperdoll of a fresh creature holding `items` (slot, client item index): its items
/// visible; with a main-hand weapon both hands sheathed and active (Observed: 550 retail kinds
/// with the main hand only and 172 with both hands, the off-hand bit set in both cases), else
/// its other items active and none sheathed (a mouth weapon: 685 kinds).
fn paperdoll_first(items: &[PaperdollItem]) -> PaperdollState {
    let (main_hand, _) = hands(items);
    let slots: Vec<u32> = items.iter().map(|(slot, _)| *slot).collect();
    let (sheathed, active) = if main_hand {
        let both = SlotBits::of([MAIN_HAND_OPTION_1, OFF_HAND_OPTION_1]);
        (both, both)
    } else {
        (SlotBits::default(), SlotBits::of(slots.iter().copied()))
    };
    PaperdollState {
        owner: None,
        public: Some(PaperdollPublic {
            sheathed: Some(sheathed),
            attached: Some(SlotBits::default()),
            active: Some(active),
            visible_slots: Some(ReplicatedList::Full(FullList {
                version: Some(FRESH_LIST_VERSION),
                elements: slots,
            })),
            visuals: Some(ReplicatedList::Full(FullList {
                version: Some(FRESH_LIST_VERSION),
                elements: items
                    .iter()
                    .map(|(_, index)| ItemVisual::of(*index))
                    .collect(),
            })),
            loadout_swaps: None,
        }),
    }
}

/// The paperdoll change that draws the main-hand weapon of a creature holding `items` right
/// after its card: the main hand attached and the off hand still sheathed, or both attached when
/// it holds an off-hand item (Observed: 1,169 and 331 retail draws); `None` without a main-hand
/// weapon (a mouth weapon is never sheathed).
fn paperdoll_drawn(items: &[PaperdollItem]) -> Option<PaperdollState> {
    let (main_hand, off_hand) = hands(items);
    if !main_hand {
        return None;
    }
    let (sheathed, attached) = if off_hand {
        (
            SlotBits::default(),
            SlotBits::of([MAIN_HAND_OPTION_1, OFF_HAND_OPTION_1]),
        )
    } else {
        (
            SlotBits::of([OFF_HAND_OPTION_1]),
            SlotBits::of([MAIN_HAND_OPTION_1]),
        )
    };
    Some(PaperdollState {
        owner: None,
        public: Some(PaperdollPublic {
            sheathed: Some(sheathed),
            attached: Some(attached),
            active: None,
            visible_slots: None,
            visuals: None,
            loadout_swaps: None,
        }),
    })
}

/// How a slice shows a vitals row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct RowUse {
    /// The slice names the row itself.
    own: bool,
    /// The point spawners that spawn the slice with the row.
    spawners: u32,
}

/// The prefab of `creature` as vitals row `vitals_name`, which it shows as `row`.
fn slice_entry(
    creature: &CreatureSlice<'_>,
    vitals_name: &str,
    row: RowUse,
    rules: &Rules,
) -> Result<PrefabEntry, MobPrefabsError> {
    let slice = &creature.slice;
    let vitals_id = lowercase_crc32(vitals_name);
    let (alc_component, position_component) = match slice.place {
        SlicePlace::Alc(index) => (Some(u64::from(index)), None),
        SlicePlace::Position(index) => (None, Some(u64::from(index))),
    };
    let segments = rules.segments(vitals_id, slice.stamina.as_ref());
    let object =
        slice.stands() && (!slice.has_damage_receiver() || is_measured_object(&creature.path));
    let first_members = slice
        .components
        .iter()
        .filter_map(|component| {
            let state = match component.class {
                VITALS if component.index == slice.vitals_component && object => rules
                    .object_vitals
                    .get(&vitals_name.to_lowercase())
                    .cloned()
                    .map(MemberState::Vitals),
                VITALS => None,
                _ => first_state(creature, vitals_name, component, segments, rules),
            }?;
            Some(member(component.index, &state))
        })
        .collect::<Result<_, _>>()?;
    Ok(PrefabEntry {
        vitals_id,
        vitals_name: vitals_name.to_owned(),
        asset: hex::encode(creature.asset),
        sub_id: creature.sub_id,
        alc_component,
        position_component,
        vitals_component: u64::from(slice.vitals_component),
        effects_component: slice.component_of(STATUS_EFFECTS).map(u64::from),
        stats_component: slice.component_of(STAT_MULTIPLIERS).map(u64::from),
        look_component: slice.component_of(LOOK_TARGETING).map(u64::from),
        first_members,
        death_members: death_members(slice)?,
        drawn_members: drawn_members(slice, &rules.kits)?,
        own_row: row.own,
        spawners: row.spawners,
        object,
        measured_look: is_measured_look(vitals_name, &creature.path),
        body_s: creature.body.after_death_s(object),
        skinned_body_s: creature.body.skinned_s,
    })
}

/// The vitals rows of each creature slice: its own row, and each row whose point spawners spawn
/// it (`spawned`, by asset: [`SpawnerSlices::every_row`]). Two texts of one row are one.
fn vitals_rows<'a>(
    creature: &'a CreatureSlice<'_>,
    spawned: &'a HashMap<AssetId, BTreeMap<String, u32>>,
) -> Vec<(&'a str, RowUse)> {
    let own = [(creature.slice.vitals_row, None)];
    let of_spawners = spawned
        .get(&creature.asset)
        .into_iter()
        .flatten()
        .map(|(row, spawners)| (row.as_str(), Some(*spawners)));
    let mut rows: BTreeMap<u32, (&str, RowUse)> = BTreeMap::new();
    for (row, spawners) in own.into_iter().chain(of_spawners) {
        let (_, row_use) = rows
            .entry(lowercase_crc32(row))
            .or_insert((row, RowUse::default()));
        row_use.own |= spawners.is_none();
        row_use.spawners += spawners.unwrap_or_default();
    }
    rows.into_values().collect()
}

/// What `mob-prefabs` made.
#[derive(Debug, Clone, Default)]
pub struct MobPrefabsReport {
    /// Dynamic slices read.
    pub slices_read: usize,
    /// Creature slices: a vitals component that names a row and a place component.
    pub creature_slices: usize,
    /// The prefabs.
    pub entries: usize,
    /// Their vitals ids.
    pub vitals_ids: usize,
    /// The prefabs of minion rows alone.
    pub minions: usize,
    /// Creature slices without an asset in the catalog: their card could name none.
    pub uncatalogued: Vec<String>,
    /// Visible paperdoll items without an item row, shown as index [`NO_ITEM_INDEX`].
    pub unindexed_items: BTreeSet<String>,
    /// The creature slices whose body goes, or stays, by each rule.
    pub bodies: BTreeMap<BodyRule, usize>,
}

/// The vitals id and the asset of `entry`.
fn key_of(entry: &PrefabEntry) -> (u32, String) {
    (entry.vitals_id, entry.asset.clone())
}

/// The entities of the creature slice `path`, whose root element is `root`.
fn script_of(path: &str, root: &Element) -> Result<SliceScript, MobPrefabsError> {
    slice_script(root).map_err(|source| MobPrefabsError::Script {
        path: path.to_owned(),
        source,
    })
}

/// The prefabs of the minion rows of the creatures of `entries` ([`minion_rows`]) that `entries`
/// lacks; `assets` names the asset of each slice path.
fn minion_entries(
    source: &GameSource,
    tables: &Tables,
    assets: &HashMap<String, (AssetId, u32)>,
    rules: &Rules,
    timelines: &mut SliceTimelines<'_>,
    entries: &[PrefabEntry],
) -> Result<Vec<PrefabEntry>, ToolError> {
    let known: HashSet<(u32, String)> = entries.iter().map(key_of).collect();
    let by_name: HashMap<String, BTreeSet<u32>> =
        entries.iter().fold(HashMap::new(), |mut rows, entry| {
            rows.entry(entry.asset.clone())
                .or_default()
                .insert(entry.vitals_id);
            rows
        });
    let mut paths = HashMap::new();
    let mut casters = HashMap::new();
    for (path, (asset, _)) in assets {
        paths.insert(path.clone(), *asset);
        if let Some(rows) = by_name.get(&hex::encode(asset)) {
            casters.insert(*asset, rows.clone());
        }
    }
    let rows = minion_rows(source, tables, &casters, &paths)?;
    let summoned: HashSet<String> = paths
        .into_iter()
        .filter(|(_, asset)| rows.contains_key(asset))
        .map(|(path, _)| path)
        .collect();
    let mut minions = Vec::new();
    for (path, bytes) in read_entries(source, &summoned)? {
        let (Some(root), Some(&(asset, sub_id))) = (object_root(&bytes), assets.get(&path)) else {
            continue;
        };
        let Some(slice) = PrefabSlice::of(&root) else {
            continue;
        };
        let creature = creature_slice(&path, &root, (asset, sub_id), slice, timelines)?;
        for row in rows.get(&asset).into_iter().flatten() {
            if !known.contains(&(lowercase_crc32(row), hex::encode(asset))) {
                minions.push(slice_entry(&creature, row, RowUse::default(), rules)?);
            }
        }
    }
    Ok(minions)
}

/// Checks that `entries` hold each measured fact of [`nw_content::measured::prefabs`]; `assets`
/// names the asset of each slice path.
///
/// # Errors
///
/// Returns [`MobPrefabsError::Measured`] with the facts whose slice is not in the paks or has no
/// prefab, whose prefab lacks the measured state, or whose look is an object.
fn check_facts(
    entries: &[PrefabEntry],
    assets: &HashMap<String, (AssetId, u32)>,
) -> Result<(), MobPrefabsError> {
    let mut by_asset: HashMap<&str, Vec<&PrefabEntry>> = HashMap::new();
    for entry in entries {
        by_asset.entry(&entry.asset).or_default().push(entry);
    }
    let of_slice = |slice: &str| -> &[&PrefabEntry] {
        assets
            .get(slice)
            .and_then(|(asset, _)| by_asset.get(hex::encode(asset).as_str()))
            .map_or(&[], Vec::as_slice)
    };
    let of_row = |slice: &str, row: &str| {
        let vitals_id = lowercase_crc32(row);
        of_slice(slice)
            .iter()
            .copied()
            .find(|entry| entry.vitals_id == vitals_id)
    };
    let sends = |entry: &PrefabEntry, class: u64| {
        entry
            .first_members
            .iter()
            .any(|member| member.class == class)
    };
    let mut unmet: Vec<String> = Vec::new();
    unmet.extend(
        TREE_SUMMONS
            .iter()
            .flat_map(|(caster, summoned)| [*caster, *summoned])
            .filter(|slice| of_slice(slice).is_empty())
            .map(str::to_owned),
    );
    unmet.extend(
        MEASURED_OBJECTS
            .iter()
            .filter(|slice| !of_slice(slice).iter().any(|entry| entry.object))
            .map(|slice| (*slice).to_owned()),
    );
    unmet.extend(
        MEASURED_SIDES
            .iter()
            .filter(|side| {
                let entry = match side.vitals {
                    Some(row) => of_row(side.slice, row),
                    None => of_slice(side.slice).first().copied(),
                };
                !entry.is_some_and(|entry| sends(entry, TEMPORARY_AFFILIATION_TYPE_INDEX))
            })
            .map(|side| side.slice.to_owned()),
    );
    unmet.extend(
        MEASURED_MARKERS
            .iter()
            .filter(|(slice, _)| {
                !of_slice(slice)
                    .iter()
                    .any(|entry| sends(entry, MARKER_TYPE_INDEX))
            })
            .map(|(slice, _)| (*slice).to_owned()),
    );
    unmet.extend(
        MEASURED_LOOKS
            .iter()
            .filter(|(row, slice)| of_row(slice, row).is_none_or(|entry| entry.object))
            .map(|(row, slice)| format!("{row} as {slice}")),
    );
    if unmet.is_empty() {
        Ok(())
    } else {
        Err(MobPrefabsError::Measured(unmet))
    }
}

/// The prefabs of the creature slices of `source`, by vitals id and asset, and what was read.
/// `tables` gives the item indexes and the stamina.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read or a state cannot be written.
fn mob_prefabs(
    source: &GameSource,
    index: &PakIndex,
    tables: &Tables,
) -> Result<(Vec<PrefabEntry>, MobPrefabsReport), ToolError> {
    let mut assets = HashMap::new();
    source.for_each_entry(
        |path| path == ASSET_CATALOG_ENTRY,
        |_, bytes| {
            assets = slice_assets_in(&bytes, SLICE_FOLDER).map_err(MobPrefabsError::from)?;
            Ok::<(), ToolError>(())
        },
    )?;
    let spawned = SpawnerSlices::read(source)?.every_row();
    let rules = Rules::of(tables)?;
    let mut timelines = SliceTimelines::new(PakSlices::new(index));
    let mut report = MobPrefabsReport::default();
    let mut entries = Vec::new();
    report.slices_read = source.for_each_entry(
        |path| path.starts_with(SLICE_FOLDER) && path.ends_with(DYNAMIC_SLICE_SUFFIX),
        |path, bytes| {
            let Some(root) = object_root(&bytes) else {
                return Ok::<(), ToolError>(());
            };
            let Some(slice) = PrefabSlice::of(&root) else {
                return Ok(());
            };
            report.creature_slices += 1;
            let Some(&(asset, sub_id)) = assets.get(path) else {
                report.uncatalogued.push(path.to_owned());
                return Ok(());
            };
            report
                .unindexed_items
                .extend(visible_items(&slice, &rules.kits).1);
            let creature = creature_slice(path, &root, (asset, sub_id), slice, &mut timelines)?;
            *report.bodies.entry(creature.body.rule).or_default() += 1;
            for (row, row_use) in vitals_rows(&creature, &spawned) {
                entries.push(slice_entry(&creature, row, row_use, &rules)?);
            }
            Ok(())
        },
    )?;
    // A minion can summon minions of its own: the briar reindeer its turrets, a turret its tangle.
    loop {
        let minions = minion_entries(source, tables, &assets, &rules, &mut timelines, &entries)?;
        if minions.is_empty() {
            break;
        }
        report.minions += minions.len();
        entries.extend(minions);
    }
    entries.sort_by_cached_key(key_of);
    entries.dedup_by_key(|entry| key_of(entry));
    check_facts(&entries, &assets)?;
    report.entries = entries.len();
    report.vitals_ids = entries
        .iter()
        .map(|entry| entry.vitals_id)
        .collect::<BTreeSet<_>>()
        .len();
    Ok((entries, report))
}

/// Writes the mob prefab table of `layout` from the creature slices of `source`; `tables` gives
/// the item indexes and the stamina.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read or the table cannot be written.
pub fn build_mob_prefabs(
    source: &GameSource,
    index: &PakIndex,
    tables: &Tables,
    layout: &ContentLayout,
) -> Result<MobPrefabsReport, ToolError> {
    let (entries, report) = mob_prefabs(source, index, tables)?;
    let path = layout.file(MOB_PREFABS);
    let text = serde_json::to_vec_pretty(&entries).map_err(MobPrefabsError::from)?;
    write_atomic(&path, &text).map_err(|source| MobPrefabsError::Io { path, source })?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use nw_messages::ALC_TYPE_INDEX;
    use nw_world::prefab_slices::{DAMAGE_RECEIVER, POSITION};

    use super::*;
    use crate::slice_states::tests::{component, slice_of};
    use nw_world::travel_slices::ENTITY;

    /// Retail first paperdolls: a grey wolf (`Wolf_Teeth` in the mouth slot) and a priest with a
    /// main-hand weapon only.
    const WOLF_PAPERDOLL: &str = "041f0000000000000000000000000000000020000000000001020100000015000102017c000000000000000000";
    const PRIEST_PAPERDOLL: &str = "041f00000009000000000000000000000000000900000000010201000000180001020125000000000000000000";
    /// Retail draws: the main hand only and both hands.
    const DRAW_MAIN_HAND: &str = "04030000000800000000000001000000";
    const DRAW_BOTH_HANDS: &str = "04030000000000000000000009000000";
    const MOUTH_SLOT: u32 = 21;
    /// The vitals row field of a vitals component.
    const VITALS_ROW: u32 = 0x9304_da38;
    const ROW: &str = "Boar_20";
    const ROW_OF_SPAWNERS: &str = "Boar_21";
    const ASSET: AssetId = [7; 16];
    const SLICE: &str = "slices/characters/test_boar.dynamicslice";

    fn encoded(state: PaperdollState) -> String {
        hex::encode(
            MemberState::Paperdoll(Box::new(state))
                .body()
                .expect("body"),
        )
    }

    /// The visible items of a retail first paperdoll body.
    fn items_of(body: &str) -> Vec<PaperdollItem> {
        let body = hex::decode(body).expect("hex");
        let Ok(MemberState::Paperdoll(state)) =
            MemberState::decode(nw_messages::PAPERDOLL_TYPE_INDEX, &body)
        else {
            panic!("a paperdoll");
        };
        let public = state.public.expect("public");
        let (Some(ReplicatedList::Full(slots)), Some(ReplicatedList::Full(visuals))) =
            (public.visible_slots, public.visuals)
        else {
            panic!("full lists");
        };
        slots
            .elements
            .into_iter()
            .zip(visuals.elements.iter().map(|visual| visual.item_index))
            .collect()
    }

    #[test]
    fn a_fresh_paperdoll_is_the_retail_first_one() {
        let wolf = items_of(WOLF_PAPERDOLL);
        assert_eq!(wolf.first().map(|(slot, _)| *slot), Some(MOUTH_SLOT));
        assert_eq!(encoded(paperdoll_first(&wolf)), WOLF_PAPERDOLL);
        assert_eq!(
            paperdoll_drawn(&wolf),
            None,
            "a mouth weapon is never drawn"
        );
        let priest = items_of(PRIEST_PAPERDOLL);
        assert_eq!(encoded(paperdoll_first(&priest)), PRIEST_PAPERDOLL);
    }

    #[test]
    fn a_main_hand_weapon_is_drawn_as_on_retail() {
        let main_hand = [(MAIN_HAND_OPTION_1, 1)];
        assert_eq!(
            paperdoll_drawn(&main_hand).map(encoded).as_deref(),
            Some(DRAW_MAIN_HAND)
        );
        let both = [(MAIN_HAND_OPTION_1, 1), (OFF_HAND_OPTION_1, 2)];
        assert_eq!(
            paperdoll_drawn(&both).map(encoded).as_deref(),
            Some(DRAW_BOTH_HANDS)
        );
    }

    fn value(name: &str, bytes: &[u8]) -> Element {
        Element::with_value(lowercase_crc32(name), bytes.to_vec())
    }

    fn named(name: &str, children: Vec<Element>) -> Element {
        Element::with_children(lowercase_crc32(name), children)
    }

    /// A slice of a creature with the place component `place` and the components `others`, and
    /// a delayed event of 2 s on its death entity.
    fn creature(place: [u8; 16], others: Vec<Element>) -> Element {
        const DELAY_S: f32 = 2.0;
        let mut components = vec![
            component(place, 1, Vec::new()),
            component(
                VITALS,
                2,
                vec![Element::with_value(VITALS_ROW, ROW.as_bytes().to_vec())],
            ),
        ];
        components.extend(others);
        let delay = component(
            DELAYED_EVENT,
            3,
            vec![value("m_timeDelaySeconds", &DELAY_S.to_be_bytes())],
        );
        let mut root = slice_of(vec![(1, true, components), (2, true, vec![delay])]);
        let mut last = &mut root;
        while last.type_id != ENTITY {
            last = last.children.last_mut().expect("an entity");
        }
        for field in &mut last.children {
            if field.name_crc == Some(lowercase_crc32("Name")) {
                field.value = ON_DEATH_ENTITY.as_bytes().to_vec();
            }
        }
        root
    }

    /// The health of the test objects.
    const OBJECT_HEALTH: u32 = 77;

    fn entry(root: &Element, row: RowUse) -> PrefabEntry {
        entry_at(SLICE, root, row)
    }

    /// The prefab of the slice at `path` as [`ROW`].
    fn entry_at(path: &str, root: &Element, row: RowUse) -> PrefabEntry {
        let creature = CreatureSlice {
            path: path.to_owned(),
            asset: ASSET,
            sub_id: nw_formats::asset_catalog::SLICE_SUB_ID,
            slice: PrefabSlice::of(root).expect("a creature"),
            body: BodyTimes::default(),
        };
        slice_entry(&creature, ROW, row, &rules()).expect("entry")
    }

    fn rules() -> Rules {
        Rules {
            object_vitals: HashMap::from([(
                ROW.to_lowercase(),
                VitalsState::creature_health(OBJECT_HEALTH),
            )]),
            variants: VariationRows::from_tables(&Tables::default()),
            kits: StarterKits::default(),
            stamina: HashMap::from([(lowercase_crc32(ROW), 100.0)]),
            stamina_effects: HashMap::from([("tired".to_owned(), -50.0)]),
        }
    }

    fn body(members: &[MemberEntry], class: u64) -> Option<&str> {
        members
            .iter()
            .find(|member| member.class == class)
            .map(|member| member.body.as_str())
    }

    #[test]
    fn a_slice_gives_its_first_and_death_states() {
        const BLOCK_ALIAS: u32 = 0x20;
        let pair = |group: &str, kind: u32| {
            named(
                "element",
                vec![
                    value(GROUP_NAME_FIELD, group.as_bytes()),
                    value(GROUP_KIND_FIELD, &kind.to_be_bytes()),
                ],
            )
        };
        let root = creature(
            ALC,
            vec![
                component(
                    DAMAGE_RECEIVER,
                    4,
                    vec![value("m_blockWeaponSlotAlias", &BLOCK_ALIAS.to_be_bytes())],
                ),
                component(BOSS_PHASE, 5, Vec::new()),
                component(
                    TEMPORARY_AFFILIATION,
                    6,
                    vec![named(AFFILIATIONS_FIELD, vec![pair("bossgroup", 3)])],
                ),
                component(STATUS_EFFECTS, 7, Vec::new()),
                component([0xee; 16], 8, Vec::new()),
                component(LOOK_TARGETING, 9, Vec::new()),
                component(STAT_MULTIPLIERS, 10, Vec::new()),
            ],
        );
        let entry = entry(&root, RowUse::default());
        let classes: Vec<u64> = entry
            .first_members
            .iter()
            .map(|member| member.class)
            .collect();
        assert_eq!(classes, [ALC_TYPE_INDEX, 3139, 1528, 403, 3563]);
        assert_eq!(body(&entry.first_members, 1528), Some("01030000000020"));
        assert_eq!(body(&entry.first_members, 3139), Some("0103000000"));
        assert_eq!(body(&entry.first_members, 403), Some("01030000000001"));
        assert_eq!(
            body(&entry.first_members, 3563),
            Some("0101000102016683099a00000003")
        );
        assert_eq!(body(&entry.death_members, 3139), Some("01014000"));
        assert_eq!(entry.effects_component, Some(7));
        assert_eq!(entry.stats_component, Some(10));
        assert_eq!(entry.look_component, Some(9));
        assert!(entry.drawn_members.is_empty() && !entry.object);
    }

    #[test]
    fn a_standing_slice_without_a_damage_receiver_is_an_object() {
        let object = entry(&creature(POSITION, Vec::new()), RowUse::default());
        assert!(object.object);
        let health = VitalsState::creature_health(OBJECT_HEALTH);
        assert_eq!(
            body(&object.first_members, nw_messages::VITALS_TYPE_INDEX),
            Some(hex::encode(MemberState::Vitals(health).body().expect("body")).as_str()),
            "the vitals of its row"
        );
        assert_eq!(
            (object.alc_component, object.position_component),
            (None, Some(1))
        );
        let totem = creature(POSITION, vec![component(DAMAGE_RECEIVER, 4, Vec::new())]);
        assert!(!entry(&totem, RowUse::default()).object);
    }

    #[test]
    fn a_measured_object_is_one_though_it_has_a_damage_receiver() {
        let trap = creature(POSITION, vec![component(DAMAGE_RECEIVER, 4, Vec::new())]);
        let object = entry_at(MEASURED_OBJECTS[0], &trap, RowUse::default());
        assert!(object.object);
        assert!(body(&object.first_members, nw_messages::VITALS_TYPE_INDEX).is_some());
        let moves = creature(ALC, vec![component(DAMAGE_RECEIVER, 4, Vec::new())]);
        assert!(!entry_at(MEASURED_OBJECTS[0], &moves, RowUse::default()).object);
    }

    #[test]
    fn a_boss_has_the_side_of_its_area_and_its_marker() {
        let boss = creature(
            ALC,
            vec![
                component(TEMPORARY_AFFILIATION, 6, Vec::new()),
                component(MARKER, 7, Vec::new()),
            ],
        );
        let side = MEASURED_SIDES
            .iter()
            .find(|side| side.vitals.is_none())
            .expect("a side of every row");
        let of_side = entry_at(side.slice, &boss, RowUse::default());
        assert_eq!(
            body(&of_side.first_members, TEMPORARY_AFFILIATION_TYPE_INDEX),
            Some("0101000102026683099a0000000392ff64ed00000004")
        );
        for (slice, shows) in MEASURED_MARKERS {
            let marked = entry_at(slice, &boss, RowUse::default());
            assert_eq!(
                body(&marked.first_members, MARKER_TYPE_INDEX),
                Some(if *shows { "010101" } else { "010100" })
            );
        }
        let plain = entry(&boss, RowUse::default());
        assert_eq!(
            (
                body(&plain.first_members, TEMPORARY_AFFILIATION_TYPE_INDEX),
                body(&plain.first_members, MARKER_TYPE_INDEX)
            ),
            (None, None),
            "a slice not measured sends neither"
        );
    }

    /// Prefabs that bear out every measured fact, and the asset of each of their slices.
    fn measured_entries() -> (Vec<PrefabEntry>, HashMap<String, (AssetId, u32)>) {
        let boss = creature(
            ALC,
            vec![
                component(TEMPORARY_AFFILIATION, 6, Vec::new()),
                component(MARKER, 7, Vec::new()),
            ],
        );
        let trap = creature(POSITION, Vec::new());
        let rows = TREE_SUMMONS
            .iter()
            .flat_map(|(caster, summoned)| [(*caster, ROW), (*summoned, ROW)])
            .chain(MEASURED_OBJECTS.iter().map(|slice| (*slice, ROW)))
            .chain(
                MEASURED_SIDES
                    .iter()
                    .map(|side| (side.slice, side.vitals.unwrap_or(ROW))),
            )
            .chain(MEASURED_MARKERS.iter().map(|(slice, _)| (*slice, ROW)))
            .chain(MEASURED_LOOKS.iter().map(|(row, slice)| (*slice, *row)));
        let mut assets: HashMap<String, (AssetId, u32)> = HashMap::new();
        let entries = rows
            .map(|(path, row)| {
                let number = u128::try_from(assets.len()).expect("a few slices");
                let (asset, sub_id) = *assets.entry(path.to_owned()).or_insert((
                    number.to_be_bytes(),
                    nw_formats::asset_catalog::SLICE_SUB_ID,
                ));
                let root = if is_measured_object(path) {
                    &trap
                } else {
                    &boss
                };
                let creature = CreatureSlice {
                    path: path.to_owned(),
                    asset,
                    sub_id,
                    slice: PrefabSlice::of(root).expect("a creature"),
                    body: BodyTimes::default(),
                };
                slice_entry(&creature, row, RowUse::default(), &rules()).expect("entry")
            })
            .collect();
        (entries, assets)
    }

    #[test]
    fn every_measured_fact_needs_its_prefab() {
        let (entries, assets) = measured_entries();
        check_facts(&entries, &assets).expect("every fact has its prefab");
        let slices = TREE_SUMMONS
            .iter()
            .flat_map(|(caster, summoned)| [*caster, *summoned])
            .chain(MEASURED_OBJECTS.iter().copied())
            .chain(MEASURED_SIDES.iter().map(|side| side.slice))
            .chain(MEASURED_MARKERS.iter().map(|(slice, _)| *slice))
            .chain(MEASURED_LOOKS.iter().map(|(_, slice)| *slice));
        for slice in slices {
            let mut without = assets.clone();
            without.remove(slice);
            let Err(MobPrefabsError::Measured(unmet)) = check_facts(&entries, &without) else {
                panic!("{slice} is not in the paks");
            };
            assert!(unmet.iter().any(|fact| fact.contains(slice)), "{unmet:?}");
        }
    }

    #[test]
    fn a_slice_shows_its_own_row_and_each_row_its_spawners_name() {
        let root = creature(ALC, Vec::new());
        let creature = CreatureSlice {
            path: SLICE.to_owned(),
            asset: ASSET,
            sub_id: nw_formats::asset_catalog::SLICE_SUB_ID,
            slice: PrefabSlice::of(&root).expect("a creature"),
            body: BodyTimes::default(),
        };
        let spawned = HashMap::from([(
            ASSET,
            BTreeMap::from([(ROW.to_lowercase(), 1), (ROW_OF_SPAWNERS.to_owned(), 2)]),
        )]);
        let mut rows = vitals_rows(&creature, &spawned);
        rows.sort_unstable_by_key(|(row, _)| *row);
        let of = |own, spawners| RowUse { own, spawners };
        assert_eq!(rows, [(ROW, of(true, 1)), (ROW_OF_SPAWNERS, of(false, 2))]);
    }

    #[test]
    fn a_new_mob_has_the_stamina_of_its_row_less_its_start_effects() {
        let rules = rules();
        let stamina = SliceStamina {
            max: 50.0,
            of_row: true,
            start: None,
            effects: Vec::new(),
        };
        let row = lowercase_crc32(ROW);
        let segments = |stamina: &SliceStamina<'_>| rules.segments(row, Some(stamina));
        assert_eq!(rules.segments(row, None), 0);
        assert_eq!(segments(&stamina), 20);
        let tired = SliceStamina {
            effects: vec!["Tired"],
            ..stamina.clone()
        };
        assert_eq!(segments(&tired), 10);
        let of_slice = SliceStamina {
            of_row: false,
            ..stamina.clone()
        };
        assert_eq!(segments(&of_slice), 10);
        let started = SliceStamina {
            start: Some(25.0),
            ..stamina.clone()
        };
        assert_eq!(segments(&started), 5);
        assert_eq!(
            rules.segments(lowercase_crc32(ROW_OF_SPAWNERS), Some(&stamina)),
            10,
            "a row without stamina has the slice's"
        );
    }
}
