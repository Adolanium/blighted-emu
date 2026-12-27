// SPDX-License-Identifier: AGPL-3.0-or-later
//! The mobs that target a player, as its client knows them: 2415 when a mob takes the player as
//! its target, 3916 when it does no more. The client plays its fight music and gives the mobs'
//! sounds priority by them (`musicmanager.lua`), and keeps a mob until its 3916.
//!
//! Observed (24,923 picks and 24,153 drops of 1,015 retail ledgers): every kind of mob sends
//! them, the look target changes with the pick (median 10 ms), and the drop comes at the mob's
//! death, at another target, when the mob gives up, in view or not, and for a dead player with
//! nobody else near when that player comes back (`fallen.py`: 394 of 453 drops).
//! Findings `2026-12-26-target-messages.md`.

use std::collections::{BTreeSet, HashMap};

use nw_messages::facet::component;
use nw_messages::{
    FacetHeader, SelectedAsTargetMsg, ServerMessage, TargetMsg, UnselectedAsTargetMsg, facet_entity,
};

use super::{Player, SimWorld, Vitals, send_now};

/// The body of both messages: mob `mob` at player `number`.
fn target_message(number: u64, mob: u64) -> TargetMsg {
    TargetMsg {
        header: FacetHeader::of(component::AI_TARGETABLE, number),
        creature: facet_entity(mob),
    }
}

/// The mobs that a player's client knows as targeting the player.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct TargetedBy(BTreeSet<u64>);

impl TargetedBy {
    /// The mobs `mobs`, as a handoff carries them.
    pub(super) fn of(mobs: &[u64]) -> Self {
        Self(mobs.iter().copied().collect())
    }

    /// The mobs, for a handoff.
    pub(super) fn carried(&self) -> Vec<u64> {
        self.0.iter().copied().collect()
    }

    /// Mob `mob` takes player `number` as its target: the pick, when the client does not have it.
    pub(super) fn pick(&mut self, number: u64, mob: u64) -> Option<ServerMessage> {
        self.0.insert(mob).then(|| {
            ServerMessage::SelectedAsTarget(SelectedAsTargetMsg(target_message(number, mob)))
        })
    }

    /// Mob `mob` targets player `number` no more: the drop, when the client has its pick.
    pub(super) fn unpick(&mut self, number: u64, mob: u64) -> Option<ServerMessage> {
        self.0.remove(&mob).then(|| {
            ServerMessage::UnselectedAsTarget(UnselectedAsTargetMsg(target_message(number, mob)))
        })
    }

    /// The drops and picks for player `number`, whom `mobs` target now.
    fn follow(&mut self, number: u64, mobs: &BTreeSet<u64>) -> Vec<ServerMessage> {
        let gone: Vec<u64> = self.0.difference(mobs).copied().collect();
        let new: Vec<u64> = mobs.difference(&self.0).copied().collect();
        let mut messages = Vec::with_capacity(gone.len() + new.len());
        messages.extend(gone.into_iter().filter_map(|mob| self.unpick(number, mob)));
        messages.extend(new.into_iter().filter_map(|mob| self.pick(number, mob)));
        messages
    }
}

