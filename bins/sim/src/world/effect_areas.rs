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
//! the shot of a launcher leaves where it lands ([`super::launchers`]).
//!
//! **Inferred**: an area without a reapplication delay gives its effects once per entry; a
//! player that leaves an area with `m_removeOnExit` (every level area found), dies in it, or
//! stays in it when its spell ends, loses the applications that area gave; the level areas
//! apply as no one (source 0). A player is in an area while its feet are. A spell's slice areas
//! stand in the spell's frame, turned with it, from and until their own times and along their own
//! way ([`nw_world::effect_areas::AreaPlay`]); whom they take goes by their caster
//! ([`AreaTargets`]): the players are the foes of a mob, and a player's friends are those who are
//! not its PvP foes.

use std::sync::Arc;

use bevy_ecs::entity::Entity;
use nw_formats::objectstream::lowercase_crc32;
use nw_formats::rigid::Rigid;
use nw_sim_core::Position;
use nw_world::collision::Affine;
use nw_world::collision_index::{Bounds, BoxGrid};
use nw_world::effect_areas::{AreaRules, AreaTargets, EffectArea};

use super::ice_pylons::IcePylon;
use super::status_effects::Application;
use super::{Body, Player, SimWorld, Vitals};
use crate::player_content::PlayerContent;

/// How a level area gives its effects: as no character.
const LEVEL_AREA: Application = Application::plain(0);
/// The next application of a character in an area that gives its effects once per entry.
const NEVER_MS: u64 = u64::MAX;

/// A character in an area, when the area next gives it its effects (server ms), and how many
/// applications it gave since the entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Inside<T> {
    who: T,
    next_ms: u64,
    given: u8,
}

/// What one step of an area does.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AreaStep<T> {
    /// The characters whose first application since their entry comes now: the area removes
    /// its `removes` from them, then gives them its effects.
    entered: Vec<T>,
    /// The characters it gives its effects again.
    again: Vec<T>,
    /// The characters that lose its effects (they left an area with `m_removeOnExit`), each
    /// with the applications the area gave it.
    lost: Vec<(T, u8)>,
}

/// An open spell area whose slice has effect areas.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SpellKey {
    source: u64,
    spell: String,
    starts_ms: u64,
    /// how many of the same caster, spell and start opened before it (the drops of a rain)
    nth: usize,
}

/// an open spell area as its slice's effect areas see it
#[derive(Debug, Clone)]
struct OpenSpell {
    key: SpellKey,
    frame: Rigid,
    hit_amount: f64,
    /// the player that cast it
    player: Option<Entity>,
}

/// The open areas of an encounter stage, in the world, and the players in each.
#[derive(Debug, Clone)]
struct OpenStage {
    /// The stage's name.
    stage: String,
    areas: Vec<EffectArea>,
    runs: Vec<Vec<Inside<Entity>>>,
}

/// The open areas of a slice the dungeon script placed, in the world, and the players in each.
#[derive(Debug, Clone)]
struct OpenSlice {
    /// Its handle ([`SimWorld::open_slice_areas`]).
    handle: u64,
    areas: Vec<EffectArea>,
    runs: Vec<Vec<Inside<Entity>>>,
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
    /// By open spell area, then by area of its slice.
    spells: Vec<(SpellKey, Vec<Vec<Inside<Entity>>>)>,
    /// The open stage areas, in the order they opened.
    stages: Vec<OpenStage>,
    /// The open areas of placed slices, in the order they opened.
    slices: Vec<OpenSlice>,
    /// The handles given so far.
    handles: u64,
}

/// The world place of a slice standing at `at`, turned `yaw_deg` counter-clockwise about the up
/// axis.
fn yaw_place(at: [f32; 3], yaw_deg: f32) -> Affine {
    let (sin, cos) = yaw_deg.to_radians().sin_cos();
    let [x, y, z] = at;
    [[cos, -sin, 0.0, x], [sin, cos, 0.0, y], [0.0, 0.0, 1.0, z]]
}

