// SPDX-License-Identifier: AGPL-3.0-or-later
//! The slice part of `mob-prefabs`: a prefab for each kind of each creature slice of the paks
//! that no retail prefab shows ([`nw_world::prefab_slices`]), so that each kind a server can
//! spawn has a look. Before 2026-12-20 such a kind had no prefab, its card named an asset the
//! client cannot find, and the client showed nothing (on the open world and the game mode levels,
//! 223,282 spawns of 288 kinds).
//!
//! A slice prefab is keyed by the vitals row its vitals component names and by each vitals id
//! whose point spawners spawn the slice, alone or as an entry of an alias
//! ([`SpawnerSlices::every_row`]); a key a capture showed keeps the retail prefab, and so does a
//! row of a captured slice that the sim already shows with that slice's retail prefab
//! ([`SpawnerSlices::by_vitals`]). Its card names the slice's asset in the asset catalog. Its
//! members are the slice's replicated components at their `m_replicationIndex`, with the bodies
//! retail sends for them (Observed on the capture-made table of 2026-12-20; [`check`] compares
//! every captured kind):
//!
//! - the ALC: the most common retail first ALC state of a mob, at the origin and time 0
//!   ([`alc_template`]); the sim writes each mob's place and time over it;
//! - a delayed event: `totalDelayDuration` 0 and not completed (`01 03 0000 00`, 26,126 of
//!   26,740 retail members; the others had already started);
//! - the damage receiver: not blocking and the slice's `blockWeaponSlotAlias`;
//! - the gatherable controller: the slice's `gatherableState`;
//! - `AlignToTerrain` and the projectile spawner: their most common retail body;
//! - the paperdoll: the slice's items by client item index, both hands sheathed (a mouth
//!   weapon active), then drawn right after the card ([`paperdoll_first`], [`paperdoll_drawn`]).
//!
//! The vitals state is the sim's own (`VitalsState::creature`). At death the delayed events of
//! the slice's [`nw_world::prefab_slices::ON_DEATH_ENTITY`] start with their delay. A replicated
//! component of another class sends nothing at spawn: retail sends it only once it holds a state
//! (the status effects on 787 of 3,681 retail kinds that have them), or its first body holds a
//! state that no slice field gives (the timeline, the boss phase, the ownership).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use nw_content::mob_prefabs::SLICE_MADE_SEEN;
use nw_content::starter::StarterKits;
use nw_formats::asset_catalog::{ASSET_CATALOG_ENTRY, slice_assets_in};
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::paperdoll::slot::{MAIN_HAND_OPTION_1, OFF_HAND_OPTION_1};
use nw_messages::player_components::ALIGN_TO_TERRAIN_TYPE_INDEX;
use nw_messages::turrets::PROJECTILE_SPAWNER_TYPE_INDEX;
use nw_messages::{
    ALC_TYPE_INDEX, AlcStamp, AlcState, CardPlace, DAMAGE_RECEIVER_TYPE_INDEX,
    DELAYED_EVENT_TYPE_INDEX, DamageReceiverState, DelayedEventState, FullList,
    GATHERABLE_CONTROLLER_TYPE_INDEX, GatherableControllerState, InputPosition, ItemVisual,
    MemberState, PAPERDOLL_TYPE_INDEX, PaperdollPublic, PaperdollState, ReplicatedList, SlotBits,
};
use nw_world::prefab_slices::{
    ALC, ALIGN_TO_TERRAIN, DAMAGE_RECEIVER, DELAYED_EVENT, GATHERABLE_CONTROLLER, PAPERDOLL,
    PROJECTILE_SPAWNER, PrefabSlice, SliceComponent, SlicePlace, SliceValue,
};

use crate::creature_animations::{AssetId, SpawnerSlices, object_root};
use crate::error::ToolError;
use crate::mob_prefabs::{Behaviour, MemberEntry, MobPrefabsError, PrefabEntry};
use crate::source::GameSource;

/// The pak folder of the slices read.
const SLICE_FOLDER: &str = "slices/";
/// The extension of a dynamic slice in the paks.
const DYNAMIC_SLICE_SUFFIX: &str = ".dynamicslice";
/// `AlignToTerrain`'s retail first body of a creature (819 of 819 members).
const ALIGN_TO_TERRAIN_FIRST: [u8; 3] = [0x01, 0x01, 0x01];
/// The projectile spawner's most common retail first body (74 of 84 members; why the other 10
/// differ is Unknown).
const PROJECTILE_SPAWNER_FIRST: [u8; 5] = [0x01, 0x03, 0xff, 0xff, 0x00];
/// A delayed event that has not started: no delay yet, not completed.
const NOT_STARTED_DELAY_S: f32 = 0.0;
/// The paperdoll slots retail never shows on a creature: its ammunition (12, 13) and its quick
/// slots (14 to 17; [`nw_messages::paperdoll::slot::QUICK_SLOTS`]).
const HIDDEN_SLOTS: std::ops::RangeInclusive<u32> = 12..=17;
/// The client item index of a paperdoll item without an item row.
const NO_ITEM_INDEX: u32 = 0;
/// A visible paperdoll item: its slot and its client item index.
pub type PaperdollItem = (u32, u32);
/// The list version of a fresh creature's paperdoll lists (Observed: the most common version
/// of the visible slots on the retail first paperdolls, 685 of the mouth kinds and 550 of the
/// main-hand kinds).
const FRESH_LIST_VERSION: u64 = 2;