impl SimWorld {
    /// Tells each spawned player's client which mobs of this sim, and of its neighbours, took the
    /// player as their target or gave it up since the last tick. The mobs of a tutorial go by
    /// its script ([`super::encounter::Tutorial::picks`]).
    pub(super) fn tick_mob_targets(&mut self) {
        let mut targeted: HashMap<u64, BTreeSet<u64>> = HashMap::new();
        let ghosts = self.ghosts.values().flat_map(|ghosts| &ghosts.entities);
        let of_neighbours = ghosts.filter_map(|ghost| {
            let mob = ghost.mob.as_ref().filter(|mob| mob.health > 0)?;
            Some((ghost.entity, mob.target?))
        });
        for (mob, target) in self.mobs.targets().chain(of_neighbours) {
            targeted.entry(target).or_default().insert(mob);
        }
        for (number, tutorial) in &self.tutorials {
            let mobs = targeted.entry(*number).or_default();
            for (mob, picked) in tutorial.picks() {
                if picked {
                    mobs.insert(mob);
                } else {
                    mobs.remove(&mob);
                }
            }
        }
        let nobody = BTreeSet::new();
        let mut players = self.world.query::<(&mut Player, &Vitals)>();
        for (mut player, vitals) in players.iter_mut(&mut self.world) {
            if !vitals.spawned || player.left_ms.is_some() {
                continue;
            }
            let number = player.number;
            let mobs = targeted.get(&number).unwrap_or(&nobody);
            if player.targeted_by.0 == *mobs {
                continue;
            }
            let messages = player.targeted_by.follow(number, mobs);
            send_now(&mut self.combat_messages, &player.connection, &messages);
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_bus::{Ghost, MobGhost, Point};
    use nw_messages::stat_multipliers::PLAIN_STAT_MULTIPLIER;

    use super::super::tests::{
        BORDER_X, CELL_M, NOW, connection, join, messages_to, slot, table, test_spawn, tick,
        world_with_spawns,
    };
    use super::*;
    use crate::mobs::mob_entity;

    const PLAYER: u64 = 1;
    const TICK_MS: u64 = 33;
    /// More than any test mob has.
    const LETHAL: u32 = 1_000_000;
    /// long enough after a death for a respawn
    const RESPAWN_MS: u64 = 2_000;

    /// The picks (true) and drops (false) that player [`PLAYER`] gets in the tick at `now`.
    fn told(world: &mut SimWorld, now: u64) -> Vec<(bool, TargetMsg)> {
        messages_to(&tick(world, now).messages, PLAYER)
            .into_iter()
            .filter_map(|message| match message {
                ServerMessage::SelectedAsTarget(SelectedAsTargetMsg(target)) => {
                    Some((true, target))
                }
                ServerMessage::UnselectedAsTarget(UnselectedAsTargetMsg(target)) => {
                    Some((false, target))
                }
                _ => None,
            })
            .collect()
    }

    /// What the client gets over `ticks` ticks from `now`.
    fn told_over(world: &mut SimWorld, now: u64, ticks: u64) -> Vec<(bool, TargetMsg)> {
        (0..ticks)
            .flat_map(|step| told(world, now + step * TICK_MS))
            .collect()
    }

    /// A world with a mob and [`PLAYER`] 5 m from it, and what the client got until the fight ran.
    fn fight() -> (SimWorld, Vec<(bool, TargetMsg)>) {
        let x = CELL_M / 2.0;
        let mut world = world_with_spawns(vec![test_spawn(x)]);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, PLAYER, x + 5.0);
        let told = told_over(&mut world, NOW, 10);
        (world, told)
    }

    #[test]
    fn a_normal_mob_tells_its_pick_once_and_its_drop_at_its_death() {
        let mob = mob_entity(0);
        let (mut world, picked) = fight();
        assert_eq!(world.mobs.target(mob), Some(PLAYER), "it fights the player");
        assert_eq!(picked, [(true, target_message(PLAYER, mob))]);
        let died = NOW + 10 * TICK_MS;
        world.apply_hit(mob, PLAYER, LETHAL, 0, died);
        assert_eq!(world.mobs.health(mob), Some(0), "it is dead");
        assert_eq!(
            told_over(&mut world, died, 10),
            [(false, target_message(PLAYER, mob))]
        );
    }

    #[test]
    fn a_mob_drops_a_dead_player_who_comes_back() {
        const OUT_OF_SIGHT_M: f32 = 200.0;
        let mob = mob_entity(0);
        let (mut world, _) = fight();
        let died = NOW + 10 * TICK_MS;
        world.apply_hit(PLAYER, mob, LETHAL, 0, died);
        assert_eq!(told_over(&mut world, died, 10), [], "there is nobody else");
        assert_eq!(world.mobs.target(mob), Some(PLAYER));
        world
            .request_respawn(&connection(PLAYER), None, died + RESPAWN_MS)
            .expect("respawn");
        assert_eq!(world.mobs.target(mob), None);
        // it comes back out of the sight of the mob
        world.mobs.get_mut(mob).expect("the mob").position.x += OUT_OF_SIGHT_M;
        let after = told(&mut world, died + RESPAWN_MS);
        assert_eq!(after, [(false, target_message(PLAYER, mob))]);
    }

    /// A mob of the next sim that targets the player tells it too.
    #[test]
    fn a_mob_of_the_next_sim_tells_its_pick_and_its_drop() {
        let mob = mob_entity(3);
        let mut world = world_with_spawns(Vec::new());
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, PLAYER, BORDER_X - 5.0);
        tick(&mut world, NOW);
        let mut shows = |target, now| {
            let ghost = Ghost {
                entity: mob,
                position: Point {
                    x: BORDER_X + 5.0,
                    y: 10.0,
                    z: 50.0,
                },
                mob: Some(MobGhost {
                    health: 900,
                    max_health: 1000,
                    health_multiplier: PLAIN_STAT_MULTIPLIER,
                    returning: false,
                    vitals_id: 1,
                    category_id: 2,
                    level: 3,
                    asset: None,
                    target,
                }),
                player: None,
            };
            world.set_ghosts(&slot("sim-b").id, vec![ghost], now);
            told(&mut world, now)
        };
        let picked = [(true, target_message(PLAYER, mob))];
        assert_eq!(shows(Some(PLAYER), NOW + TICK_MS), picked);
        assert_eq!(shows(Some(PLAYER), NOW + 2 * TICK_MS), [], "once");
        let dropped = [(false, target_message(PLAYER, mob))];
        assert_eq!(shows(None, NOW + 3 * TICK_MS), dropped);
    }

    #[test]
    fn a_carried_list_goes_on() {
        const STAYS: u64 = 7;
        const GOES: u64 = 8;
        const COMES: u64 = 9;
        let mut before = TargetedBy::default();
        assert!(before.pick(PLAYER, STAYS).is_some());
        assert!(before.pick(PLAYER, STAYS).is_none(), "the client has it");
        assert!(before.pick(PLAYER, GOES).is_some());
        let mut after = TargetedBy::of(&before.carried());
        assert_eq!(after, before);
        let messages = after.follow(PLAYER, &BTreeSet::from([STAYS, COMES]));
        assert_eq!(
            messages,
            [
                ServerMessage::UnselectedAsTarget(UnselectedAsTargetMsg(target_message(
                    PLAYER, GOES
                ))),
                ServerMessage::SelectedAsTarget(SelectedAsTargetMsg(target_message(PLAYER, COMES))),
            ]
        );
        assert_eq!(after.carried(), [STAYS, COMES]);
    }
}