/// One step of an area with `rules` at `now_ms`, whose volume holds `present` now (module
/// text).
fn step<T: Copy + PartialEq>(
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
            for (area, run) in open.areas.iter().zip(&mut open.runs) {
                let present = within(area, &area.bounds());
                let done = step(run, &present, area.rules, now_ms);
                self.run_effect_area(area, LEVEL_AREA, &done, now_ms);
            }
        }
        self.effect_area_runs.slices = slices;
        let open = self.open_spells(now_ms);
        let (kept, ended): (Vec<_>, Vec<_>) = std::mem::take(&mut self.effect_area_runs.spells)
            .into_iter()
            .partition(|(key, _)| open.iter().any(|open| open.key == *key));
        self.effect_area_runs.spells = kept;
        for (key, runs) in ended {
            for (area, run) in areas.of_spell(&key.spell).iter().zip(runs) {
                self.close_effect_area(area, Application::plain(key.source), &run, now_ms);
            }
        }
        for OpenSpell {
            key,
            frame,
            hit_amount,
            player,
        } in open
        {
            let giver = Application {
                hit_amount,
                ..Application::plain(key.source)
            };
            let slice_areas = areas.of_spell(&key.spell);
            let index = match self
                .effect_area_runs
                .spells
                .iter()
                .position(|(known, _)| *known == key)
            {
                Some(index) => index,
                None => {
                    self.effect_area_runs
                        .spells
                        .push((key.clone(), vec![Vec::new(); slice_areas.len()]));
                    self.effect_area_runs.spells.len() - 1
                }
            };
            for (slot, area) in slice_areas.iter().enumerate() {
                let since_ms = now_ms.saturating_sub(key.starts_ms);
                let place = match &area.plays {
                    Some(plays) => plays.place_at(since_ms).map(|way| frame.then_local(&way)),
                    None => Some(frame),
                };
                let present: Vec<Entity> = if let Some(into) = place.map(|place| place.inverse()) {
                    let bounds = area.bounds();
                    players
                        .iter()
                        .filter(|(_, at)| holds(area, &bounds, into.apply([at.x, at.y, at.z])))
                        .map(|(entity, _)| *entity)
                        .filter(|entity| self.spell_area_takes(player, area.targets, *entity))
                        .collect()
                } else {
                    Vec::new()
                };
                let done = step(
                    &mut self.effect_area_runs.spells[index].1[slot],
                    &present,
                    area.rules,
                    now_ms,
                );
                self.run_effect_area(area, giver, &done, now_ms);
            }
        }
    }

    /// the spell areas and the ice pylons open at `now_ms` whose slice has effect areas
    fn open_spells(&self, now_ms: u64) -> Vec<OpenSpell> {
        let mut open: Vec<OpenSpell> = Vec::new();
        let pylons = self.ice_pylons.iter().filter_map(IcePylon::open_area);
        for spell_area in self.spell_areas.iter().chain(pylons) {
            let Some((source, spell, starts_ms, _)) = spell_area.open_slice(now_ms) else {
                continue;
            };
            if self.content.effect_areas.of_spell(spell).is_empty() {
                continue;
            }
            let mut key = SpellKey {
                source,
                spell: spell.to_owned(),
                starts_ms,
                nth: 0,
            };
            while open.iter().any(|known| known.key == key) {
                key.nth += 1;
            }
            open.push(OpenSpell {
                key,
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
        let place = yaw_place(at, yaw_deg);
        let areas: Vec<EffectArea> = self
            .content
            .effect_areas
            .of_slice(slice)
            .iter()
            .map(|area| area.placed(&place))
            .collect();
        if areas.is_empty() {
            return None;
        }
        tracing::debug!(slice, areas = areas.len(), "slice areas open");
        Some(self.open_areas(areas))
    }

    /// Opens `areas`, which are in the world; they give their effects from the next step on.
    /// Their handle.
    pub(super) fn open_areas(&mut self, areas: Vec<EffectArea>) -> u64 {
        let runs = &mut self.effect_area_runs;
        runs.handles += 1;
        let handle = runs.handles;
        runs.slices.push(OpenSlice {
            handle,
            runs: vec![Vec::new(); areas.len()],
            areas,
        });
        handle
    }

    /// the centres of the open areas of placed slices, in the order they opened
    #[cfg(test)]
    pub(super) fn open_slice_centres(&self) -> Vec<[f32; 3]> {
        let open = self.effect_area_runs.slices.iter();
        open.flat_map(|open| open.areas.iter().map(EffectArea::centre))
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
        for closed in closed {
            for (area, run) in closed.areas.iter().zip(&closed.runs) {
                self.close_effect_area(area, LEVEL_AREA, run, now_ms);
            }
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
        let content = Arc::clone(&self.content);
        for entity in &done.entered {
            if let Some(mut player) = self.world.get_mut::<Player>(*entity) {
                for effect in &area.removes {
                    player.status_effects.remove(lowercase_crc32(effect));
                }
            }
        }
        for entity in done.entered.iter().chain(&done.again) {
            if let Some(mut player) = self.world.get_mut::<Player>(*entity) {
                for effect in &area.effects {
                    player
                        .status_effects
                        .add_named(&content.status_effects, effect, giver, now_ms);
                }
            }
        }
        for (entity, given) in done.lost.iter().filter(|(_, given)| *given > 0) {
            if let Some(mut player) = self.world.get_mut::<Player>(*entity) {
                for effect in &area.effects {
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

    /// A world with one player and the status effect `ApplyCurseL4`; the file holds one
    /// `Setup` stage area around the whole test world (Observed: the corruption area's rules,
    /// remove on exit, delays 0).
    fn invasion_world() -> (SimWorld, Entity) {
        use nw_world::collision::{Geometry, IDENTITY_AFFINE};
        use nw_world::dungeon_scripts::Detector;
        use nw_world::effect_areas::StageAreas;

        use crate::world::afflictions::tests::effect_row;
        use crate::world::tests::{NOW, SERVER_TIME, admit_at, world_with_spawns};
        /// A sphere around the whole test world, metres.
        const WIDE_M: f32 = 100_000.0;
        let mut world = world_with_spawns(Vec::new());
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
                }],
            }],
        );
        world
            .admit(&admit_at(PLAYER, 0.0, true), NOW, SERVER_TIME)
            .expect("admit");
        let entity = world.player_by_number(PLAYER).expect("player");
        (world, entity)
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
            }],
        );
        join(&mut world, PLAYER, 0.0);
        let entity = world.player_by_number(PLAYER).expect("player");
        let _ = world.take_messages();
        (world, entity)
    }

    /// `Env_Lava_DoT`, which changes no affliction meter: a sixth of the max health each 0.5 s.
    #[test]
    fn a_pool_that_changes_no_meter_burns_a_player() {
        use crate::world::tests::NOW;
        const SHARE: f64 = 0.167;
        let columns = serde_json::json!({ "health_modifier_percent": -SHARE });
        let (mut world, entity) = world_in_area("Env_Lava_DoT", &columns);
        let health = |world: &SimWorld| {
            let vitals = world.world.get::<Vitals>(entity).expect("vitals");
            (vitals.health.current(), vitals.health.max())
        };
        let (full, max) = health(&world);
        world.tick_effect_areas();
        world.tick_status_effects(NOW);
        let taken = (f64::from(max) * SHARE).round() as u32;
        assert_eq!(health(&world).0, full - taken);
        world.server_ms += 500;
        world.tick_effect_areas();
        world.tick_status_effects(NOW + 500);
        assert_eq!(health(&world).0, full - 2 * taken, "one more, no double");
    }

    /// retail: 12 of 12 pit hits of the whole max health killed at once, never by death's door;
    /// the recap names no killer and ends with the effect. by the row, a cutscene's shield does
    /// not stop it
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
            world.tick_effect_areas();
            world.tick_status_effects(NOW);
            let vitals = world.world.get::<Vitals>(entity).expect("vitals");
            assert_eq!(vitals.is_dead(), skips);
            assert_eq!(vitals.downed(), !skips, "death's door without the flag");
            let recap = messages_to(&world.take_messages(), PLAYER)
                .into_iter()
                .find_map(|message| match message {
                    ServerMessage::DeathRecap(recap) => Some((recap.killer_name, recap.tail)),
                    _ => None,
                });
            let named = skips.then(|| (Vec::new(), lowercase_crc32(PIT)));
            assert_eq!(recap, named);
        }
    }

    /// the coast's damage box and the empty breath meter both give `Drowning`
    #[test]
    fn a_player_that_drowns_for_two_reasons_is_hurt_once() {
        use crate::world::tests::NOW;
        const DROWNING: &str = "Drowning";
        const HEALTH: i64 = -10;
        let columns = serde_json::json!({ "health": HEALTH });
        let (mut world, entity) = world_in_area(DROWNING, &columns);
        let health = |world: &SimWorld| {
            let vitals = world.world.get::<Vitals>(entity).expect("vitals");
            i64::from(vitals.health.current())
        };
        let full = health(&world);
        let (content, server_ms) = (Arc::clone(&world.content), world.server_ms);
        let mut player = world.world.get_mut::<Player>(entity).expect("player");
        assert!(player.status_effects.add_named(
            &content.status_effects,
            DROWNING,
            Application::plain(PLAYER),
            server_ms,
        ));
        world.tick_effect_areas();
        world.tick_status_effects(NOW);
        assert_eq!(health(&world), full + HEALTH);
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
}