/// A creature slice of the paks: its path, its asset id and what it gives its prefab.
#[derive(Debug, Clone)]
pub struct CreatureSlice {
    /// Its pak path.
    pub path: String,
    /// Its asset GUID in the asset catalog.
    pub asset: AssetId,
    /// The asset's sub id.
    pub sub_id: u32,
    /// What it gives its prefab.
    pub slice: PrefabSlice,
}

/// The creature slices of `source`, by path, and the number of dynamic slices read; a creature
/// slice the asset catalog does not name is listed apart (its card could name no asset).
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read.
pub fn read_creature_slices(
    source: &GameSource,
) -> Result<(Vec<CreatureSlice>, usize, Vec<String>), ToolError> {
    let mut assets = HashMap::new();
    source.for_each_entry(
        |path| path == ASSET_CATALOG_ENTRY,
        |_, bytes| {
            assets = slice_assets_in(&bytes, SLICE_FOLDER).map_err(MobPrefabsError::from)?;
            Ok::<(), ToolError>(())
        },
    )?;
    let mut slices = Vec::new();
    let mut uncatalogued = Vec::new();
    let read = source.for_each_entry(
        |path| path.starts_with(SLICE_FOLDER) && path.ends_with(DYNAMIC_SLICE_SUFFIX),
        |path, bytes| {
            let Some(slice) = object_root(&bytes).as_ref().and_then(PrefabSlice::of) else {
                return Ok::<(), ToolError>(());
            };
            match assets.get(path) {
                Some(&(asset, sub_id)) => slices.push(CreatureSlice {
                    path: path.to_owned(),
                    asset,
                    sub_id,
                    slice,
                }),
                None => uncatalogued.push(path.to_owned()),
            }
            Ok(())
        },
    )?;
    Ok((slices, read, uncatalogued))
}

/// The typical retail first ALC state of a mob among `captured`, at the origin and time 0: the
/// most common set of slot-0 children (the state of a mob already alive), each child with its
/// most common value among the retail states cleared by [`alc_at_origin`] that send it (on a
/// tie, the lowest bytes), so no animation plays; `None` without one. The sim writes each mob's
/// place, time, facing, animation and guard over it.
pub fn alc_template(captured: &[PrefabEntry]) -> Option<Vec<u8>> {
    let states: Vec<AlcState> = captured
        .iter()
        .flat_map(|entry| &entry.first_members)
        .filter(|member| member.class == ALC_TYPE_INDEX)
        .filter_map(|member| {
            match MemberState::decode(ALC_TYPE_INDEX, &hex::decode(&member.body).ok()?) {
                Ok(MemberState::Alc(state)) => Some(state),
                _ => None,
            }
        })
        .collect();
    let child_set = |state: &AlcState| -> Option<Vec<usize>> {
        Some(
            state
                .slot0_children()
                .ok()?
                .into_iter()
                .map(|(child, _)| child)
                .collect(),
        )
    };
    let set = most_common(states.iter().filter_map(child_set))?;
    let cleared: Vec<AlcState> = states.iter().filter_map(alc_at_origin).collect();
    let children: Vec<Vec<(usize, Vec<u8>)>> = cleared
        .iter()
        .filter_map(|state| state.slot0_children().ok())
        .collect();
    let values: Vec<(usize, Vec<u8>)> = set
        .iter()
        .filter_map(|child| {
            let value = most_common(children.iter().flat_map(|values| {
                values
                    .iter()
                    .filter(|(own, _)| own == child)
                    .map(|(_, value)| value.clone())
            }))?;
            Some((*child, value))
        })
        .collect();
    let base = cleared
        .iter()
        .find(|state| child_set(state).as_ref() == Some(&set))?;
    Some(base.replacing(&values).bytes)
}

/// The retail first ALC state `state` of a mob as [`AlcState::mob_first`] writes it at the
/// origin and time 0: its own place and time cleared; `None` when it has no place.
fn alc_at_origin(state: &AlcState) -> Option<AlcState> {
    let origin = CardPlace {
        anchor: None,
        at: InputPosition::from_metres(0.0, 0.0, 0.0)?,
    };
    let stamp = AlcStamp {
        id: 0,
        anchor_us: 0,
        offset_ms: 0,
    };
    state.mob_first(stamp, origin, None, None).ok()?
}

/// The visible items (slot, client item index) of the paperdoll body `body`; `None` for a body
/// that is no paperdoll with full lists.
fn paperdoll_items_of(body: &[u8]) -> Option<Vec<PaperdollItem>> {
    let Ok(MemberState::Paperdoll(state)) = MemberState::decode(PAPERDOLL_TYPE_INDEX, body) else {
        return None;
    };
    let public = state.public?;
    let slots = public.visible_slots?;
    let visuals = public.visuals?;
    Some(
        slots
            .full()?
            .elements
            .iter()
            .copied()
            .zip(
                visuals
                    .full()?
                    .elements
                    .iter()
                    .map(|visual| visual.item_index),
            )
            .collect(),
    )
}

/// The value seen most often in `values`; on a tie, the lowest.
fn most_common<T: Ord>(values: impl Iterator<Item = T>) -> Option<T> {
    let mut counts: BTreeMap<T, u32> = BTreeMap::new();
    for value in values {
        *counts.entry(value).or_default() += 1;
    }
    counts
        .into_iter()
        .max_by(|left, right| left.1.cmp(&right.1).then_with(|| right.0.cmp(&left.0)))
        .map(|(value, _)| value)
}

