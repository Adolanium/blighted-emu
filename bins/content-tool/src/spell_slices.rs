// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool spell-slices`: the slice of each spell ([`nw_content::spell_slices`]) from the
//! spell rows and the slices of the game paks.
//!
//! A spell's slice is its row's `SpellPrefabPath`. A spell whose row names none has the
//! `SecondaryPrefabPath` of each spell that casts it (`SecondarySpellID`), so its rows are per
//! parent (Observed, build 25810808: `AI_GhastlyHatchet_StickyHatchetBoom` has a close and a far
//! slice).
//!
//! The states are the rest states of the slice's components ([`rest_state`]) of
//! [`SENT_CLASSES`]. The vitals are those of its vitals row (`m_rowReference`) at the row's own
//! level: Observed on all 1,900 retail cards of 40 such things (the health of the row at the level
//! of the card, or `HealthOverridePercentSpellOwnerMaxHealth` of the caster's). The ALC is live, so
//! its component goes into the row's walk. Vitals of a row the tables lack go into `unfilled`. Unknown: when
//! a spell entity sends its projectile, temporary affiliation, territory interface or event
//! timeline classes 16, 3563, 1746 and 366 (retail sends them for some spells with the
//! component and not for others), so they are left out, but for the affiliation of the spells of
//! [`MEASURED_SPELL_SIDES`].
//!
//! The things that trees make ([`nw_content::tree_things`]) have a row too, with no spell state, and
//! with the places of the area spawner that names no slice: what the tree of the thing makes comes
//! out there.
//!
//! The players break a thing whose body takes a swing ([`swung_body`]) and whose death takes
//! it away ([`slice_break`]). Observed (13 corruption cores of five recordings): at the death
//! each timer of its death event starts, and the core goes 2.98 to 3.04 s later, the 3.0 s of
//! its last one.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use nw_content::Tables;
use nw_content::layout::{ContentLayout, SPELL_SLICES};
use nw_content::measured::prefabs::{MEASURED_SPELL_SIDES, MeasuredSide};
use nw_content::player_abilities::rain_shot;
use nw_content::service_table;
use nw_content::slice_signals::SliceSignals;
use nw_content::spell_slices::{
    SliceBody, SliceBreak, SliceHealthRow, SliceMark, SliceRun, SliceShot, SliceTimer, SliceWalk,
    SpellSliceFile, SpellSliceRow,
};
use nw_content::tree_things::{is_brought_thing, is_tree_thing_slice, tree_thing_rows};
use nw_formats::asset_catalog::{DYNAMIC_SLICE_EXTENSION, SLICES_FOLDER};
use nw_formats::mannequin::{CageGrid, parse_tree};
use nw_formats::mannequin_motion::{CHARACTER_RELATIVE_MOVEMENT, MotionSetting, motion_setting};
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_messages::{BundleMember, MemberState, MessageError, VITALS_TYPE_INDEX};
use nw_world::camps::{DAMAGE_RECEIVER, POSITION, VITALS};
use nw_world::level_script::{
    DAMAGEABLE_STRUCTURE_FILTER, GAME_RIGID_BODY_TYPE, LevelScriptError,
    PLAYER_DAMAGEABLE_STRUCTURE_FILTER, ScriptEntity, SpawnerKind, pak_path, slice_script,
};
use nw_world::prefab_slices::{ALC, ALIGN_TO_TERRAIN, GATHERABLE_CONTROLLER};
use nw_world::slice_components::{SlicePart, replicated_components};
use nw_world::stations::{DELAYED_EVENT, OWNERSHIP};

use crate::ai_data::launchers::metres;
use crate::ai_data::{nw_tags, projectile_component};
use crate::collision::PakIndex;
use crate::creature_animations::{
    HIT_VOLUME_FILTER, SliceShape, slice_hit_volumes, slice_mannequin,
};
use crate::creature_reactions::{ACTION_ELEMENT, DEFAULT_ELEMENT};
use crate::encounter_slices::{RowVitals, object_vitals};
use crate::error::ToolError;
use crate::melee_shapes::MS_PER_SECOND;
use crate::slice_events::{EventSlice, Happening, event, field};
use crate::slice_spawns::SliceSpawns;
use crate::slice_states::{
    BEAM_ATTACK, EVENT_TIMELINE, TEMPORARY_AFFILIATION, TIMELINE, member, rest_members,
    temporary_affiliations,
};
use crate::spell_spawns::spawner_deeds;
use crate::spell_throws::is_of_a_mob;
use crate::spell_volumes::mob_category;
use crate::spell_volumes::signals::{tagged_signals, whole_signals};
use crate::world::stream_of;

/// The spell component (member class 2912).
const SPELL: [u8; 16] = 0x2412_ac34_f256_4124_9035_6c73_124d_cfb6_u128.to_be_bytes();
/// The classes a spell entity sends at rest.
const SENT_CLASSES: [[u8; 16]; 7] = [
    DELAYED_EVENT,
    DAMAGE_RECEIVER,
    ALIGN_TO_TERRAIN,
    BEAM_ATTACK,
    GATHERABLE_CONTROLLER,
    EVENT_TIMELINE,
    TIMELINE,
];
/// The ownership's field that sends its state to the clients.
const OWNERSHIP_SENT_FIELD: &str = "m_needsTeamAlignmentInfoOnClient";

