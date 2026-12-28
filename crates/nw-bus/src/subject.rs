// SPDX-License-Identifier: AGPL-3.0-or-later
//! Subjects, pattern `nw.<world>.<component>.<id>.<message>` (M4 spec section 6.1).

use uuid::Uuid;

use crate::id::BusId;

/// Gateway to sim: client messages and departures.
pub fn sim_input(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.input")
}

/// Admin tool to one sim, request/reply: a GM command for a target the sim owns.
pub fn sim_admin(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.admin")
}

/// Sim, every second.
pub fn sim_heartbeat(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.heartbeat")
}

/// Sim to gateway: server messages and closes.
pub fn gateway_output(world: Uuid, gateway: &BusId) -> String {
    format!("nw.{world}.gateway.{gateway}.output")
}

/// Gateway, every second.
pub fn gateway_heartbeat(world: Uuid, gateway: &BusId) -> String {
    format!("nw.{world}.gateway.{gateway}.heartbeat")
}

/// Every gateway heartbeat of a world (a NATS wildcard), for `sim`.
pub fn all_gateway_heartbeats(world: Uuid) -> String {
    format!("nw.{world}.gateway.*.heartbeat")
}

/// Admin tool to the director, request/reply: a GM command for the whole world (the
/// maintenance countdown).
pub fn director_admin(world: Uuid) -> String {
    format!("nw.{world}.director.admin")
}

/// Gateway to director, request/reply: a player joins or resumes.
pub fn director_join(world: Uuid) -> String {
    format!("nw.{world}.director.join")
}

/// Gateway to director: a login ends before its answer ([`crate::JoinCancel`]).
pub fn director_join_cancel(world: Uuid) -> String {
    format!("nw.{world}.director.join_cancel")
}

/// Director, every heartbeat and on change: the cell table.
pub fn director_table(world: Uuid) -> String {
    format!("nw.{world}.director.table")
}

/// Login service to director, request/reply: the layer a character will get.
pub fn director_layer(world: Uuid) -> String {
    format!("nw.{world}.director.layer")
}

/// Director to the social service, request/reply: the layers of a character's companions.
pub fn social_companions(world: Uuid) -> String {
    format!("nw.{world}.social.companions")
}

/// Tutorial sim to the social service, request/reply: the friends and the players on each start
/// beach of a player who leaves the tutorial.
pub fn social_start_beaches(world: Uuid) -> String {
    format!("nw.{world}.social.start-beaches")
}

/// Sim to sim: what a block that moved from the sender to the receiver holds.
pub fn sim_block(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.block")
}

/// Sim to the sims beside it on its layer: how the gather nodes and corpses near them stand
/// ([`crate::NodeNews`]).
pub fn sim_nodes(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.nodes")
}

/// Director to sim, request/reply: take a player.
pub fn sim_admit(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.admit")
}

/// Director to sim, request/reply: end and save a character's old session before its login
/// ([`crate::Release`]).
pub fn sim_release(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.release")
}

/// Sim to director, request/reply: open or find a group's instance.
pub fn director_instance(world: Uuid) -> String {
    format!("nw.{world}.director.instance")
}

/// Director to an instance sim: open, end or extend its instance (open is request/reply).
pub fn sim_instance(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.instance")
}

/// One sim to every sim, request/reply: a GM command for a player of another sim; only the sim
/// that has it answers.
pub fn sims_admin(world: Uuid) -> String {
    format!("nw.{world}.sims.admin")
}

/// Director to every sim: a territory war's instance opened ([`crate::instance::WarInstanceNews`]):
/// each open-world sim moves its players of the war's roster in.
pub fn sims_war(world: Uuid) -> String {
    format!("nw.{world}.sims.war")
}

/// A sim or the director to every sim: a run started or ended at a dungeon entrance
/// ([`crate::instance::EntranceRunNews`]).
pub fn sims_entrance_runs(world: Uuid) -> String {
    format!("nw.{world}.sims.entrance_runs")
}

/// Sim to director: the matchmaking queue calls of its players ([`crate::matchmaking`]).
pub fn director_queue(world: Uuid) -> String {
    format!("nw.{world}.director.queue")
}

/// Director to a sim: what happened to its queued players ([`crate::matchmaking`]).
pub fn sim_queue(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.queue")
}

/// Director to the social service, request/reply: the group of a character.
pub fn social_group(world: Uuid) -> String {
    format!("nw.{world}.social.group")
}

/// Sim to sim: handoff offers and cancels, and quest credits.
pub fn sim_handoff(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.handoff")
}

/// Sim to sim, every tick: ghosts.
pub fn sim_ghosts(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.ghosts")
}

/// Sim to sim: hits on the receiver's entities.
pub fn sim_hit(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.hit")
}

/// Sim to sim: kills of the sender's mobs that credit the receiver's players.
pub fn sim_kill_credit(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.kill_credit")
}

/// Every sim heartbeat of a world (a NATS wildcard), for the director.
pub fn all_sim_heartbeats(world: Uuid) -> String {
    format!("nw.{world}.sim.*.heartbeat")
}