/// What the members of slice prefabs are made with.
pub struct SliceRules<'a> {
    /// The ALC state ([`alc_template`]).
    pub alc_template: &'a [u8],
    /// The client item index of each item.
    pub kits: &'a StarterKits,
}

/// The body of `state`.
fn body(state: &MemberState) -> Result<Vec<u8>, MobPrefabsError> {
    Ok(state.body()?)
}

/// The member of component `component` of class `class` with body `body`.
fn member(component: u8, class: u64, body: &[u8]) -> MemberEntry {
    MemberEntry {
        component: u64::from(component),
        class,
        body: hex::encode(body),
    }
}

/// The first members of `slice`: its replicated components of the classes above, lowest number
/// first; the vitals state is the sim's.
///
/// # Errors
///
/// Returns [`MobPrefabsError`] when a state cannot be written.
pub fn first_members(
    slice: &PrefabSlice,
    rules: &SliceRules,
) -> Result<Vec<MemberEntry>, MobPrefabsError> {
    let mut members = Vec::new();
    for component in &slice.components {
        let SliceComponent {
            index,
            class,
            value,
        } = *component;
        let entry = match (class, value) {
            (ALC, _) if slice.place == SlicePlace::Alc(index) => {
                Some(member(index, ALC_TYPE_INDEX, rules.alc_template))
            }
            (DELAYED_EVENT, _) => Some(member(
                index,
                DELAYED_EVENT_TYPE_INDEX,
                &body(&MemberState::DelayedEvent(DelayedEventState {
                    total_delay_s: Some(NOT_STARTED_DELAY_S),
                    completed: Some(false),
                }))?,
            )),
            (
                DAMAGE_RECEIVER,
                SliceValue::DamageReceiver {
                    block_weapon_slot_alias,
                },
            ) => Some(member(
                index,
                DAMAGE_RECEIVER_TYPE_INDEX,
                &body(&MemberState::DamageReceiver(DamageReceiverState {
                    is_block_active: Some(false),
                    block_weapon_slot_alias: Some(block_weapon_slot_alias),
                    debug_crit_chance: None,
                }))?,
            )),
            (GATHERABLE_CONTROLLER, SliceValue::GatherableController { state }) => Some(member(
                index,
                GATHERABLE_CONTROLLER_TYPE_INDEX,
                &body(&MemberState::GatherableController(
                    GatherableControllerState {
                        gatherable_state: Some(state),
                    },
                ))?,
            )),
            (ALIGN_TO_TERRAIN, _) => Some(member(
                index,
                ALIGN_TO_TERRAIN_TYPE_INDEX,
                &ALIGN_TO_TERRAIN_FIRST,
            )),
            (PROJECTILE_SPAWNER, _) => Some(member(
                index,
                PROJECTILE_SPAWNER_TYPE_INDEX,
                &PROJECTILE_SPAWNER_FIRST,
            )),
            (PAPERDOLL, _) => Some(member(
                index,
                PAPERDOLL_TYPE_INDEX,
                &body(&MemberState::Paperdoll(Box::new(paperdoll_first(
                    &visible_items(slice, rules.kits).0,
                ))))?,
            )),
            _ => None,
        };
        members.extend(entry);
    }
    Ok(members)
}

/// The death members of `slice`: each delayed event of its
/// [`nw_world::prefab_slices::ON_DEATH_ENTITY`] starts with its delay (Observed: `01 01` and the
/// delay as a binary16 on the retail death groups; an event with a short delay was often already
/// completed when retail sent the group, `01 02 01`).
///
/// # Errors
///
/// Returns [`MobPrefabsError`] when a state cannot be written.
pub fn death_members(slice: &PrefabSlice) -> Result<Vec<MemberEntry>, MobPrefabsError> {
    let mut members = Vec::new();
    for component in &slice.components {
        if let SliceValue::DelayedEvent {
            delay_s,
            on_death: true,
        } = component.value
        {
            members.push(member(
                component.index,
                DELAYED_EVENT_TYPE_INDEX,
                &body(&MemberState::DelayedEvent(DelayedEventState {
                    total_delay_s: Some(delay_s),
                    completed: None,
                }))?,
            ));
        }
    }
    Ok(members)
}

/// The drawn members of `slice`: its paperdoll's draw of a main-hand weapon right after the card.
///
/// # Errors
///
/// Returns [`MobPrefabsError`] when a state cannot be written.
pub fn drawn_members(
    slice: &PrefabSlice,
    kits: &StarterKits,
) -> Result<Vec<MemberEntry>, MobPrefabsError> {
    let Some(component) = slice
        .components
        .iter()
        .find(|component| component.class == PAPERDOLL)
    else {
        return Ok(Vec::new());
    };
    let (items, _) = visible_items(slice, kits);
    match paperdoll_drawn(&items) {
        Some(drawn) => Ok(vec![member(
            component.index,
            PAPERDOLL_TYPE_INDEX,
            &body(&MemberState::Paperdoll(Box::new(drawn)))?,
        )]),
        None => Ok(Vec::new()),
    }
}

