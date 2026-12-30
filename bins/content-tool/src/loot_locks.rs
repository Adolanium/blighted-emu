// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool loot-locks`: the loot locks file ([`nw_content::loot_locks`]) of one level, from
//! its world file, the variation tables and the game paks.
//!
//! A lock stands on every capital of the slice [`LOCK_CHEST`]: its `LootLock` spawner is the
//! server's. `Master_LootContainer` has only the spawner `LootLock_ForMapIcon`, which the client
//! runs: its chests have no lock, even when their variant names one.
//!
//! A lock asks for the `RequiredAchievement` of the variation row it shows, else for its interact
//! component's `m_requiredAchievementOverride`. Observed (retail captures): the row wins. Two
//! buried treasures were opened whose override names a page that no table has.
//!
//! The chest's variant names the lock's slice and variant. The first states are the rest states of
//! the slice's components ([`crate::slice_states`]); the delayed events are those that the state
//! entities `Healthy` and `Depleted` reach ([`crate::gatherable_states`]).
//!
//! some of the same events start a spawner: the encounter of a tomb, whose stage brings its guard
//! ([`read_guards`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use nw_content::Tables;
use nw_content::layout::{ContentLayout, LOOT_LOCKS};
use nw_content::loot_locks::{LockDelay, LockGuard, LockKind, LootLock, LootLocks};
use nw_content::slice_signals::SpawnRow;
use nw_content::variation_rows::VariationRows;
use nw_formats::asset_catalog::SLICES_FOLDER;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::variation_state::{VARIATION_TYPE_INDEX, variation_body};
use nw_messages::{
    BundleMember, DEPLETED_GATHERABLE, DelayedEventState, HEALTHY_GATHERABLE, MemberState,
};
use nw_world::area_levels::{AreaLevels, AreaPostfixes, areas_near};
use nw_world::camps::POSITION;
use nw_world::capitals::capital_id;
use nw_world::level_script::{
    EncounterManager, SliceScript, Transform, VARIATION_DATA_TYPE, pak_path,
};
use nw_world::prefab_slices::GATHERABLE_CONTROLLER;
use nw_world::random_encounters::SceneMob;
use nw_world::records::{VitalsSpawn, WorldFile};
use nw_world::slice_components::{ReplicatedComponent, replicated_components};

use crate::collision::PakIndex;
use crate::dungeon_scripts::{PakSlices, SliceSource, read_script, vitals_levels};
use crate::error::ToolError;
use crate::gatherable_states::{gatherable_states, way_events};
use crate::random_encounters::{scene_mob, take_area_values};
use crate::slice_events::{EventSlice, Happening, SliceTimelines};
use crate::slice_states::{INTERACT, member, rest_state};
use crate::spell_volumes::signals::comes_out;
use crate::war_forts::Slice;
use crate::world::{area_levels, area_postfixes};

/// The name of the chest slice whose lock the server spawns.
const LOCK_CHEST: &str = "Master_LootLock";
/// the scale of a chest
const UNSCALED: f32 = 1.0;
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
    /// the guards that come out of them
    pub guards: usize,
    /// The lock slices that chests name but the paks do not have, or that nobody can open.
    pub missing: BTreeSet<String>,
}

/// The lock that a chest's variant names.
struct NamedLock {
    slice: String,
    variant: Option<String>,
}

/// a guard of a lock slice, as read.
#[derive(Debug, Clone)]
struct ReadGuard {
    after_s: f32,
    stays_s: Option<f32>,
    /// the slice whose spawner `spawner` gives it its rows
    script: Arc<SliceScript>,
    spawner: u64,
    /// the place of that slice, from the place of the lock
    place: Transform,
}

/// what gives a guard its rows and its level
struct GuardRows<'a> {
    levels: AreaLevels,
    postfixes: AreaPostfixes,
    /// the level of each vitals row, by lower-case row
    row_levels: HashMap<String, u32>,
    vitals: &'a [VitalsSpawn],
}

/// A lock slice, as read.
struct ReadLock {
    kind: LockKind,
    guards: Vec<ReadGuard>,
    /// The gatherable of the slice itself.
    gatherable: Option<String>,
    /// The component number and the table of its variation.
    variation: Option<(u64, String)>,
    /// The variant it shows when its chest's variant names none.
    variant: Option<String>,
    /// The achievements its interact component asks for.
    required: Option<String>,
}

