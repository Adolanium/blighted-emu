// SPDX-License-Identifier: AGPL-3.0-or-later
//! Quest credit over sim borders. Retail runs one server per world, so a quest's credit (kill and
//! gather counts, event progress) is never lost when the player earns it near a sim border. Here
//! a player's quests live on one sim at a time, and three paths would lose a credit:
//!
//! - A kill of a mob of this sim that credits a player of another sim: it goes with the kill's
//!   [`nw_bus::KillCredit`] ([`SimWorld::remote_kill_credit`]), which feeds the quests there. The
//!   death of a player that credits one goes the same way ([`SimWorld::quest_event_anywhere`]).
//! - An event of a player frozen for its handoff: its offer already carries its quests, so the
//!   event waits on the player and goes with the answer, to the taker when it took the player,
//!   into the player's own quests when it stays.
//! - An event of a player that a handoff brought here before the giver's answer: a late answer
//!   makes the giver keep the player and cancel the take, so until the player's first input here
//!   (then the giver had routed it here) each event is noted, and a cancel sends them back.
//!
//! A credit for a player this sim handed on goes on to the sim that took it, for
//! [`HANDED_ON_KEEP_MS`]; a credit for a player that left the world is dropped.

use std::collections::HashMap;

use bevy_ecs::entity::Entity;
use nw_bus::{
    BusId, ConnectionRef, Point, QuestCredit, QuestCreditEvent, QuestEvent, QuestFishingStep,
};
use nw_content::kill_rewards::{CREDIT_RANGE_M, CREDIT_TIME_LIMIT_MS};
use nw_sim_core::Position;

use super::{Body, Player, SimWorld};
use crate::objectives::{Event, FishCaught, FishingStep};

/// How long this sim sends on a credit for a player it handed on (our choice): a kill credits
/// hits up to [`CREDIT_TIME_LIMIT_MS`] old, so a credit can come that long after the player's
/// last hit from here, and as long again covers the bus.
const HANDED_ON_KEEP_MS: u64 = 2 * CREDIT_TIME_LIMIT_MS;

/// The credits this sim sends and where its handed-on players went.
#[derive(Debug, Default)]
pub(super) struct CreditRoutes {
    /// Credits to send, each with the sim it goes to.
    out: Vec<(BusId, QuestCredit)>,
    /// The sim that took each player this sim handed on, and when that entry ends (sim ms).
    handed_on: HashMap<u64, (BusId, u64)>,
}

impl CreditRoutes {
    /// Sends `credits` of player `entity` to `sim`; nothing for no credits.
    fn send(&mut self, sim: BusId, entity: u64, credits: Vec<QuestCreditEvent>) {
        if !credits.is_empty() {
            self.out.push((sim, QuestCredit { entity, credits }));
        }
    }

    /// Player `entity` went to `sim` at `now_ms`; the entries that ended go.
    fn handed_on(&mut self, entity: u64, sim: BusId, now_ms: u64) {
        self.handed_on.retain(|_, (_, ends_ms)| now_ms <= *ends_ms);
        self.handed_on
            .insert(entity, (sim, now_ms.saturating_add(HANDED_ON_KEEP_MS)));
    }

    /// The sim that took player `entity` from here, while its entry lasts at `now_ms`.
    pub(super) fn taker_of(&self, entity: u64, now_ms: u64) -> Option<&BusId> {
        self.handed_on
            .get(&entity)
            .filter(|(_, ends_ms)| now_ms <= *ends_ms)
            .map(|(sim, _)| sim)
    }
}

