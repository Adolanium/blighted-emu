// SPDX-License-Identifier: AGPL-3.0-or-later
//! The status effect areas of the level and of the open spell areas' slices
//! ([`nw_world::effect_areas`]; findings `2026-11-13-catacomb-erosion.md` section C10): the
//! `ApplyBlight`, `ApplyCurse`, `Env_SulfurPool_DoT` and `Fatigue` volumes of the level's chunks
//! and the Fulgoris gas and spew pools, the jump pads' `GM_JumpPad_*` volumes, the lava, the
//! braziers and the kill pits (`Dungeon_FallToDeath`), and the pools that creatures leave.
//! Each gives its effects to the living players in its volume; the affliction runtime
//! ([`super::afflictions`]) then ticks their meters, and the player's script scales a jump by a
//! held jump pad effect ([`nw_sim_core::slayer_script::HeldStatusEffect`]).
//!
//! **Observed** (`CATACOMBS6`, the gas of `AI_Fulgoris_Blight_Self_Destruct_Catacombs`, initial
//! and reapplication delays 0.5 s, `m_removeOnExit` off): the player's `AI_Fulgoris_Gas` came
//! again about every 0.5 s while it stood in the gas (applications 1 to 9 from 1310.975 s, each
//! one back to a 19.8 s rest), its blight ticks kept their 1 s beat (+5.0 a second from
//! 1310.842 s), and it held the effect after it left until its 20 s ran out (a new application 1
//! at 1336.306 s).
//!
//! **Observed** (client `FUN_143fe6ca0`, the server facet's entry handler, and `FUN_143ff3af0`,
//! its `RemoveStatusEffects`): an entry waits the area's initial delay, then the area removes its
//! `m_removeStatusEffects` from the character once and gives its effects; only the effects come
//! again. **Observed** (`99a_msq_05_unblockfountain`, the Everfall curse patches): a player in
//! several overlapping areas holds one `ApplyCurseL1` whose wire count is the number of
//! applications not taken back, and leaving one area lowers it without ending the effect
//! ([`super::status_effects::StatusEffects::withdraw`]).
//!
//! The areas an encounter stage spawns ([`nw_world::effect_areas::StageAreas`]) stand while
//! the part of the server that runs the stage keeps them open
//! ([`SimWorld::open_stage_areas`], [`SimWorld::close_stage_areas`]: the invasion's defense
//! stage, [`super::invasions`]); they apply as no one, as the level areas do, and their closing
//! takes back what they gave, as a spell area's end does.
//!
//! The areas of an encounter's slice and of the slices its stages spawn
//! ([`nw_world::effect_areas::EffectAreas::slices`], in the slice's own space) stand where the
//! dungeon script places their slice, turned with it, from [`SimWorld::open_slice_areas`] to
//! [`SimWorld::close_slice_areas`] ([`super::dungeon_script`]: the darkness hazards of the
//! corrupted breaches and of the Myrkgard events); they apply as no one too. So do those that
//! the shot of a launcher leaves where it lands ([`super::launchers`]), those of a gate's slice while
//! the gate stands, and those of the level script's own slice while its gates are there
//! ([`super::gates`]): the script and the states of a gate turn single ones on and off
//! ([`SimWorld::turn_slice_areas`]).
//!
//! The areas that a creature carries ([`nw_world::effect_areas::EffectAreas::creatures`]) go with it
//! while it lives. **Observed** (retail): the ticks of the poison of an earth wolf name that wolf as
//! the attacker and take the 2.0 % of the row's own share, nothing for its damage. **Inferred**: the
//! time of an area that its slice turns on later counts from when its creature wakes.
//!
//! **Inferred**: an area without a reapplication delay gives its effects once per entry; a
//! player that leaves an area with `m_removeOnExit` (every level area found), dies in it, or
//! stays in it when its spell ends, loses the applications that area gave; the level areas
//! apply as no one (source 0). A player is in an area while its feet are. A spell's slice areas
//! stand in the spell's frame, turned with it, from and until their own times and along their own
//! way ([`nw_world::effect_areas::AreaPlay`]); whom they take goes by their caster
//! ([`AreaTargets`]): the players are the foes of a mob, and a player's friends are those who are
//! not its PvP foes.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use bevy_ecs::entity::Entity;
use nw_bus::MobGhost;
use nw_content::status_effects::StatusEffectRule;
use nw_formats::objectstream::{UUID_SIZE, lowercase_crc32};
use nw_formats::rigid::Rigid;
use nw_sim_core::Position;
use nw_world::collision::{Affine, IDENTITY_AFFINE, compose, place_of};
use nw_world::collision_index::{Bounds, BoxGrid};
use nw_world::effect_areas::{AreaRules, AreaTargets, EffectArea};

use super::hit_shape::body_frame;
use super::ice_pylons::IcePylon;
use super::status_effects::{Application, SpellGiver};
use super::{Body, Player, SimWorld, Vitals};
use crate::player_content::PlayerContent;

/// How a level area gives its effects: as no character.
const LEVEL_AREA: Application = Application::plain(0);
/// The next application of a character in an area that gives its effects once per entry.
const NEVER_MS: u64 = u64::MAX;

/// A character in an area, when the area next gives it its effects (server ms), and how many
/// applications it gave since the entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Inside<T> {
    who: T,
    next_ms: u64,
    given: u8,
}

/// What one step of an area does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AreaStep<T> {
    /// The characters whose first application since their entry comes now: the area removes
    /// its `removes` from them, then gives them its effects.
    entered: Vec<T>,
    /// The characters it gives its effects again.
    again: Vec<T>,
    /// The characters that lose its effects (they left an area with `m_removeOnExit`), each
    /// with the applications the area gave it.
    lost: Vec<(T, u8)>,
}

/// who gives the effects of an area
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Giver {
    /// no one. `breaker`: the player whose hit turned it on, whose health loss of a mob it is
    Level { breaker: Option<u64> },
    /// the caster `source` of its spell, which hits for `hit_amount`
    Caster { source: u64, hit_amount: f64 },
}

/// an open spell area as its slice's effect areas see it
#[derive(Debug, Clone)]
struct OpenSpell {
    /// its number ([`super::spell_areas::SpellArea::ground`])
    ground: u64,
    source: u64,
    spell: String,
    starts_ms: u64,
    frame: Rigid,
    hit_amount: f64,
    /// the player that cast it
    player: Option<Entity>,
}

/// the players in the effect areas of an open spell area
#[derive(Debug, Clone)]
struct SpellRuns {
    /// its number ([`super::spell_areas::SpellArea::ground`])
    ground: u64,
    source: u64,
    spell: String,
    /// by area of its slice
    runs: Vec<Vec<Inside<Entity>>>,
}

/// a creature that carries areas: its number and its slice
type Carrier = (u64, [u8; UUID_SIZE]);

/// the players in the areas that a creature carries
#[derive(Debug, Clone)]
struct CarriedRuns {
    /// since when it is awake
    since_ms: u64,
    /// by area of its slice
    runs: Vec<Vec<Inside<Entity>>>,
}

/// The open areas of an encounter stage, in the world, and the players in each.
#[derive(Debug, Clone)]
struct OpenStage {
    /// The stage's name.
    stage: String,
    areas: Vec<EffectArea>,
    runs: Vec<Vec<Inside<Entity>>>,
}

/// an open area of a slice, and the players in it
#[derive(Debug, Clone)]
struct OpenArea {
    /// in the world; one with times of its own in the space of its slice
    area: EffectArea,
    run: Vec<Inside<Entity>>,
    /// what a script or a gate made it last; `None`: its own times count
    turned: Option<bool>,
}