/// What a variant says of the thing that shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct VariantRule {
    gatherable: Option<String>,
    required: Option<String>,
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
    let rules = variant_rules(tables);
    let variants = VariationRows::from_tables(tables);
    let rows = GuardRows {
        levels: area_levels(tables),
        postfixes: area_postfixes(tables),
        row_levels: vitals_levels(tables),
        vitals: &world.vitals,
    };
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
    let mut slices = PakSlices::new(index);
    let mut unread = Vec::new();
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
        let Some(mut lock) = read_lock(&slice, &timelines, &variants, hex::encode(asset))? else {
            continue;
        };
        lock.guards = read_guards(&slice, &timelines, &mut slices, &mut unread)?;
        read.insert(path, (0, lock));
    }
    for (place, (_, (kind, lock))) in read.iter_mut().enumerate() {
        *kind = place;
        file.kinds.push(lock.kind.clone());
    }
    report.missing = wanted
        .into_iter()
        .filter(|path| !read.contains_key(path))
        .chain(unread)
        .collect();
    for (capital, named) in chests {
        let (Some((kind, lock)), Some(id)) = (read.get(&named.slice), capital_id(&capital.id))
        else {
            continue;
        };
        let variant = named.variant.as_deref();
        let rule = |variant: &str| rules.get(&variant.to_lowercase());
        let own = variant.and_then(rule);
        let gatherable = own.and_then(|rule| rule.gatherable.as_ref());
        let Some(gatherable) = gatherable.or(lock.gatherable.as_ref()) else {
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
        let place = Transform::placed(capital.position, capital.rotation, UNSCALED);
        file.locks.push(LootLock {
            capital: id,
            kind: *kind,
            position: capital.position,
            rotation: capital.rotation,
            gatherable: gatherable.clone(),
            variation,
            required: required(own.or_else(|| lock.variant.as_deref().and_then(rule)), lock),
            guards: rows.guards(&lock.guards, &place),
        });
    }
    report.path = layout.level_file(LOOT_LOCKS, level);
    report.kinds = file.kinds.len();
    report.locks = file.locks.len();
    report.guards = file.locks.iter().map(|lock| lock.guards.len()).sum();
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

/// The gatherable and the achievements of each variant that names one of them, by lower-case
/// variant.
fn variant_rules(tables: &Tables) -> HashMap<String, VariantRule> {
    let given = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    tables
        .variation_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let rule = VariantRule {
                gatherable: given(&row.gatherable_entry_id),
                required: given(&row.required_achievement),
            };
            (rule != VariantRule::default())
                .then_some((row.variant_id.as_deref()?.to_lowercase(), rule))
        })
        .collect()
}

/// The achievements that lock `lock` asks for when it shows the variant of rule `shown`.
fn required(shown: Option<&VariantRule>, lock: &ReadLock) -> Option<String> {
    shown
        .and_then(|rule| rule.required.as_ref())
        .or(lock.required.as_ref())
        .cloned()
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
    let shown = of_class(VARIATION_DATA_TYPE);
    let variation = shown.and_then(|component| {
        let table = component.text("m_variationTableUniqueName")?;
        Some((u64::from(component.index), table.to_owned()))
    });
    let text = |component: Option<&ReplicatedComponent<'_>>, field| {
        component
            .and_then(|component| component.text(field))
            .map(str::to_owned)
    };
    Ok(Some(ReadLock {
        kind,
        guards: Vec::new(),
        gatherable: slice
            .script
            .entity(opened_part.entity_id)
            .and_then(|entity| entity.gatherable.clone()),
        variation,
        variant: text(shown, "m_selectedVariant"),
        required: text(of_class(INTERACT), "m_requiredAchievementOverride"),
    }))
}