/// The vitals component's field that names its vitals row.
pub(crate) const VITALS_ROW_FIELD: &str = "m_rowReference";

/// the collision filters of the bodies that a player's swing meets (`default.collisionfilters`:
/// `PlayerMeleeAttackFilter` collides with `Damageable` and `DamageableStructure`)
const SWUNG_FILTERS: [&str; 4] = [
    "BossShield",
    "Damageable",
    DAMAGEABLE_STRUCTURE_FILTER,
    PLAYER_DAMAGEABLE_STRUCTURE_FILTER,
];

/// the collision filter of a solid (the boulder of the angry earth naga)
const SOLID_FILTER: &str = "Structure";

/// the condition of an action that starts by itself, and the element that holds it
const ACTIVATION_ELEMENT: &str = "ActivationCondition";
const ALWAYS_ELEMENT: &str = "True";
/// the forward part of a speed (x right, y forward, z up)
const AHEAD: usize = 1;

/// What `spell-slices` wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpellSlicesReport {
    /// The file.
    pub path: PathBuf,
    /// The rows.
    pub rows: usize,
    /// The slices the spell rows name.
    pub slices: usize,
    /// Slice paths named but not in the paks.
    pub missing: Vec<String>,
    /// the projectiles without a spell component that no spell throws: they get no row
    pub not_thrown: Vec<String>,
}

/// A spell and, for a slice its caster's row names, that caster.
type SpellKey = (u32, Option<u32>);

/// The pak path of the slice a spell row's prefab path cell `hint` names; `None` when it is empty.
pub(crate) fn prefab_slice(hint: Option<&str>) -> Option<String> {
    let hint = hint?.trim();
    (!hint.is_empty())
        .then(|| format!("{SLICES_FOLDER}{}{DYNAMIC_SLICE_EXTENSION}", pak_path(hint)))
}

/// The slice path of each spell of `tables` (module doc).
pub(crate) fn slice_paths(tables: &Tables) -> BTreeMap<SpellKey, String> {
    let rows = || {
        let sheets = tables.spell_data.iter().flat_map(|table| &table.rows);
        sheets.chain(tree_thing_rows())
    };
    let mut paths = BTreeMap::new();
    let mut without = BTreeSet::new();
    for row in rows() {
        let spell = lowercase_crc32(&row.spell_id);
        match prefab_slice(row.spell_prefab_path.as_deref()) {
            Some(path) => {
                paths.insert((spell, None), path);
            }
            None => {
                without.insert(spell);
            }
        }
    }
    for row in rows() {
        let Some(inner) = row.secondary_spell_id.as_deref().map(str::trim) else {
            continue;
        };
        let inner = lowercase_crc32(inner);
        if !without.contains(&inner) {
            continue;
        }
        if let Some(path) = prefab_slice(row.secondary_prefab_path.as_deref()) {
            paths.insert((inner, Some(lowercase_crc32(&row.spell_id))), path);
        }
    }
    paths
}

/// the slice path of the shots of each rain of `tables`
fn shot_paths(tables: &Tables) -> BTreeMap<SpellKey, String> {
    tables
        .spell_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(rain_shot)
        .filter_map(|(id, prefab)| {
            Some(((lowercase_crc32(&id), None), prefab_slice(Some(prefab))?))
        })
        .collect()
}

/// The vitals rows of `tables` for the things of spells, by lower-case vitals id.
struct HealthRows {
    /// The first state at the row's own level.
    states: RowVitals,
    /// `HealthOverridePercentSpellOwnerMaxHealth`.
    owner_shares: HashMap<String, f32>,
}

impl HealthRows {
    fn of(tables: &Tables) -> Result<Self, ToolError> {
        let by_base: HashMap<String, f32> = tables
            .vitals_base_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                let cell = row
                    .health_override_percent_spell_owner_max_health
                    .as_ref()?;
                let share = cell.trim().parse().ok().filter(|share| *share > 0.0)?;
                Some((row.vitals_id.to_lowercase(), share))
            })
            .collect();
        Ok(Self {
            states: object_vitals(tables, None)?,
            owner_shares: tables
                .vitals_level_variant_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| {
                    let share = by_base.get(&row.base_vitals_id.to_lowercase())?;
                    Some((row.vitals_id.to_lowercase(), *share))
                })
                .collect(),
        })
    }
}

/// the upright body of a sphere (no core) or a capsule on `core_m` of core, its middle `up_m` up
fn upright(up_m: f32, core_m: f32, radius_m: f32) -> SliceBody {
    let height_m = 2.0f32.mul_add(radius_m, core_m);
    SliceBody {
        lift_m: up_m - height_m / 2.0,
        radius_m,
        height_m,
    }
}

