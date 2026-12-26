// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool loot-locks`: the loot locks file ([`nw_content::loot_locks`]) of one level, from
//! its world file, the variation tables and the game paks.
//!
//! A lock stands on every capital of the slice [`LOCK_CHEST`]: its `LootLock` spawner is the
//! server's. In `Master_LootContainer` the same spawner is the client's (`m_isClientAuthoritative`),
//! so the client places the lock of such a chest itself and the server must not.
//!
//! The chest's variant names the lock's slice and variant. The first states are the rest states of
//! the slice's components ([`crate::slice_states`]); the delayed events are those that the state
//! entities `Healthy` and `Depleted` reach ([`crate::gatherable_states`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use nw_content::Tables;
use nw_content::layout::{ContentLayout, LOOT_LOCKS};
use nw_content::loot_locks::{LockDelay, LockKind, LootLock, LootLocks};
use nw_content::variation_rows::VariationRows;
use nw_formats::asset_catalog::SLICES_FOLDER;
use nw_messages::variation_state::{VARIATION_TYPE_INDEX, variation_body};
use nw_messages::{
    BundleMember, DEPLETED_GATHERABLE, DelayedEventState, HEALTHY_GATHERABLE, MemberState,
};
use nw_world::camps::POSITION;
use nw_world::capitals::capital_id;
use nw_world::level_script::{VARIATION_DATA_TYPE, pak_path};
use nw_world::prefab_slices::GATHERABLE_CONTROLLER;
use nw_world::records::WorldFile;
use nw_world::slice_components::{ReplicatedComponent, replicated_components};

use crate::collision::PakIndex;
use crate::dungeon_scripts::PakSlices;
use crate::error::ToolError;
use crate::gatherable_states::{gatherable_states, way_events};
use crate::slice_events::{EventSlice, Happening, SliceTimelines};
use crate::slice_states::{INTERACT, member, rest_state};
use crate::war_forts::Slice;

/// The name of the chest slice whose lock the server spawns.
const LOCK_CHEST: &str = "Master_LootLock";
/// A delayed event that rests has run already (Observed: every delayed event on the cards of 25
/// kinds of lock, but the first card of a few that had not been opened since their server began).
const RESTS_DONE: DelayedEventState = DelayedEventState {
    total_delay_s: Some(0.0),
    completed: Some(true),
};

/// What `loot-locks` wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LootLocksReport {
    /// The file.
    pub path: PathBuf,
    /// Its kinds.
    pub kinds: usize,
    /// Its locks.
    pub locks: usize,
    /// The lock slices that chests name but the paks do not have, or that nobody can open.
    pub missing: BTreeSet<String>,
}

/// The lock that a chest's variant names.
struct NamedLock {
    slice: String,
    variant: Option<String>,
}

/// A lock slice, as read.
struct ReadLock {
    kind: LockKind,
    /// The gatherable of the slice itself.
    gatherable: Option<String>,
    /// The component number and the table of its variation.
    variation: Option<(u64, String)>,
}

/// Builds the loot locks file of level `level` (world file `world`) from the paks of `index` and
/// the rows of `tables` into `layout`.
///
/// # Errors
///
/// Returns [`ToolError`] when a slice cannot be read or the file cannot be written.
pub fn build_loot_locks(
    index: &PakIndex,
    tables: &Tables,
    world: &WorldFile,
    level: &str,
    layout: &ContentLayout,
) -> Result<LootLocksReport, ToolError> {
    let by_variant = named_locks(tables);
    let gatherables = variant_gatherables(tables);
    let variants = VariationRows::from_tables(tables);
    let chests: Vec<_> = world
        .capitals
        .iter()
        .filter(|capital| capital.slice_name.eq_ignore_ascii_case(LOCK_CHEST))
        .filter_map(|capital| {
            let variant = capital.variant_name.as_deref()?.to_lowercase();
            Some((capital, by_variant.get(&variant)?))
        })
        .collect();
    let wanted: BTreeSet<String> = chests.iter().map(|(_, lock)| lock.slice.clone()).collect();
    let assets = index.slice_assets(SLICES_FOLDER)?;
    let mut timelines = SliceTimelines::new(PakSlices::new(index));
    let mut report = LootLocksReport::default();
    let mut file = LootLocks::default();
    let mut read: BTreeMap<String, (usize, ReadLock)> = BTreeMap::new();
    let paths: Vec<String> = wanted.iter().cloned().collect();
    for (path, slice) in index.read_each(&paths, Slice::read) {
        let slice = slice??;
        timelines.read(&slice.script)?;
        let Some((asset, _)) = assets.get(&path) else {
            continue;
        };
        let Some(lock) = read_lock(&slice, &timelines, &variants, hex::encode(asset))? else {
            continue;
        };
        read.insert(path, (0, lock));
    }
    for (place, (_, (kind, lock))) in read.iter_mut().enumerate() {
        *kind = place;
        file.kinds.push(lock.kind.clone());
    }
    report.missing = wanted
        .into_iter()
        .filter(|path| !read.contains_key(path))
        .collect();
    for (capital, named) in chests {
        let (Some((kind, lock)), Some(id)) = (read.get(&named.slice), capital_id(&capital.id))
        else {
            continue;
        };
        let variant = named.variant.as_deref();
        let own = variant.and_then(|variant| gatherables.get(&variant.to_lowercase()));
        let Some(gatherable) = own.or(lock.gatherable.as_ref()) else {
            report.missing.insert(named.slice.clone());
            continue;
        };
        let variation = lock
            .variation
            .as_ref()
            .zip(variant)
            .and_then(|((component, table), variant)| {
                let row = variants.row(table, variant)?;
                Some(BundleMember {
                    component: *component,
                    state: MemberState::Recorded {
                        class: VARIATION_TYPE_INDEX,
                        body: variation_body(row),
                    },
                })
            })
            .map(|state| state.encode().map(hex::encode))
            .transpose()?;
        file.locks.push(LootLock {
            capital: id,
            kind: *kind,
            position: capital.position,
            rotation: capital.rotation,
            gatherable: gatherable.clone(),
            variation,
        });
    }
    report.path = layout.level_file(LOOT_LOCKS, level);
    report.kinds = file.kinds.len();
    report.locks = file.locks.len();
    file.write(&report.path)?;
    Ok(report)
}