/// The bus form of `event`.
fn owned(event: Event<'_>) -> QuestEvent {
    let text = str::to_owned;
    let texts = <[String]>::to_vec;
    match event {
        Event::Died => QuestEvent::Died,
        Event::ControlPointTaken { territory } => QuestEvent::ControlPointTaken(territory),
        Event::CinematicStarted(video) => QuestEvent::CinematicStarted(video),
        Event::CinematicEnded(video) => QuestEvent::CinematicEnded(video),
        Event::CutsceneEnded(cutscene) => QuestEvent::CutsceneEnded(cutscene),
        Event::Killed {
            vitals_id,
            categories,
            spawn_categories,
        } => QuestEvent::Killed {
            vitals_id: text(vitals_id),
            categories: texts(categories),
            spawn_categories: spawn_categories.to_vec(),
        },
        Event::Moved(position) => QuestEvent::Moved(Point::from(position)),
        Event::ItemGained { item, quantity } => QuestEvent::ItemGained {
            item: text(item),
            quantity,
        },
        Event::ContainerLooted { items } => {
            QuestEvent::ContainerLooted(items.iter().map(|item| text(item)).collect())
        }
        Event::Equipped(item) => QuestEvent::Equipped(text(item)),
        Event::UiScreenOpened(screen) => QuestEvent::UiScreenOpened(screen),
        Event::TopicFinished(topic) => QuestEvent::TopicFinished(topic),
        Event::AchievementSet(id) => QuestEvent::AchievementSet(text(id)),
        Event::PuzzleSolved(script) => QuestEvent::PuzzleSolved(text(script)),
        Event::Crafted(recipe) => QuestEvent::Crafted(text(recipe)),
        Event::GameEvent(id) => QuestEvent::GameEvent(text(id)),
        Event::Interacted(tag) => QuestEvent::Interacted(text(tag)),
        Event::GameModeEntered(id) => QuestEvent::GameModeEntered(text(id)),
        Event::Talked(npc) => QuestEvent::Talked(text(npc)),
        Event::ItemUsed(item) => QuestEvent::ItemUsed(text(item)),
        Event::ObjectiveDone(id) => QuestEvent::ObjectiveDone(text(id)),
        Event::Gathered { item, quantity } => QuestEvent::Gathered {
            item: text(item),
            quantity,
        },
        Event::CyclicGathered { cyclic, state } => QuestEvent::CyclicGathered {
            cyclic: text(cyclic),
            state,
        },
        Event::Fishing(step) => QuestEvent::Fishing(match step {
            FishingStep::Equip => QuestFishingStep::Equip,
            FishingStep::Cast => QuestFishingStep::Cast,
            FishingStep::Hook => QuestFishingStep::Hook,
            FishingStep::Reel => QuestFishingStep::Reel,
        }),
        Event::FishCaught(fish) => QuestEvent::FishCaught {
            item: text(fish.item),
            length: fish.length,
            weight: fish.weight,
            hotspot: fish.hotspot,
        },
        Event::Salvaged { item, quantity } => QuestEvent::Salvaged {
            item: text(item),
            quantity,
        },
        Event::CraftedFamilies(families) => QuestEvent::CraftedFamilies(texts(families)),
        Event::GameModeCompleted(id) => QuestEvent::GameModeCompleted(text(id)),
        Event::FactionChosen(faction) => QuestEvent::FactionChosen(faction),
        Event::QuickCourseSection {
            course,
            section,
            sections,
        } => QuestEvent::QuickCourseSection {
            course: text(course),
            section,
            sections,
        },
        Event::SongPerformed { song, at } => QuestEvent::SongPerformed {
            song: text(song),
            at: Point::from(at),
        },
    }
}

