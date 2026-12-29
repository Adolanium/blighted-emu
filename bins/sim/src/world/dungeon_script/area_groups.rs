// SPDX-License-Identifier: AGPL-3.0-or-later
//! The open world's encounter groups near players: an area spawner whose locations each wait for
//! a player ([`AreaChoice`]), as the hunts of First Light and the scenes of Weaver's Fen. (A
//! corrupted breach's group is a [`super::SpawnGroup`]: one breach stands with no player near.)
//!
//! Observed (data, build 25810808): the area spawner keeps `m_liveCount` spawns
//! (`m_maintainPopulation`), waits its respawn range after a spawn went
//! (`m_cooldownAfterDespawn`), and each location takes a spawn only with a player in its volume of
//! 100 m; the spawn goes 10 s (Weaver's Fen 60 s) after the last player left it.
//!
//! Observed (retail captures):
//! - at most one encounter stands at a location, and several members of one group stand at once at
//!   different ones (`20261202-153729-574`: 3 to 5 roots of a live count of 5, 284.5 to 375.7 s);
//! - an ended encounter's root goes its grace period after its end (10 s: 722.253 to 732.260 s of
//!   `MSQ11-lv45`, 3169.063 to 3179.085 s of `20261008-145727`), and a member whose own time is
//!   over takes the free location at once (733.009 s and 3179.699 s): each member has its own
//!   respawn time;
//! - a group of live count 1 goes with the player: the hunt master
//!   `worldevent_randomencounter_spawner_master_3422508763` stood hunts at three of its locations
//!   one after the other (1141.3, 1369.5 and 1620.1 s of `20261202-153729-574`).

use std::collections::BTreeMap;

use nw_sim_core::weighted;
use nw_world::dungeon_scripts::{AreaChoice, LevelScript};

use super::{
    EncounterRun, EncounterStatus, MS_PER_S, OpenWorldRules, ScriptView, StageStatus, mixed,
    position, respawn_ms,
};

/// The parts of a whole location share ([`AreaChoice::location_share`]) in a pick.
const SHARE_PARTS: f32 = 1_000.0;

/// One of the encounters that a group keeps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Member {
    /// The encounter it stands, by index; `None` while it waits.
    encounter: Option<usize>,
    /// When it may stand its next one.
    ready_ms: u64,
    /// Since when no player is near its encounter's location.
    empty_since_ms: Option<u64>,
}

/// The encounters of one area spawner.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct AreaGroup {
    /// Its choices: an encounter of its alias at one of its locations, by encounter index.
    choices: Vec<usize>,
    members: Vec<Member>,
    /// What its next choice is picked by.
    seed: u64,
}

/// The groups of `script`'s encounters by their area spawner: every member may stand an encounter
/// from the start.
pub(super) fn area_groups(script: &LevelScript) -> Vec<AreaGroup> {
    let mut by_spawner: BTreeMap<&str, AreaGroup> = BTreeMap::new();
    for (index, encounter) in script.encounters.iter().enumerate() {
        let Some(choice) = &encounter.area_choice else {
            continue;
        };
        let group = by_spawner.entry(&choice.spawner).or_default();
        group.choices.push(index);
        let live_count = encounter.spawner.map_or(0, |rules| rules.live_count);
        group.members.resize(
            usize::try_from(live_count).unwrap_or(usize::MAX),
            Member::default(),
        );
    }
    (0_u64..)
        .zip(by_spawner.into_values())
        .map(|(seed, group)| AreaGroup { seed, ..group })
        .collect()
}

impl AreaGroup {
    /// Whether encounter `index` stands now.
    pub(super) fn stands(&self, index: usize) -> bool {
        self.members
            .iter()
            .any(|member| member.encounter == Some(index))
    }

    /// One tick at `now_ms`: takes away the encounters whose time is over and stands new ones near
    /// the players. `runs` are the runs of `script`'s encounters, `owned` the encounters this sim
    /// runs (every one when it is empty).
    pub(super) fn tick(
        &mut self,
        script: &LevelScript,
        runs: &[EncounterRun],
        view: &ScriptView,
        rules: OpenWorldRules,
        owned: &[bool],
        now_ms: u64,
    ) {
        let owns = |index: usize| owned.get(index).copied().unwrap_or(true);
        for member in &mut self.members {
            let Some(index) = member.encounter else {
                continue;
            };
            let encounter = &script.encounters[index];
            member.empty_since_ms = (!player_near(script, index, view))
                .then(|| member.empty_since_ms.unwrap_or(now_ms));
            let left = encounter
                .area_choice
                .as_ref()
                .zip(member.empty_since_ms)
                .is_some_and(|(choice, since)| over(since, choice.empty_s, now_ms));
            let run = &runs[index];
            let ended = run
                .done_ms
                .filter(|_| run.status == EncounterStatus::Done)
                .is_some_and(|done| over(done, encounter.grace_period_s, now_ms));
            // A failed top stage also ends this spawn, without granting success. Resetting it
            // in place would let the same member restart on the next tick (LootGoblin cleanup).
            let failed = encounter
                .top_stages
                .get(run.top)
                .and_then(|&stage| run.stages.get(stage))
                .is_some_and(|stage| stage.status == StageStatus::Failed);
            if left || ended || failed || !owns(index) {
                *member = Member {
                    ready_ms: now_ms.saturating_add(respawn_ms(encounter, rules, now_ms)),
                    ..Member::default()
                };
            }
        }
        for member in 0..self.members.len() {
            let waits = &self.members[member];
            if waits.encounter.is_some() || now_ms < waits.ready_ms {
                continue;
            }
            // An encounter that went in this tick is not idle until its run is reset.
            let ready = |index: usize| {
                owns(index)
                    && runs[index].status == EncounterStatus::Idle
                    && player_near(script, index, view)
            };
            let Some(index) = self.pick(script, &ready, now_ms) else {
                break;
            };
            self.members[member].encounter = Some(index);
        }
    }