/// the slices that come out of `slice` as its gatherable depletes, each with the seconds after
/// the harvest and its place in `slice`; with `for_gatherer`, also those that the events for
/// the gatherer alone bring ([`EventSlice::happens_for_player`])
pub(crate) fn brought_when_depleted(
    slice: &Slice,
    timelines: &SliceTimelines<'_>,
    slices: &mut impl SliceSource,
    for_gatherer: bool,
) -> Result<Vec<(String, f32, Transform)>, ToolError> {
    let events = EventSlice::new(&slice.root, &slice.script, &timelines.layers);
    let states = gatherable_states(&events, |_| true);
    let mut brought = Vec::new();
    for event in way_events(&states, HEALTHY_GATHERABLE, DEPLETED_GATHERABLE) {
        let happens = if for_gatherer {
            events.happens_for_player(event)
        } else {
            events.happens(event)
        };
        for (what, after_s) in happens {
            let Happening::Reached { entity, kind } = what else {
                continue;
            };
            let own = slice.script.entity(entity);
            let own = own.filter(|own| comes_out(own, kind));
            let named = own.and_then(|own| own.spawner.as_ref()?.slice.as_ref());
            let Some(named) = named else {
                continue;
            };
            let path = slices.asset_path(named)?;
            brought.push((path, after_s, slice.script.placement_of(entity)));
        }
    }
    Ok(brought)
}

/// the guards of the lock slice `slice`: the opening starts a spawner, the slice it spawns is an
/// encounter, and the stages of that bring the slices whose spawners name the guards. The events
/// for the opener alone are left out: no capture shows a guard that only such an event brings.
///
/// Observed (build 25810808): `worldevent_io_legionstonetomb_16bs03b` starts its spawner 1.5 s after
/// it opened, that spawns `enc_worldevent_legionstonetomb_a_16bs03b`, and its first stage spawns one
/// `worldevent_ai_legionstonetomb_a_16bs03b` at `sp01`
fn read_guards(
    slice: &Slice,
    timelines: &SliceTimelines<'_>,
    slices: &mut impl SliceSource,
    unread: &mut Vec<String>,
) -> Result<Vec<ReadGuard>, ToolError> {
    let mut guards = Vec::new();
    for (path, after_s, place) in brought_when_depleted(slice, timelines, slices, false)? {
        let Some(script) = read_script(slices, &path, unread)? else {
            continue;
        };
        guards.extend(guards_of(&script, after_s, &place, slices, unread)?);
    }
    Ok(guards)
}

/// the guards that the encounter `script` brings, which stands at `place` `after_s` after its lock
/// opened
fn guards_of(
    script: &SliceScript,
    after_s: f32,
    place: &Transform,
    slices: &mut impl SliceSource,
    unread: &mut Vec<String>,
) -> Result<Vec<ReadGuard>, ToolError> {
    let mut guards = Vec::new();
    let mut managers = script
        .entities
        .iter()
        .filter_map(|own| own.manager.as_ref());
    let Some(manager) = managers.next().filter(|manager| manager.auto_activate) else {
        return Ok(guards);
    };
    let first = manager.stages.first().and_then(|id| script.entity(*id));
    let Some(first) = first.and_then(|own| own.stage.as_ref()) else {
        return Ok(guards);
    };
    let stays_s = stays_s(script, manager);
    for spawn in &first.spawns {
        let Some(named) = &spawn.slice else {
            continue;
        };
        let path = slices.asset_path(named)?;
        let Some(brought) = read_script(slices, &path, unread)? else {
            continue;
        };
        let count = usize::try_from(spawn.count).unwrap_or(usize::MAX);
        for location in spawn.locations.iter().take(count) {
            let spawners = brought.entities.iter().filter(|own| own.variant.is_some());
            guards.extend(spawners.map(|own| ReadGuard {
                after_s: after_s + whole_s(spawn.delay_s),
                stays_s,
                script: Arc::clone(&brought),
                spawner: own.id,
                place: place.then(&script.placement_of(*location)),
            }));
        }
    }
    Ok(guards)
}

/// how long the encounter `script` of `manager` stands when nobody kills its guard: the time limits
/// of its stages, then its grace period; `None` when its first stage has none.
///
/// Observed (retail): the encounter of a tomb went 20.0 s after its guard died, the 10 s of its
/// second stage and its 10 s of grace
fn stays_s(script: &SliceScript, manager: &EncounterManager) -> Option<f32> {
    let limit = |id: &u64| {
        let stage = script.entity(*id)?.stage.as_ref()?;
        let limits = stage.objectives.iter().map(|goal| goal.time_limit_s);
        limits.filter(|limit_s| *limit_s > 0).max()
    };
    manager.stages.first().and_then(limit)?;
    let stages: u32 = manager.stages.iter().filter_map(limit).sum();
    Some(whole_s(stages + manager.grace_period_s))
}

