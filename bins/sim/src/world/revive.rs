// SPDX-License-Identifier: AGPL-3.0-or-later
//! A player revives a dead player (interaction kind 30, `RevivePlayer`; run-15 revive study,
//! `blighted-emu-tools/scratch-work/run15/revive/`).
//!
//! Retail (the 2026-10-02 expedition run, 43 revives; two gorgon raid runs): the reviver's client
//! holds the revive itself for about 3 s and only then asks for the interaction; the server
//! accepts it (3743, status 1) and ends it 17 ms later (3746); the client cancels (2473). The
//! dead player comes back where it lies, at 1 health (4 of 4 revived vitals: `hp` 1.0 with the
//! alive `vitalsData` head), and its health regenerates from there.
//!
//! Death's door ([`nw_content::deaths_door`]): a lethal hit puts the player down at 0 health
//! first when the rules allow it; a revive brings a downed or a dead player back, a hit after
//! the door's delay kills a downed one ([`SimWorld::apply_hit`]), and so do the end of the
//! door's time ([`SimWorld::tick_deaths_door`]), its own give up
//! ([`SimWorld::give_up_deaths_door`]) and water ([`SimWorld::die_in_water`]). The one who put the
//! player down is the killer then (Observed, retail: 143 of the 150 recaps after a give up that we
//! can check name that mob). A downed player stays in its sim (`start_handoffs`). A dead player stays
//! dead until a revive or its respawn request (retail sent the respawn request only after the dead
//! block; Inferred: a downed player cannot ask for it). No time forces the respawn (Observed: of
//! retail's 60 deaths of more than 20 s 57 ended within 0.9 s after the request, and the longest
//! was 139.5 s; the client and the game data name no such time but the war's waves). A dead player
//! who does nothing goes with the AFK rule ([`super::afk`]). A foe ([`SimWorld::pvp_foes`]) does
//! not revive a player (Inferred: the door waits for the downed player's own side).

use bevy_ecs::entity::Entity;
use nw_messages::{InteractionEndedMsg, InteractionRequest, ServerMessage};

use super::attack::Vitals;
use super::{Body, Player, SimWorld, gather_answer, send_now};

/// The health a revived player comes back with.
pub(super) const REVIVED_HEALTH: u32 = 1;
/// How far the reviver may stand from the dead player, m (the player slice's revive interaction
/// option `RevivePlayerOption`: its interactable carries 25.0; best guess: that is its reach).
const REVIVE_REACH_M: f32 = 25.0;
/// The 3743 status of a taken revive.
const REVIVE_ACCEPTED: u8 = 1;
/// The 3743 status of a refused one (the refusal of the other interactions).
const REVIVE_REFUSED: u8 = 2;
/// The object name of a revive answer: none.
const NO_NAME: &[u8] = &[];

/// Why a revive is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReviveRefusal {
    /// The target is no player of this sim.
    NoTarget,
    /// The target is not dead.
    NotDead,
    /// The reviver is dead.
    ReviverDead,
    /// The target is out of the reach.
    TooFar,
    /// The reviver is a foe of the target.
    Foe,
}

impl SimWorld {
    /// Player `number` (`entity`) revives the dead player its interaction `request` names: the
    /// accept and the end of the interaction to the reviver, and the dead player alive at
    /// [`REVIVED_HEALTH`]; a refusal gets the refused status alone. The answer names no object
    /// (Observed, 1,267 retail ledgers: 134 of 134 revive answers had an empty name).
    pub(super) fn revive_player(
        &mut self,
        entity: Entity,
        number: u64,
        request: InteractionRequest,
    ) {
        let Some(connection) = self
            .world
            .get::<Player>(entity)
            .map(|player| player.connection.clone())
        else {
            return;
        };
        let answers = match self.revive(entity, &request) {
            Ok(target) => {
                tracing::debug!(player = number, target, "player revived");
                vec![
                    gather_answer(number, request, REVIVE_ACCEPTED, NO_NAME),
                    ServerMessage::InteractionEnded(InteractionEndedMsg {
                        header: nw_messages::FacetHeader::of(
                            nw_messages::facet::component::INTERACTOR,
                            number,
                        ),
                    }),
                ]
            }
            Err(refusal) => {
                tracing::debug!(player = number, ?refusal, "revive refused");
                vec![gather_answer(number, request, REVIVE_REFUSED, NO_NAME)]
            }
        };
        send_now(&mut self.combat_messages, &connection, &answers);
    }