/// the body of a component that a hit meets, and the category of the mobs it counts among: a rigid
/// body of a filter of [`SWUNG_FILTERS`] or of a category, or a hit volume on no bone, as a
/// creature has. Observed (retail, `Hive catacombs test 4`, unix ms 1782239867196): a hit takes 425
/// of the 2,174 health of the consort's chains, whose one volume is a hit volume
fn met_body(part: &SlicePart<'_>) -> Option<(SliceBody, Option<&'static str>)> {
    if part.class != GAME_RIGID_BODY_TYPE {
        let volumes = slice_hit_volumes(&[part.element], HIT_VOLUME_FILTER);
        let body = volumes.iter().find_map(|volume| match volume.shape {
            SliceShape::Round {
                core_m, radius_m, ..
            } if volume.bone.is_empty() => Some(upright(volume.offset[2], core_m, radius_m)),
            _ => None,
        })?;
        return Some((body, None));
    }
    let (filter, body) = rigid_body(part)?;
    let category = mob_category(filter);
    (category.is_some() || SWUNG_FILTERS.contains(&filter)).then_some((body, category))
}

/// the solid of a component that stands between a blast and what is behind it
fn cover_body(part: &SlicePart<'_>) -> Option<SliceBody> {
    let (filter, body) = rigid_body(part)?;
    (filter == SOLID_FILTER).then_some(body)
}

/// the collision filter and the body of the rigid body `part`; `None` for a part of another class
/// and for a shape with no radius
fn rigid_body<'a>(part: &SlicePart<'a>) -> Option<(&'a str, SliceBody)> {
    if part.class != GAME_RIGID_BODY_TYPE {
        return None;
    }
    let config = field(part.element, "m_configuration")?;
    let filter = field(config, "m_strFilter")?.as_string().ok()?;
    let shape = field(config, "m_collisionShape")?.children.first()?;
    let metres = |name: &str| field(shape, name)?.as_f32().ok();
    let [_, _, up_m] = field(config, "m_center")
        .and_then(|centre| centre.as_vec3().ok())
        .unwrap_or_default();
    let core_m = metres("m_height").unwrap_or_default();
    Some((filter, upright(up_m, core_m, metres("m_radius")?)))
}

/// how the slice `root` breaks; `None` for one with no body that a hit meets, or whose death does
/// not take it away
fn slice_break(root: &Element) -> Option<SliceBreak> {
    let script = slice_script(root).ok()?;
    let layers = HashMap::new();
    let slice = EventSlice::new(root, &script, &layers);
    let of_class = |class: [u8; 16]| {
        slice.entities.iter().flat_map(move |(id, entity)| {
            let parts = entity.parts.iter().filter(move |part| part.class == class);
            parts.map(move |part| (*id, part))
        })
    };
    let death =
        of_class(VITALS).find_map(|(_, part)| part.field("m_onDeathEvent").and_then(event))?;
    let gone_s = slice.removal_s(&[death])?;
    // the body beside a damage receiver, else the first one
    let takes_hits = |id: u64| of_class(DAMAGE_RECEIVER).any(|(receiver, _)| receiver == id);
    let parts = slice
        .entities
        .iter()
        .flat_map(|(id, entity)| entity.parts.iter().map(move |part| (*id, part)));
    let bodies: Vec<_> = parts
        .clone()
        .filter_map(|(id, part)| Some((id, met_body(part)?)))
        .collect();
    let swung = |(_, (_, category)): &&(u64, (SliceBody, Option<&str>))| category.is_none();
    let (id, (body, category)) = bodies
        .iter()
        .filter(swung)
        .find(|(id, _)| takes_hits(*id))
        .or_else(|| bodies.iter().find(swung))
        .or_else(|| bodies.first())?;
    // metres of a slice
    #[allow(clippy::cast_possible_truncation)]
    let placed = |id: u64, body: &SliceBody| SliceBody {
        lift_m: body.lift_m + script.placement_of(id).translation[2] as f32,
        ..*body
    };
    let cover = parts
        .filter_map(|(id, part)| Some(placed(id, &cover_body(part)?)))
        .next();
    let timers = slice.happens(death).into_iter();
    // seconds of a slice
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some(SliceBreak {
        body: placed(*id, body),
        category: category.map(str::to_owned),
        cover,
        timers: timers
            .filter(|(_, at_s)| *at_s <= 0.0)
            .filter_map(|(what, _)| match what {
                Happening::DelayStarts { component, delay_s } => Some(SliceTimer {
                    component: u8::try_from(component).ok()?,
                    runs_s: delay_s,
                }),
                _ => None,
            })
            .collect(),
        gone_ms: (f64::from(gone_s) * MS_PER_SECOND).round() as u64,
    })
}

/// the places where the tree or the clips of the thing `root` spawn: those of its area spawner that
/// names no slice, as the nine of `naga_corrupted_ventmanager`
pub(crate) fn spawn_marks(root: &Element) -> Result<Vec<SliceMark>, LevelScriptError> {
    let script = slice_script(root)?;
    let names_none = |entity: &&ScriptEntity| {
        let area = entity
            .rules
            .is_some_and(|rules| rules.kind == SpawnerKind::Area);
        area && entity
            .spawner
            .as_ref()
            .is_some_and(|spawner| spawner.slice.is_none() && spawner.alias.is_none())
    };
    let places = script.entities.iter().filter(names_none);
    let marks = places
        .filter_map(|entity| entity.spawner.as_ref())
        .flat_map(|spawner| &spawner.locations)
        .map(|place| {
            let share = script.entity(*place).and_then(|own| own.location_share);
            let place = script.placement_of(*place);
            SliceMark {
                at: metres(place.translation),
                yaw_rad: place.facing_rad(),
                share: share.unwrap_or(1.0),
            }
        });
    Ok(marks.collect())
}