impl OpenArea {
    /// the area in the world, `since_ms` after its slice came to `place`; `None` while it is off
    fn standing(&self, place: &Affine, since_ms: u64) -> Option<Cow<'_, EffectArea>> {
        if self.turned == Some(false) {
            return None;
        }
        let Some(plays) = &self.area.plays else {
            return Some(Cow::Borrowed(&self.area));
        };
        let way = match (plays.place_at(since_ms), self.turned) {
            (Some(way), _) => way,
            (None, Some(true)) => Rigid::IDENTITY,
            (None, _) => return None,
        };
        let way = place_of(way.rotation, 1.0, way.translation);
        Some(Cow::Owned(self.area.placed(&compose(place, &way))))
    }
}

/// an area that is turned on or off later
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DueTurn {
    at_ms: u64,
    area: usize,
    on: bool,
}

/// The open areas of a slice that something placed.
#[derive(Debug, Clone)]
struct OpenSlice {
    /// Its handle ([`SimWorld::open_slice_areas`]).
    handle: u64,
    /// the world from the slice's space
    place: Affine,
    opened_ms: u64,
    areas: Vec<OpenArea>,
    /// in the order they come
    due: Vec<DueTurn>,
}

impl OpenSlice {
    /// turns the areas whose time came by `now_ms`
    fn turn_due(&mut self, now_ms: u64) {
        let later = self.due.partition_point(|turn| turn.at_ms <= now_ms);
        for turn in self.due.drain(..later) {
            if let Some(open) = self.areas.get_mut(turn.area) {
                open.turned = Some(turn.on);
            }
        }
    }
}

/// The boxes of the level areas of one content and their grid, made once: the level areas
/// never move.
#[derive(Debug, Clone)]
struct LevelBoxes {
    /// The content they were made from.
    content: Arc<PlayerContent>,
    /// By level area, in the file's order.
    bounds: Vec<Bounds>,
    grid: BoxGrid,
}

impl LevelBoxes {
    fn of(content: &Arc<PlayerContent>, level: &[&EffectArea]) -> Self {
        let bounds: Vec<Bounds> = level.iter().map(|area| area.bounds()).collect();
        Self {
            content: Arc::clone(content),
            grid: BoxGrid::of(&bounds, |bounds| bounds),
            bounds,
        }
    }
}

/// The players in each effect area.
#[derive(Debug, Clone, Default)]
pub(super) struct EffectAreaRuns {
    /// By level area, in the file's order.
    level: Vec<Vec<Inside<Entity>>>,
    /// The boxes of the level areas, made at the first tick of each content.
    level_boxes: Option<LevelBoxes>,
    /// the open spell areas whose slice has effect areas
    spells: Vec<SpellRuns>,
    /// The open stage areas, in the order they opened.
    stages: Vec<OpenStage>,
    /// The open areas of placed slices, in the order they opened.
    slices: Vec<OpenSlice>,
    /// those of the living creatures that are awake
    carried: BTreeMap<Carrier, CarriedRuns>,
    /// The handles of slices and the numbers of spell areas given so far.
    handles: u64,
}

/// The world place of a slice standing at `at`, turned `yaw_deg` counter-clockwise about the up
/// axis, `scale` times its size.
pub(super) fn yaw_place(at: [f32; 3], yaw_deg: f32, scale: f32) -> Affine {
    let (sin, cos) = yaw_deg.to_radians().sin_cos();
    let (sin, cos) = (sin * scale, cos * scale);
    let [x, y, z] = at;
    [
        [cos, -sin, 0.0, x],
        [sin, cos, 0.0, y],
        [0.0, 0.0, scale, z],
    ]
}

/// the players of `players` in `area` of a slice that stands at `frame`, `since_ms` after it came;
/// nobody while the area is off
fn standing_in(
    area: &EffectArea,
    frame: &Rigid,
    since_ms: u64,
    players: &[(Entity, Position)],
) -> Vec<Entity> {
    let place = match &area.plays {
        Some(plays) => plays.place_at(since_ms).map(|way| frame.then_local(&way)),
        None => Some(*frame),
    };
    let Some(place) = place else {
        return Vec::new();
    };
    let bounds = area.bounds_at(&place_of(place.rotation, 1.0, place.translation));
    let into = place.inverse();
    let within = |at: [f32; 3]| bounds.holds(at) && (area.boxed || area.contains(into.apply(at)));
    players
        .iter()
        .filter(|(_, at)| within([at.x, at.y, at.z]))
        .map(|(entity, _)| *entity)
        .collect()
}

/// One step of an area with `rules` at `now_ms`, whose volume holds `present` now (module
/// text).
pub(super) fn step<T: Copy + PartialEq>(
    inside: &mut Vec<Inside<T>>,
    present: &[T],
    rules: AreaRules,
    now_ms: u64,
) -> AreaStep<T> {
    let left: Vec<(T, u8)> = inside
        .iter()
        .filter(|held| !present.contains(&held.who))
        .map(|held| (held.who, held.given))
        .collect();
    inside.retain(|held| present.contains(&held.who));
    for who in present {
        if !inside.iter().any(|held| held.who == *who) {
            inside.push(Inside {
                who: *who,
                next_ms: now_ms.saturating_add(rules.initial_delay_ms),
                given: 0,
            });
        }
    }
    let mut entered = Vec::new();
    let mut again = Vec::new();
    for held in inside.iter_mut().filter(|held| now_ms >= held.next_ms) {
        if held.given == 0 {
            entered.push(held.who);
        } else {
            again.push(held.who);
        }
        held.given = held.given.saturating_add(1);
        held.next_ms = if rules.reapply_ms == 0 {
            NEVER_MS
        } else {
            now_ms.saturating_add(rules.reapply_ms)
        };
    }
    AreaStep {
        entered,
        again,
        lost: if rules.remove_on_exit {
            left
        } else {
            Vec::new()
        },
    }
}

impl<T: Copy> AreaStep<T> {
    /// the same step for the characters that `to` knows
    fn of_those<U>(&self, mut to: impl FnMut(T) -> Option<U>) -> AreaStep<U> {
        let mut known = |whos: &[T]| whos.iter().filter_map(|who| to(*who)).collect();
        let (entered, again) = (known(&self.entered), known(&self.again));
        let lost = self.lost.iter();
        AreaStep {
            entered,
            again,
            lost: lost
                .filter_map(|(who, given)| Some((to(*who)?, *given)))
                .collect(),
        }
    }
}