/// The lock of each chest variant that names one, by lower-case variant.
fn named_locks(tables: &Tables) -> HashMap<String, NamedLock> {
    let given = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    tables
        .variation_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let lock = NamedLock {
                slice: pak_path(&given(&row.loot_lock_slice)?),
                variant: given(&row.loot_lock_variant),
            };
            Some((row.variant_id.as_deref()?.to_lowercase(), lock))
        })
        .collect()
}

/// The gatherable of each variant that names one, by lower-case variant.
fn variant_gatherables(tables: &Tables) -> HashMap<String, String> {
    tables
        .variation_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let gatherable = row
                .gatherable_entry_id
                .clone()
                .filter(|gatherable| !gatherable.is_empty())?;
            Some((row.variant_id.as_deref()?.to_lowercase(), gatherable))
        })
        .collect()
}

/// The lock of slice `slice` with asset `asset`; `None` for one that no player can open.
fn read_lock(
    slice: &Slice,
    timelines: &SliceTimelines<'_>,
    variants: &VariationRows,
    asset: String,
) -> Result<Option<ReadLock>, ToolError> {
    let components = replicated_components(&slice.root);
    let of_class = |class| components.iter().find(|component| component.class == class);
    let (Some(place), Some(opened_part)) = (of_class(POSITION), of_class(GATHERABLE_CONTROLLER))
    else {
        return Ok(None);
    };
    let events = EventSlice::new(&slice.root, &slice.script, &timelines.layers);
    let states = gatherable_states(&events, |_| true);
    let sent: BTreeSet<u64> = components
        .iter()
        .map(|component| u64::from(component.index))
        .collect();
    let delays = |from, to| {
        let mut started: Vec<LockDelay> = way_events(&states, from, to)
            .into_iter()
            .flat_map(|event| events.happens(event))
            .filter_map(|(what, after_s)| match what {
                Happening::DelayStarts { component, delay_s } => Some(LockDelay {
                    component,
                    after_s,
                    delay_s,
                }),
                _ => None,
            })
            .filter(|delay| delay.delay_s > 0.0 && sent.contains(&delay.component))
            .collect();
        started.sort_by_key(|delay| delay.component);
        started.dedup_by_key(|delay| delay.component);
        started
    };
    let kind = LockKind {
        slice: slice.path.clone(),
        asset,
        members: first_members(&components, variants)
            .iter()
            .map(|member| Ok(hex::encode(member.encode()?)))
            .collect::<Result<_, ToolError>>()?,
        place: u64::from(place.index),
        interact: of_class(INTERACT).map(|component| u64::from(component.index)),
        opened: delays(HEALTHY_GATHERABLE, DEPLETED_GATHERABLE),
        closed: delays(DEPLETED_GATHERABLE, HEALTHY_GATHERABLE),
    };
    let variation = of_class(VARIATION_DATA_TYPE).and_then(|component| {
        let table = component.text("m_variationTableUniqueName")?;
        Some((u64::from(component.index), table.to_owned()))
    });
    Ok(Some(ReadLock {
        kind,
        gatherable: slice
            .script
            .entity(opened_part.entity_id)
            .and_then(|entity| entity.gatherable.clone()),
        variation,
    }))
}

/// The first states of a lock's components. Its place is its chest's, and its interact state
/// goes out only when it changes (Observed: no first card of a lock has one).
fn first_members(
    components: &[ReplicatedComponent<'_>],
    variants: &VariationRows,
) -> Vec<BundleMember> {
    components
        .iter()
        .filter(|component| component.class != INTERACT)
        .filter_map(|component| {
            let state = if component.class == VARIATION_DATA_TYPE {
                crate::slice_states::variation(component, variants)?
            } else {
                match rest_state(component)? {
                    MemberState::DelayedEvent(_) => MemberState::DelayedEvent(RESTS_DONE),
                    state => state,
                }
            };
            Some(member(component, state))
        })
        .collect()
}