    /// Brings the dead player `request` names back to life at [`REVIVED_HEALTH`] for the reviver
    /// `entity`: its number, or why not.
    fn revive(
        &mut self,
        entity: Entity,
        request: &InteractionRequest,
    ) -> Result<u64, ReviveRefusal> {
        let target = nw_messages::entity_of_raw_id(&request.target)
            .filter(|target| self.player_by_number(*target).is_some())
            .ok_or(ReviveRefusal::NoTarget)?;
        let target_entity = self
            .player_by_number(target)
            .ok_or(ReviveRefusal::NoTarget)?;
        if target_entity == entity {
            return Err(ReviveRefusal::NoTarget);
        }
        if self
            .world
            .get::<Vitals>(entity)
            .is_none_or(|vitals| vitals.health.is_dead())
        {
            return Err(ReviveRefusal::ReviverDead);
        }
        let place = |entity| {
            self.world
                .get::<Body>(entity)
                .map(|body| body.motion.position())
        };
        let (Some(from), Some(at)) = (place(entity), place(target_entity)) else {
            return Err(ReviveRefusal::NoTarget);
        };
        if from.horizontal_distance(at) > REVIVE_REACH_M {
            return Err(ReviveRefusal::TooFar);
        }
        if self.pvp_foes(entity, target_entity) {
            return Err(ReviveRefusal::Foe);
        }
        let mut vitals = self
            .world
            .get_mut::<Vitals>(target_entity)
            .ok_or(ReviveRefusal::NoTarget)?;
        if !(vitals.fallen() && vitals.health.is_dead()) {
            return Err(ReviveRefusal::NotDead);
        }
        vitals.health.heal(REVIVED_HEALTH);
        vitals.rise();
        self.mobs.forget(target);
        Ok(target)
    }
}

impl Vitals {
    /// It is back in life, from death or from death's door (a revive, a GM heal): it is not dead
    /// and its death's door ends, so the door's end kills it no more. Its health is the caller's;
    /// the next own state sends the alive vitals (health above 0 after 0).
    pub(super) const fn rise(&mut self) {
        self.dead_since_ms = None;
        self.leave_deaths_door();
    }

    /// Whether it is dead or down at death's door.
    pub(super) const fn fallen(&self) -> bool {
        self.dead_since_ms.is_some() || self.downed()
    }
}

impl SimWorld {
    /// Kills each downed player whose death's door time ended at `now_ms` (retail: `b` about
    /// 120,033 ms in the dead block after the full time).
    pub(super) fn tick_deaths_door(&mut self, now_ms: u64) {
        let time_ms = self.content.deaths_door.time_ms;
        let mut ended = Vec::new();
        let mut query = self.world.query::<(Entity, &Player, &mut Vitals)>();
        for (entity, player, mut vitals) in query.iter_mut(&mut self.world) {
            // the body that a server stop left behind does not die
            if player.left_ms.is_none()
                && let Some(since) = vitals.deaths_door_since_ms
                && now_ms.saturating_sub(since) >= time_ms
            {
                let killer = vitals.close_deaths_door(now_ms.saturating_sub(since), now_ms);
                ended.push(((entity, player.number), killer, player.connection.clone()));
            }
        }
        for (player, killer, connection) in ended {
            tracing::debug!(player = player.1, "death's door ended");
            self.player_died(player, (killer, None), connection);
        }
    }

    /// Player `number` (`entity`) gives up at death's door at `now_ms` (its script's
    /// [`StepAction::GiveUp`]): it dies now, as at the door's end, and may ask for its respawn.
    /// Observed (retail, 176 of 176 give ups): the dead block names the door's full time, not the
    /// time spent there. A player that is not down gets nothing. Returns whether the player died.
    ///
    /// [`StepAction::GiveUp`]: nw_sim_core::slayer_script::steps::StepAction::GiveUp
    pub(super) fn give_up_deaths_door(&mut self, entity: Entity, number: u64, now_ms: u64) -> bool {
        let door_ms = self.content.deaths_door.time_ms;
        self.die_at_deaths_door((entity, number), door_ms, now_ms)
    }