impl SimWorld {
    /// One step of every effect area at the server time: the level's areas, and the areas of
    /// the slices of the open spell areas (module text).
    pub(super) fn tick_effect_areas(&mut self) {
        let content = Arc::clone(&self.content);
        let areas = &content.effect_areas;
        if areas.is_empty() && self.effect_area_runs.slices.is_empty() {
            return;
        }
        let now_ms = self.server_ms;
        let players: Vec<(Entity, Position)> = self
            .world
            .query::<(Entity, &Player, &Body, &Vitals)>()
            .iter(&self.world)
            .filter(|(_, _, _, vitals)| !vitals.is_dead())
            .map(|(entity, _, body, _)| (entity, body.motion.position()))
            .collect();
        // The box first: a load run with 110 players spent a seventh of the sim's time in the
        // mesh test of every level area for every player (profile, 2026-11-15).
        let holds = |area: &EffectArea, bounds: &Bounds, point: [f32; 3]| {
            bounds.holds(point) && area.contains(point)
        };
        let within = |area: &EffectArea, bounds: &Bounds| -> Vec<Entity> {
            players
                .iter()
                .filter(|_| area.targets != AreaTargets::Friends)
                .filter(|(_, at)| holds(area, bounds, [at.x, at.y, at.z]))
                .map(|(entity, _)| *entity)
                .collect()
        };
        let level: Vec<&EffectArea> = areas.levels.values().flatten().collect();
        self.effect_area_runs.level.resize(level.len(), Vec::new());
        let boxes = self
            .effect_area_runs
            .level_boxes
            .take()
            .filter(|boxes| Arc::ptr_eq(&boxes.content, &content))
            .unwrap_or_else(|| LevelBoxes::of(&content, &level));
        // An area with no player in its box and none from before gives and takes nothing: only
        // the areas near a player and the areas that hold one run, in the file's order.
        let mut due: Vec<usize> = players
            .iter()
            .flat_map(|(_, at)| boxes.grid.at(at.x, at.y))
            .map(|&index| index as usize)
            .chain(
                self.effect_area_runs
                    .level
                    .iter()
                    .enumerate()
                    .filter(|(_, run)| !run.is_empty())
                    .map(|(index, _)| index),
            )
            .collect();
        due.sort_unstable();
        due.dedup();
        for index in due {
            let area = level[index];
            let present = within(area, &boxes.bounds[index]);
            let done = step(
                &mut self.effect_area_runs.level[index],
                &present,
                area.rules,
                now_ms,
            );
            self.run_effect_area(area, LEVEL_AREA, &done, now_ms);
        }
        self.effect_area_runs.level_boxes = Some(boxes);
        let mut stages = std::mem::take(&mut self.effect_area_runs.stages);
        for open in &mut stages {
            for (area, run) in open.areas.iter().zip(&mut open.runs) {
                let present = within(area, &area.bounds());
                let done = step(run, &present, area.rules, now_ms);
                self.run_effect_area(area, LEVEL_AREA, &done, now_ms);
            }
        }
        self.effect_area_runs.stages = stages;
        let mut slices = std::mem::take(&mut self.effect_area_runs.slices);
        for open in &mut slices {
            open.turn_due(now_ms);
            let since_ms = now_ms.saturating_sub(open.opened_ms);
            for own in &mut open.areas {
                let standing = own.standing(&open.place, since_ms);
                let present = standing.map_or_else(Vec::new, |area| within(&area, &area.bounds()));
                let done = step(&mut own.run, &present, own.area.rules, now_ms);
                self.run_effect_area(&own.area, LEVEL_AREA, &done, now_ms);
            }
        }
        self.effect_area_runs.slices = slices;
        self.step_carried_areas(&players, now_ms);
        let open = self.open_spells(now_ms);
        let (kept, ended): (Vec<_>, Vec<_>) = std::mem::take(&mut self.effect_area_runs.spells)
            .into_iter()
            .partition(|known| open.iter().any(|open| open.ground == known.ground));
        self.effect_area_runs.spells = kept;
        for SpellRuns {
            source,
            spell,
            runs,
            ..
        } in ended
        {
            for (area, run) in areas.of_spell(&spell).iter().zip(runs) {
                self.close_effect_area(area, Application::plain(source), &run, now_ms);
            }
        }
        for OpenSpell {
            ground,
            source,
            spell,
            starts_ms,
            frame,
            hit_amount,
            player,
        } in open
        {
            let giver = Application {
                hit_amount,
                ..Application::plain(source)
            };
            let slice_areas = areas.of_spell(&spell);
            let index = match self
                .effect_area_runs
                .spells
                .iter()
                .position(|known| known.ground == ground)
            {
                Some(index) => index,
                None => {
                    self.effect_area_runs.spells.push(SpellRuns {
                        ground,
                        source,
                        spell,
                        runs: vec![Vec::new(); slice_areas.len()],
                    });
                    self.effect_area_runs.spells.len() - 1
                }
            };
            for (slot, area) in slice_areas.iter().enumerate() {
                let since_ms = now_ms.saturating_sub(starts_ms);
                let mut present = standing_in(area, &frame, since_ms, &players);
                present.retain(|entity| self.spell_area_takes(player, area.targets, *entity));
                let done = step(
                    &mut self.effect_area_runs.spells[index].runs[slot],
                    &present,
                    area.rules,
                    now_ms,
                );
                self.run_effect_area(area, giver, &done, now_ms);
            }
        }
    }

    /// one step of the areas that the living creatures carry, for `players`. some reach far: 50 m
    /// the cold of the ice guardian's trial. a creature that dies, goes or sleeps takes back what
    /// they gave
    fn step_carried_areas(&mut self, players: &[(Entity, Position)], now_ms: u64) {
        let content = Arc::clone(&self.content);
        let areas = &content.effect_areas;
        if areas.creatures.is_empty() {
            return;
        }
        let shown = |(mob, place, state): (u64, Position, MobGhost)| {
            let look = content.mob_looks.look(state.vitals_id, state.asset)?;
            Some((mob, place, look.asset.id))
        };
        let carriers: Vec<(u64, Position, [u8; UUID_SIZE])> = self
            .mobs
            .awake_states()
            .filter(|(mob, _, _)| self.mobs.lives(*mob))
            .filter_map(shown)
            .filter(|(_, _, slice)| !areas.of_creature(*slice).is_empty())
            .collect();
        let mut known = std::mem::take(&mut self.effect_area_runs.carried);
        for (mob, place, slice) in carriers {
            let own = areas.of_creature(slice);
            let frame = body_frame(place, self.mobs.facing(mob).unwrap_or_default());
            let mut carried = known.remove(&(mob, slice)).unwrap_or_else(|| CarriedRuns {
                since_ms: now_ms,
                runs: vec![Vec::new(); own.len()],
            });
            let since_ms = now_ms.saturating_sub(carried.since_ms);
            for (area, run) in own.iter().zip(&mut carried.runs) {
                let mut present = standing_in(area, &frame, since_ms, players);
                present.retain(|_| area.targets != AreaTargets::Friends);
                let done = step(run, &present, area.rules, now_ms);
                self.run_effect_area(area, Application::plain(mob), &done, now_ms);
            }
            self.effect_area_runs.carried.insert((mob, slice), carried);
        }
        for ((mob, slice), carried) in known {
            for (area, run) in areas.of_creature(slice).iter().zip(&carried.runs) {
                self.close_effect_area(area, Application::plain(mob), run, now_ms);
            }
        }
    }

    /// the spell areas and the ice pylons open at `now_ms` whose slice has effect areas
    fn open_spells(&mut self, now_ms: u64) -> Vec<OpenSpell> {
        let numbers = &mut self.effect_area_runs.handles;
        let pylons = self.ice_pylons.iter_mut().map(IcePylon::area_mut);
        for spell_area in self.spell_areas.iter_mut().chain(pylons) {
            spell_area.number_ground(numbers);
        }
        let mut open: Vec<OpenSpell> = Vec::new();
        let pylons = self.ice_pylons.iter().filter_map(IcePylon::open_area);
        for spell_area in self.spell_areas.iter().chain(pylons) {
            let Some((source, spell, starts_ms, _)) = spell_area.open_slice(now_ms) else {
                continue;
            };
            if self.content.effect_areas.of_spell(spell).is_empty() {
                continue;
            }
            open.push(OpenSpell {
                ground: spell_area.ground(),
                source,
                spell: spell.to_owned(),
                starts_ms,
                frame: self.area_frame(spell_area),
                hit_amount: spell_area.slice_hit_amount(&self.content.spell_slices),
                player: spell_area.player_caster(),
            });
        }
        open
    }

    /// whether an area for `targets` of a spell takes the player `entity`; `caster`: the player
    /// that cast it, `None` for a mob or a game mode
    fn spell_area_takes(
        &self,
        caster: Option<Entity>,
        targets: AreaTargets,
        entity: Entity,
    ) -> bool {
        let Some(caster) = caster else {
            return targets != AreaTargets::Friends;
        };
        match targets {
            AreaTargets::All => true,
            AreaTargets::Friends => caster == entity || !self.pvp_foes(caster, entity),
            AreaTargets::Foes => caster != entity && self.pvp_foes(caster, entity),
        }
    }