    /// The next encounter to stand: one that is `ready` at a location with no encounter of the
    /// group, by the shares of the location and of the encounter in the alias. `None` when there is
    /// none.
    fn pick(
        &mut self,
        script: &LevelScript,
        ready: &impl Fn(usize) -> bool,
        now_ms: u64,
    ) -> Option<usize> {
        let taken: Vec<usize> = self
            .members
            .iter()
            .filter_map(|member| Some(choice_of(script, member.encounter?)?.location))
            .collect();
        let free: Vec<(usize, u32)> = self
            .choices
            .iter()
            .filter(|index| ready(**index))
            .filter_map(|index| Some((*index, choice_of(script, *index)?)))
            .filter(|(_, choice)| !taken.contains(&choice.location))
            .map(|(index, choice)| (index, weight(choice)))
            .collect();
        if free.is_empty() {
            return None;
        }
        self.seed = mixed(self.seed ^ now_ms);
        let roll = self.seed;
        weighted(
            |total| u32::try_from(roll % u64::from(total.max(1))).unwrap_or_default(),
            &free,
            |(_, weight)| *weight,
        )
        .map(|(index, _)| *index)
    }
}

fn choice_of(script: &LevelScript, index: usize) -> Option<&AreaChoice> {
    script.encounters.get(index)?.area_choice.as_ref()
}

/// The weight of `choice` in its group's pick.
fn weight(choice: &AreaChoice) -> u32 {
    // A share from 0 to 1.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a share from 0 to 1 in thousandths"
    )]
    let parts = (choice.location_share.clamp(0.0, 1.0) * SHARE_PARTS).round() as u32;
    parts.saturating_mul(choice.percent)
}

/// Whether a player, living or dead, is near the location of encounter `index`.
fn player_near(script: &LevelScript, index: usize, view: &ScriptView) -> bool {
    choice_of(script, index).is_some_and(|choice| {
        let at = position(script.encounters[index].position);
        view.everyone
            .iter()
            .any(|player| player.horizontal_distance(at) <= choice.radius_m)
    })
}

/// Whether `seconds` went by from `since_ms` to `now_ms`.
fn over(since_ms: u64, seconds: u32, now_ms: u64) -> bool {
    now_ms.saturating_sub(since_ms) >= u64::from(seconds).saturating_mul(MS_PER_S)
}

#[cfg(test)]
mod tests {
    use nw_world::dungeon_scripts::Encounter;
    use nw_world::level_script::{SpawnerKind, SpawnerRules};

    use super::*;

    const T0: u64 = 1_000;
    const RADIUS_M: f32 = 100.0;
    const EMPTY_S: u32 = 60;
    const GRACE_S: u32 = 10;
    const RESPAWN_S: f32 = 300.0;
    const RESPAWN_MS: u64 = 300_000;
    const RULES: OpenWorldRules = OpenWorldRules {
        near_m: 100.0,
        respawn_ms: 60_000,
    };

    /// The group of a live count of `live_count` with an encounter of each of `percents` at each
    /// of `places`: first those of the first percent.
    fn script(live_count: u32, percents: &[u32], places: &[[f32; 3]]) -> LevelScript {
        let encounters = percents
            .iter()
            .flat_map(|percent| {
                places
                    .iter()
                    .enumerate()
                    .map(move |(location, place)| Encounter {
                        position: *place,
                        grace_period_s: GRACE_S,
                        spawner: Some(SpawnerRules {
                            kind: SpawnerKind::Area,
                            live_count,
                            respawn_s: [RESPAWN_S, 0.0],
                            spawn_on_enable: true,
                            respawn_after_death: false,
                            maintain_population: true,
                        }),
                        area_choice: Some(AreaChoice {
                            spawner: "weaversfen#1".to_owned(),
                            location,
                            location_share: 0.25,
                            percent: *percent,
                            radius_m: RADIUS_M,
                            empty_s: EMPTY_S,
                        }),
                        ..Encounter::default()
                    })
            })
            .collect();
        LevelScript {
            encounters,
            ..LevelScript::default()
        }
    }

    /// A group with the runs of its encounters.
    struct Group {
        script: LevelScript,
        runs: Vec<EncounterRun>,
        group: AreaGroup,
    }

