// SPDX-License-Identifier: AGPL-3.0-or-later
//! Quest credit over sim borders. Retail runs one server per world, so a quest's credit (kill and
//! gather counts, event progress) is never lost when the player earns it near a sim border. Here
//! a player's quests live on one sim at a time, and three paths would lose a credit:
//!
//! - A kill of a mob of this sim that credits a player of another sim (its hits came from there,
//!   [`nw_bus::Hit`]): the credit goes to that player's sim on its handoff subject
//!   ([`nw_bus::HandoffMessage::Credit`]); for a player that is not the killer it carries the
//!   kill's place, and that sim gives it only within the kill credit range
//!   ([`CREDIT_RANGE_M`], as for a player of this sim).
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
    fn taker_of(&self, entity: u64, now_ms: u64) -> Option<&BusId> {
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

    /// The kill `event` of mob `mob` by player `killer` credits the players of other sims: the
    /// killer when its hit came from another sim, and each other player of another sim whose
    /// hits credit it (their sims judge the credit range from the mob's place).
    pub(super) fn credit_remote_kill(&mut self, mob: u64, killer: u64, event: Event<'_>) {
        let (max_health, at) = self.credit_mob(mob);
        let mut takers = Vec::new();
        if self.player_by_number(killer).is_none() {
            takers.push((killer, None));
        }
        let near = at.map(Point::from);
        for hitter in self
            .kill_credits
            .credited(mob, max_health, self.last_now_ms)
        {
            if hitter != killer && self.player_by_number(hitter).is_none() {
                takers.push((hitter, near));
            }
        }
        for (number, near) in takers {
            let Some(sim) = self.kill_credits.sim_of(number).cloned() else {
                tracing::debug!(
                    player = number,
                    mob,
                    "kill credit for a player of no known sim"
                );
                continue;
            };
            let credit = QuestCreditEvent {
                objective: None,
                near,
                event: owned(event),
            };
            self.credit_routes.send(sim, number, vec![credit]);
        }
    }

    /// The quest credits to send since the last call, each with the sim it goes to.
    pub fn take_quest_credits(&mut self) -> Vec<(BusId, QuestCredit)> {
        std::mem::take(&mut self.credit_routes.out)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_bus::HandoffOffer;
    use nw_formats::objectstream::lowercase_crc32;
    use nw_sim_core::test_support::NoGround;

    use super::*;
    use crate::combat::test_support::TEST_MOB;
    use crate::combat::tests::test_combat;
    use crate::login::WorldIds;
    use crate::mobs::mob_entity;
    use crate::objectives::{KillTypes, TaskBook, TaskRow};
    use crate::player_content::{ObjectiveRow, PlayerContent, QuestBook};
    use crate::world::HandoffEnd;
    use crate::world::tests::{
        BORDER_X, CELL_M, MANY, MAX_PLAYERS, NOW, SERVER_TIME, connection, join, settings, slot,
        table, test_spawn, tick,
    };

    /// The quest: kill [`KILLS`] boars.
    const QUEST: &str = "Border_Boars";
    const TASK: &str = "Border_Boars_Kill";
    const KILLS: i64 = 3;
    /// The test mob's kill category.
    const BOAR: &str = "Boar";
    /// The player whose quest counts.
    const PLAYER: u64 = 1;
    /// A player of another sim.
    const REMOTE: u64 = 9;
    /// A hit that kills the test mob.
    const LETHAL: u32 = u32::MAX / 2;
    /// The test mob's place on the mob's sim.
    const MOB_X: f32 = CELL_M / 2.0;

    /// The content of both sims: the boar quest and the test mob as a boar.
    fn content() -> Arc<PlayerContent> {
        Arc::new(PlayerContent {
            kill_types: KillTypes::build([(TEST_MOB.to_owned(), format!("{TEST_MOB},{BOAR}"))]),
            quests: QuestBook::build(
                [ObjectiveRow {
                    id: QUEST.to_owned(),
                    root: TASK.to_owned(),
                    ..ObjectiveRow::default()
                }],
                TaskBook::new(vec![TaskRow {
                    task_id: TASK.to_owned(),
                    kind: "TaskKillContribution".to_owned(),
                    kill_enemy_type: Some(BOAR.to_owned()),
                    target_qty: Some(KILLS),
                    ..TaskRow::default()
                }]),
            ),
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
        world
            .quests_of_player(number)
            .iter()
            .flat_map(|quest| quest.run.progress())
            .find(|task| task.task == lowercase_crc32(TASK))
            .map_or(0, |task| task.progress)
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

    /// A hit of player `attacker` of `sim` on the test mob.
    fn hit_from(attacker: u64, sim: &str, amount: u32) -> nw_bus::Hit {
        nw_bus::Hit {
            target: mob_entity(0),
            attacker,
            attacker_sim: slot(sim).id,
            amount,
            threat: 1,
            block_stamina_milli: None,
            ranged: false,
            unblockable: false,
            power_level: 0,
            hit_stun: 0,
            stagger_milli: 0,
            breakout_milli: 0,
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
    fn a_kill_on_another_sim_counts_for_the_player_there() {
        // Sim B owns the mob; the player of sim A kills it with a hit from there.
        let mut owner = world_of("sim-b", &["sim-b"]);
        owner
            .remote_player_hit(&hit_from(PLAYER, "sim-a", LETHAL), NOW)
            .expect("a hit");
        let credits = owner.take_quest_credits();
        assert_eq!(
            credits.len(),
            1,
            "the kill's credit goes to the killer's sim"
        );
        let (sim, credit) = credits.into_iter().next().expect("credit");
        assert_eq!(sim, slot("sim-a").id);
        assert_eq!(credit, boar_credit(None), "the killer: wherever it stands");
        let mut home = world_of("sim-a", &["sim-a"]);
        join(&mut home, PLAYER, MOB_X);
        home.start_quest(PLAYER, QUEST, NOW).expect("quest");
        home.quest_credit_in(credit, NOW);
        assert_eq!(
            kills(&home, PLAYER),
            1,
            "retail: one server, the kill counts"
        );
    }

    #[test]
    fn a_hitting_player_of_another_sim_gets_the_kill_in_its_credit_range() {
        let mut owner = world_of("sim-b", &["sim-b"]);
        join(&mut owner, REMOTE, MOB_X);
        let share = owner
            .mobs
            .get(mob_entity(0))
            .expect("mob")
            .health
            .max()
            .div_ceil(2);
        owner
            .remote_player_hit(&hit_from(PLAYER, "sim-a", share), NOW)
            .expect("a hit");
        owner.apply_hit(mob_entity(0), REMOTE, LETHAL, 0, NOW);
        let credits = owner.take_quest_credits();
        let mob_at = Point {
            x: MOB_X,
            y: 10.0,
            z: 50.0,
        };
        assert_eq!(
            credits,
            [(slot("sim-a").id, boar_credit(Some(mob_at)))],
            "the hitter's credit carries the kill's place"
        );
        let mut home = world_of("sim-a", &["sim-a"]);
        join(&mut home, PLAYER, MOB_X + 10.0);
        home.start_quest(PLAYER, QUEST, NOW).expect("quest");
        let far = Point {
            x: MOB_X + 10.0 + CREDIT_RANGE_M + 1.0,
            ..mob_at
        };
        home.quest_credit_in(boar_credit(Some(far)), NOW);
        assert_eq!(kills(&home, PLAYER), 0, "out of the credit range");
        home.quest_credit_in(boar_credit(Some(mob_at)), NOW);
        assert_eq!(kills(&home, PLAYER), 1, "in the credit range");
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