    /// Opens the areas that the stages named `stage` spawn and that stand where `within` holds
    /// (module text); they give their effects from the next step on. A stage that is open
    /// already stays as it is.
    pub(super) fn open_stage_areas(&mut self, stage: &str, within: impl Fn([f32; 3]) -> bool) {
        if self
            .effect_area_runs
            .stages
            .iter()
            .any(|open| open.stage.eq_ignore_ascii_case(stage))
        {
            return;
        }
        let areas: Vec<EffectArea> = self
            .content
            .effect_areas
            .of_stage(stage)
            .filter(|area| within(area.centre()))
            .cloned()
            .collect();
        if areas.is_empty() {
            return;
        }
        tracing::info!(stage, areas = areas.len(), "stage areas open");
        self.effect_area_runs.stages.push(OpenStage {
            stage: stage.to_owned(),
            runs: vec![Vec::new(); areas.len()],
            areas,
        });
    }

    /// Closes the open areas of the stages named `stage`: the players in one with
    /// `m_removeOnExit` give back the applications it gave them.
    pub(super) fn close_stage_areas(&mut self, stage: &str) {
        let (closed, open): (Vec<_>, Vec<_>) = std::mem::take(&mut self.effect_area_runs.stages)
            .into_iter()
            .partition(|open| open.stage.eq_ignore_ascii_case(stage));
        self.effect_area_runs.stages = open;
        let now_ms = self.server_ms;
        for closed in closed {
            for (area, run) in closed.areas.iter().zip(&closed.runs) {
                self.close_effect_area(area, LEVEL_AREA, run, now_ms);
            }
        }
    }

    /// Opens the areas of slice `slice` standing at `at`, turned `yaw_deg` (module text); they
    /// give their effects from the next step on. Their handle, or `None` for a slice without
    /// areas.
    pub(super) fn open_slice_areas(
        &mut self,
        slice: &str,
        at: [f32; 3],
        yaw_deg: f32,
    ) -> Option<u64> {
        self.open_slice_areas_at(slice, &yaw_place(at, yaw_deg, 1.0))
    }

    /// the same for a slice that stands at `place`
    pub(super) fn open_slice_areas_at(&mut self, slice: &str, place: &Affine) -> Option<u64> {
        let areas = self.content.effect_areas.of_slice(slice);
        if areas.is_empty() {
            return None;
        }
        let areas: Vec<EffectArea> = areas
            .iter()
            .map(|area| match area.plays {
                Some(_) => area.clone(),
                None => area.placed(place),
            })
            .collect();
        tracing::debug!(slice, areas = areas.len(), "slice areas open");
        Some(self.open_placed(areas, *place))
    }

    /// Opens `areas`, which are in the world; they give their effects from the next step on.
    /// Their handle.
    pub(super) fn open_areas(&mut self, areas: Vec<EffectArea>) -> u64 {
        self.open_placed(areas, IDENTITY_AFFINE)
    }

    /// opens `areas`, those with times of their own in the space of a slice that stands at `place`
    fn open_placed(&mut self, areas: Vec<EffectArea>, place: Affine) -> u64 {
        let runs = &mut self.effect_area_runs;
        runs.handles += 1;
        let handle = runs.handles;
        runs.slices.push(OpenSlice {
            handle,
            place,
            opened_ms: self.server_ms,
            areas: areas
                .into_iter()
                .map(|area| OpenArea {
                    area,
                    run: Vec::new(),
                    turned: None,
                })
                .collect(),
            due: Vec::new(),
        });
        handle
    }

    /// turns areas of handle `handle` on or off: each of `turns` is an area by its place in its
    /// slice, how long from now, ms, and whether it goes on. a new turn of an area ends the old ones
    pub(super) fn turn_slice_areas(&mut self, handle: u64, turns: &[(usize, u64, bool)]) {
        let now_ms = self.server_ms;
        let mut slices = self.effect_area_runs.slices.iter_mut();
        let Some(open) = slices.find(|open| open.handle == handle) else {
            return;
        };
        open.due
            .retain(|due| !turns.iter().any(|(area, ..)| *area == due.area));
        open.due
            .extend(turns.iter().map(|(area, after_ms, on)| DueTurn {
                at_ms: now_ms.saturating_add(*after_ms),
                area: *area,
                on: *on,
            }));
        open.due.sort_by_key(|due| due.at_ms);
    }

    /// the centres of the open areas of placed slices, in the order they opened
    #[cfg(test)]
    pub(super) fn open_slice_centres(&self) -> Vec<[f32; 3]> {
        let open = self.effect_area_runs.slices.iter();
        open.flat_map(|open| open.areas.iter().map(|own| own.area.centre()))
            .collect()
    }

    /// Closes the areas of handle `handle`: the players in one with `m_removeOnExit` give back
    /// the applications it gave them.
    pub(super) fn close_slice_areas(&mut self, handle: u64) {
        let (closed, open): (Vec<_>, Vec<_>) = std::mem::take(&mut self.effect_area_runs.slices)
            .into_iter()
            .partition(|open| open.handle == handle);
        self.effect_area_runs.slices = open;
        let now_ms = self.server_ms;
        for own in closed.into_iter().flat_map(|closed| closed.areas) {
            self.close_effect_area(&own.area, LEVEL_AREA, &own.run, now_ms);
        }
    }

    /// `area`, whose effects come by `giver`, closes at `now_ms` with the players `run` in
    /// it: with `m_removeOnExit` they give back the applications it gave them.
    fn close_effect_area(
        &mut self,
        area: &EffectArea,
        giver: Application,
        run: &[Inside<Entity>],
        now_ms: u64,
    ) {
        if !area.rules.remove_on_exit {
            return;
        }
        let done = AreaStep {
            entered: Vec::new(),
            again: Vec::new(),
            lost: run.iter().map(|held| (held.who, held.given)).collect(),
        };
        self.run_effect_area(area, giver, &done, now_ms);
    }

    /// Runs step `done` of `area`, whose effects come by `giver`, at server ms `now_ms`:
    /// the entered players lose its `removes` and get its effects, the others of `again` get
    /// its effects, and the lost players give back the applications it gave them.
    fn run_effect_area(
        &mut self,
        area: &EffectArea,
        giver: Application,
        done: &AreaStep<Entity>,
        now_ms: u64,
    ) {
        let given = (&area.effects[..], &area.removes[..]);
        self.give_players(given, (giver, None), done, now_ms);
    }

    /// step `done` of an area of `giver` that gives `effects` and takes `removes`, for the players
    /// and the mobs with the numbers in it
    pub(super) fn give_bodies(
        &mut self,
        (effects, removes): (&[String], &[String]),
        giver: Giver,
        done: &AreaStep<u64>,
    ) {
        let (giver, by, hit) = match giver {
            Giver::Level { breaker } => (LEVEL_AREA, breaker.unwrap_or(LEVEL_AREA.source), None),
            Giver::Caster { source, hit_amount } => {
                (Application::plain(source), source, Some(hit_amount))
            }
        };
        let mobs = done.of_those(|who| self.mobs.get(who).map(|_| who));
        for mob in &mobs.entered {
            self.clear_spell_effects_on_mob(*mob, removes);
        }
        let content = Arc::clone(&self.content);
        let rules = &content.status_effects;
        let (paid, held): (Vec<String>, Vec<String>) =
            effects.iter().cloned().partition(|effect| {
                rules
                    .by_id(effect)
                    .is_some_and(StatusEffectRule::pays_at_once)
            });
        for mob in mobs.entered.iter().chain(&mobs.again) {
            let hit_amount = hit.unwrap_or_default();
            self.spell_effects_on_mob(*mob, &held, (giver.source, hit_amount), false);
            self.spell_effects_on_mob(*mob, &paid, (by, hit_amount), false);
            self.pay_at_once(*mob, self.last_now_ms);
        }
        let lost = mobs.lost.iter().filter(|(_, given)| *given > 0);
        // at death's door it keeps them: the volume of the other tiger closes as that one dies
        for (mob, _) in lost {
            if !self.mobs.at_door(*mob) {
                self.clear_spell_effects_on_mob(*mob, effects);
            }
        }
        let players = done.of_those(|who| self.player_by_number(who));
        self.give_players((effects, removes), (giver, hit), &players, self.server_ms);
    }