/// The visible paperdoll items of `slice` (slot, client item index), lowest slot first, and the
/// item ids without an item row, shown as index [`NO_ITEM_INDEX`]. Observed: the 3,621 retail
/// first paperdolls show items of slots 9, 21 and 24 to 29 only, while 170 creature slices of
/// the captured kinds hold items in [`HIDDEN_SLOTS`] (`Arrow_AI`, `Spell_Ball`, `ShotT2`,
/// `AI_Swamp_Archer_Trap`); the `Damned_Axeman` slices name the off-hand item `None`, and
/// retail shows that slot with item index 0.
fn visible_items(slice: &PrefabSlice, kits: &StarterKits) -> (Vec<PaperdollItem>, Vec<String>) {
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
pub fn paperdoll_first(items: &[PaperdollItem]) -> PaperdollState {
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
pub fn paperdoll_drawn(items: &[PaperdollItem]) -> Option<PaperdollState> {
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

/// The prefab of `creature` as vitals row `vitals_name`; `spawned` when that row's point
/// spawners spawn the slice.
///
/// # Errors
///
/// Returns [`MobPrefabsError`] when a state cannot be written.
pub fn slice_entry(
    creature: &CreatureSlice,
    vitals_name: &str,
    spawned: bool,
    rules: &SliceRules,
) -> Result<PrefabEntry, MobPrefabsError> {
    let slice = &creature.slice;
    let (alc_component, position_component) = match slice.place {
        SlicePlace::Alc(index) => (Some(u64::from(index)), None),
        SlicePlace::Position(index) => (None, Some(u64::from(index))),
    };
    Ok(PrefabEntry {
        vitals_id: lowercase_crc32(vitals_name),
        vitals_name: Some(vitals_name.to_owned()),
        asset: hex::encode(creature.asset),
        sub_id: creature.sub_id,
        alc_component,
        position_component,
        vitals_component: u64::from(slice.vitals_component),
        first_members: first_members(slice, rules)?,
        death_members: death_members(slice)?,
        drawn_members: drawn_members(slice, rules.kits)?,
        seen: SLICE_MADE_SEEN,
        behaviour: Behaviour::default(),
        skipped_classes: Vec::new(),
        spawned,
        object: slice.stands() && !slice.has_damage_receiver(),
    })
}

/// The vitals rows of each creature slice: its own row, and each row whose point spawners spawn
/// it (`spawned`, by asset: [`SpawnerSlices::every_row`]), with whether that row's spawners
/// spawn it.
fn vitals_rows<'a>(
    creature: &'a CreatureSlice,
    spawned: &'a HashMap<AssetId, BTreeSet<String>>,
) -> BTreeMap<&'a str, bool> {
    let mut rows = BTreeMap::from([(creature.slice.vitals_row.as_str(), false)]);
    for row in spawned.get(&creature.asset).into_iter().flatten() {
        rows.insert(row.as_str(), true);
    }
    rows
}

/// The kinds retail prefabs already show: each captured key, and each row the sim shows with
/// the retail prefab of a captured slice that its spawners spawn ([`SpawnerSlices::by_vitals`]).
struct RetailKeys {
    keys: HashSet<(u32, AssetId)>,
    assets: HashSet<AssetId>,
    borrowed: HashSet<(u32, AssetId)>,
}

impl RetailKeys {
    fn of(captured: &[PrefabEntry], borrowed: HashSet<(u32, AssetId)>) -> Self {
        let keys: HashSet<(u32, AssetId)> = captured
            .iter()
            .filter_map(|entry| Some((entry.vitals_id, asset_of(&entry.asset)?)))
            .collect();
        Self {
            assets: keys.iter().map(|(_, asset)| *asset).collect(),
            keys,
            borrowed,
        }
    }

    fn shows(&self, vitals_id: u32, asset: AssetId) -> bool {
        self.keys.contains(&(vitals_id, asset))
            || (self.assets.contains(&asset) && self.borrowed.contains(&(vitals_id, asset)))
    }
}

/// The rows of `creature` ([`vitals_rows`]) that retail prefabs do not show, each with whether
/// its spawners spawn the slice.
fn rows_to_make<'a>(
    creature: &'a CreatureSlice,
    spawned: &'a HashMap<AssetId, BTreeSet<String>>,
    retail: &RetailKeys,
) -> Vec<(&'a str, bool)> {
    vitals_rows(creature, spawned)
        .into_iter()
        .filter(|(row, _)| !retail.shows(lowercase_crc32(row), creature.asset))
        .collect()
}

/// The asset of a table row's hex text.
fn asset_of(text: &str) -> Option<AssetId> {
    hex::decode(text).ok()?.try_into().ok()
}

/// What the slice part did.
#[derive(Debug, Clone, Default)]
pub struct SliceReport {
    /// Dynamic slices read.
    pub slices_read: usize,
    /// Creature slices: a vitals component that names a row and a place component.
    pub creature_slices: usize,
    /// Creature slices a capture showed: the kinds a capture showed with them keep the retail
    /// prefab.
    pub captured: usize,
    /// Prefabs made from slices.
    pub entries: usize,
    /// Vitals ids that only slice prefabs show.
    pub new_vitals_ids: usize,
    /// Creature slices without an asset in the catalog.
    pub uncatalogued: Vec<String>,
    /// Visible paperdoll items without an item row, shown as index [`NO_ITEM_INDEX`].
    pub unindexed_items: BTreeSet<String>,
    /// The comparison of the slice path with the captures ([`check`]).
    pub check: SliceCheck,
}