/// `seconds` as a time
fn whole_s(seconds: u32) -> f32 {
    f32::from(u16::try_from(seconds).unwrap_or(u16::MAX))
}

impl GuardRows<'_> {
    /// the guards `read` of a lock that stands at `lock`
    fn guards(&self, read: &[ReadGuard], lock: &Transform) -> Vec<LockGuard> {
        let mob_of = |guard: &ReadGuard| {
            let own = guard.script.entity(guard.spawner)?;
            scene_mob(&guard.script, own, &lock.then(&guard.place))
        };
        let guards = read.iter();
        let guards = guards.filter_map(|guard| Some(self.guard(guard, mob_of(guard)?)));
        guards.collect()
    }

    /// the guard `guard` as the mob `mob`; one without a level takes that of its row
    fn guard(&self, guard: &ReadGuard, mut mob: SceneMob) -> LockGuard {
        take_area_values([&mut mob], (&self.levels, &self.postfixes), self.vitals);
        let own_level = Some(mob.level).filter(|level| *level > 0);
        let row_level = || self.row_levels.get(&mob.vitals_id.to_lowercase()).copied();
        LockGuard {
            after_s: guard.after_s,
            stays_s: guard.stays_s,
            row: SpawnRow {
                vitals_id: lowercase_crc32(&mob.vitals_id),
                category_id: lowercase_crc32(&mob.category_id),
                level: own_level.or_else(row_level).unwrap_or_default(),
            },
            position: mob.position,
            yaw_rad: mob.yaw_rad,
            territory_ids: areas_near(self.vitals, &mob.position).to_vec(),
        }
    }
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

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::Element;
    use nw_world::level_script::{
        AssetRef, EncounterStage, Objective, ObjectiveKind, ScriptEntity, SpawnDefinition, Spawner,
        VitalsVariant,
    };

    use super::*;
    use crate::dungeon_scripts::DungeonScriptsBuildError;

    const GUARD_SLICE: &str = "slices/test/worldevent_ai_tomb.dynamicslice";
    const GHOST: &str = "Ghost_Charred_62";
    const GHOST_CATEGORY: &str = "Ghost_Charred_16BS04c";
    const GHOST_LEVEL: u32 = 62;

    /// slices that a test wrote
    struct Written(HashMap<String, SliceScript>);

    impl SliceSource for Written {
        fn root(&mut self, _path: &str) -> Result<Option<Arc<Element>>, DungeonScriptsBuildError> {
            Ok(None)
        }

        fn script(
            &mut self,
            path: &str,
        ) -> Result<Option<Arc<SliceScript>>, DungeonScriptsBuildError> {
            Ok(self.0.get(path).cloned().map(Arc::new))
        }
    }

    fn stage(id: u64, time_limit_s: u32, spawns: Vec<SpawnDefinition>) -> ScriptEntity {
        ScriptEntity {
            id,
            stage: Some(EncounterStage {
                spawns,
                objectives: vec![Objective {
                    time_limit_s,
                    succeed_on_timeout: true,
                    failure: false,
                    kind: ObjectiveKind::TeamWipe,
                }],
                ..EncounterStage::default()
            }),
            ..ScriptEntity::default()
        }
    }

    /// `enc_worldevent_fm_1617`: its first stage brings one guard and has `limit_s`, the second waits
    /// 10 s, and 10 s of grace end it
    fn tomb_encounter(limit_s: u32) -> SliceScript {
        const MANAGER: u64 = 1;
        const FIRST: u64 = 2;
        const CLEANUP: u64 = 3;
        const PLACE: u64 = 4;
        const TEN_S: u32 = 10;
        let spawn = SpawnDefinition {
            slice: Some(AssetRef {
                path: GUARD_SLICE.to_owned(),
                ..AssetRef::default()
            }),
            count: 1,
            locations: vec![PLACE],
            ..SpawnDefinition::default()
        };
        SliceScript {
            entities: vec![
                ScriptEntity {
                    id: MANAGER,
                    manager: Some(EncounterManager {
                        auto_activate: true,
                        grace_period_s: TEN_S,
                        stages: vec![FIRST, CLEANUP],
                        ..EncounterManager::default()
                    }),
                    ..ScriptEntity::default()
                },
                stage(CLEANUP, TEN_S, Vec::new()),
                stage(FIRST, limit_s, vec![spawn]),
                ScriptEntity {
                    id: PLACE,
                    local: moved([1.0, 0.0, 0.0]),
                    ..ScriptEntity::default()
                },
            ],
        }
    }

    fn moved(translation: [f64; 3]) -> Transform {
        Transform {
            translation,
            ..Transform::default()
        }
    }

    /// the slice whose spawner gives the guard its rows
    fn guard_slice() -> Written {
        let own = ScriptEntity {
            id: 1,
            spawner: Some(Spawner::default()),
            variant: Some(VitalsVariant {
                vitals_id: GHOST.to_owned(),
                category_id: GHOST_CATEGORY.to_owned(),
                ..VitalsVariant::default()
            }),
            ..ScriptEntity::default()
        };
        let script = SliceScript {
            entities: vec![own],
        };
        Written(HashMap::from([(GUARD_SLICE.to_owned(), script)]))
    }

    fn guards_in(encounter: &SliceScript) -> Vec<ReadGuard> {
        const AFTER_S: f32 = 1.5;
        let place = moved([0.0, 0.0, 2.0]);
        let (mut slices, mut unread) = (guard_slice(), Vec::new());
        let guards = guards_of(encounter, AFTER_S, &place, &mut slices, &mut unread);
        assert!(unread.is_empty(), "{unread:?}");
        guards.expect("reads")
    }

    /// retail (1011, 977, 709): the cards of the guards of `enc_worldevent_fm_1617` have level 62 and
    /// this category
    #[test]
    fn the_first_stage_of_a_tombs_encounter_brings_its_guard() {
        const LIMIT_S: u32 = 360;
        let guards = guards_in(&tomb_encounter(LIMIT_S));
        let area = VitalsSpawn {
            territory_ids: vec![16],
            ..VitalsSpawn::default()
        };
        let rows = GuardRows {
            levels: AreaLevels::of([]),
            postfixes: AreaPostfixes::of([], [""; 0]),
            row_levels: HashMap::from([(GHOST.to_lowercase(), GHOST_LEVEL)]),
            vitals: &[area],
        };
        assert_eq!(
            rows.guards(&guards, &moved([10.0, 20.0, 30.0])),
            [LockGuard {
                after_s: 1.5,
                stays_s: Some(380.0),
                row: SpawnRow {
                    vitals_id: lowercase_crc32(GHOST),
                    category_id: lowercase_crc32(GHOST_CATEGORY),
                    level: GHOST_LEVEL,
                },
                position: [11.0, 20.0, 32.0],
                yaw_rad: 0.0,
                territory_ids: vec![16],
            }]
        );
    }

    #[test]
    fn a_guard_whose_stage_has_no_time_limit_stays() {
        let guards = guards_in(&tomb_encounter(0));
        assert_eq!(guards.len(), 1);
        assert_eq!(guards[0].stays_s, None);
    }

    /// Buried treasure 08_01: its row names its own page, its interact component a page that no
    /// table has. A glyph chest has no row and asks by its interact component.
    #[test]
    fn a_lock_asks_for_the_page_of_its_row_before_that_of_its_interact() {
        const ROW_PAGE: &str = "Lore_unlock_10_CutlassKeys_Title_08_01";
        const INTERACT_PAGE: &str = "Lore_unlock_Tales_of_Elysian_Wilds_Title_01_01";
        let lock = ReadLock {
            kind: LockKind::default(),
            guards: Vec::new(),
            gatherable: None,
            variation: None,
            variant: None,
            required: Some(INTERACT_PAGE.to_owned()),
        };
        let row = VariantRule {
            gatherable: None,
            required: Some(ROW_PAGE.to_owned()),
        };
        assert_eq!(required(Some(&row), &lock).as_deref(), Some(ROW_PAGE));
        assert_eq!(required(None, &lock).as_deref(), Some(INTERACT_PAGE));
        let silent = VariantRule::default();
        assert_eq!(
            required(Some(&silent), &lock).as_deref(),
            Some(INTERACT_PAGE)
        );
    }
}