/// Sim to the admin tool: the admin snapshot, at the sim's set interval.
pub fn sim_snapshot(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.snapshot")
}

/// Sim to admin: the run log lines of its scripts.
pub fn sim_script_log(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.script")
}

/// Every sim's script log of a world (a NATS wildcard), for the admin tool.
pub fn all_sim_script_logs(world: Uuid) -> String {
    format!("nw.{world}.sim.*.script")
}

/// Every sim snapshot of a world (a NATS wildcard), for the admin tool.
pub fn all_sim_snapshots(world: Uuid) -> String {
    format!("nw.{world}.sim.*.snapshot")
}

/// Sims to the social service: the social calls and presence of their players.
pub fn social_input(world: Uuid) -> String {
    format!("nw.{world}.social.input")
}

/// Social service to one sim: the social messages for its players.
pub fn sim_social(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.social")
}

/// Social service to one sim, request/reply: move a player's coins (company treasury).
pub fn sim_coins(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.coins")
}

/// Social service to one sim, request/reply: the place and the last refusals of a reported
/// player or its reporter.
pub fn sim_report_proof(world: Uuid, sim: &BusId) -> String {
    format!("nw.{world}.sim.{sim}.report_proof")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subjects_follow_the_pattern() {
        let world = Uuid::nil();
        let sim = BusId::try_from("sim-1".to_owned()).expect("id");
        let gateway = BusId::try_from("gw-1".to_owned()).expect("id");
        let prefix = "nw.00000000-0000-0000-0000-000000000000";
        assert_eq!(sim_input(world, &sim), format!("{prefix}.sim.sim-1.input"));
        assert_eq!(sim_admin(world, &sim), format!("{prefix}.sim.sim-1.admin"));
        assert_eq!(
            sim_heartbeat(world, &sim),
            format!("{prefix}.sim.sim-1.heartbeat")
        );
        assert_eq!(
            gateway_output(world, &gateway),
            format!("{prefix}.gateway.gw-1.output")
        );
        assert_eq!(
            gateway_heartbeat(world, &gateway),
            format!("{prefix}.gateway.gw-1.heartbeat")
        );
        assert_eq!(
            all_gateway_heartbeats(world),
            format!("{prefix}.gateway.*.heartbeat")
        );
        assert_eq!(director_join(world), format!("{prefix}.director.join"));
        assert_eq!(director_admin(world), format!("{prefix}.director.admin"));
        assert_eq!(director_table(world), format!("{prefix}.director.table"));
        assert_eq!(
            director_join_cancel(world),
            format!("{prefix}.director.join_cancel")
        );
        assert_eq!(sim_admit(world, &sim), format!("{prefix}.sim.sim-1.admit"));
        assert_eq!(
            sim_release(world, &sim),
            format!("{prefix}.sim.sim-1.release")
        );
        assert_eq!(
            sim_handoff(world, &sim),
            format!("{prefix}.sim.sim-1.handoff")
        );
        assert_eq!(
            sim_ghosts(world, &sim),
            format!("{prefix}.sim.sim-1.ghosts")
        );
        assert_eq!(sim_hit(world, &sim), format!("{prefix}.sim.sim-1.hit"));
        assert_eq!(
            sim_kill_credit(world, &sim),
            format!("{prefix}.sim.sim-1.kill_credit")
        );
        assert_eq!(
            all_sim_heartbeats(world),
            format!("{prefix}.sim.*.heartbeat")
        );
        assert_eq!(
            sim_snapshot(world, &sim),
            format!("{prefix}.sim.sim-1.snapshot")
        );
        assert_eq!(all_sim_snapshots(world), format!("{prefix}.sim.*.snapshot"));
    }

    #[test]
    fn social_subjects_follow_the_pattern() {
        let world = Uuid::nil();
        let sim = BusId::try_from("sim-1".to_owned()).expect("id");
        let prefix = "nw.00000000-0000-0000-0000-000000000000";
        assert_eq!(social_input(world), format!("{prefix}.social.input"));
        assert_eq!(
            sim_social(world, &sim),
            format!("{prefix}.sim.sim-1.social")
        );
        assert_eq!(sim_coins(world, &sim), format!("{prefix}.sim.sim-1.coins"));
        assert_eq!(
            sim_report_proof(world, &sim),
            format!("{prefix}.sim.sim-1.report_proof")
        );
    }

    #[test]
    fn instance_subjects_follow_the_pattern() {
        let world = Uuid::nil();
        let sim = BusId::try_from("inst-1".to_owned()).expect("id");
        let prefix = "nw.00000000-0000-0000-0000-000000000000";
        assert_eq!(
            director_instance(world),
            format!("{prefix}.director.instance")
        );
        assert_eq!(
            sim_instance(world, &sim),
            format!("{prefix}.sim.inst-1.instance")
        );
        assert_eq!(social_group(world), format!("{prefix}.social.group"));
        assert_eq!(
            social_start_beaches(world),
            format!("{prefix}.social.start-beaches")
        );
        assert_eq!(director_queue(world), format!("{prefix}.director.queue"));
        assert_eq!(sim_queue(world, &sim), format!("{prefix}.sim.inst-1.queue"));
    }
}