/// The prefabs of the kinds of the creature slices of `source` that no retail prefab of
/// `captured` shows ([`rows_to_make`]), and what the part did. `tables` gives the item indexes.
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read or a state cannot be written.
pub fn slice_entries(
    source: &GameSource,
    tables: &nw_content::Tables,
    captured: &[PrefabEntry],
) -> Result<(Vec<PrefabEntry>, SliceReport), ToolError> {
    let (creatures, slices_read, uncatalogued) = read_creature_slices(source)?;
    let spawners = SpawnerSlices::read(source)?;
    let spawned = spawners.every_row();
    let borrowed: HashSet<(u32, AssetId)> = spawners
        .by_vitals()
        .into_iter()
        .flat_map(|(asset, rows)| {
            rows.into_iter()
                .map(move |row| (lowercase_crc32(&row), asset))
        })
        .collect();
    let kits = StarterKits::from_tables(tables);
    let template = alc_template(captured).unwrap_or_default();
    let rules = SliceRules {
        alc_template: &template,
        kits: &kits,
    };
    let retail = RetailKeys::of(captured, borrowed);
    let captured_assets: HashSet<&str> =
        captured.iter().map(|entry| entry.asset.as_str()).collect();
    let captured_vitals: HashSet<u32> = captured.iter().map(|entry| entry.vitals_id).collect();
    let mut report = SliceReport {
        slices_read,
        creature_slices: creatures.len(),
        uncatalogued,
        ..SliceReport::default()
    };
    let mut entries = Vec::new();
    for creature in &creatures {
        report
            .unindexed_items
            .extend(visible_items(&creature.slice, &kits).1);
        report.captured +=
            usize::from(captured_assets.contains(hex::encode(creature.asset).as_str()));
        for (row, spawner) in rows_to_make(creature, &spawned, &retail) {
            entries.push(slice_entry(creature, row, spawner, &rules)?);
        }
    }
    entries
        .sort_by(|left, right| (left.vitals_id, &left.asset).cmp(&(right.vitals_id, &right.asset)));
    entries
        .dedup_by(|right, left| (left.vitals_id, &left.asset) == (right.vitals_id, &right.asset));
    report.entries = entries.len();
    report.new_vitals_ids = entries
        .iter()
        .map(|entry| entry.vitals_id)
        .filter(|vitals_id| !captured_vitals.contains(vitals_id))
        .collect::<HashSet<_>>()
        .len();
    report.check = check(captured, &creatures, &spawned, &rules)?;
    Ok((entries, report))
}

/// How the slice path compares with the captures, kind by kind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SliceCheck {
    /// Retail kinds (vitals id) with a retail prefab.
    pub kinds: usize,
    /// Of those, kinds whose retail default card the slice path gives as their default: the same
    /// asset and sub id.
    pub card_equal: usize,
    /// Kinds whose default card differs: the kind, the retail asset, the vitals row of the retail
    /// asset's slice (none: no creature slice) and the slice-path asset (none: the slice path
    /// gives the kind no prefab).
    pub card_differs: Vec<(String, String, Option<String>, Option<String>)>,
    /// Retail prefabs whose slice is a creature slice: their place and vitals components, then
    /// each member class the slice path makes, compared.
    pub prefabs: usize,
    /// Prefabs whose place and vitals components are equal.
    pub components_equal: usize,
    /// Per member class: retail first members of that class, equal slice-path members (the same
    /// component and body), and retail members the slice path has no member for.
    pub first_members: BTreeMap<u64, (usize, usize, usize)>,
    /// Retail death groups, those whose delayed events are the slice path's (the same
    /// components, each body equal or the event already completed), and those that came late.
    pub deaths: (usize, usize, usize),
    /// Retail draws, and those equal to the slice path's.
    pub draws: (usize, usize),
    /// Per slot-0 child of the template: retail first ALC states that send it, and those whose
    /// value is the template's once their own place and time are cleared ([`alc_at_origin`]).
    pub alc_children: BTreeMap<usize, (usize, usize)>,
    /// Retail first paperdolls, and those whose visible items (slots and client item indexes)
    /// are the slice path's.
    pub paperdoll_items: (usize, usize),
    /// The retail first paperdolls whose visible items differ: the kind, retail's and the slice
    /// path's items (slot, client item index).
    pub paperdoll_differs: Vec<(String, Vec<PaperdollItem>, Vec<PaperdollItem>)>,
}

/// Retail death bodies of a delayed event already completed when retail sent the group: only
/// `completed`, or a delay of 0 and `completed` (Observed: events of 0.01 s and less).
const COMPLETED_DELAYED_EVENTS: [&[u8]; 2] = [&[0x01, 0x02, 0x01], &[0x01, 0x03, 0x00, 0x00, 0x01]];