    /// Player `number` (`entity`), down in water at `now_ms`, dies there (its script's
    /// [`StepAction::Die`]). Observed (retail): 3 of 3 deaths with the feet 0.874 m and more under
    /// the sea named no time at death's door, and none of 371 stays there was so deep. Returns
    /// whether the player died.
    ///
    /// [`StepAction::Die`]: nw_sim_core::slayer_script::steps::StepAction::Die
    pub(super) fn die_in_water(&mut self, entity: Entity, number: u64, now_ms: u64) -> bool {
        self.die_at_deaths_door((entity, number), 0, now_ms)
    }

    /// The client of player `entity` leaves: at death's door the player dies now, by who put it
    /// down. Observed (retail, 2 of 2, in an expedition): the dead block came in the message of the
    /// leave and named the time spent there. Inferred: so it is in the open world. The loser of a
    /// duel stays down: it stands up after.
    pub(super) fn leave_deaths_door_dead(&mut self, entity: Entity) {
        let now_ms = self.last_now_ms;
        let down = self.world.get::<Player>(entity).zip(
            self.world
                .get::<Vitals>(entity)
                .and_then(|vitals| vitals.deaths_door_since_ms),
        );
        let Some((player, since_ms)) = down else {
            return;
        };
        let (number, character) = (player.number, player.character);
        if self.duels.dueling(number) {
            return;
        }
        let door_ms = now_ms.saturating_sub(since_ms);
        self.die_at_deaths_door((entity, number), door_ms, now_ms);
        // The leave saves it once more, with what ends after this.
        self.deaths
            .retain(|departure| departure.character != character);
    }