/// The row of the slice `root` for spell 0, without its asset.
fn slice_row(path: &str, root: &Element, rows: &HealthRows) -> Result<SpellSliceRow, ToolError> {
    let components = replicated_components(root);
    // Observed (4 slices of build 25810808 with two): the state goes to the last one.
    let of_class = |class| {
        components
            .iter()
            .rfind(|component| component.class == class)
    };
    let live = |class, type_index: u64| {
        of_class(class).map(|component| format!("{}:{type_index}", component.index))
    };
    let mut members = rest_members(
        components
            .iter()
            .filter(|component| SENT_CLASSES.contains(&component.class)),
    )?;
    if MEASURED_SPELL_SIDES.contains(&path)
        && let Some(component) = of_class(TEMPORARY_AFFILIATION)
    {
        let side = temporary_affiliations(MeasuredSide::Boss.affiliations());
        members.push(hex::encode(member(component, side).encode()?));
    }
    let health = of_class(VITALS)
        .and_then(|component| {
            let row = component.text(VITALS_ROW_FIELD)?.to_lowercase();
            Some((component, rows.states.get(&row)?.clone(), row))
        })
        .map(|(component, state, row)| {
            Ok::<_, MessageError>(SliceHealthRow {
                state: hex::encode(member(component, MemberState::Vitals(state)).encode()?),
                owner_share: rows.owner_shares.get(&row).copied(),
                breaks: slice_break(root),
            })
        })
        .transpose()?;
    let vitals = live(VITALS, VITALS_TYPE_INDEX).filter(|_| health.is_none());
    let walk = of_class(ALC).map(|component| SliceWalk {
        component: u64::from(component.index),
        run: None,
    });
    Ok(SpellSliceRow {
        spell: 0,
        parent: None,
        asset: String::new(),
        spell_component: of_class(SPELL).map(|spell| u64::from(spell.index)),
        ownership_component: of_class(OWNERSHIP)
            .filter(|ownership| ownership.flag(OWNERSHIP_SENT_FIELD))
            .map(|ownership| u64::from(ownership.index)),
        position_component: of_class(POSITION).map(|position| u64::from(position.index)),
        members,
        health,
        walk,
        shot: projectile_component(root)
            .map(|(component, stuck_s, _)| SliceShot { component, stuck_s }),
        nw_tags: nw_tags(root),
        marks: if is_tree_thing_slice(path) {
            spawn_marks(root).map_err(|source| ToolError::SliceScript {
                path: path.to_owned(),
                source,
            })?
        } else {
            Vec::new()
        },
        signals: SliceSignals::default(),
        unfilled: vitals.into_iter().collect(),
    })
}

/// the run ahead that the action list `text` starts by itself: the forced
/// `CharacterRelativeMovement` of an action whose condition is `<True/>`. Observed (retail,
/// `Tempest-f1c82522f0d1fb7d`, 1793387511687): the ogre's ball went 1.5, 5, 7.5 and 11.5 m/s in its
/// first quarters of a second and 11 to 13 m/s after, the 12 m/s at 12 m/s² of its `Nav`
fn own_run(text: &str) -> Option<SliceRun> {
    let root = parse_tree(text).ok()?;
    let mut actions = Vec::new();
    root.descendants(ACTION_ELEMENT, &mut actions);
    actions
        .into_iter()
        .filter(|action| {
            action
                .child(ACTIVATION_ELEMENT)
                .is_ok_and(|starts| starts.child(ALWAYS_ELEMENT).is_ok())
        })
        .find_map(|action| {
            let mut moves = Vec::new();
            action.descendants(CHARACTER_RELATIVE_MOVEMENT, &mut moves);
            let entry = moves.first()?.child(DEFAULT_ELEMENT).ok()?;
            match motion_setting(CHARACTER_RELATIVE_MOVEMENT, entry)? {
                MotionSetting::CharacterRelativeMovement(movement) if movement.forced => {
                    Some(SliceRun {
                        speed_mps: movement.ramp.speed_mps[AHEAD],
                        accel_mps2: movement.ramp.accel_mps2[AHEAD],
                    })
                }
                _ => None,
            }
        })
}