/// Runs `run` on the quest event of the bus form `event`.
fn with_event<R>(event: &QuestEvent, run: impl FnOnce(Event<'_>) -> R) -> R {
    match event {
        QuestEvent::Died => run(Event::Died),
        QuestEvent::ControlPointTaken(territory) => run(Event::ControlPointTaken {
            territory: *territory,
        }),
        QuestEvent::CinematicStarted(video) => run(Event::CinematicStarted(*video)),
        QuestEvent::CinematicEnded(video) => run(Event::CinematicEnded(*video)),
        QuestEvent::CutsceneEnded(cutscene) => run(Event::CutsceneEnded(*cutscene)),
        QuestEvent::Killed {
            vitals_id,
            categories,
            spawn_categories,
        } => run(Event::Killed {
            vitals_id,
            categories,
            spawn_categories,
        }),
        QuestEvent::Moved(point) => run(Event::Moved(Position::from(*point))),
        QuestEvent::ItemGained { item, quantity } => run(Event::ItemGained {
            item,
            quantity: *quantity,
        }),
        QuestEvent::ContainerLooted(items) => {
            let items: Vec<&str> = items.iter().map(String::as_str).collect();
            run(Event::ContainerLooted { items: &items })
        }
        QuestEvent::Equipped(item) => run(Event::Equipped(item)),
        QuestEvent::UiScreenOpened(screen) => run(Event::UiScreenOpened(*screen)),
        QuestEvent::TopicFinished(topic) => run(Event::TopicFinished(*topic)),
        QuestEvent::AchievementSet(id) => run(Event::AchievementSet(id)),
        QuestEvent::PuzzleSolved(script) => run(Event::PuzzleSolved(script)),
        QuestEvent::Crafted(recipe) => run(Event::Crafted(recipe)),
        QuestEvent::GameEvent(id) => run(Event::GameEvent(id)),
        QuestEvent::Interacted(tag) => run(Event::Interacted(tag)),
        QuestEvent::GameModeEntered(id) => run(Event::GameModeEntered(id)),
        QuestEvent::Talked(npc) => run(Event::Talked(npc)),
        QuestEvent::ItemUsed(item) => run(Event::ItemUsed(item)),
        QuestEvent::ObjectiveDone(id) => run(Event::ObjectiveDone(id)),
        QuestEvent::Gathered { item, quantity } => run(Event::Gathered {
            item,
            quantity: *quantity,
        }),
        QuestEvent::CyclicGathered { cyclic, state } => run(Event::CyclicGathered {
            cyclic,
            state: *state,
        }),
        QuestEvent::Fishing(step) => run(Event::Fishing(match step {
            QuestFishingStep::Equip => FishingStep::Equip,
            QuestFishingStep::Cast => FishingStep::Cast,
            QuestFishingStep::Hook => FishingStep::Hook,
            QuestFishingStep::Reel => FishingStep::Reel,
        })),
        QuestEvent::FishCaught {
            item,
            length,
            weight,
            hotspot,
        } => run(Event::FishCaught(FishCaught {
            item,
            length: *length,
            weight: *weight,
            hotspot: *hotspot,
        })),
        QuestEvent::Salvaged { item, quantity } => run(Event::Salvaged {
            item,
            quantity: *quantity,
        }),
        QuestEvent::CraftedFamilies(families) => run(Event::CraftedFamilies(families)),
        QuestEvent::GameModeCompleted(id) => run(Event::GameModeCompleted(id)),
        QuestEvent::FactionChosen(faction) => run(Event::FactionChosen(*faction)),
        QuestEvent::QuickCourseSection {
            course,
            section,
            sections,
        } => run(Event::QuickCourseSection {
            course,
            section: *section,
            sections: *sections,
        }),
        QuestEvent::SongPerformed { song, at } => run(Event::SongPerformed {
            song,
            at: Position::from(*at),
        }),
    }
}

/// Whether `position` stands in the kill credit range of `near`.
fn in_credit_range(position: Position, near: Point) -> bool {
    let (dx, dy, dz) = (
        position.x - near.x,
        position.y - near.y,
        position.z - near.z,
    );
    (dx * dx + dy * dy + dz * dz).sqrt() <= CREDIT_RANGE_M
}

impl SimWorld {
    /// The sim that has player `number`, when that is another one: the one it was handed on to, or
    /// the one whose ghost of it is seen here.
    pub(super) fn player_elsewhere(&self, number: u64) -> Option<BusId> {
        let taker = self.credit_routes.taker_of(number, self.last_now_ms);
        taker.cloned().or_else(|| {
            let (owner, _) = self
                .ghost(number)
                .filter(|(_, ghost)| ghost.player.is_some())?;
            Some(owner.clone())
        })
    }

    /// Event `event` for every quest of player `number` at `now_ms`, here or on the sim that has it.
    pub(super) fn quest_event_anywhere(&mut self, number: u64, event: Event<'_>, now_ms: u64) {
        if self.player_by_number(number).is_some() {
            self.quest_event(number, event, now_ms);
        } else if let Some(sim) = self.player_elsewhere(number) {
            let credit = QuestCreditEvent {
                objective: None,
                near: None,
                event: owned(event),
            };
            self.credit_routes.send(sim, number, vec![credit]);
        }
    }

    /// Event `event` of player `number` for quest `objective` (`None`: every quest): a frozen
    /// player keeps it for its handoff's answer, and `true` comes back; a player a handoff
    /// brought here notes a copy for a cancel of that handoff (module text).
    pub(super) fn hold_quest_event(
        &mut self,
        number: u64,
        objective: Option<&str>,
        event: Event<'_>,
    ) -> bool {
        let Some(entity) = self.player_by_number(number) else {
            return false;
        };
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return false;
        };
        let credit = || QuestCreditEvent {
            objective: objective.map(str::to_owned),
            near: None,
            event: owned(event),
        };
        if player.frozen {
            player.held_credits.push(credit());
            return true;
        }
        if let Some(taken) = player.taken_credits.as_mut() {
            taken.push(credit());
        }
        false
    }

    /// The quest events player `number` held while frozen: they go to the sim `taker` that took
    /// it, or into its own quests when it stays (`None`), at `now_ms`.
    pub(super) fn release_held_credits(&mut self, number: u64, taker: Option<&BusId>, now_ms: u64) {
        let held = self
            .player_by_number(number)
            .and_then(|entity| self.world.get_mut::<Player>(entity))
            .map(|mut player| std::mem::take(&mut player.held_credits))
            .unwrap_or_default();
        match taker {
            Some(taker) => {
                self.credit_routes.handed_on(number, taker.clone(), now_ms);
                self.credit_routes.send(taker.clone(), number, held);
            }
            None => {
                for credit in held {
                    self.apply_credit(number, &credit, now_ms);
                }
            }
        }
    }

    /// Player `entity` leaves the world during its handoff: the quest events it held count in
    /// its last save.
    pub(super) fn keep_held_credits(&mut self, entity: Entity) {
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        if player.held_credits.is_empty() {
            return;
        }
        player.frozen = false;
        let number = player.number;
        self.release_held_credits(number, None, self.last_now_ms);
    }

    /// A handoff here of player `number` was cancelled by `giver`, which kept the player: the
    /// events the player got here since go back to it.
    pub(super) fn return_taken_credits(&mut self, number: u64, giver: &BusId) {
        let taken = self
            .player_by_number(number)
            .and_then(|entity| self.world.get_mut::<Player>(entity))
            .and_then(|mut player| player.taken_credits.take())
            .unwrap_or_default();
        self.credit_routes.send(giver.clone(), number, taken);
    }

    /// The player of `connection` sent an input here: the giver of its handoff routed it here,
    /// so no cancel of that handoff comes and its events are no longer noted.
    pub fn input_here(&mut self, connection: &ConnectionRef) {
        if let Some(&entity) = self.by_connection.get(connection)
            && let Some(mut player) = self.world.get_mut::<Player>(entity)
            && player.taken_credits.is_some()
        {
            player.taken_credits = None;
        }
    }

    /// Quest credit `credit` from another sim at `now_ms`: a player here gets each event (one
    /// with a kill's place only within its credit range; a frozen player keeps it for its
    /// handoff's answer), a player handed on gets it on its new sim, and a player that left the
    /// world gets nothing.
    pub fn quest_credit_in(&mut self, credit: QuestCredit, now_ms: u64) {
        if self.player_by_number(credit.entity).is_some() {
            for event in &credit.credits {
                self.apply_credit(credit.entity, event, now_ms);
            }
            return;
        }
        match self.credit_routes.taker_of(credit.entity, now_ms).cloned() {
            Some(taker) => self
                .credit_routes
                .send(taker, credit.entity, credit.credits),
            None => tracing::debug!(
                player = credit.entity,
                credits = credit.credits.len(),
                "quest credit for a player that left the world"
            ),
        }
    }

    /// Feeds `credit` to the quests of player `number` here at `now_ms`, when it stands in the
    /// credit range of the kill it may name.
    fn apply_credit(&mut self, number: u64, credit: &QuestCreditEvent, now_ms: u64) {
        if let Some(near) = credit.near {
            let in_range = self
                .player_by_number(number)
                .and_then(|entity| self.world.get::<Body>(entity))
                .is_some_and(|body| in_credit_range(body.motion.position(), near));
            if !in_range {
                return;
            }
        }
        with_event(&credit.event, |event| {
            self.quest_event_where(number, credit.objective.as_deref(), event, now_ms);
        });
    }

    /// The quest credits to send since the last call, each with the sim it goes to.
    pub fn take_quest_credits(&mut self) -> Vec<(BusId, QuestCredit)> {
        std::mem::take(&mut self.credit_routes.out)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_bus::{Ghost, HandoffOffer, KillerFacts, KillingWeapon, Point};
    use nw_content::deaths_door::DeathsDoorRules;
    use nw_formats::objectstream::lowercase_crc32;
    use nw_messages::ServerMessage;
    use nw_sim_core::test_support::NoGround;
    use uuid::Uuid;

    use super::*;
    use crate::combat::test_support::TEST_MOB;
    use crate::combat::tests::test_combat;
    use crate::login::WorldIds;
    use crate::objectives::{KillTypes, TaskBook, TaskRow};
    use crate::player_content::{ObjectiveRow, PlayerContent, QuestBook};
    use crate::world::HandoffEnd;
    use crate::world::attack::{PLAYER_KILL_EVENT, Vitals};
    use crate::world::status_effects::VitalsTick;
    use crate::world::tests::{
        BORDER_X, CELL_M, MANY, MAX_PLAYERS, NOW, SERVER_TIME, admit_at, connection, join,
        messages_to, named_killers, settings, slot, table, test_spawn, tick,
    };
    use crate::world::{Player, replica};

    /// The quest: kill [`KILLS`] boars.
    const QUEST: &str = "Border_Boars";
    const TASK: &str = "Border_Boars_Kill";
    const KILLS: i64 = 3;
    /// The test mob's kill category.
    const BOAR: &str = "Boar";
    /// The player whose quest counts.
    const PLAYER: u64 = 1;
    /// The test mob's place on the mob's sim.
    const MOB_X: f32 = CELL_M / 2.0;

    /// The quest: kill [`KILLS`] players.
    const FOE_QUEST: &str = "Border_Foes";
    const FOE_TASK: &str = "Border_Foes_Kill";
    /// The player whom [`PLAYER`] puts down.
    const FOE: u64 = 2;
    const DOOR_MS: u64 = 120_000;
    const LETHAL: u32 = 100_000;

    /// The content of both sims: both quests, the test mob as a boar and death's door.
    fn content() -> Arc<PlayerContent> {
        let quest = |id: &str, root: &str| ObjectiveRow {
            id: id.to_owned(),
            root: root.to_owned(),
            ..ObjectiveRow::default()
        };
        let task = |id: &str, kind: &str, enemy: &str| TaskRow {
            task_id: id.to_owned(),
            kind: kind.to_owned(),
            kill_enemy_type: Some(enemy.to_owned()),
            target_qty: Some(KILLS),
            ..TaskRow::default()
        };
        Arc::new(PlayerContent {
            kill_types: KillTypes::build([(TEST_MOB.to_owned(), format!("{TEST_MOB},{BOAR}"))]),
            quests: QuestBook::build(
                [quest(QUEST, TASK), quest(FOE_QUEST, FOE_TASK)],
                TaskBook::new(vec![
                    task(TASK, "TaskKillContribution", BOAR),
                    task(FOE_TASK, "TaskGameEvent", PLAYER_KILL_EVENT),
                ]),
            ),
            deaths_door: DeathsDoorRules::new((DOOR_MS, 0), &[], None),
            ..PlayerContent::default()
        })
    }

    /// The world of sim `name` with the test content and the cells of `sims`.
    fn world_of(name: &str, sims: &[&str]) -> SimWorld {
        let mut combat = test_combat();
        combat.spawns = vec![test_spawn(MOB_X)].into();
        let mut world = SimWorld::new(
            settings(MANY, MAX_PLAYERS),
            WorldIds::random(0).expect("ids"),
            Arc::new(NoGround),
            slot(name),
            combat,
            content(),
        );
        world.set_table(&table(sims)).expect("table");
        world
    }

    /// The boars player `number` killed for the quest.
    fn kills(world: &SimWorld, number: u64) -> u32 {
        counted(world, number, TASK)
    }

    /// What `task` of player `number` counted.
    fn counted(world: &SimWorld, number: u64, task: &str) -> u32 {
        world
            .quests_of_player(number)
            .iter()
            .flat_map(|quest| quest.run.progress())
            .find(|run| run.task == lowercase_crc32(task))
            .map_or(0, |run| run.progress)
    }

    /// [`PLAYER`] and [`FOE`], both on the quest to kill players, `x` along the cells of `sim-a`;
    /// the player put the foe down.
    fn foe_down(x: f32) -> (SimWorld, Entity) {
        let mut world = world_of("sim-a", &["sim-a", "sim-b"]);
        for number in [PLAYER, FOE] {
            join(&mut world, number, x);
            world.start_quest(number, FOE_QUEST, NOW).expect("quest");
        }
        world.apply_hit(FOE, PLAYER, LETHAL, 0, NOW);
        let foe = world.player_by_number(FOE).expect("foe");
        assert!(world.world.get::<Vitals>(foe).expect("vitals").downed());
        assert_eq!(counted(&world, PLAYER, FOE_TASK), 0, "not dead yet");
        (world, foe)
    }

    /// Retail names the one who put a player down as the killer, also after a give up.
    #[test]
    fn a_foe_that_gives_up_or_runs_out_of_time_is_the_kill_of_who_put_it_down() {
        let (mut world, foe) = foe_down(MOB_X);
        assert!(world.give_up_deaths_door(foe, FOE, NOW + 1));
        assert_eq!(counted(&world, PLAYER, FOE_TASK), 1);
        assert_eq!(counted(&world, FOE, FOE_TASK), 0, "it did not kill itself");

        let (mut world, _) = foe_down(MOB_X);
        world.tick_deaths_door(NOW + DOOR_MS);
        assert_eq!(counted(&world, PLAYER, FOE_TASK), 1);
        assert_eq!(counted(&world, FOE, FOE_TASK), 0);
    }

    /// A downed player who logs out is one kill, also after the login that brings it back dead.
    #[test]
    fn a_foe_that_logs_out_is_one_kill() {
        let (mut world, foe) = foe_down(MOB_X);
        let mut player = world.world.get_mut::<Player>(foe).expect("player");
        player.health_sent = Some(0);
        let left = world.leave(&connection(FOE)).expect("left");
        assert_eq!(counted(&world, PLAYER, FOE_TASK), 1);
        let mut back = admit_at(FOE, MOB_X, true);
        back.progression = left.progression.expect("saved");
        world.admit(&back, NOW + 1, SERVER_TIME).expect("back");
        let foe = world.player_by_number(FOE).expect("foe");
        let vitals = *world.world.get::<Vitals>(foe).expect("vitals");
        assert!(vitals.fallen() && !vitals.downed(), "dead");
        tick(&mut world, NOW + DOOR_MS);
        assert_eq!(counted(&world, PLAYER, FOE_TASK), 1, "once");
    }

    /// A stop of the server (a maintenance close, a lost gateway) is no death of a downed player:
    /// no kill and no death screen. It comes back at the respawn screen, and that is no kill too.
    #[test]
    fn a_server_stop_does_not_kill_a_downed_player() {
        let gateway = connection(FOE).gateway;
        for lost_gateway in [false, true] {
            let (mut world, foe) = foe_down(MOB_X);
            let mut player = world.world.get_mut::<Player>(foe).expect("player");
            player.health_sent = Some(0);
            named_killers(&mut world, FOE);
            let left = if lost_gateway {
                let mut left = world.leave_gateway(&gateway).into_iter();
                left.find(|departure| departure.connection == connection(FOE))
            } else {
                world.leave_at_a_stop(&connection(FOE))
            };
            assert!(named_killers(&mut world, FOE).is_empty());
            // No body is left that a mob or a foe can finish, and the door does not run out.
            assert!(world.player_by_number(FOE).is_none(), "no body");
            assert_eq!(world.apply_hit(FOE, PLAYER, LETHAL, 0, NOW + DOOR_MS), None);
            world.tick_deaths_door(NOW + DOOR_MS);
            let mut back = admit_at(FOE, MOB_X, true);
            back.progression = left.expect("left").progression.expect("saved");
            world.admit(&back, NOW + 1, SERVER_TIME).expect("back");
            let foe = world.player_by_number(FOE).expect("foe");
            let vitals = *world.world.get::<Vitals>(foe).expect("vitals");
            assert!(vitals.fallen() && !vitals.downed(), "the respawn screen");
            tick(&mut world, NOW + DOOR_MS);
            if !lost_gateway {
                assert_eq!(counted(&world, PLAYER, FOE_TASK), 0);
            }
            assert_eq!(counted(&world, FOE, FOE_TASK), 0);
        }
    }

    /// A server stop leaves no body, also of a player who lives: a hit of a player, a ground and an
    /// effect of it kill nobody after the save.
    #[test]
    fn a_server_stop_leaves_no_body_to_kill() {
        let (mut world, foe) = foe_down(MOB_X);
        world.world.get_mut::<Vitals>(foe).expect("vitals").rise();
        named_killers(&mut world, FOE);
        world.leave_at_a_stop(&connection(FOE)).expect("left");
        assert_eq!(world.apply_hit(FOE, PLAYER, LETHAL, 0, NOW), None);
        let ground = world.area_hit(FOE, PLAYER, f64::from(LETHAL), None, NOW);
        assert_eq!(ground, None);
        let burn = VitalsTick {
            effect: 0,
            source: PLAYER,
            health: -f64::from(LETHAL),
            stamina: 0.0,
            damage_type: None,
            armor: None,
            cast: None,
        };
        world.player_vitals_tick(foe, FOE, burn, NOW);
        assert!(named_killers(&mut world, FOE).is_empty());
        assert_eq!(counted(&world, PLAYER, FOE_TASK), 0);
    }

    #[test]
    fn a_kill_counts_for_a_player_who_walked_into_the_next_sim() {
        let (mut giver, foe) = foe_down(BORDER_X + 50.0);
        let handoffs = tick(&mut giver, NOW).handoffs;
        let [handoff] = &handoffs[..] else {
            panic!("the downed player stays: {} handoffs", handoffs.len());
        };
        assert_eq!(handoff.offer.entity, PLAYER);
        let killer = giver.player_by_number(PLAYER).expect("player");
        let killer = giver
            .world
            .get::<Player>(killer)
            .expect("player")
            .name
            .clone();
        giver.handoff_done(&connection(PLAYER), Some(&slot("sim-b").id), NOW);
        giver.take_quest_credits();
        named_killers(&mut giver, FOE);

        assert!(giver.give_up_deaths_door(foe, FOE, NOW + 1));
        assert_eq!(named_killers(&mut giver, FOE), [killer]);
        let credits = giver.take_quest_credits();
        assert_eq!(counted(&giver, FOE, FOE_TASK), 0);
        let mut taker = world_of("sim-b", &["sim-a", "sim-b"]);
        taker.take(&handoff.offer, NOW, SERVER_TIME).expect("take");
        for (sim, credit) in credits {
            assert_eq!(sim, slot("sim-b").id);
            taker.quest_credit_in(credit, NOW + 1);
        }
        assert_eq!(counted(&taker, PLAYER, FOE_TASK), 1);
    }

    /// The death screen names a killer who never was on this sim, with its company, rank and
    /// weapon, also when it is out of sight at the death.
    #[test]
    fn a_death_names_a_killer_of_the_next_sim() {
        use crate::world::company_looks::tests::listing;
        const GHOST: u64 = 9;
        const COMPANY: Uuid = Uuid::from_u128(0xc0_ffee);
        const COMPANY_NAME: &str = "Test Company";
        const FACTS: KillerFacts = KillerFacts {
            company: Some(*COMPANY.as_bytes()),
            pvp_rank: 7,
            weapon: Some(KillingWeapon {
                item: 0x9edd_4d8b,
                gear_score: 795,
                perks: [1, 2, 3, 0, 0],
            }),
        };
        let mut world = world_of("sim-a", &["sim-a", "sim-b"]);
        join(&mut world, FOE, BORDER_X - 2.0);
        let seen = Ghost {
            entity: GHOST,
            position: Point {
                x: BORDER_X + 1.0,
                y: 10.0,
                z: 50.0,
            },
            mob: None,
            player: Some(replica::tests::source().ghost(FACTS)),
        };
        let next = slot("sim-b").id;
        world.set_ghosts(&next, vec![seen], NOW);
        assert_eq!(world.take_company_reads(), [COMPANY]);
        world.companies_read(&[listing(COMPANY, COMPANY_NAME)]);
        world.apply_hit(FOE, GHOST, LETHAL, 0, NOW);
        world.set_ghosts(&next, Vec::new(), NOW + 1);
        named_killers(&mut world, FOE);
        let foe = world.player_by_number(FOE).expect("foe");
        assert!(world.give_up_deaths_door(foe, FOE, NOW + 1));
        let recap = messages_to(&world.take_messages(), FOE)
            .into_iter()
            .find_map(|message| match message {
                ServerMessage::DeathRecap(recap) => Some(recap),
                _ => None,
            })
            .expect("a recap");
        let character = Uuid::from_bytes(replica::tests::source().character).to_string();
        assert_eq!(recap.killer_name, replica::tests::NAME.as_bytes());
        assert_eq!(recap.killer_character, character.as_bytes());
        assert!(recap.by_player);
        assert_eq!(recap.guild_name, COMPANY_NAME.as_bytes());
        assert_eq!(recap.killer_pvp_rank, u32::from(FACTS.pvp_rank));
        assert_eq!(recap.weapon.item_crc, 0x9edd_4d8b);
        assert_eq!(recap.weapon.gear_score, 795);
        assert_eq!(recap.weapon.perks, [1, 2, 3]);
    }

    /// A player who got up again has no killer: what kills it next does not count for the first.
    #[test]
    fn a_player_who_got_up_forgets_who_put_it_down() {
        let (mut world, foe) = foe_down(MOB_X);
        let mut vitals = world.world.get_mut::<Vitals>(foe).expect("vitals");
        vitals.rise();
        vitals.health.refill();
        world.apply_hit(FOE, FOE, LETHAL, 0, NOW + 1);
        assert!(world.give_up_deaths_door(foe, FOE, NOW + 2));
        assert_eq!(counted(&world, PLAYER, FOE_TASK), 0);
        assert_eq!(counted(&world, FOE, FOE_TASK), 0, "a fall is nobody's kill");
    }

    /// A boar kill credit for [`PLAYER`], near `near`.
    fn boar_credit(near: Option<Point>) -> QuestCredit {
        QuestCredit {
            entity: PLAYER,
            credits: vec![QuestCreditEvent {
                objective: None,
                near,
                event: QuestEvent::Killed {
                    vitals_id: TEST_MOB.to_owned(),
                    categories: vec![TEST_MOB.to_owned(), BOAR.to_owned()],
                    spawn_categories: Vec::new(),
                },
            }],
        }
    }

    /// A world of `sim-a` with [`PLAYER`] on the quest 50 m inside `sim-b`'s cells, frozen for
    /// its handoff; the offer.
    fn frozen_at_the_border() -> (SimWorld, HandoffOffer) {
        let mut world = world_of("sim-a", &["sim-a", "sim-b"]);
        join(&mut world, PLAYER, BORDER_X + 50.0);
        world.start_quest(PLAYER, QUEST, NOW).expect("quest");
        let output = tick(&mut world, NOW);
        let offer = output.handoffs[0].offer.clone();
        (world, offer)
    }

    #[test]
    fn a_kill_while_the_handoff_waits_goes_with_the_player() {
        let (mut giver, offer) = frozen_at_the_border();
        giver.quest_credit_in(boar_credit(None), NOW);
        assert_eq!(
            kills(&giver, PLAYER),
            0,
            "the offer carries the quest already"
        );
        assert_eq!(
            giver.handoff_done(&connection(PLAYER), Some(&slot("sim-b").id), NOW),
            HandoffEnd::Moved
        );
        let credits = giver.take_quest_credits();
        assert_eq!(credits, [(slot("sim-b").id, boar_credit(None))]);
        let mut taker = world_of("sim-b", &["sim-a", "sim-b"]);
        taker.take(&offer, NOW, SERVER_TIME).expect("take");
        for (_, credit) in credits {
            taker.quest_credit_in(credit, NOW);
        }
        assert_eq!(kills(&taker, PLAYER), 1, "the kill counts on the taker");
    }

    #[test]
    fn a_kill_while_a_refused_handoff_waits_counts_here() {
        let (mut giver, _) = frozen_at_the_border();
        giver.quest_credit_in(boar_credit(None), NOW);
        assert_eq!(
            giver.handoff_done(&connection(PLAYER), None, NOW),
            HandoffEnd::Kept
        );
        assert_eq!(kills(&giver, PLAYER), 1);
        assert!(giver.take_quest_credits().is_empty());
    }

    #[test]
    fn a_kill_while_the_handoff_waits_counts_in_a_logout_save() {
        let (mut giver, _) = frozen_at_the_border();
        giver.quest_credit_in(boar_credit(None), NOW);
        let departure = giver.leave(&connection(PLAYER)).expect("departure");
        let (_, run) = departure
            .quests
            .expect("quests")
            .active
            .into_iter()
            .find(|(id, _)| id == QUEST)
            .expect("the quest");
        assert!(
            run.tasks
                .iter()
                .any(|task| matches!(task, nw_bus::QuestTask::Active { progress: 1, .. })),
            "the held kill is in the save: {run:?}"
        );
    }

    #[test]
    fn a_cancelled_take_sends_its_credits_back_until_an_input_came() {
        let (_, offer) = frozen_at_the_border();
        let mut taker = world_of("sim-b", &["sim-a", "sim-b"]);
        taker.take(&offer, NOW, SERVER_TIME).expect("take");
        taker.quest_credit_in(boar_credit(None), NOW);
        assert_eq!(kills(&taker, PLAYER), 1);
        assert!(taker.cancel(&connection(PLAYER), offer.handoffs, &slot("sim-a").id));
        assert_eq!(
            taker.take_quest_credits(),
            [(slot("sim-a").id, boar_credit(None))],
            "the giver kept the player: the kill goes back"
        );
        let mut routed = world_of("sim-b", &["sim-a", "sim-b"]);
        routed.take(&offer, NOW, SERVER_TIME).expect("take");
        routed.input_here(&connection(PLAYER));
        routed.quest_credit_in(boar_credit(None), NOW);
        assert_eq!(kills(&routed, PLAYER), 1);
        assert!(
            routed.take_quest_credits().is_empty(),
            "after an input here no cancel comes; nothing is noted"
        );
    }

    #[test]
    fn a_credit_for_a_handed_on_player_goes_on_to_its_sim() {
        let (mut giver, _) = frozen_at_the_border();
        giver.handoff_done(&connection(PLAYER), Some(&slot("sim-b").id), NOW);
        giver.quest_credit_in(boar_credit(None), NOW + 1);
        assert_eq!(
            giver.take_quest_credits(),
            [(slot("sim-b").id, boar_credit(None))]
        );
        giver.quest_credit_in(boar_credit(None), NOW + HANDED_ON_KEEP_MS + 1);
        assert!(
            giver.take_quest_credits().is_empty(),
            "a player that left long ago gets nothing here"
        );
    }

    #[test]
    fn a_kill_credit_for_a_handed_on_player_goes_on_to_its_sim() {
        let (mut giver, _) = frozen_at_the_border();
        giver.handoff_done(&connection(PLAYER), Some(&slot("sim-b").id), NOW);
        let credit = nw_bus::KillCredit {
            player: PLAYER,
            vitals: lowercase_crc32(TEST_MOB),
            level: 1,
            spawn_category: None,
            credited: 1,
            killer: true,
        };
        giver.remote_kill_credit(&credit, NOW + 1);
        assert_eq!(
            giver.take_kill_credits(),
            [(slot("sim-b").id, credit.clone())]
        );
        giver.remote_kill_credit(&credit, NOW + HANDED_ON_KEEP_MS + 1);
        assert!(
            giver.take_kill_credits().is_empty(),
            "a player that left long ago gets nothing here"
        );
    }

    #[test]
    fn every_quest_event_crosses_the_bus_unchanged() {
        let at = Position {
            x: 1.0,
            y: 2.0,
            z: 3.0,
        };
        let categories = [TEST_MOB.to_owned(), BOAR.to_owned()];
        let families = ["Sword".to_owned()];
        let looted = ["Flint", "Wood"];
        let events = [
            Event::Died,
            Event::ControlPointTaken { territory: 6 },
            Event::CinematicStarted(1),
            Event::CinematicEnded(2),
            Event::CutsceneEnded(3),
            Event::Killed {
                vitals_id: TEST_MOB,
                categories: &categories,
                spawn_categories: &[4, 5],
            },
            Event::Moved(at),
            Event::ItemGained {
                item: "Flint",
                quantity: 2,
            },
            Event::ContainerLooted { items: &looted },
            Event::Equipped("Sword"),
            Event::UiScreenOpened(6),
            Event::TopicFinished(7),
            Event::AchievementSet("Ach"),
            Event::PuzzleSolved("Puzzle"),
            Event::Crafted("Recipe"),
            Event::GameEvent("Event"),
            Event::Interacted("Tag"),
            Event::GameModeEntered("Mode"),
            Event::Talked("Npc"),
            Event::ItemUsed("Potion"),
            Event::ObjectiveDone("Quest"),
            Event::Gathered {
                item: "Ore",
                quantity: 3,
            },
            Event::CyclicGathered {
                cyclic: "Cyclic",
                state: 1,
            },
            Event::Fishing(FishingStep::Equip),
            Event::Fishing(FishingStep::Cast),
            Event::Fishing(FishingStep::Hook),
            Event::Fishing(FishingStep::Reel),
            Event::FishCaught(FishCaught {
                item: "Fish",
                length: 1.5,
                weight: 2.5,
                hotspot: true,
            }),
            Event::Salvaged {
                item: "Sword",
                quantity: 1,
            },
            Event::CraftedFamilies(&families),
            Event::GameModeCompleted("Mode"),
            Event::FactionChosen(2),
            Event::QuickCourseSection {
                course: "Course",
                section: 1,
                sections: 4,
            },
            Event::SongPerformed { song: "Song", at },
        ];
        for event in events {
            let bus = owned(event);
            let decoded = nw_bus::decode::<QuestEvent>(&nw_bus::encode(&bus).expect("encode"))
                .expect("decode");
            assert!(with_event(&decoded, |back| back == event), "{event:?}");
        }
    }
}