    impl Group {
        fn new(script: LevelScript) -> Self {
            Self {
                runs: vec![EncounterRun::default(); script.encounters.len()],
                group: area_groups(&script).remove(0),
                script,
            }
        }

        /// The encounters that stand after a tick at `now_ms` with a player at `player`.
        fn tick(&mut self, player: [f32; 3], now_ms: u64) -> Vec<usize> {
            let view = ScriptView {
                everyone: vec![position(player)],
                ..ScriptView::default()
            };
            self.group
                .tick(&self.script, &self.runs, &view, RULES, &[], now_ms);
            (0..self.runs.len())
                .filter(|index| self.group.stands(*index))
                .collect()
        }

        fn end(&mut self, index: usize, now_ms: u64) {
            self.runs[index] = EncounterRun {
                status: EncounterStatus::Done,
                done_ms: Some(now_ms),
                ..EncounterRun::default()
            };
        }
    }

    /// The foliage group of First Light (`worldevent_randomencounter_spawner_master_3101980109`,
    /// live count 5) had 3 to 5 roots at different locations at once.
    #[test]
    fn the_members_stand_at_different_locations_near_the_player() {
        let near = [[0.0; 3], [50.0, 0.0, 0.0], [99.0, 0.0, 0.0]];
        let away = [150.0, 0.0, 0.0];
        let places = [near[0], near[1], near[2], away];
        let mut two = Group::new(script(2, &[20, 14], &places));
        let mut four = Group::new(script(4, &[20, 14], &places));

        assert_eq!(two.tick([0.0; 3], T0).len(), 2);
        let mut locations: Vec<usize> = four
            .tick([0.0; 3], T0)
            .into_iter()
            .map(|index| index % places.len())
            .collect();
        locations.sort_unstable();
        assert_eq!(locations, [0, 1, 2], "none where no player is near");
    }

    /// The large Weaver's Fen group in `MSQ11-lv45`: the sisters' encounter ended at 722.253 s,
    /// its root went at 732.260 s, and the brothers' root came at the same location at 733.009 s.
    #[test]
    fn a_member_that_waited_takes_the_place_of_an_ended_encounter() {
        let mut group = Group::new(script(2, &[20, 14], &[[0.0; 3]]));
        let ended = group.tick([0.0; 3], T0)[0];
        group.end(ended, T0);

        let gone = T0 + u64::from(GRACE_S) * MS_PER_S;
        assert_eq!(group.tick([0.0; 3], gone - 1), [ended]);
        assert_eq!(group.tick([0.0; 3], gone), [1 - ended]);
        let [first, second] = &group.group.members[..] else {
            panic!("two members");
        };
        assert_eq!(first.encounter, None);
        assert_eq!(first.ready_ms, gone + RESPAWN_MS);
        assert_eq!(second.encounter, Some(1 - ended), "it had no cooldown");
    }

    /// The Weaver's Fen range is 300 to 0 s, its empty delay 60 s.
    #[test]
    fn an_encounter_goes_after_its_time_with_no_player_and_the_next_waits_its_cooldown() {
        let away = [500.0, 0.0, 0.0];
        let mut group = Group::new(script(1, &[20], &[[0.0; 3], away]));
        assert_eq!(group.tick([0.0; 3], T0), [0]);

        let left = T0 + 1;
        assert_eq!(group.tick(away, left), [0]);
        let empty_ms = u64::from(EMPTY_S) * MS_PER_S;
        assert_eq!(group.tick(away, left + empty_ms - 1), [0]);
        assert!(group.tick(away, left + empty_ms).is_empty());
        let ready = left + empty_ms + RESPAWN_MS;
        assert!(group.tick(away, ready - 1).is_empty());
        assert_eq!(group.tick(away, ready), [1], "it goes with the player");
    }

    #[test]
    fn a_player_who_comes_back_keeps_the_encounter() {
        let mut group = Group::new(script(1, &[20], &[[0.0; 3]]));
        let away = [RADIUS_M + 1.0, 0.0, 0.0];
        let empty_ms = u64::from(EMPTY_S) * MS_PER_S;
        group.tick([0.0; 3], T0);
        group.tick(away, T0 + 1);
        group.tick([0.0; 3], T0 + empty_ms);

        assert_eq!(group.tick(away, T0 + empty_ms + 1), [0]);
        assert_eq!(group.tick(away, T0 + empty_ms + empty_ms), [0]);
    }

    #[test]
    fn the_alias_shares_weigh_the_pick() {
        const PICKS: u64 = 1_000;
        let rare = (0..PICKS)
            .filter(|now_ms| {
                Group::new(script(1, &[90, 10], &[[0.0; 3]])).tick([0.0; 3], *now_ms) == [1]
            })
            .count();
        assert!((60..=140).contains(&rare), "{rare} of {PICKS}");
    }

    #[test]
    fn an_encounter_of_another_sim_does_not_stand() {
        let mut group = Group::new(script(1, &[20], &[[0.0; 3]]));
        let view = ScriptView {
            everyone: vec![position([0.0; 3])],
            ..ScriptView::default()
        };
        group
            .group
            .tick(&group.script, &group.runs, &view, RULES, &[false], T0);
        assert!(!group.group.stands(0));
    }
}