    /// step `done` of an area that gives `effects` by `giver` and takes `removes`, for players;
    /// `hit`: they are those of its spell, which hits for that
    fn give_players(
        &mut self,
        (effects, removes): (&[String], &[String]),
        (giver, hit): (Application, Option<f64>),
        done: &AreaStep<Entity>,
        now_ms: u64,
    ) {
        let content = Arc::clone(&self.content);
        for entity in &done.entered {
            if let Some(mut player) = self.world.get_mut::<Player>(*entity) {
                for effect in removes {
                    player.status_effects.remove(lowercase_crc32(effect));
                }
            }
        }
        for entity in done.entered.iter().chain(&done.again) {
            if let Some(hit_amount) = hit {
                let spell = SpellGiver::plain(giver.source, hit_amount);
                self.spell_effects_on_player(*entity, effects, spell, false);
            } else if let Some(mut player) = self.world.get_mut::<Player>(*entity) {
                for effect in effects {
                    player
                        .status_effects
                        .add_named(&content.status_effects, effect, giver, now_ms);
                }
            }
        }
        for (entity, given) in done.lost.iter().filter(|(_, given)| *given > 0) {
            if let Some(mut player) = self.world.get_mut::<Player>(*entity) {
                for effect in effects {
                    player
                        .status_effects
                        .withdraw(lowercase_crc32(effect), *given);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Fulgoris gas's rules: 0.5 s before the first application and between two.
    const GAS: AreaRules = AreaRules {
        remove_on_exit: false,
        initial_delay_ms: 500,
        reapply_ms: 500,
    };
    /// A level area's rules (`14ac14_props` `CorruptionComponent`).
    const CORRUPTION: AreaRules = AreaRules {
        remove_on_exit: true,
        initial_delay_ms: 0,
        reapply_ms: 0,
    };
    const PLAYER: u64 = 7;

    /// A step that gives the entered `entered`, again `again` and takes from `lost`.
    fn done(entered: &[u64], again: &[u64], lost: &[(u64, u8)]) -> AreaStep<u64> {
        AreaStep {
            entered: entered.to_vec(),
            again: again.to_vec(),
            lost: lost.to_vec(),
        }
    }

    #[test]
    fn a_gas_gives_its_effect_after_its_delay_and_again_every_half_second_while_held() {
        let mut inside = Vec::new();
        assert_eq!(step(&mut inside, &[PLAYER], GAS, 0), done(&[], &[], &[]));
        assert_eq!(step(&mut inside, &[PLAYER], GAS, 400), done(&[], &[], &[]));
        assert_eq!(
            step(&mut inside, &[PLAYER], GAS, 500),
            done(&[PLAYER], &[], &[]),
            "the first application removes the area's removes"
        );
        assert_eq!(step(&mut inside, &[PLAYER], GAS, 900), done(&[], &[], &[]));
        assert_eq!(
            step(&mut inside, &[PLAYER], GAS, 1_000),
            done(&[], &[PLAYER], &[]),
            "a reapplication only gives the effects"
        );
        assert_eq!(
            step(&mut inside, &[], GAS, 1_100),
            done(&[], &[], &[]),
            "the gas's effect stays after the player leaves"
        );
        assert!(inside.is_empty());
    }

    #[test]
    fn a_level_area_gives_its_effects_once_per_entry_and_takes_them_back_at_the_exit() {
        let mut inside = Vec::new();
        assert_eq!(
            step(&mut inside, &[PLAYER], CORRUPTION, 0),
            done(&[PLAYER], &[], &[])
        );
        assert_eq!(
            step(&mut inside, &[PLAYER], CORRUPTION, 5_000),
            done(&[], &[], &[])
        );
        assert_eq!(
            step(&mut inside, &[], CORRUPTION, 6_000),
            done(&[], &[], &[(PLAYER, 1)]),
            "the exit takes back the one application"
        );
        assert_eq!(
            step(&mut inside, &[PLAYER], CORRUPTION, 7_000),
            done(&[PLAYER], &[], &[]),
            "a new entry gives them again"
        );
    }

    /// a world with the mobs `spawns`, one player and the status effect `ApplyCurseL4`
    fn world_with_effect(spawns: Vec<crate::mobs::VitalsSpawn>) -> (SimWorld, Entity) {
        use crate::world::afflictions::tests::effect_row;
        use crate::world::tests::{NOW, SERVER_TIME, admit_at, world_with_spawns};
        let mut world = world_with_spawns(spawns);
        let content = Arc::make_mut(&mut world.content);
        content.status_effects =
            nw_content::status_effects::StatusEffectRules::from_tables(&nw_content::Tables {
                status_effect_data: vec![nw_content::table::Table {
                    source_path: String::new(),
                    unique_id: String::new(),
                    rows: vec![effect_row(CORRUPTION_EFFECT, -1.0)],
                }],
                ..nw_content::Tables::default()
            });
        world
            .admit(&admit_at(PLAYER, 0.0, true), NOW, SERVER_TIME)
            .expect("admit");
        let entity = world.player_by_number(PLAYER).expect("player");
        (world, entity)
    }

    /// [`world_with_effect`] whose file holds one `Setup` stage area around the whole test world
    /// (Observed: the corruption area's rules, remove on exit, delays 0).
    fn invasion_world() -> (SimWorld, Entity) {
        use nw_world::collision::{Geometry, IDENTITY_AFFINE};
        use nw_world::dungeon_scripts::Detector;
        use nw_world::effect_areas::StageAreas;
        /// A sphere around the whole test world, metres.
        const WIDE_M: f32 = 100_000.0;
        let (mut world, entity) = world_with_effect(Vec::new());
        let content = Arc::make_mut(&mut world.content);
        content.effect_areas.stages.insert(
            String::new(),
            vec![StageAreas {
                stage: SETUP.to_owned(),
                areas: vec![EffectArea {
                    effects: vec![CORRUPTION_EFFECT.to_owned()],
                    removes: Vec::new(),
                    volume: Detector {
                        shape: Geometry::Sphere { radius: WIDE_M },
                        place: IDENTITY_AFFINE,
                    },
                    rules: CORRUPTION,
                    targets: AreaTargets::All,
                    plays: None,
                    boxed: false,
                }],
            }],
        );
        (world, entity)
    }

    /// [`world_with_effect`] with one awake mob, whose slice has an area of `radius` metres for
    /// everybody and one for its friends
    fn world_with_carrier(radius: f32) -> (SimWorld, Entity, u64) {
        use nw_world::collision::{Geometry, IDENTITY_AFFINE};
        use nw_world::dungeon_scripts::Detector;
        use nw_world::effect_areas::CreatureSlice;

        use crate::world::tests::{CELL_M, looks_with_body, table, test_spawn};
        const BODY_S: f32 = 100.0;
        let spawn = test_spawn(CELL_M / 2.0);
        let looks = looks_with_body(spawn.vitals_id, BODY_S, BODY_S);
        let slice = looks.look(spawn.vitals_id, None).expect("a look").asset.id;
        let mob = crate::mobs::mob_entity(0);
        let (mut world, entity) = world_with_effect(vec![spawn]);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        let content = Arc::make_mut(&mut world.content);
        content.mob_looks = looks;
        let area = |targets| EffectArea {
            effects: vec![CORRUPTION_EFFECT.to_owned()],
            removes: Vec::new(),
            volume: Detector {
                shape: Geometry::Sphere { radius },
                place: IDENTITY_AFFINE,
            },
            rules: CORRUPTION,
            targets,
            plays: None,
            boxed: false,
        };
        content.effect_areas.creatures.insert(
            CreatureSlice(slice),
            vec![area(AreaTargets::All), area(AreaTargets::Friends)],
        );
        world.mobs.wake(mob);
        (world, entity, mob)
    }

    /// the applications that the player `entity` holds after a step `away_m` east of `mob`
    fn held_beside(world: &mut SimWorld, (entity, mob): (Entity, u64), away_m: f32) -> Option<u8> {
        let at = world.mobs.get(mob).expect("the mob").position;
        let beside = Position {
            x: at.x + away_m,
            ..at
        };
        let limits = world.settings.limits;
        world.world.get_mut::<Body>(entity).expect("body").motion =
            crate::world::Motion::new(beside, crate::world::tests::NOW, &limits);
        world.tick_effect_areas();
        applications(world, entity)
    }

    /// the poison around an earth wolf goes with it and ends at its death
    #[test]
    fn a_creature_carries_its_area_until_it_dies() {
        const RADIUS_M: f32 = 1.7;
        const LETHAL: u32 = 100_000;
        let (mut world, entity, mob) = world_with_carrier(RADIUS_M);
        let pair = (entity, mob);
        assert_eq!(held_beside(&mut world, pair, RADIUS_M + 0.1), None);
        assert_eq!(
            held_beside(&mut world, pair, RADIUS_M - 0.1),
            Some(1),
            "the area for its friends takes no player"
        );
        world.mobs.get_mut(mob).expect("the mob").position.x += 10.0;
        assert_eq!(held_beside(&mut world, pair, RADIUS_M - 0.1), Some(1));
        assert_eq!(held_beside(&mut world, pair, RADIUS_M + 0.1), None);
        assert_eq!(held_beside(&mut world, pair, 0.0), Some(1));
        world.apply_hit(mob, PLAYER, LETHAL, 0, crate::world::tests::NOW);
        assert!(world.mobs.get(mob).is_some(), "its body lies there still");
        assert_eq!(held_beside(&mut world, pair, 0.0), None);
    }

    /// the cold of the ice guardian's trial fills its hall
    #[test]
    fn a_wide_carried_area_reaches_a_far_player() {
        const RADIUS_M: f32 = 50.0;
        let (mut world, entity, mob) = world_with_carrier(RADIUS_M);
        let pair = (entity, mob);
        assert_eq!(held_beside(&mut world, pair, RADIUS_M - 1.0), Some(1));
        assert_eq!(held_beside(&mut world, pair, RADIUS_M + 1.0), None);
    }

    const SETUP: &str = "Setup";
    const CORRUPTION_EFFECT: &str = "ApplyCurseL4";

    fn applications(world: &SimWorld, entity: Entity) -> Option<u8> {
        world.world.get::<Player>(entity).and_then(|player| {
            player
                .status_effects
                .applications(lowercase_crc32(CORRUPTION_EFFECT))
        })
    }

    #[test]
    fn a_stage_area_gives_its_effect_while_open_and_takes_it_back_when_it_closes() {
        let (mut world, entity) = invasion_world();
        world.tick_effect_areas();
        assert_eq!(
            applications(&world, entity),
            None,
            "a stage area waits for its stage"
        );
        world.open_stage_areas(SETUP, |_| true);
        world.tick_effect_areas();
        assert_eq!(applications(&world, entity), Some(1));
        world.open_stage_areas(SETUP, |_| true);
        world.tick_effect_areas();
        assert_eq!(
            applications(&world, entity),
            Some(1),
            "an open stage opens once"
        );
        world.close_stage_areas("setup");
        assert_eq!(
            applications(&world, entity),
            None,
            "the closing takes it back"
        );
        world.tick_effect_areas();
        assert_eq!(applications(&world, entity), None);
    }

    #[test]
    fn a_stage_area_outside_the_fort_does_not_open() {
        let (mut world, entity) = invasion_world();
        world.open_stage_areas(SETUP, |_| false);
        world.tick_effect_areas();
        assert_eq!(applications(&world, entity), None);
        world.open_stage_areas("Stage_1", |_| true);
        world.tick_effect_areas();
        assert_eq!(
            applications(&world, entity),
            None,
            "only the named stage opens"
        );
    }

    /// The Myrkgard portal's hazard (`ApplyCurseL4`, remove on exit, delays 0) in its slice's
    /// space: a sphere 10 m east of the slice's origin. The portal at 1000 m east, turned a
    /// quarter, puts it 10 m north of the portal.
    #[test]
    fn a_placed_slices_area_stands_turned_with_it_and_its_close_takes_it_back() {
        use nw_world::collision::{Geometry, IDENTITY_AFFINE};
        use nw_world::dungeon_scripts::Detector;
        const HAZARD: &str =
            "slices/darkness/events/pois/enc_darkness_major_portal_sm_01.dynamicslice";
        const PORTAL: [f32; 3] = [1_000.0, 0.0, 0.0];
        const QUARTER_DEG: f32 = 90.0;
        const RADIUS_M: f32 = 3.0;
        let (mut world, entity) = invasion_world();
        let mut place = IDENTITY_AFFINE;
        place[0][3] = 10.0;
        Arc::make_mut(&mut world.content)
            .effect_areas
            .slices
            .insert(
                HAZARD.to_owned(),
                vec![EffectArea {
                    effects: vec![CORRUPTION_EFFECT.to_owned()],
                    removes: Vec::new(),
                    volume: Detector {
                        shape: Geometry::Sphere { radius: RADIUS_M },
                        place,
                    },
                    rules: CORRUPTION,
                    targets: AreaTargets::All,
                    plays: None,
                    boxed: false,
                }],
            );
        assert_eq!(
            world.open_slice_areas("slices/other.dynamicslice", PORTAL, 0.0),
            None
        );
        let handle = world
            .open_slice_areas(HAZARD, PORTAL, QUARTER_DEG)
            .expect("areas");
        let set_at = |world: &mut SimWorld, at: [f32; 3]| {
            use crate::world::tests::NOW;
            let [x, y, z] = at;
            let limits = world.settings.limits;
            world.world.get_mut::<Body>(entity).expect("body").motion =
                crate::world::Motion::new(Position { x, y, z }, NOW, &limits);
        };
        set_at(&mut world, [1_000.0, 10.0, 0.0]);
        world.tick_effect_areas();
        assert_eq!(
            applications(&world, entity),
            Some(1),
            "north of the turned portal"
        );
        set_at(&mut world, [1_010.0, 0.0, 0.0]);
        world.tick_effect_areas();
        assert_eq!(applications(&world, entity), None, "east is outside it");
        set_at(&mut world, [1_000.0, 10.0, 0.0]);
        world.tick_effect_areas();
        assert_eq!(applications(&world, entity), Some(1));
        world.close_slice_areas(handle);
        assert_eq!(
            applications(&world, entity),
            None,
            "the close takes it back"
        );
        world.tick_effect_areas();
        assert_eq!(applications(&world, entity), None);
    }

    /// a conduit of the ancient naga: its ground is off, its use turns it on for a time
    #[test]
    fn an_area_that_waits_is_on_only_while_it_is_turned_on() {
        use nw_world::collision::{Geometry, IDENTITY_AFFINE};
        use nw_world::dungeon_scripts::Detector;
        use nw_world::effect_areas::AreaPlay;
        const CONDUIT: &str = "slices/test/conduit.dynamicslice";
        const LASTS_MS: u64 = 5_000;
        const RADIUS_M: f32 = 4.0;
        const HALF_SIZE: f32 = 0.5;
        let (mut world, entity) = invasion_world();
        let conduit = |plays| EffectArea {
            effects: vec![CORRUPTION_EFFECT.to_owned()],
            removes: Vec::new(),
            volume: Detector {
                shape: Geometry::Sphere { radius: RADIUS_M },
                place: IDENTITY_AFFINE,
            },
            rules: CORRUPTION,
            targets: AreaTargets::All,
            plays,
            boxed: false,
        };
        let slices = &mut Arc::make_mut(&mut world.content).effect_areas.slices;
        slices.insert(CONDUIT.to_owned(), vec![conduit(Some(AreaPlay::WAITS))]);
        let start_ms = world.server_ms;
        let held_at = |world: &mut SimWorld, after_ms: u64| {
            world.server_ms = start_ms + after_ms;
            world.tick_effect_areas();
            applications(world, entity)
        };
        let Position { x, y, z } = world
            .world
            .get::<Body>(entity)
            .expect("body")
            .motion
            .position();
        let beside = [x + RADIUS_M - 1.0, y, z];
        let place = yaw_place(beside, 0.0, 1.0);
        let handle = world.open_slice_areas_at(CONDUIT, &place).expect("areas");
        assert_eq!(held_at(&mut world, 0), None);
        world.turn_slice_areas(handle, &[(0, 0, true), (0, LASTS_MS, false)]);
        assert_eq!(held_at(&mut world, 100), Some(1));
        assert_eq!(held_at(&mut world, LASTS_MS - 1), Some(1));
        assert_eq!(held_at(&mut world, LASTS_MS), None);
        world.close_slice_areas(handle);
        let small = yaw_place(beside, 0.0, HALF_SIZE);
        let handle = world.open_slice_areas_at(CONDUIT, &small).expect("areas");
        world.turn_slice_areas(handle, &[(0, 0, true)]);
        let later_ms = LASTS_MS + 100;
        assert_eq!(held_at(&mut world, later_ms), None, "half the size");
    }

    /// a world with a player in a level area, everywhere, that gives `effect`, whose row holds
    /// `columns`; the level's death's door is on
    fn world_in_area(effect: &str, columns: &serde_json::Value) -> (SimWorld, Entity) {
        use nw_world::collision::{Geometry, IDENTITY_AFFINE};
        use nw_world::dungeon_scripts::Detector;

        use crate::world::tests::{join, world_with_spawns};
        const WIDE_M: f32 = 100_000.0;
        const DOOR: (u64, u64) = (120_000, 1_000);
        let mut row = serde_json::json!({
            "status_id": effect, "base_duration": -1.0, "tick_rate": 0.5, "stack_max": 1
        });
        let columns = columns.as_object().expect("columns").clone();
        row.as_object_mut().expect("a row").extend(columns);
        let mut world = world_with_spawns(Vec::new());
        let content = Arc::make_mut(&mut world.content);
        content.deaths_door = nw_content::deaths_door::DeathsDoorRules::new(DOOR, &[], None);
        content.status_effects =
            nw_content::status_effects::StatusEffectRules::from_tables(&nw_content::Tables {
                status_effect_data: vec![nw_content::table::Table {
                    source_path: String::new(),
                    unique_id: String::new(),
                    rows: vec![serde_json::from_value(row).expect("an effect row")],
                }],
                ..nw_content::Tables::default()
            });
        content.effect_areas.levels.insert(
            String::new(),
            vec![EffectArea {
                effects: vec![effect.to_owned()],
                removes: Vec::new(),
                volume: Detector {
                    shape: Geometry::Sphere { radius: WIDE_M },
                    place: IDENTITY_AFFINE,
                },
                rules: CORRUPTION,
                targets: AreaTargets::All,
                plays: None,
                boxed: false,
            }],
        );
        join(&mut world, PLAYER, 0.0);
        let entity = world.player_by_number(PLAYER).expect("player");
        let _ = world.take_messages();
        (world, entity)
    }

    /// retail: 12 of 12 pit hits of the whole max health killed at once, never by death's door;
    /// the recap names no killer and ends with the effect. by the row, neither a cutscene's shield
    /// nor a dodge stops it
    #[test]
    fn a_pit_kills_a_player_at_once() {
        use nw_messages::ServerMessage;

        use crate::world::tests::{NOW, messages_to};
        const PIT: &str = "Dungeon_FallToDeath";
        for skips in [true, false] {
            let columns = serde_json::json!({
                "health_modifier_percent": -1.0, "damage_skips_deaths_door": skips,
                "ignore_invulnerable": true
            });
            let (mut world, entity) = world_in_area(PIT, &columns);
            let mut player = world.world.get_mut::<Player>(entity).expect("player");
            player.cutscene_shielded = true;
            player.action_shields = nw_messages::Shields::one(true);
            world.tick_effect_areas();
            world.tick_status_effects(NOW);
            let vitals = world.world.get::<Vitals>(entity).expect("vitals");
            assert_eq!(vitals.is_dead(), skips);
            assert_eq!(vitals.downed(), !skips, "death's door without the flag");
            let recap = messages_to(&world.take_messages(), PLAYER)
                .into_iter()
                .find_map(|message| match message {
                    ServerMessage::DeathRecap(recap) => {
                        Some((recap.killer_name, recap.killing_effect))
                    }
                    _ => None,
                });
            let named = skips.then(|| (Vec::new(), lowercase_crc32(PIT)));
            assert_eq!(recap, named);
        }
    }

    #[test]
    fn an_exit_before_the_first_application_takes_back_nothing() {
        let delayed = AreaRules {
            initial_delay_ms: 500,
            ..CORRUPTION
        };
        let mut inside = Vec::new();
        assert_eq!(
            step(&mut inside, &[PLAYER], delayed, 0),
            done(&[], &[], &[])
        );
        assert_eq!(
            step(&mut inside, &[], delayed, 100),
            done(&[], &[], &[(PLAYER, 0)])
        );
    }

    /// One tick of the level areas as before the box grid: every level area, in the file's
    /// order, with its box made again.
    fn tick_level_areas_by_scan(world: &mut SimWorld) {
        let content = Arc::clone(&world.content);
        let level: Vec<&EffectArea> = content.effect_areas.levels.values().flatten().collect();
        let players: Vec<(Entity, Position)> = world
            .world
            .query::<(Entity, &Player, &Body, &Vitals)>()
            .iter(&world.world)
            .filter(|(_, _, _, vitals)| !vitals.is_dead())
            .map(|(entity, _, body, _)| (entity, body.motion.position()))
            .collect();
        world.effect_area_runs.level.resize(level.len(), Vec::new());
        let now_ms = world.server_ms;
        for (index, area) in level.into_iter().enumerate() {
            let bounds = area.bounds();
            let present: Vec<Entity> = players
                .iter()
                .filter(|(_, at)| {
                    let point = [at.x, at.y, at.z];
                    bounds.holds(point) && area.contains(point)
                })
                .map(|(entity, _)| *entity)
                .collect();
            let done = step(
                &mut world.effect_area_runs.level[index],
                &present,
                area.rules,
                now_ms,
            );
            world.run_effect_area(area, LEVEL_AREA, &done, now_ms);
        }
    }

    #[test]
    fn the_box_grid_runs_the_level_areas_as_a_full_scan_does() {
        use nw_world::collision::{Geometry, IDENTITY_AFFINE};
        use nw_world::dungeon_scripts::Detector;

        use crate::world::afflictions::tests::effect_row;
        use crate::world::tests::{NOW, SERVER_TIME, admit_at, world_with_spawns};
        const GAS_EFFECT: &str = "ApplyPoisonL2";
        const AREAS: usize = 30;
        const AREA_GAP_M: f32 = 23.0;
        const ROW_Y: f32 = 10.0;
        const FEET_Z: f32 = 50.0;
        const RADIUS_M: f32 = 9.0;
        const PLAYERS: u64 = crate::world::tests::MAX_PLAYERS as u64;
        const PLAYER_GAP_M: f32 = 41.0;
        const WALK_M: f32 = 4.5;
        const TICKS: u64 = 200;
        const TICK_MS: u64 = 100;
        const FAR_M: f32 = 90_000.0;
        /// Sphere, box and empty mesh, in turn.
        const SHAPE_KINDS: usize = 3;
        /// Corruption and gas, in turn.
        const RULE_KINDS: usize = 2;
        /// The rows the players walk along, in turn.
        const WALK_ROWS: u64 = 4;
        /// Every so many ticks the last player stands far away for a tick.
        const FAR_EVERY_TICKS: u64 = 50;
        let area = |index: usize| {
            let mut place = IDENTITY_AFFINE;
            place[0][3] = index as f32 * AREA_GAP_M;
            place[1][3] = ROW_Y + (index % SHAPE_KINDS) as f32 * RADIUS_M;
            place[2][3] = FEET_Z;
            let shape = match index % SHAPE_KINDS {
                0 => Geometry::Sphere { radius: RADIUS_M },
                1 => Geometry::Box {
                    half_extents: [RADIUS_M; 3],
                },
                _ => Geometry::Mesh {
                    points: Vec::new(),
                    triangles: Vec::new(),
                },
            };
            let (effect, rules) = if index.is_multiple_of(RULE_KINDS) {
                (CORRUPTION_EFFECT, CORRUPTION)
            } else {
                (GAS_EFFECT, GAS)
            };
            EffectArea {
                effects: vec![effect.to_owned()],
                removes: vec![GAS_EFFECT.to_owned()],
                volume: Detector { shape, place },
                rules,
                targets: AreaTargets::All,
                plays: None,
                boxed: false,
            }
        };
        let make = || {
            let mut world = world_with_spawns(Vec::new());
            let content = Arc::make_mut(&mut world.content);
            content.status_effects =
                nw_content::status_effects::StatusEffectRules::from_tables(&nw_content::Tables {
                    status_effect_data: vec![nw_content::table::Table {
                        source_path: String::new(),
                        unique_id: String::new(),
                        rows: vec![
                            effect_row(CORRUPTION_EFFECT, -1.0),
                            effect_row(GAS_EFFECT, -1.0),
                        ],
                    }],
                    ..nw_content::Tables::default()
                });
            content
                .effect_areas
                .levels
                .insert(String::new(), (0..AREAS).map(area).collect());
            for number in 1..=PLAYERS {
                world
                    .admit(
                        &admit_at(number, -(number as f32) * PLAYER_GAP_M, true),
                        NOW,
                        SERVER_TIME,
                    )
                    .expect("admit");
            }
            world
        };
        let (mut by_grid, mut by_scan) = (make(), make());
        let effects = [CORRUPTION_EFFECT, GAS_EFFECT].map(lowercase_crc32);
        let entities = |world: &mut SimWorld| -> Vec<Entity> {
            (1..=PLAYERS)
                .map(|number| world.player_by_number(number).expect("player"))
                .collect()
        };
        let (grid_players, scan_players) = (entities(&mut by_grid), entities(&mut by_scan));
        let state = |world: &SimWorld, players: &[Entity]| -> Vec<Option<u8>> {
            players
                .iter()
                .flat_map(|&entity| {
                    let player = world.world.get::<Player>(entity).expect("player");
                    effects.map(|effect| player.status_effects.applications(effect))
                })
                .collect()
        };
        let mut given = 0;
        for tick in 0..TICKS {
            for (world, players) in [(&mut by_grid, &grid_players), (&mut by_scan, &scan_players)] {
                world.server_ms = tick * TICK_MS;
                for (number, &entity) in (1..=PLAYERS).zip(players) {
                    let limits = world.settings.limits;
                    let mut body = world.world.get_mut::<Body>(entity).expect("body");
                    let mut at = body.motion.position();
                    at.x += WALK_M * number as f32 / RULE_KINDS as f32;
                    at.y = ROW_Y + (tick % WALK_ROWS) as f32 * RADIUS_M / WALK_ROWS as f32;
                    if number == PLAYERS && (tick + 1).is_multiple_of(FAR_EVERY_TICKS) {
                        at.x = FAR_M;
                    }
                    body.motion = crate::world::Motion::new(at, NOW, &limits);
                }
            }
            by_grid.tick_effect_areas();
            tick_level_areas_by_scan(&mut by_scan);
            assert_eq!(
                by_grid.effect_area_runs.level, by_scan.effect_area_runs.level,
                "tick {tick}"
            );
            let now = state(&by_grid, &grid_players);
            assert_eq!(now, state(&by_scan, &scan_players), "tick {tick}");
            given += now.iter().flatten().count();
        }
        assert!(given > 0, "the players met areas");
    }

    /// retail (404): the first dead eye took 34 % of the 34,094 of the arm of the leviathan,
    /// at once and one time
    #[test]
    fn an_area_and_the_step_pay_an_instant_effect_one_time() {
        use crate::mobs::mob_entity;
        use crate::world::tests::{NOW, join, table, test_spawn, world_with_spawns};
        use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};
        const EYE: &str = "AI_CorruptedLeviathan_EyeballDamage_Tentacle";
        // small, so two applications of potency 2 leave the mob alive
        const SHARE: f64 = -0.1;
        const POTENCY: f64 = 2.0;
        const NUMBER: u64 = 41;
        const MOB_X: f32 = 3.0;
        const STEP_MS: u64 = 100;
        let mut world = world_with_spawns(vec![test_spawn(MOB_X)]);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, NUMBER, 0.0);
        std::sync::Arc::make_mut(&mut world.content).status_effects =
            StatusEffectRules::build(StatusEffectSource {
                effects: vec![EffectSourceRow {
                    status_id: EYE.to_owned(),
                    base_duration_s: Some(0.0),
                    health_share: Some(SHARE),
                    ..EffectSourceRow::default()
                }],
                ..StatusEffectSource::default()
            });
        let mob = mob_entity(0);
        let health = |world: &SimWorld| world.mobs.get(mob).expect("mob").health;
        let max = health(&world).max();
        let lost = |world: &SimWorld| f64::from(max - health(world).current());
        let share_of_max = |times: f64| (f64::from(max) * -SHARE * times).round();
        let done = AreaStep {
            entered: vec![mob],
            again: Vec::new(),
            lost: Vec::new(),
        };
        let giver = Giver::Caster {
            source: NUMBER,
            hit_amount: 0.0,
        };
        world.give_bodies((&[EYE.to_owned()], &[]), giver, &done);
        world.tick_mob_effects(NOW);
        assert_eq!(lost(&world), share_of_max(1.0));
        let content = std::sync::Arc::clone(&world.content);
        assert!(world.mob_effects.entry(mob).or_default().add_by_id(
            &content.status_effects,
            EYE,
            POTENCY,
            NUMBER,
            NOW,
        ));
        world.tick_mob_effects(NOW + STEP_MS);
        world.tick_mob_effects(NOW + 2 * STEP_MS);
        assert_eq!(lost(&world), share_of_max(1.0) + share_of_max(POTENCY));
    }
}