/// the run of each slice of `paths` whose grid has one ([`own_run`])
fn own_runs(index: &PakIndex, paths: &[String]) -> Result<HashMap<String, SliceRun>, ToolError> {
    // the lists of each grid, and the text of each list
    let texts = |paths: Vec<String>| {
        index
            .read_each(&paths, |_, bytes| String::from_utf8(bytes).ok())
            .into_iter()
            .filter_map(|(path, read)| Some((path, read.transpose()?)))
            .map(|(path, read)| Ok((path, read.map_err(crate::source::SourceError::from)?)))
            .collect::<Result<HashMap<String, String>, ToolError>>()
    };
    let mut grids = HashMap::new();
    for (path, read) in index.read_each(paths, |_, bytes| slice_mannequin(&bytes)) {
        if let Some(mannequin) = read.map_err(crate::source::SourceError::from)? {
            grids.insert(path, mannequin.grid);
        }
    }
    let lists: HashMap<String, Vec<String>> = texts(distinct(grids.values()))?
        .into_iter()
        .filter_map(|(grid, text)| {
            let lists = CageGrid::lists(&text).ok()?;
            Some((grid, lists.iter().map(|list| list.pak_path()).collect()))
        })
        .collect();
    let runs: HashMap<String, SliceRun> = texts(distinct(lists.values().flatten()))?
        .into_iter()
        .filter_map(|(list, text)| Some((list, own_run(&text)?)))
        .collect();
    Ok(grids
        .into_iter()
        .filter_map(|(path, grid)| {
            let run = lists.get(&grid)?.iter().find_map(|list| runs.get(list))?;
            Some((path, *run))
        })
        .collect())
}

/// the spells that have a ranged attack of a mob
fn thrown_spells(tables: &Tables) -> BTreeSet<u32> {
    let rows = tables.spell_data.iter().flat_map(|table| &table.rows);
    rows.filter(|row| {
        let profile = row.ranged_attack_profile.as_deref();
        profile.is_some_and(is_of_a_mob)
    })
    .map(|row| lowercase_crc32(&row.spell_id))
    .collect()
}

/// whether the thing of `row` shows where its spell opens: a projectile without the state of its
/// spell shows only as a shot.
///
/// Observed (1,476 recordings): about 90 slices with neither state came as things of their spells
/// (the bombs of the dryads, the pools of the naga, the ground slam of the war hammer)
const fn stands_by_itself(row: &SpellSliceRow) -> bool {
    row.spell_component.is_some() || row.shot.is_none()
}

/// each of `paths` one time, in order
fn distinct<'a>(paths: impl Iterator<Item = &'a String>) -> Vec<String> {
    let paths: BTreeSet<&String> = paths.collect();
    paths.into_iter().cloned().collect()
}

/// Whether the row of the slice `path` in `rows` sends a temporary affiliation.
fn has_side(rows: &HashMap<String, SpellSliceRow>, path: &str) -> bool {
    rows.get(path)
        .into_iter()
        .flat_map(|row| &row.members)
        .filter_map(|member| hex::decode(member).ok())
        .filter_map(|bytes| BundleMember::read_from(&bytes).ok())
        .any(|(member, _)| matches!(member.state, MemberState::TemporaryAffiliation(_)))
}