/// Compares the slice path with the retail prefabs of `captured` ([`SliceCheck`]).
///
/// # Errors
///
/// Returns [`MobPrefabsError`] when a state cannot be written.
pub fn check(
    captured: &[PrefabEntry],
    creatures: &[CreatureSlice],
    spawned: &HashMap<AssetId, BTreeSet<String>>,
    rules: &SliceRules,
) -> Result<SliceCheck, MobPrefabsError> {
    let mut check = SliceCheck::default();
    let by_asset: HashMap<String, &CreatureSlice> = creatures
        .iter()
        .map(|creature| (hex::encode(creature.asset), creature))
        .collect();
    // The slice path's default per vitals id, as the table ranks it (moving first, then a slice
    // its spawners spawn, then the lowest asset).
    let mut slice_default: HashMap<u32, ((bool, bool), String)> = HashMap::new();
    for creature in creatures {
        for (row, spawner) in vitals_rows(creature, spawned) {
            let rank = (!creature.slice.stands(), spawner);
            let asset = hex::encode(creature.asset);
            let object = creature.slice.stands() && !creature.slice.has_damage_receiver();
            if object {
                continue;
            }
            slice_default
                .entry(lowercase_crc32(row))
                .and_modify(|known| {
                    if rank > known.0 || (rank == known.0 && asset < known.1) {
                        *known = (rank, asset.clone());
                    }
                })
                .or_insert((rank, asset));
        }
    }
    let mut retail_default: BTreeMap<u32, &PrefabEntry> = BTreeMap::new();
    for entry in captured.iter().filter(|entry| entry.seen > 0) {
        let rank = |entry: &PrefabEntry| (entry.alc_component.is_some(), entry.seen);
        retail_default
            .entry(entry.vitals_id)
            .and_modify(|known| {
                if rank(entry) > rank(known) {
                    *known = entry;
                }
            })
            .or_insert(entry);
    }
    for (vitals_id, entry) in &retail_default {
        check.kinds += 1;
        let ours = slice_default.get(vitals_id).map(|(_, asset)| asset);
        let same_card = ours == Some(&entry.asset)
            && by_asset
                .get(&entry.asset)
                .is_some_and(|creature| creature.sub_id == entry.sub_id);
        if same_card {
            check.card_equal += 1;
        } else {
            check.card_differs.push((
                entry
                    .vitals_name
                    .clone()
                    .unwrap_or_else(|| vitals_id.to_string()),
                entry.asset.clone(),
                by_asset
                    .get(&entry.asset)
                    .map(|creature| creature.slice.vitals_row.clone()),
                ours.cloned(),
            ));
        }
    }
    for entry in captured.iter().filter(|entry| entry.seen > 0) {
        let Some(creature) = by_asset.get(&entry.asset) else {
            continue;
        };
        let name = entry.vitals_name.as_deref().unwrap_or_default();
        let ours = slice_entry(creature, name, false, rules)?;
        check.prefabs += 1;
        if (
            ours.alc_component,
            ours.position_component,
            ours.vitals_component,
        ) == (
            entry.alc_component,
            entry.position_component,
            entry.vitals_component,
        ) {
            check.components_equal += 1;
        }
        let made: HashMap<u64, &MemberEntry> = ours
            .first_members
            .iter()
            .map(|member| (member.component, member))
            .collect();
        for retail in &entry.first_members {
            compare_first(
                &mut check,
                rules,
                name,
                retail,
                made.get(&retail.component).copied(),
            );
            let counts = check.first_members.entry(retail.class).or_default();
            counts.0 += 1;
            match made.get(&retail.component) {
                Some(ours) if ours.class == retail.class && ours.body == retail.body => {
                    counts.1 += 1;
                }
                Some(_) => {}
                None => counts.2 += 1,
            }
        }
        compare_death(&mut check, entry, &ours);
        if !entry.drawn_members.is_empty() {
            check.draws.0 += 1;
            if entry.drawn_members == ours.drawn_members {
                check.draws.1 += 1;
            }
        }
    }
    Ok(check)
}

/// Compares the retail first ALC and paperdoll `retail` with the template and with the
/// slice path's member `ours` at its component.
fn compare_first(
    check: &mut SliceCheck,
    rules: &SliceRules,
    kind: &str,
    retail: &MemberEntry,
    ours: Option<&MemberEntry>,
) {
    let Ok(body) = hex::decode(&retail.body) else {
        return;
    };
    match retail.class {
        ALC_TYPE_INDEX => {
            let template = AlcState {
                bytes: rules.alc_template.to_vec(),
                pos10: None,
            };
            let (Ok(MemberState::Alc(state)), Ok(ours)) = (
                MemberState::decode(ALC_TYPE_INDEX, &body),
                template.slot0_children(),
            ) else {
                return;
            };
            let theirs = alc_at_origin(&state)
                .and_then(|state| state.slot0_children().ok())
                .unwrap_or_default();
            for (child, value) in ours {
                let Some((_, retail)) = theirs.iter().find(|(own, _)| *own == child) else {
                    continue;
                };
                let counts = check.alc_children.entry(child).or_default();
                counts.0 += 1;
                if *retail == value {
                    counts.1 += 1;
                }
            }
        }
        PAPERDOLL_TYPE_INDEX => {
            check.paperdoll_items.0 += 1;
            let ours = ours
                .and_then(|member| hex::decode(&member.body).ok())
                .and_then(|body| paperdoll_items_of(&body));
            let theirs = paperdoll_items_of(&body);
            if ours.is_some() && ours == theirs {
                check.paperdoll_items.1 += 1;
            } else {
                check.paperdoll_differs.push((
                    kind.to_owned(),
                    theirs.unwrap_or_default(),
                    ours.unwrap_or_default(),
                ));
            }
        }
        _ => {}
    }
}