    /// Ends the death's door of player `number` (`entity`) in death at `now_ms`; its dead block
    /// names `door_ms`. Returns whether the player was down.
    fn die_at_deaths_door(
        &mut self,
        (entity, number): (Entity, u64),
        door_ms: u64,
        now_ms: u64,
    ) -> bool {
        let Some(connection) = self
            .world
            .get::<Player>(entity)
            .map(|player| player.connection.clone())
        else {
            return false;
        };
        let Some(mut vitals) = self.world.get_mut::<Vitals>(entity) else {
            return false;
        };
        if !vitals.downed() {
            tracing::debug!(player = number, "no death: not at death's door");
            return false;
        }
        let killer = vitals.close_deaths_door(door_ms, now_ms);
        tracing::debug!(player = number, door_ms, "died at death's door");
        self.player_died((entity, number), (killer, None), connection);
        true
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::client_input::REVIVE_PLAYER_KIND;

    use super::super::attack::Life;
    use super::*;
    use crate::mob_ai::Seen;
    use crate::world::tests::{
        connection, join, named_killers, test_spawn, world, world_with_spawns,
    };

    /// A lethal hit.
    const LETHAL: u32 = 100_000;
    /// The reviver and the dead player.
    const REVIVER: u64 = 1;
    const DEAD: u64 = 2;
    /// The interaction id of the revive.
    const INTERACTION: u64 = 7;

    fn revive_of(target: u64) -> InteractionRequest {
        InteractionRequest {
            target: nw_messages::raw_id_of_entity(target),
            target_entity: target,
            interaction: INTERACTION,
            kind: REVIVE_PLAYER_KIND,
            gatherable: None,
        }
    }

    fn health(world: &mut SimWorld, number: u64) -> u32 {
        let entity = world.player_by_number(number).expect("player");
        world
            .world
            .get::<Vitals>(entity)
            .expect("vitals")
            .health
            .current()
    }

    #[test]
    fn a_dead_player_comes_back_at_one_health_and_the_reviver_gets_the_accept_and_the_end() {
        let mut world = world();
        join(&mut world, REVIVER, 0.0);
        join(&mut world, DEAD, 2.0);
        let reviver = world.player_by_number(REVIVER).expect("reviver");
        assert_eq!(
            world.revive(reviver, &revive_of(DEAD)),
            Err(ReviveRefusal::NotDead)
        );
        world.apply_hit(DEAD, REVIVER, LETHAL, 0, 0);
        assert_eq!(health(&mut world, DEAD), 0);
        let _ = world.take_messages();
        // The name the reviver's input gives is not echoed.
        world.interact(&connection(REVIVER), revive_of(DEAD), b"name", NOW);
        assert_eq!(health(&mut world, DEAD), REVIVED_HEALTH);
        let to_reviver = crate::world::tests::messages_to(&world.take_messages(), REVIVER);
        assert_eq!(to_reviver.len(), 2, "the accept and the end");
        assert!(
            matches!(&to_reviver[0], ServerMessage::InteractionValidated(answer) if answer.name.is_empty()),
            "no name, as retail"
        );
        assert_eq!(
            world.revive(reviver, &revive_of(DEAD)),
            Err(ReviveRefusal::NotDead)
        );
    }

    /// Retail's death's door: 120 s, 1 s of delay (`VitalsBaseData` `Player`).
    const DOOR_MS: u64 = 120_000;
    const DELAY_MS: u64 = 1_000;
    const NOW: u64 = 10_000;
    const TICK_MS: usize = 50;

    fn door_world() -> SimWorld {
        let mut world = world();
        std::sync::Arc::make_mut(&mut world.content).deaths_door =
            nw_content::deaths_door::DeathsDoorRules::new((DOOR_MS, DELAY_MS), &[], Some(10));
        join(&mut world, REVIVER, 0.0);
        join(&mut world, DEAD, 2.0);
        world
    }

    fn vitals_of(world: &mut SimWorld, number: u64) -> Vitals {
        let entity = world.player_by_number(number).expect("player");
        *world.world.get::<Vitals>(entity).expect("vitals")
    }

    #[test]
    fn a_lethal_hit_downs_the_player_and_a_hit_after_the_delay_kills_it() {
        let mut world = door_world();
        assert!(matches!(
            world.apply_hit(DEAD, REVIVER, LETHAL, 0, NOW),
            Some(crate::combat::AttackOutcome::Hit { .. })
        ));
        let downed = vitals_of(&mut world, DEAD);
        assert!(
            downed.downed() && downed.dead_since_ms.is_none(),
            "down, not dead"
        );
        assert_eq!(health(&mut world, DEAD), 0);
        assert_eq!(
            world.apply_hit(DEAD, REVIVER, 1, 0, NOW + DELAY_MS - 1),
            None,
            "the delay"
        );
        assert!(matches!(
            world.apply_hit(DEAD, REVIVER, 1, 0, NOW + 2_430),
            Some(crate::combat::AttackOutcome::Killed { .. })
        ));
        let dead = vitals_of(&mut world, DEAD);
        assert_eq!(
            (dead.downed(), dead.dead_since_ms, dead.deaths_door_ms),
            (false, Some(NOW + 2_430), Some(2_430)),
            "retail NH-MSQ-5.1: b 2430"
        );
    }

    #[test]
    fn a_downed_player_that_gives_up_dies_at_once_and_an_upright_one_does_not() {
        /// The time from the fall to the give up.
        const WAITED_MS: u64 = 3_000;
        let mut world = door_world();
        let dead = world.player_by_number(DEAD).expect("player");
        assert!(
            !world.give_up_deaths_door(dead, DEAD, NOW),
            "not at death's door"
        );
        assert_eq!(vitals_of(&mut world, DEAD).dead_since_ms, None);
        world.apply_hit(DEAD, REVIVER, LETHAL, 0, NOW);
        assert!(vitals_of(&mut world, DEAD).downed());
        assert!(world.give_up_deaths_door(dead, DEAD, NOW + WAITED_MS));
        let given_up = vitals_of(&mut world, DEAD);
        assert_eq!(
            (
                given_up.downed(),
                given_up.dead_since_ms,
                given_up.deaths_door_ms
            ),
            (false, Some(NOW + WAITED_MS), Some(DOOR_MS)),
            "retail names the full time"
        );
        assert!(
            !world.give_up_deaths_door(dead, DEAD, NOW + WAITED_MS + 1),
            "dead already"
        );
    }

    /// Retail: `@VC_Damned_Rifleman_M-F_03GC09_ELITE` after a give up 3.5 s later, and a hit that
    /// ends the stay names the one who gave it (8 of 8 with another one than the first).
    #[test]
    fn the_death_recap_names_who_killed_the_player() {
        const CATEGORY: &str = "Damned_Rifleman_Elite";
        const TAG: &str = "@VC_Damned_Rifleman";
        let mob = crate::mobs::mob_entity(0);
        let named = |finisher: Option<u64>| {
            let mut spawn = test_spawn(2.0);
            spawn.category_id = nw_formats::objectstream::lowercase_crc32(CATEGORY);
            let mut world = world_with_spawns(vec![spawn]);
            let content = std::sync::Arc::make_mut(&mut world.content);
            content.deaths_door =
                nw_content::deaths_door::DeathsDoorRules::new((DOOR_MS, 0), &[], None);
            content.kill_types = nw_content::kill_types::KillTypes::default()
                .with_names([(CATEGORY, Some(TAG))], []);
            join(&mut world, REVIVER, 0.0);
            join(&mut world, DEAD, 2.0);
            world.apply_hit(DEAD, mob, LETHAL, 0, NOW);
            let _ = world.take_messages();
            match finisher {
                Some(finisher) => {
                    world.apply_hit(DEAD, finisher, 1, 0, NOW + 1);
                }
                None => {
                    let dead = world.player_by_number(DEAD).expect("player");
                    assert!(world.give_up_deaths_door(dead, DEAD, NOW + 1));
                }
            }
            let names = named_killers(&mut world, DEAD);
            let player = world.player_by_number(REVIVER).expect("player");
            let own = world
                .world
                .get::<Player>(player)
                .expect("player")
                .name
                .clone();
            (names, own)
        };
        assert_eq!(named(None).0, [TAG]);
        let (names, player) = named(Some(REVIVER));
        assert_eq!(names, [player]);
        assert_eq!(named(Some(DEAD)).0, [""], "its own doing has no killer");
    }

    /// Retail: a client that left 6.6 s after the fall: dead in the same message, 6,628 ms at the
    /// door.
    #[test]
    fn a_downed_player_whose_client_leaves_dies_at_once() {
        const WAITED_MS: u64 = 6_628;
        let mut world = door_world();
        world.last_now_ms = NOW;
        let entity = world.player_by_number(DEAD).expect("player");
        world.apply_hit(DEAD, REVIVER, LETHAL, 0, NOW);
        world.last_now_ms = NOW + WAITED_MS;
        world.leave(&connection(DEAD)).expect("left");
        let died = *world.world.get::<Vitals>(entity).expect("its body stays");
        assert_eq!(
            (died.downed(), died.dead_since_ms, died.deaths_door_ms),
            (false, Some(NOW + WAITED_MS), Some(WAITED_MS))
        );
        assert!(world.deaths.is_empty(), "the leave saves it");

        let mut world = door_world();
        let entity = world.player_by_number(DEAD).expect("player");
        world.leave(&connection(DEAD)).expect("left");
        let upright = world.world.get::<Vitals>(entity).expect("its body stays");
        assert!(!upright.fallen());
    }

    #[test]
    fn a_foe_does_not_revive_a_downed_player() {
        /// Two factions of `FactionData`.
        const SYNDICATE: u8 = 1;
        const MARAUDERS: u8 = 2;
        let mut world = door_world();
        world.apply_hit(DEAD, REVIVER, LETHAL, 0, NOW);
        for (number, faction) in [(REVIVER, SYNDICATE), (DEAD, MARAUDERS)] {
            let entity = world.player_by_number(number).expect("player");
            let mut player = world.world.get_mut::<Player>(entity).expect("player");
            player.pvp_flagged = true;
            player.faction.faction = faction;
        }
        let reviver = world.player_by_number(REVIVER).expect("reviver");
        assert_eq!(
            world.revive(reviver, &revive_of(DEAD)),
            Err(ReviveRefusal::Foe)
        );
        assert!(vitals_of(&mut world, DEAD).downed(), "still down");
    }

    #[test]
    fn a_downed_player_dies_at_the_end_of_the_door_or_is_revived() {
        let mut world = door_world();
        world.apply_hit(DEAD, REVIVER, LETHAL, 0, NOW);
        world.tick_deaths_door(NOW + DOOR_MS - 1);
        assert!(vitals_of(&mut world, DEAD).downed());
        world.tick_deaths_door(NOW + DOOR_MS);
        assert_eq!(vitals_of(&mut world, DEAD).deaths_door_ms, Some(DOOR_MS));
        // A revive brings a downed player back too.
        let mut world = door_world();
        world.apply_hit(DEAD, REVIVER, LETHAL, 0, NOW);
        let reviver = world.player_by_number(REVIVER).expect("reviver");
        assert_eq!(world.revive(reviver, &revive_of(DEAD)), Ok(DEAD));
        let revived = vitals_of(&mut world, DEAD);
        assert!(!revived.downed());
        assert_eq!(revived.health.current(), REVIVED_HEALTH);
    }

    /// a mob knows a player at death's door as one who is down, and a dead one as dead
    #[test]
    fn the_mobs_know_who_is_down() {
        let known = |world: &mut SimWorld| {
            let sees = |seen: &Seen| seen.entity == DEAD;
            let mut players = world.players_and_lives().into_iter();
            let life = players.find_map(|(seen, life)| sees(&seen).then_some(life));
            (life, world.players_seen().iter().any(sees))
        };
        let mut world = door_world();
        assert_eq!(known(&mut world), (Some(Life::Alive), true));
        world.apply_hit(DEAD, REVIVER, LETHAL, 0, NOW);
        assert_eq!(known(&mut world), (Some(Life::DeathsDoor), true));
        world.tick_deaths_door(NOW + DOOR_MS);
        assert_eq!(known(&mut world), (Some(Life::Dead), false));
    }

    /// The own vitals the client of `DEAD` gets from `from_ms` to `to_ms`.
    fn own_vitals(world: &mut SimWorld, from_ms: u64, to_ms: u64) -> Vec<nw_messages::VitalsSlot0> {
        (from_ms..to_ms)
            .step_by(TICK_MS)
            .flat_map(|now_ms| {
                let outgoing = crate::world::tests::tick(world, now_ms);
                crate::world::tests::own_members(&outgoing.messages, &connection(DEAD))
            })
            .filter_map(|member| match member.state {
                nw_messages::MemberState::Vitals(vitals) => vitals.slot_0,
                _ => None,
            })
            .collect()
    }

    // a live run: the max fell from 16,794 to 15,550 at death's door, the client got a dead block
    // there and came back at 15,550
    #[test]
    fn the_max_health_of_the_abilities_stays_through_the_door_a_revive_and_a_death() {
        use crate::combat::test_support::{test_data_of, test_source};
        const PASSIVE: &str = "Passive_Test_MaxHealth";
        const SHARE: f64 = 0.08;
        const BASE_HEALTH: u32 = 15_550;
        const FULL_HEALTH: u32 = 16_794;
        /// Many passes of the standing abilities.
        const WAIT_MS: u64 = 1_000;
        const RESPAWN_MS: u64 = 60_000;
        let downed_world = || {
            let mut world = world();
            let mut source = test_source();
            for (_, health) in &mut source.player_health {
                *health = BASE_HEALTH;
            }
            world.combat.data = std::sync::Arc::new(test_data_of(source));
            let rows: [nw_content::generated::AbilityData; 1] = [serde_json::from_value(
                serde_json::json!({ "ability_id": PASSIVE, "max_health": SHARE }),
            )
            .expect("row")];
            let content = std::sync::Arc::make_mut(&mut world.content);
            content.deaths_door =
                nw_content::deaths_door::DeathsDoorRules::new((DOOR_MS, DELAY_MS), &[], Some(10));
            content.attribute_bonuses = nw_content::attribute_bonuses::AttributeBonuses::build(
                [(0, 0, PASSIVE.to_owned())],
                [],
            );
            content.passive_abilities =
                nw_content::passive_abilities::PassiveAbilities::build(&rows, []);
            join(&mut world, REVIVER, 0.0);
            join(&mut world, DEAD, 2.0);
            let hit_ms = NOW + 2 * WAIT_MS;
            own_vitals(&mut world, NOW, hit_ms);
            assert_eq!(vitals_of(&mut world, DEAD).health.max(), FULL_HEALTH);
            world.apply_hit(DEAD, REVIVER, LETHAL, 0, hit_ms);
            assert!(vitals_of(&mut world, DEAD).downed());
            (world, hit_ms)
        };
        let same_max = |world: &mut SimWorld, sent: &[nw_messages::VitalsSlot0], when: &str| {
            assert_eq!(
                vitals_of(world, DEAD).health.max(),
                FULL_HEALTH,
                "{when}: not {BASE_HEALTH}"
            );
            assert!(sent.iter().all(|slot| slot.health_max.is_none()), "{when}");
        };
        let lives = |sent: &[nw_messages::VitalsSlot0]| -> Vec<bool> {
            sent.iter()
                .filter_map(|slot| Some(slot.vitals_data?.is_dead()))
                .collect()
        };

        let (mut world, hit_ms) = downed_world();
        let revive_ms = hit_ms + WAIT_MS;
        let sent = own_vitals(&mut world, hit_ms, revive_ms);
        same_max(&mut world, &sent, "at the door");
        assert_eq!(lives(&sent), [false], "the door's block, no dead one");
        let reviver = world.player_by_number(REVIVER).expect("reviver");
        assert_eq!(world.revive(reviver, &revive_of(DEAD)), Ok(DEAD));
        let sent = own_vitals(&mut world, revive_ms, revive_ms + WAIT_MS);
        same_max(&mut world, &sent, "revived");
        assert_eq!(lives(&sent), [false], "alive");

        let (mut world, hit_ms) = downed_world();
        let dead_ms = hit_ms + WAIT_MS + DELAY_MS;
        own_vitals(&mut world, hit_ms, dead_ms);
        world.apply_hit(DEAD, REVIVER, 1, 0, dead_ms);
        let sent = own_vitals(&mut world, dead_ms, dead_ms + WAIT_MS);
        same_max(&mut world, &sent, "dead");
        assert_eq!(lives(&sent), [true], "the dead block");
        let respawn_ms = dead_ms + RESPAWN_MS;
        assert!(
            world
                .request_respawn(&connection(DEAD), None, respawn_ms)
                .is_ok()
        );
        assert_eq!(health(&mut world, DEAD), FULL_HEALTH);
        let sent = own_vitals(&mut world, respawn_ms, respawn_ms + WAIT_MS);
        same_max(&mut world, &sent, "back in life");
        assert_eq!(health(&mut world, DEAD), FULL_HEALTH);
    }

    /// The interact states (`Enabled`) the client of `who` got of player `number` at `now_ms`.
    fn interact_sent(world: &mut SimWorld, now_ms: u64, who: u64, number: u64) -> Vec<bool> {
        let outgoing = crate::world::tests::tick(world, now_ms);
        crate::world::tests::states_of(world, &outgoing.messages, &connection(who), number)
            .into_iter()
            .filter_map(|state| match state {
                nw_messages::MemberState::Interact(interact) => interact.enabled,
                _ => None,
            })
            .collect()
    }

    /// Retail (`quest_18025-To-Face-the-End-1` own, `Barnacles` others): the first death's door
    /// after a world entry sends no interact state, its end sends `Enabled` 0, and each later
    /// door sends `Enabled` 1 with the incapacitated state; the players near get the same.
    #[test]
    fn the_interact_state_is_off_at_a_doors_end_and_on_from_the_second_door() {
        /// A tick, after the own cards.
        const STEP_MS: u64 = 33;
        let mut world = door_world();
        let mut at = NOW + crate::world::OWN_CARD_DELAY_MS;
        for _ in 0..2 {
            crate::world::tests::tick(&mut world, at);
            at += STEP_MS;
        }
        world.apply_hit(DEAD, REVIVER, LETHAL, 0, at);
        assert!(vitals_of(&mut world, DEAD).downed());
        assert!(
            interact_sent(&mut world, at, DEAD, DEAD).is_empty(),
            "first door"
        );
        at += STEP_MS;
        let reviver = world.player_by_number(REVIVER).expect("reviver");
        assert_eq!(world.revive(reviver, &revive_of(DEAD)), Ok(DEAD));
        let mut seen = Vec::new();
        let own = interact_sent(&mut world, at, DEAD, DEAD);
        assert_eq!(own, [false], "the door's end");
        for _ in 0..2 {
            at += STEP_MS;
            seen.extend(interact_sent(&mut world, at, REVIVER, DEAD));
        }
        at += DELAY_MS;
        world.apply_hit(DEAD, REVIVER, LETHAL, 0, at);
        assert_eq!(
            interact_sent(&mut world, at, DEAD, DEAD),
            [true],
            "second door"
        );
        for _ in 0..2 {
            at += STEP_MS;
            seen.extend(interact_sent(&mut world, at, REVIVER, DEAD));
        }
        assert!(seen.ends_with(&[true]), "the players near: {seen:?}");
    }

    #[test]
    fn a_far_or_unknown_target_is_refused() {
        let mut world = world();
        join(&mut world, REVIVER, 0.0);
        join(&mut world, DEAD, REVIVE_REACH_M + 5.0);
        let reviver = world.player_by_number(REVIVER).expect("reviver");
        world.apply_hit(DEAD, REVIVER, LETHAL, 0, 0);
        assert_eq!(
            world.revive(reviver, &revive_of(DEAD)),
            Err(ReviveRefusal::TooFar)
        );
        assert_eq!(
            world.revive(reviver, &revive_of(REVIVER)),
            Err(ReviveRefusal::NoTarget)
        );
        assert_eq!(health(&mut world, DEAD), 0);
    }
}