/// Writes the spell slice file of `layout` from the paks of `index` and the spell rows of
/// `tables`.
///
/// # Errors
///
/// Returns [`ToolError`] when the catalog or a slice cannot be read, or the file cannot be
/// written.
pub fn build_spell_slices(
    index: &PakIndex,
    tables: &Tables,
    layout: &ContentLayout,
) -> Result<SpellSlicesReport, ToolError> {
    let assets = index.slice_assets(SLICES_FOLDER)?;
    let (paths, shots) = (slice_paths(tables), shot_paths(tables));
    let wanted = distinct(paths.values().chain(shots.values()));
    let health = HealthRows::of(tables)?;
    let mut rows = HashMap::new();
    for (path, read) in index.read_each(&wanted, |path, bytes| {
        slice_row(path, &stream_of(path, &bytes)?, &health)
    }) {
        rows.insert(path, read.map_err(crate::source::SourceError::from)??);
    }
    let tagged: Vec<String> = rows
        .iter()
        .filter(|(_, row)| !row.nw_tags.is_empty())
        .map(|(path, _)| path.clone())
        .collect();
    // the spawners of the mines of the restless priest bring them by themselves
    let bring = rows.keys().filter(|path| is_brought_thing(path));
    let bring: BTreeSet<String> = bring.cloned().collect();
    let spawns = SliceSpawns::of_starts(index, tagged.iter().chain(&bring).cloned())?;
    let mut signals = tagged_signals(index, &spawns, &tagged)?;
    signals.extend(whole_signals(index, &spawns, bring)?);
    for (path, signals) in signals {
        if let Some(row) = rows.get_mut(&path) {
            row.signals = signals;
        }
    }
    let others = rows.keys().filter(|path| !is_brought_thing(path));
    for (path, deeds) in spawner_deeds(index, others.cloned().collect())? {
        if let Some(row) = rows.get_mut(&path) {
            row.signals.loads = deeds;
        }
    }
    let walking = |(path, row): (&String, &SpellSliceRow)| row.walk.as_ref().map(|_| path.clone());
    let walkers: Vec<String> = rows.iter().filter_map(walking).collect();
    for (path, run) in own_runs(index, &walkers)? {
        if let Some(walk) = rows.get_mut(&path).and_then(|row| row.walk.as_mut()) {
            walk.run = Some(run);
        }
    }
    let unmet: Vec<String> = MEASURED_SPELL_SIDES
        .iter()
        .filter(|path| !has_side(&rows, path))
        .map(|path| (*path).to_owned())
        .collect();
    if !unmet.is_empty() {
        return Err(ToolError::MeasuredSpellSides(unmet));
    }
    // the shots of the mobs: the arrow of the baroness has no state of its spell
    let thrown = thrown_spells(tables);
    let is_shot = |((spell, _), path): &(&(u32, Option<u32>), &String)| {
        thrown.contains(spell) && rows.get(*path).is_some_and(|row| row.shot.is_some())
    };
    let is_shown = |path: &String| {
        rows.get(path)
            .is_some_and(|row| stands_by_itself(row) || is_tree_thing_slice(path))
    };
    let shot_slices = distinct(paths.iter().filter(is_shot).map(|(_, path)| path));
    let not_thrown = distinct(paths.values())
        .into_iter()
        .filter(|path| rows.contains_key(path) && !is_shown(path) && !shot_slices.contains(path))
        .collect();
    let mut report = SpellSlicesReport {
        path: layout.file(SPELL_SLICES),
        slices: wanted.len(),
        missing: wanted
            .into_iter()
            .filter(|path| !(rows.contains_key(path) && assets.contains_key(path)))
            .collect(),
        not_thrown,
        rows: 0,
    };
    let shown = paths
        .into_iter()
        .filter(|(_, path)| is_shown(path) || shot_slices.contains(path));
    let spells: Vec<SpellSliceRow> = shown
        .chain(shots)
        .filter_map(|((spell, parent), path)| {
            let row = rows.get(&path)?.clone();
            Some(SpellSliceRow {
                spell,
                parent,
                asset: hex::encode(assets.get(&path)?.0),
                shot: row.shot.filter(|_| thrown.contains(&spell)),
                ..row
            })
        })
        .collect();
    report.rows = spells.len();
    service_table::write(&SpellSliceFile { spells }, &report.path)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nw_content::generated::SpellData;
    use nw_content::tree_things::TREE_THINGS;

    use nw_messages::VitalsState;

    use nw_world::level_script::{
        AREA_SPAWNER_TYPE, DESTROY_GDE_TYPE, POINT_LOCATION_TYPE, PROJECTILE_COMPONENT_TYPE,
    };

    use crate::ai_data::STUCK_LIFETIME;
    use crate::creature_animations::tests::{VOLUME_RADIUS_M, hit_volume};
    use crate::slice_events::tests::{DELAY_S, delay, triggers};
    use crate::slice_states::tests::{component, element, slice, slice_of};

    fn row(cells: serde_json::Value) -> SpellData {
        serde_json::from_value(cells).expect("row")
    }

    fn no_rows() -> HealthRows {
        HealthRows {
            states: RowVitals::new(),
            owner_shares: HashMap::new(),
        }
    }

    #[test]
    fn a_thing_with_health_has_the_state_of_its_vitals_row() {
        const ROW: &str = "Test_Core";
        const VITALS_ID: u32 = 7;
        const SHARE: f32 = 0.5;
        let root = slice(
            true,
            vec![
                component(SPELL, 2, Vec::new()),
                component(
                    VITALS,
                    1,
                    vec![element(VITALS_ROW_FIELD, ROW.as_bytes(), Vec::new())],
                ),
            ],
        );
        let state = VitalsState::creature(30, 30, VITALS_ID, 0, 5);
        let rows = HealthRows {
            states: RowVitals::from([(ROW.to_lowercase(), state.clone())]),
            owner_shares: HashMap::from([(ROW.to_lowercase(), SHARE)]),
        };
        let row = |rows: &HealthRows| slice_row("", &root, rows).expect("states");
        let known = row(&rows);
        assert_eq!(known.unfilled, [""; 0]);
        let health = known.health.expect("its health");
        assert_eq!(health.owner_share, Some(SHARE));
        let bytes = hex::decode(health.state).expect("hex");
        let (member, _) = BundleMember::read_from(&bytes).expect("a member");
        assert_eq!(
            (member.component, member.state),
            (1, MemberState::Vitals(state))
        );
        let unknown = row(&no_rows());
        assert_eq!(
            (unknown.health, unknown.unfilled),
            (None, vec!["1:15".to_owned()])
        );
    }

    /// as `Priest_RollingDeath_Actions.actionlist`, the ball of the ogre
    #[test]
    fn a_thing_runs_by_the_action_that_starts_by_itself() {
        let list = |starts: &str, forced: bool| {
            format!(
                r#"<ActionList><Actions>
                <Action Name="Idle" FragmentName=""><ActivationCondition><True/>
                </ActivationCondition><Activities/></Action>
                <Action Name="Nav" FragmentName=""><ActivationCondition>{starts}
                </ActivationCondition><Activities><CharacterRelativeMovement>
                <Default Forced="{forced}" Speed="0.00,12.00,0.00" Accel="0.00,10.00,0.00"/>
                </CharacterRelativeMovement></Activities></Action>
                </Actions><Conditions/></ActionList>"#
            )
        };
        assert_eq!(
            own_run(&list("<True/>", true)),
            Some(SliceRun {
                speed_mps: 12.0,
                accel_mps2: 10.0
            })
        );
        assert_eq!(own_run(&list("<IfDead/>", true)), None);
        assert_eq!(own_run(&list("<True/>", false)), None);
    }

    /// retail: the bomb of the dryad mushroom (146 cards) has no spell state; the shots without one,
    /// as `ai_mage_spell_ball`, show as shots
    #[test]
    fn only_a_shot_without_a_spell_state_does_not_stand_by_itself() {
        let stands = |parts: Vec<Element>| {
            let row = slice_row("", &slice(true, parts), &no_rows()).expect("states");
            stands_by_itself(&row)
        };
        let position = || component(POSITION, 3, Vec::new());
        let shot = || {
            let stuck = element(STUCK_LIFETIME, &0.7_f32.to_be_bytes(), Vec::new());
            component(PROJECTILE_COMPONENT_TYPE, 2, vec![stuck])
        };
        assert!(stands(vec![position()]));
        assert!(!stands(vec![position(), shot()]));
        assert!(stands(vec![
            position(),
            shot(),
            component(SPELL, 4, Vec::new())
        ]));
    }

    #[test]
    fn a_thing_that_moves_names_its_movement_state() {
        let root = slice(
            true,
            vec![
                component(SPELL, 2, Vec::new()),
                component(ALC, 5, Vec::new()),
            ],
        );
        let row = slice_row("", &root, &no_rows()).expect("states");
        let expected = SliceWalk {
            component: 5,
            run: None,
        };
        assert_eq!((row.walk, row.unfilled), (Some(expected), Vec::new()));
    }

    /// as a corruption core: the death starts a timer, and its end takes it away
    #[test]
    fn players_break_a_thing_with_a_body_that_a_swing_meets() {
        const WHOLE: u64 = 1;
        const GONE: u64 = 2;
        const LAST: u64 = 3;
        const RADIUS_M: f32 = 1.0;
        const CORE_M: f32 = 3.0;
        const UP_M: f32 = 0.5;
        const VOLUME_CLASS: [u8; 16] = [0x7a; 16];
        let metres = |name: &str, value: f32| element(name, &value.to_be_bytes(), Vec::new());
        let thing = |body: Element| {
            let whole = vec![
                component(VITALS, 1, vec![triggers("m_onDeathEvent", GONE)]),
                body,
                component(DAMAGE_RECEIVER, 3, Vec::new()),
            ];
            let gone = vec![delay(12, "m_startDelayOnTrigger", Some(LAST))];
            let last = vec![component(DESTROY_GDE_TYPE, 13, Vec::new())];
            slice_break(&slice_of(vec![
                (WHOLE, true, whole),
                (GONE, true, gone),
                (LAST, true, last),
            ]))
        };
        let rigid = |filter: &str, core_m: f32| {
            let fields = vec![metres("m_radius", RADIUS_M), metres("m_height", core_m)];
            let centre: Vec<u8> = [0.0, 0.0, UP_M]
                .into_iter()
                .flat_map(f32::to_be_bytes)
                .collect();
            let config = vec![
                element("m_strFilter", filter.as_bytes(), Vec::new()),
                element("m_center", &centre, Vec::new()),
                element(
                    "m_collisionShape",
                    &[],
                    vec![element("element", &[], fields)],
                ),
            ];
            let config = vec![element("m_configuration", &[], config)];
            component(GAME_RIGID_BODY_TYPE, 2, config)
        };
        let volume = |bone: &str| {
            let fields = hit_volume("Pylon", bone, [0.0, 0.0, UP_M], CORE_M, "").children;
            component(VOLUME_CLASS, 2, fields)
        };
        let expected = |radius_m: f32, core_m: f32| {
            let height_m = 2.0f32.mul_add(radius_m, core_m);
            Some(SliceBreak {
                body: SliceBody {
                    lift_m: UP_M - height_m / 2.0,
                    radius_m,
                    height_m,
                },
                category: None,
                cover: None,
                timers: vec![SliceTimer {
                    component: 12,
                    runs_s: DELAY_S,
                }],
                gone_ms: 2_000,
            })
        };
        assert_eq!(thing(rigid("BossShield", 0.0)), expected(RADIUS_M, 0.0));
        let blade = thing(rigid("Damageable", CORE_M));
        assert_eq!(blade, expected(RADIUS_M, CORE_M), "a core and two caps");
        let boulder = SliceBreak {
            category: Some("AncientGuardian".to_owned()),
            ..expected(RADIUS_M, 0.0).expect("a thing")
        };
        let guardian = thing(rigid("AncientGuardian", 0.0));
        assert_eq!(guardian, Some(boulder), "the volumes for that category");
        assert_eq!(thing(rigid("Structure", 0.0)), None, "nothing breaks it");
        assert_eq!(thing(volume("")), expected(VOLUME_RADIUS_M, CORE_M));
        assert_eq!(thing(volume("Spine1")), None, "a limb has no place here");
    }

    /// as the nine places of `naga_corrupted_ventmanager`; a spawner that names its slice makes that
    /// one alone
    #[test]
    fn what_a_things_tree_makes_comes_out_at_its_open_spawner() {
        const TURN_RAD: f32 = 0.9416;
        const SHARE: f32 = 0.001;
        /// where the text of an asset starts, after its length
        const HINT_LENGTH_AT: usize = 48;
        const HINT: &str = "slices/vent.dynamicslice";
        let id = |name: &str, id: u64| {
            let own = element("id", &id.to_be_bytes(), Vec::new());
            element(name, &[], vec![own])
        };
        let place = |at: [f32; 3], share: Option<f32>| {
            let (sin, cos) = TURN_RAD.sin_cos();
            let columns = [[cos, sin, 0.0], [-sin, cos, 0.0], [0.0, 0.0, 1.0], at];
            let cells: Vec<u8> = columns
                .into_iter()
                .flatten()
                .flat_map(f32::to_be_bytes)
                .collect();
            let mut parts = vec![element(
                "element",
                &[],
                vec![element("m_localTM", &cells, Vec::new())],
            )];
            parts.extend(share.map(|share| {
                let share = element("m_probability", &share.to_be_bytes(), Vec::new());
                Element {
                    type_id: POINT_LOCATION_TYPE,
                    ..element("element", &[], vec![share])
                }
            }));
            parts
        };
        let spawner = |hint: Option<&str>, places: &[u64]| {
            let places = places
                .iter()
                .map(|place| element("element", &[], vec![id("EntityId", *place)]))
                .collect();
            let asset = hint.map(|hint| {
                let mut bytes = vec![7; 16];
                bytes.resize(HINT_LENGTH_AT, 0);
                bytes.extend((hint.len() as u64).to_be_bytes());
                bytes.extend(hint.as_bytes());
                element("m_sliceAsset", &bytes, Vec::new())
            });
            let mut fields = vec![
                element("m_liveCount", &1_u32.to_be_bytes(), Vec::new()),
                element("m_locations", &[], places),
            ];
            fields.extend(asset);
            vec![Element {
                type_id: AREA_SPAWNER_TYPE,
                ..element("element", &[], fields)
            }]
        };
        let (first, second) = ([1.341, -0.979, -0.143], [12.31, 14.73, 0.012]);
        let root = slice_of(vec![
            (1, true, spawner(None, &[3, 4])),
            (2, true, spawner(Some(HINT), &[4])),
            (3, true, place(first, None)),
            (4, true, place(second, Some(SHARE))),
        ]);
        let marks = spawn_marks(&root).expect("a slice");
        let read: Vec<_> = marks.iter().map(|mark| (mark.at, mark.share)).collect();
        assert_eq!(read, [(first, 1.0), (second, SHARE)]);
        assert!(
            marks
                .iter()
                .all(|mark| (mark.yaw_rad - TURN_RAD).abs() < 1e-5)
        );
    }

    #[test]
    fn a_spell_of_a_measured_side_sends_it() {
        let root = slice(
            true,
            vec![
                component(SPELL, 1, Vec::new()),
                component(TEMPORARY_AFFILIATION, 4, Vec::new()),
            ],
        );
        let sent = |path: &str| {
            let row = slice_row(path, &root, &no_rows()).expect("a state");
            has_side(&HashMap::from([(path.to_owned(), row)]), path)
        };
        for path in MEASURED_SPELL_SIDES {
            assert!(sent(path), "{path}");
        }
        assert!(!sent(
            "slices/characters/spellslices/test_spell.dynamicslice"
        ));
        assert!(!has_side(&HashMap::new(), MEASURED_SPELL_SIDES[0]));
    }

    #[test]
    fn a_spell_without_a_prefab_takes_the_one_of_each_spell_that_casts_it() {
        let rows = vec![
            row(
                serde_json::json!({"spell_id": "Throw", "spell_prefab_path": "Spells\\Throw",
                "secondary_spell_id": "Boom", "secondary_prefab_path": "spells/boom"}),
            ),
            row(serde_json::json!({"spell_id": "FarThrow",
                "secondary_spell_id": "Boom", "secondary_prefab_path": "spells/farboom"})),
            row(serde_json::json!({"spell_id": "Boom", "spell_prefab_path": " "})),
            row(serde_json::json!({"spell_id": "Cast",
                "secondary_spell_id": "Throw", "secondary_prefab_path": "spells/other"})),
        ];
        let tables = Tables {
            spell_data: vec![nw_content::table::Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows,
            }],
            ..Tables::default()
        };
        let id = lowercase_crc32;
        let slice = |name: &str| format!("slices/spells/{name}.dynamicslice");
        // the last thing has its row in the game
        let things = tree_thing_rows().iter().map(|row| {
            let own = TREE_THINGS.iter().find(|thing| thing.spell == row.spell_id);
            let path = own.expect("a thing").slice.to_owned();
            ((id(&row.spell_id), None), path)
        });
        let expected: BTreeMap<SpellKey, String> = [
            ((id("Throw"), None), slice("throw")),
            ((id("Boom"), Some(id("Throw"))), slice("boom")),
            ((id("Boom"), Some(id("FarThrow"))), slice("farboom")),
        ]
        .into_iter()
        .chain(things)
        .collect();
        assert_eq!(slice_paths(&tables), expected);
    }
}