/// Compares the delayed events of a retail death group with the slice path's.
fn compare_death(check: &mut SliceCheck, retail: &PrefabEntry, ours: &PrefabEntry) {
    let events = |entry: &PrefabEntry| -> BTreeMap<u64, String> {
        entry
            .death_members
            .iter()
            .filter(|member| member.class == DELAYED_EVENT_TYPE_INDEX)
            .map(|member| (member.component, member.body.clone()))
            .collect()
    };
    let retail_events = events(retail);
    if retail_events.is_empty() {
        return;
    }
    check.deaths.0 += 1;
    let our_events = events(ours);
    let completed: Vec<String> = COMPLETED_DELAYED_EVENTS.iter().map(hex::encode).collect();
    if retail_events.keys().eq(our_events.keys()) {
        if retail_events.iter().all(|(component, body)| {
            completed.contains(body) || our_events.get(component) == Some(body)
        }) {
            check.deaths.1 += 1;
        }
    } else {
        check.deaths.2 += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Retail first bodies (the capture-made table of 2026-12-20): the delayed event of 26,126
    /// members, the damage receiver of 3,879 (here with alias `0x20`), the gatherable
    /// controller of 3,570.
    const DELAYED_EVENT_FIRST: &str = "0103000000";
    const DAMAGE_RECEIVER_FIRST: &str = "01030000000020";
    const GATHERABLE_FIRST: &str = "010104";
    const BLOCK_ALIAS: u32 = 0x20;
    const HEALTHY: u8 = 4;
    /// A retail death body of a delayed event of 2 s.
    const DEATH_DELAY_S: f32 = 2.0;
    const DEATH_EVENT_STARTED: &str = "01014000";
    /// Retail first paperdolls: a grey wolf (`Wolf_Teeth` in the mouth slot, 1,034 groups of
    /// `Wolf_Grey_15`) and a priest with a main-hand weapon only.
    const WOLF_PAPERDOLL: &str = "041f0000000000000000000000000000000020000000000001020100000015000102017c000000000000000000";
    const PRIEST_PAPERDOLL: &str = "041f00000009000000000000000000000000000900000000010201000000180001020125000000000000000000";
    /// Retail draws: the main hand only (1,169 draws) and both hands (331 draws).
    const DRAW_MAIN_HAND: &str = "04030000000800000000000001000000";
    const DRAW_BOTH_HANDS: &str = "04030000000000000000000009000000";
    const MOUTH_SLOT: u32 = 21;
    const ALC_INDEX: u8 = 4;
    const VITALS_INDEX: u8 = 5;
    const DAMAGE_INDEX: u8 = 6;
    const GATHERABLE_INDEX: u8 = 7;
    const ALIVE_EVENT_INDEX: u8 = 8;
    const DEATH_EVENT_INDEX: u8 = 9;
    const ALIGN_INDEX: u8 = 11;
    const UNKNOWN_INDEX: u8 = 12;
    const UNKNOWN_CLASS: [u8; 16] = [0xee; 16];

    /// The visible items of a retail first paperdoll body: (slot, client item index).
    fn items_of(body: &str) -> Vec<PaperdollItem> {
        paperdoll_items_of(&hex::decode(body).expect("hex")).expect("paperdoll")
    }

    fn encoded(state: PaperdollState) -> String {
        hex::encode(
            MemberState::Paperdoll(Box::new(state))
                .body()
                .expect("body"),
        )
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

    fn slice() -> PrefabSlice {
        let component = |index, class, value| SliceComponent {
            index,
            class,
            value,
        };
        PrefabSlice {
            vitals_row: "Wolf_Grey_20".to_owned(),
            vitals_component: VITALS_INDEX,
            place: SlicePlace::Alc(ALC_INDEX),
            components: vec![
                component(ALC_INDEX, ALC, SliceValue::None),
                component(
                    VITALS_INDEX,
                    nw_world::prefab_slices::VITALS,
                    SliceValue::None,
                ),
                component(
                    DAMAGE_INDEX,
                    DAMAGE_RECEIVER,
                    SliceValue::DamageReceiver {
                        block_weapon_slot_alias: BLOCK_ALIAS,
                    },
                ),
                component(
                    GATHERABLE_INDEX,
                    GATHERABLE_CONTROLLER,
                    SliceValue::GatherableController { state: HEALTHY },
                ),
                component(
                    ALIVE_EVENT_INDEX,
                    DELAYED_EVENT,
                    SliceValue::DelayedEvent {
                        delay_s: 0.0,
                        on_death: false,
                    },
                ),
                component(
                    DEATH_EVENT_INDEX,
                    DELAYED_EVENT,
                    SliceValue::DelayedEvent {
                        delay_s: DEATH_DELAY_S,
                        on_death: true,
                    },
                ),
                component(ALIGN_INDEX, ALIGN_TO_TERRAIN, SliceValue::None),
                component(UNKNOWN_INDEX, UNKNOWN_CLASS, SliceValue::None),
            ],
            paperdoll_items: Vec::new(),
        }
    }

    fn rows(members: &[MemberEntry]) -> Vec<(u64, u64, &str)> {
        members
            .iter()
            .map(|member| (member.component, member.class, member.body.as_str()))
            .collect()
    }

    /// The members of a slice are its replicated components with the retail first bodies; the
    /// vitals state is the sim's, and a class without a slice rule sends nothing.
    #[test]
    fn a_slice_gives_the_retail_first_and_death_members() {
        let template = [1, 2, 3];
        let kits = StarterKits::default();
        let rules = SliceRules {
            alc_template: &template,
            kits: &kits,
        };
        let slice = slice();
        let first = first_members(&slice, &rules).expect("first");
        assert_eq!(
            rows(&first),
            vec![
                (u64::from(ALC_INDEX), ALC_TYPE_INDEX, "010203"),
                (
                    u64::from(DAMAGE_INDEX),
                    DAMAGE_RECEIVER_TYPE_INDEX,
                    DAMAGE_RECEIVER_FIRST
                ),
                (
                    u64::from(GATHERABLE_INDEX),
                    GATHERABLE_CONTROLLER_TYPE_INDEX,
                    GATHERABLE_FIRST
                ),
                (
                    u64::from(ALIVE_EVENT_INDEX),
                    DELAYED_EVENT_TYPE_INDEX,
                    DELAYED_EVENT_FIRST
                ),
                (
                    u64::from(DEATH_EVENT_INDEX),
                    DELAYED_EVENT_TYPE_INDEX,
                    DELAYED_EVENT_FIRST
                ),
                (
                    u64::from(ALIGN_INDEX),
                    ALIGN_TO_TERRAIN_TYPE_INDEX,
                    "010101"
                ),
            ]
        );
        let death = death_members(&slice).expect("death");
        assert_eq!(
            rows(&death),
            vec![(
                u64::from(DEATH_EVENT_INDEX),
                DELAYED_EVENT_TYPE_INDEX,
                DEATH_EVENT_STARTED
            )]
        );
        assert!(drawn_members(&slice, &kits).expect("drawn").is_empty());
    }

    /// A slice prefab names its slice's asset, takes its row's vitals id and says whether it is
    /// an object.
    #[test]
    fn a_slice_entry_names_its_asset_and_vitals_id() {
        let kits = StarterKits::default();
        let rules = SliceRules {
            alc_template: &[],
            kits: &kits,
        };
        let creature = CreatureSlice {
            path: "slices/wolf.dynamicslice".to_owned(),
            asset: [7; 16],
            sub_id: nw_formats::asset_catalog::SLICE_SUB_ID,
            slice: slice(),
        };
        let entry = slice_entry(&creature, "Wolf_Grey_20", true, &rules).expect("entry");
        assert_eq!(entry.vitals_id, lowercase_crc32("Wolf_Grey_20"));
        assert_eq!(entry.asset, "07".repeat(16));
        assert_eq!(entry.sub_id, nw_formats::asset_catalog::SLICE_SUB_ID);
        assert_eq!(
            (entry.alc_component, entry.position_component),
            (Some(u64::from(ALC_INDEX)), None)
        );
        assert_eq!(
            (entry.seen, entry.spawned, entry.object),
            (SLICE_MADE_SEEN, true, false)
        );
        let mut standing = creature;
        standing.slice.place = SlicePlace::Position(ALC_INDEX);
        standing
            .slice
            .components
            .retain(|component| component.class != DAMAGE_RECEIVER);
        let object = slice_entry(&standing, "Wolf_Grey_20", false, &rules).expect("entry");
        assert_eq!(
            (object.alc_component, object.position_component),
            (None, Some(u64::from(ALC_INDEX)))
        );
        assert!(object.object);
    }

    #[test]
    fn a_slice_gets_a_prefab_for_each_row_retail_does_not_show() {
        // The male rifleman slice: a capture showed it as `_61`; spawners give it `_62` through
        // a two-entry alias, and `_63` through spawners of this slice alone (the sim borrows
        // the retail prefab for that row).
        const RIFLEMAN: AssetId = [7; 16];
        const OWN: &str = "Damned_Rifleman_M-F_61";
        const ALIAS_ROW: &str = "Damned_Rifleman_M-F_62";
        const BORROWED_ROW: &str = "Damned_Rifleman_M-F_63";
        let mut creature = CreatureSlice {
            path: "slices/damned_rifleman.dynamicslice".to_owned(),
            asset: RIFLEMAN,
            sub_id: nw_formats::asset_catalog::SLICE_SUB_ID,
            slice: slice(),
        };
        creature.slice.vitals_row = OWN.to_owned();
        let spawned = HashMap::from([(
            RIFLEMAN,
            BTreeSet::from([ALIAS_ROW.to_owned(), BORROWED_ROW.to_owned()]),
        )]);
        let kits = StarterKits::default();
        let rules = SliceRules {
            alc_template: &[],
            kits: &kits,
        };
        let captured_entry = slice_entry(&creature, OWN, false, &rules).expect("entry");
        let borrowed = HashSet::from([(lowercase_crc32(BORROWED_ROW), RIFLEMAN)]);
        let retail = RetailKeys::of(std::slice::from_ref(&captured_entry), borrowed.clone());
        assert_eq!(
            rows_to_make(&creature, &spawned, &retail),
            [(ALIAS_ROW, true)]
        );
        let unseen = RetailKeys::of(&[], borrowed);
        assert_eq!(
            rows_to_make(&creature, &spawned, &unseen),
            [(OWN, false), (ALIAS_ROW, true), (BORROWED_ROW, true)],
            "a slice no capture showed has no retail prefab to borrow"
        );
    }

    #[test]
    fn the_most_common_value_wins_and_a_tie_takes_the_lowest() {
        assert_eq!(most_common([3, 1, 3, 1, 2].into_iter()), Some(1));
        assert_eq!(most_common([3, 1, 3].into_iter()), Some(3));
        assert_eq!(most_common(std::iter::empty::<u8>()), None);
    }
}
