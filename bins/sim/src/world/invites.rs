// SPDX-License-Identifier: AGPL-3.0-or-later
//! Generic invites between two players of this sim (economy note
//! `blighted-emu-research/notes/scratch-work/run15/economy/REPORT.md`, section 4): the `Trade`
//! activity, which starts a player trade when the invited player accepts, and the `Duel` activity,
//! which starts a duel ([`super::duel`]; retail `duel_capture`: 3404 with the activity `9bb4a762`,
//! the CRC-32 of `duel`, then 3406).
//!
//! The invite (3404) names the invited character. When both players play here, have no other
//! invite or trade, and stand within the activity's `MaxDistance`, the invite goes into the
//! invite state (3408) of both players: its id, the activity, the forward type, the inviter as
//! the one participant, and the expiry `DurationSec` later (retail: the same state on the inviter
//! and the invited player of four captures). The invited player's accept (3406) clears both
//! states, as retail does, and starts the trade (2652 to both); a decline clears them and tells
//! the inviter (2454 [`end::INSUFFICIENT_PARTICIPANTS`]). A refused invite or accept is 2454
//! [`end::ELIGIBILITY_FAILED`] to the caller (retail: 1 to an accept that failed). An invite
//! that runs out is cleared at the next economy round.
//!
//! The invite and the accept check the activity's entry rules ([`InviteActivity`]) on both
//! players: the lowest level, no sanctuary when the row allows none, not in a game mode the row
//! lists, and not in water of a depth the row lists (Observed: the client's `Duel` row; the
//! client's own checks name each refusal, `genericinvitecommon.luac`). Inferred: retail refuses
//! such a call with the same 2454. Inferred: a player that swims is in the depth `Deep`, as the
//! client's mount surfaces name the swim `InDeepWater`. Observed: the client's depth from a place
//! (`FUN_146a0eee0`) says `Deep` only from 1.80 m, so a floating swimmer's own byte is `Shallow`.
//! The other depths are those of the player's footing ([`nw_sim_core::WaterDepth`]).
//!
//! A duel invite with the group forward type ([`GROUP_FORWARD`]) starts a group duel: each
//! side is its player and that player's group mates here that pass the entry rules and stand
//! within the activity's distance of it ([`super::duel`]).
//!
//! The other activities (musical performance, shard) are not served here: their invite is
//! refused with [`end::SYSTEM_ERROR`].
//!
//! A player can turn off the invites of an activity in the client's options: the client sends
//! the activities that are off when it enters the world (227) and each change (3407). An invite
//! to such a player is refused with [`end::ELIGIBILITY_FAILED`] (Inferred: the client's text for
//! [`end::PARTICIPANT_BLOCKED`] is about blocked and muted players). So is an invite to a player
//! whose streamer mode (4142, which the sim reads on its way to the social service) blocks trade
//! ([`STREAMER_MODE_TRADE`]) or duel ([`STREAMER_MODE_DUEL`]) invites (Inferred: the generic
//! invite end values have no streamer reason).

use std::collections::{HashMap, HashSet};

use bevy_ecs::entity::Entity;
use nw_bus::ConnectionRef;
use nw_messages::generic_invite::{
    GENERIC_INVITE_STATE_KEY, GenericInviteState, InviteCall, InviteDetails, InviteExpiry,
    InviteFailedMsg, InviteParticipant, end, invite_header,
};
use nw_messages::platform_account::platform_account;
use nw_messages::social::players::{
    STREAMER_MODE_DUEL, STREAMER_MODE_LEN, STREAMER_MODE_TRADE, streamer_mode_blocks,
};
use nw_messages::wire::RAW_ID_LEN;
use nw_messages::{BundleMember, EconomyMessage, MemberState, ServerMessage};
use nw_sim_core::WaterDepth;
use uuid::Uuid;

use super::attack::Vitals;
use super::duel::{DUEL_MODE, MAX_TEAM_SIZE};
use super::{Body, Player, SimWorld, send_now};
use crate::invite_rules::InviteActivity;

/// The activities this sim serves (`GenericInvites` `ActivityCrc`).
const TRADE_ACTIVITY: &str = "Trade";
const SERVED_ACTIVITIES: [&str; 2] = [TRADE_ACTIVITY, DUEL_MODE];
/// The forward type of a group invite (`eForwardType_Group`). Inferred: 2, the value after
/// `eForwardType_Solo`'s 1 (Observed: 1 in 5 of 5 retail duel invites, each a lone duel).
const GROUP_FORWARD: u8 = 2;
/// Nanoseconds per millisecond: the expiry is server nanoseconds since 2000-01-01.
const NS_PER_MS: u64 = 1_000_000;
/// The activity of a failure that names no invite.
const NO_ACTIVITY: u32 = 0;
/// The names of the client's `WaterDepth` enum (`FUN_142c55fb0`: 0 to 3).
const NO_WATER: &str = "None";
const VERY_SHALLOW_WATER: &str = "VeryShallow";
const SHALLOW_WATER: &str = "Shallow";
const DEEP_WATER: &str = "Deep";

/// The `WaterDepth` name of the water at `player`'s feet: deep where its body swims, else its
/// footing's depth.
fn water_depth_of(player: &Player) -> &'static str {
    if player.tracked.is_swimming() {
        return DEEP_WATER;
    }
    match player.footing.water {
        WaterDepth::None => NO_WATER,
        WaterDepth::VeryShallow => VERY_SHALLOW_WATER,
        WaterDepth::Shallow => SHALLOW_WATER,
    }
}

/// One invite that waits for its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingInvite {
    /// The CRC-32 of the lowercase activity.
    activity: u32,
    /// The forward type of the invite.
    forward: u8,
    /// The inviter's number and entity.
    inviter: (u64, Entity),
    /// The invited player's number and entity.
    invitee: (u64, Entity),
    /// Server time (ms since 2000-01-01) when it runs out.
    expires_ms: u64,
}

/// The invites of this sim's players.
#[derive(Debug, Default)]
pub(super) struct Invites {
    /// The waiting invites by id.
    pending: HashMap<[u8; RAW_ID_LEN], PendingInvite>,
    /// The activities whose invites each player (by number) turned off.
    disabled: HashMap<u64, HashSet<u32>>,
    /// Each player's (by number) last streamer-mode settings.
    streamer_modes: HashMap<u64, [u8; STREAMER_MODE_LEN]>,
}

impl Invites {
    /// The id of the invite player `number` takes part in.
    fn of(&self, number: u64) -> Option<[u8; RAW_ID_LEN]> {
        self.pending
            .iter()
            .find(|(_, invite)| invite.inviter.0 == number || invite.invitee.0 == number)
            .map(|(id, _)| *id)
    }

    /// Whether player `number` turned off the invites of `activity`.
    fn turned_off(&self, number: u64, activity: u32) -> bool {
        self.disabled
            .get(&number)
            .is_some_and(|activities| activities.contains(&activity))
    }

    /// Whether the streamer mode of player `number` blocks invites of the activity `name`.
    fn streamer_blocks(&self, number: u64, name: &str) -> bool {
        let category = if name.eq_ignore_ascii_case(TRADE_ACTIVITY) {
            STREAMER_MODE_TRADE
        } else {
            STREAMER_MODE_DUEL
        };
        self.streamer_modes
            .get(&number)
            .is_some_and(|settings| streamer_mode_blocks(*settings, category))
    }
}

impl SimWorld {
    /// Takes one generic invite call of player `entity`.
    pub(super) fn invite_call(&mut self, entity: Entity, call: &InviteCall) {
        let Some(number) = self.world.get::<Player>(entity).map(|player| player.number) else {
            return;
        };
        match call {
            InviteCall::Send {
                activity,
                forward,
                target,
                ..
            } => {
                if let Err(reason) = self.send_invite(entity, number, *activity, *forward, target) {
                    tracing::info!(player = number, reason, "invite refused");
                    self.invite_failed(entity, number, *activity, reason);
                }
            }
            InviteCall::Reply { accept, .. } => self.reply_to_invite(entity, number, *accept),
            InviteCall::SyncDisabledOptions { activities, .. } => {
                // The client sends eight keys a message, so each message adds to the set.
                self.economy
                    .invites
                    .disabled
                    .entry(number)
                    .or_default()
                    .extend(activities.iter().copied());
            }
            InviteCall::OptionChanged {
                activity, enabled, ..
            } => {
                let activities = self.economy.invites.disabled.entry(number).or_default();
                if *enabled {
                    activities.remove(activity);
                } else {
                    activities.insert(*activity);
                }
            }
        }
    }

    /// Keeps the streamer-mode `settings` (4142) of the player of `connection` (module doc).
    pub fn note_streamer_mode(
        &mut self,
        connection: &ConnectionRef,
        settings: [u8; STREAMER_MODE_LEN],
    ) {
        let Some(number) = self
            .by_connection
            .get(connection)
            .and_then(|entity| self.world.get::<Player>(*entity))
            .map(|player| player.number)
        else {
            return;
        };
        self.economy.invites.streamer_modes.insert(number, settings);
    }

    /// Player `number` (`entity`) invites the character of UUID text `target` to `activity`.
    fn send_invite(
        &mut self,
        entity: Entity,
        number: u64,
        activity: u32,
        forward: u8,
        target: &[u8],
    ) -> Result<(), u32> {
        let rules = self
            .content
            .invites
            .activity(activity)
            .filter(|rules| {
                SERVED_ACTIVITIES
                    .iter()
                    .any(|served| rules.name.eq_ignore_ascii_case(served))
            })
            .cloned()
            .ok_or(end::SYSTEM_ERROR)?;
        let (duration_ms, max_distance_m) = (rules.duration_ms, rules.max_distance_m);
        let name = rules.name.clone();
        let character = std::str::from_utf8(target)
            .ok()
            .and_then(|text| Uuid::parse_str(text).ok())
            .ok_or(end::ELIGIBILITY_FAILED)?;
        let (invitee, invitee_number) = self
            .by_connection
            .values()
            .find_map(|other| {
                let player = self.world.get::<Player>(*other)?;
                (player.character == character).then_some((*other, player.number))
            })
            .ok_or(end::ELIGIBILITY_FAILED)?;
        let busy = |world: &Self, number| {
            world.economy.invites.of(number).is_some()
                || world.trading(number)
                || world.duels.dueling(number)
        };
        if invitee_number == number
            || busy(self, number)
            || busy(self, invitee_number)
            || !self.may_take_part(entity, &rules)
            || !self.may_take_part(invitee, &rules)
            || self.economy.invites.turned_off(invitee_number, activity)
            || self.economy.invites.streamer_blocks(invitee_number, &name)
        {
            return Err(end::ELIGIBILITY_FAILED);
        }
        if !self.within(entity, invitee, max_distance_m) {
            return Err(end::ELIGIBILITY_FAILED);
        }
        let (inviter_character, inviter_steam_id) = self
            .world
            .get::<Player>(entity)
            .map(|player| (player.character, player.steam_id))
            .ok_or(end::ELIGIBILITY_FAILED)?;
        let (platform, platform_id) = platform_account(inviter_steam_id);
        let id = *Uuid::new_v4().as_bytes();
        let expires_ms = self.server_ms.saturating_add(duration_ms);
        self.economy.invites.pending.insert(
            id,
            PendingInvite {
                activity,
                forward,
                inviter: (number, entity),
                invitee: (invitee_number, invitee),
                expires_ms,
            },
        );
        let state = GenericInviteState {
            invite_id: Some(id),
            details: Some(InviteDetails {
                activity,
                forward,
                participants: vec![InviteParticipant {
                    character: *inviter_character.as_bytes(),
                    platform,
                    platform_id: platform_id.into_bytes(),
                }],
                expiry: InviteExpiry {
                    word: 0,
                    since_2000_ns: expires_ms.saturating_mul(NS_PER_MS),
                },
            }),
        };
        self.put_invite_state(entity, state.clone());
        self.put_invite_state(invitee, state);
        tracing::debug!(
            inviter = number,
            invitee = invitee_number,
            activity,
            "invite sent"
        );
        Ok(())
    }

    /// Player `number` (`entity`) answers the invite it got.
    fn reply_to_invite(&mut self, entity: Entity, number: u64, accept: bool) {
        let found = self
            .economy
            .invites
            .pending
            .iter()
            .find(|(_, invite)| invite.invitee.0 == number)
            .map(|(id, invite)| (*id, *invite));
        let Some((id, invite)) = found else {
            if accept {
                // No invite waits for this player: the activity is unknown, so none is named.
                self.invite_failed(entity, number, NO_ACTIVITY, end::ELIGIBILITY_FAILED);
            }
            return;
        };
        self.drop_invite(id);
        if invite.expires_ms <= self.server_ms {
            if accept {
                self.invite_failed(entity, number, invite.activity, end::ELIGIBILITY_FAILED);
            }
            return;
        }
        let (inviter_number, inviter) = invite.inviter;
        if !accept {
            self.invite_failed(
                inviter,
                inviter_number,
                invite.activity,
                end::INSUFFICIENT_PARTICIPANTS,
            );
            return;
        }
        let rules = self.content.invites.activity(invite.activity).cloned();
        let started = rules.is_some_and(|rules| {
            let max_distance_m = rules.max_distance_m;
            let duel = rules.name.eq_ignore_ascii_case(DUEL_MODE);
            if !self.within(inviter, entity, max_distance_m)
                || !self.may_take_part(inviter, &rules)
                || !self.may_take_part(entity, &rules)
            {
                return false;
            }
            if !duel {
                return self.start_trade(inviter, entity);
            }
            let teams = if invite.forward == GROUP_FORWARD {
                let first = self.duel_side(inviter, &rules, &[entity]);
                let second = self.duel_side(entity, &rules, &first);
                [first, second]
            } else {
                [vec![inviter], vec![entity]]
            };
            self.start_duel(teams)
        });
        if !started {
            self.invite_failed(entity, number, invite.activity, end::ELIGIBILITY_FAILED);
        }
    }

    /// Clears the invites that ran out by now.
    pub(super) fn expire_invites(&mut self) {
        let now_ms = self.server_ms;
        let expired: Vec<[u8; RAW_ID_LEN]> = self
            .economy
            .invites
            .pending
            .iter()
            .filter(|(_, invite)| invite.expires_ms <= now_ms)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            self.drop_invite(id);
        }
    }

    /// Player `number` left: its invite ends, and its options are forgotten.
    pub(super) fn invites_left(&mut self, number: u64) {
        self.economy.invites.disabled.remove(&number);
        if let Some(id) = self.economy.invites.of(number) {
            self.drop_invite(id);
        }
    }

    /// Ends invite `id` without its activity: both states are cleared.
    fn drop_invite(&mut self, id: [u8; RAW_ID_LEN]) {
        if let Some(invite) = self.economy.invites.pending.remove(&id) {
            self.put_invite_state(invite.inviter.1, GenericInviteState::cleared());
            self.put_invite_state(invite.invitee.1, GenericInviteState::cleared());
        }
    }

    /// Whether player `entity` passes the entry rules of `rules`: its shown level is at least
    /// the lowest one, it is out of a sanctuary unless the row allows one, this sim does not
    /// run a game mode the row lists, and the water at its feet is of no depth the row lists.
    fn may_take_part(&self, entity: Entity, rules: &InviteActivity) -> bool {
        let Some(player) = self.world.get::<Player>(entity) else {
            return false;
        };
        let level = self.content.progression.shown_level_of(player.experience);
        let game_mode_allowed = self
            .instance_run
            .as_ref()
            .is_none_or(|run| !rules.disallows_game_mode(run.game_mode()));
        level >= rules.min_level
            && (rules.allow_in_sanctuary || !player.pvp_wait.in_sanctuary())
            && game_mode_allowed
            && !rules.disallows_water_depth(water_depth_of(player))
    }

    /// The side of player `leader` in a group duel of `rules`: the leader, then its group
    /// mates here that are not in `taken`, stand, duel with no one, pass the entry rules and
    /// stand within the activity's distance of it, by player number; at most
    /// [`MAX_TEAM_SIZE`].
    fn duel_side(&self, leader: Entity, rules: &InviteActivity, taken: &[Entity]) -> Vec<Entity> {
        let Some(group) = self
            .world
            .get::<Player>(leader)
            .and_then(|player| player.social.group())
        else {
            return vec![leader];
        };
        let mut mates: Vec<(u64, Entity)> = self
            .by_connection
            .values()
            .filter_map(|mate| {
                let player = self.world.get::<Player>(*mate)?;
                let joins = *mate != leader
                    && !taken.contains(mate)
                    && player.social.group() == Some(group)
                    && !self.duels.dueling(player.number)
                    && self
                        .world
                        .get::<Vitals>(*mate)
                        .is_some_and(|vitals| !vitals.fallen())
                    && self.may_take_part(*mate, rules)
                    && self.within(leader, *mate, rules.max_distance_m);
                joins.then_some((player.number, *mate))
            })
            .collect();
        mates.sort_unstable_by_key(|(number, _)| *number);
        std::iter::once(leader)
            .chain(mates.into_iter().map(|(_, mate)| mate))
            .take(MAX_TEAM_SIZE)
            .collect()
    }

    /// Whether players `first` and `second` stand within `max_m` of each other on the ground.
    fn within(&self, first: Entity, second: Entity, max_m: f32) -> bool {
        let place = |entity| {
            self.world
                .get::<Body>(entity)
                .map(|body| body.motion.position())
        };
        match (place(first), place(second)) {
            (Some(a), Some(b)) => a.horizontal_distance(b) <= max_m,
            _ => false,
        }
    }

    fn put_invite_state(&mut self, entity: Entity, state: GenericInviteState) {
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.extra_members.push(BundleMember {
                component: GENERIC_INVITE_STATE_KEY,
                state: MemberState::GenericInvite(state),
            });
        }
    }

    /// Tells player `number` (`entity`) that its invite to `activity` failed for `reason`.
    fn invite_failed(&mut self, entity: Entity, number: u64, activity: u32, reason: u32) {
        let Some(connection) = self
            .world
            .get::<Player>(entity)
            .map(|player| player.connection.clone())
        else {
            return;
        };
        let failed = ServerMessage::Economy(EconomyMessage::InviteFailed(InviteFailedMsg {
            header: invite_header(number),
            activity,
            reason,
        }));
        send_now(&mut self.combat_messages, &connection, &[failed]);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_messages::p2p_trade::TradeMessage;
    use nw_sim_core::character::ScriptedStep;
    use nw_sim_core::{CharacterInput, Footing, Ground, Intent};

    use super::*;
    use crate::invite_rules::InviteRules;
    use crate::player_content::PlayerContent;
    use crate::trading_post::{Settlement, Settlements};
    use crate::world::social_states::tests::join_group;
    use crate::world::tests::{
        MANY, NOW, SERVER_TIME, admit_at, messages_to, settings, world_with_spawns_in,
    };

    const INVITER: u64 = 1;
    const INVITEE: u64 = 2;
    /// The group mates of the group duel test: the inviter's, then the invited player's.
    const INVITER_MATE: u64 = 3;
    const INVITEE_MATE: u64 = 4;
    /// A group mate of the inviter too far from it to join its side.
    const FAR_MATE: u64 = 5;
    /// The ids of the inviter's group and of the invited player's.
    const INVITER_GROUP: u128 = 11;
    const INVITEE_GROUP: u128 = 12;
    /// The CRC-32 of `trade` and of `duel`.
    const TRADE: u32 = 0x7e1a_4366;
    const DUEL: u32 = 0x9bb4_a762;
    /// The client's `Trade` row.
    const TRADE_SECONDS_MS: u64 = 10_000;
    const TRADE_DISTANCE_M: f32 = 10.0;
    /// The client's `Duel` row.
    const DUEL_SECONDS_MS: u64 = 10_000;
    const DUEL_DISTANCE_M: f32 = 20.0;
    /// The shown level of a new test player (no experience, no level table).
    const NEW_PLAYER_LEVEL: u32 = 1;
    /// Retail forward type.
    const FORWARD: u8 = 1;
    const NEAR_X: f32 = 1.0;
    const FAR_X: f32 = 50.0;
    /// the length of one input record, s
    const RECORD_S: f32 = 1.0 / 30.0;
    /// The id of the test settlement, a sanctuary at the origin.
    const SETTLEMENT: u64 = 1;

    /// The client's `Trade` row.
    fn trade_row() -> InviteActivity {
        InviteActivity {
            name: TRADE_ACTIVITY.to_owned(),
            duration_ms: TRADE_SECONDS_MS,
            max_distance_m: TRADE_DISTANCE_M,
            allow_in_sanctuary: true,
            ..InviteActivity::default()
        }
    }

    /// The client's `Duel` row with the lowest level `min_level`.
    fn duel_row(min_level: u32) -> InviteActivity {
        InviteActivity {
            name: DUEL_MODE.to_owned(),
            duration_ms: DUEL_SECONDS_MS,
            max_distance_m: DUEL_DISTANCE_M,
            min_level,
            allow_in_sanctuary: false,
            disallowed_game_modes: vec![DUEL_MODE.to_owned()],
            disallowed_water_depths: vec![DEEP_WATER.to_owned()],
        }
    }

    /// A world with the rules `rows` and the players `places` (number, x).
    fn players(rows: Vec<InviteActivity>, places: &[(u64, f32)]) -> SimWorld {
        let cap = u32::try_from(places.len()).expect("a few players");
        let mut world = world_with_spawns_in(settings(MANY, cap), Vec::new());
        world.content = Arc::new(PlayerContent {
            invites: InviteRules::of(rows),
            ..PlayerContent::default()
        });
        for (number, at) in places {
            world
                .admit(&admit_at(*number, *at, true), NOW, SERVER_TIME)
                .expect("admit");
        }
        world
    }

    /// A world with the trade rules, the inviter at x 0 and the invited player at `x`.
    fn two_players(x: f32) -> (SimWorld, Entity, Entity) {
        let mut world = players(vec![trade_row()], &[(INVITER, 0.0), (INVITEE, x)]);
        let inviter = world.player_by_number(INVITER).expect("inviter");
        let invitee = world.player_by_number(INVITEE).expect("invitee");
        (world, inviter, invitee)
    }

    /// A world with the duel rule of the lowest level `min_level` and two players near.
    fn two_duelists(min_level: u32) -> (SimWorld, Entity, Entity) {
        let mut world = players(
            vec![duel_row(min_level)],
            &[(INVITER, 0.0), (INVITEE, NEAR_X)],
        );
        let inviter = world.player_by_number(INVITER).expect("inviter");
        let invitee = world.player_by_number(INVITEE).expect("invitee");
        (world, inviter, invitee)
    }

    fn invite(world: &mut SimWorld, from: Entity, to: Entity, activity: u32) {
        invite_as(world, from, to, activity, FORWARD);
    }

    /// Player `from` invites player `to` to `activity` with the forward type `forward`.
    fn invite_as(world: &mut SimWorld, from: Entity, to: Entity, activity: u32, forward: u8) {
        let target = world
            .world
            .get::<Player>(to)
            .expect("player")
            .character
            .hyphenated()
            .to_string()
            .into_bytes();
        let call = InviteCall::Send {
            header: invite_header(INVITER),
            activity,
            forward,
            target,
        };
        world.invite_call(from, &call);
    }

    fn reply(world: &mut SimWorld, from: Entity, accept: bool) {
        let call = InviteCall::Reply {
            header: invite_header(INVITEE),
            accept,
        };
        world.invite_call(from, &call);
    }

    /// The invite states queued for player `entity`.
    fn invite_states(world: &SimWorld, entity: Entity) -> Vec<GenericInviteState> {
        world
            .world
            .get::<Player>(entity)
            .expect("player")
            .extra_members
            .iter()
            .filter_map(|member| match &member.state {
                MemberState::GenericInvite(state) => Some(state.clone()),
                _ => None,
            })
            .collect()
    }

    /// The reasons of the 2454 messages sent to player `number`.
    fn failures(world: &mut SimWorld, number: u64) -> Vec<u32> {
        messages_to(&world.take_messages(), number)
            .into_iter()
            .filter_map(|message| match message {
                ServerMessage::Economy(EconomyMessage::InviteFailed(failed)) => Some(failed.reason),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_accepted_trade_invite_starts_the_trade() {
        let (mut world, inviter, invitee) = two_players(NEAR_X);
        invite(&mut world, inviter, invitee, TRADE);
        let sent = invite_states(&world, invitee);
        let details = sent[0].details.clone().expect("the invite");
        assert_eq!(details.activity, TRADE);
        assert_eq!(details.forward, FORWARD);
        let inviter_id = world
            .world
            .get::<Player>(inviter)
            .expect("player")
            .character;
        assert_eq!(details.participants[0].character, *inviter_id.as_bytes());
        assert_eq!(
            details.participants[0].platform,
            nw_messages::platform_account::NO_PLATFORM_TYPE,
            "a player with no Steam id"
        );
        assert_eq!(
            details.expiry.since_2000_ns,
            (world.server_ms + TRADE_SECONDS_MS) * NS_PER_MS
        );
        assert_eq!(
            invite_states(&world, inviter),
            sent,
            "both states hold the invite"
        );
        reply(&mut world, invitee, true);
        assert_eq!(
            invite_states(&world, invitee).last(),
            Some(&GenericInviteState::cleared())
        );
        assert!(world.trading(INVITER) && world.trading(INVITEE));
        let started = messages_to(&world.take_messages(), INVITEE)
            .into_iter()
            .any(|message| {
                matches!(
                    message,
                    ServerMessage::Economy(EconomyMessage::Trade(TradeMessage::Started { .. }))
                )
            });
        assert!(started, "2652 to the invited player");
    }

    #[test]
    fn a_decline_tells_the_inviter_and_a_late_accept_fails() {
        let (mut world, inviter, invitee) = two_players(NEAR_X);
        invite(&mut world, inviter, invitee, TRADE);
        reply(&mut world, invitee, false);
        assert_eq!(
            failures(&mut world, INVITER),
            vec![end::INSUFFICIENT_PARTICIPANTS]
        );
        reply(&mut world, invitee, true);
        assert_eq!(failures(&mut world, INVITEE), vec![end::ELIGIBILITY_FAILED]);
        assert!(!world.trading(INVITEE));
    }

    #[test]
    fn a_far_player_and_another_activity_are_refused() {
        let (mut world, inviter, invitee) = two_players(FAR_X);
        invite(&mut world, inviter, invitee, TRADE);
        assert_eq!(failures(&mut world, INVITER), vec![end::ELIGIBILITY_FAILED]);
        assert!(invite_states(&world, invitee).is_empty());
        invite(&mut world, inviter, invitee, DUEL);
        assert_eq!(failures(&mut world, INVITER), vec![end::SYSTEM_ERROR]);
    }

    #[test]
    fn a_player_that_turned_off_an_activity_gets_no_invite_of_it() {
        let (mut world, inviter, invitee) = two_players(NEAR_X);
        let header = invite_header(INVITEE);
        let sync = InviteCall::SyncDisabledOptions {
            header,
            activities: vec![DUEL, TRADE],
        };
        world.invite_call(invitee, &sync);
        invite(&mut world, inviter, invitee, TRADE);
        assert_eq!(failures(&mut world, INVITER), vec![end::ELIGIBILITY_FAILED]);
        assert!(invite_states(&world, invitee).is_empty());
        let on = InviteCall::OptionChanged {
            header,
            activity: TRADE,
            enabled: true,
        };
        world.invite_call(invitee, &on);
        invite(&mut world, inviter, invitee, TRADE);
        assert!(failures(&mut world, INVITER).is_empty());
        assert_eq!(invite_states(&world, invitee).len(), 1, "the invite");
    }

    #[test]
    fn a_streamer_blocking_trade_invites_gets_no_trade_invite() {
        use nw_messages::social::players::STREAMER_MODE_MAIN;

        let (mut world, inviter, invitee) = two_players(NEAR_X);
        let connection = world
            .by_connection
            .iter()
            .find(|(_, entity)| **entity == invitee)
            .map(|(connection, _)| connection.clone())
            .expect("the invitee's connection");
        let streamer = |bits: u16| bits.to_le_bytes();
        world.note_streamer_mode(
            &connection,
            streamer(STREAMER_MODE_MAIN | STREAMER_MODE_TRADE),
        );
        invite(&mut world, inviter, invitee, TRADE);
        assert_eq!(failures(&mut world, INVITER), vec![end::ELIGIBILITY_FAILED]);
        world.note_streamer_mode(
            &connection,
            streamer(STREAMER_MODE_MAIN | STREAMER_MODE_DUEL),
        );
        invite(&mut world, inviter, invitee, TRADE);
        assert!(failures(&mut world, INVITER).is_empty(), "duel bit only");
        assert_eq!(invite_states(&world, invitee).len(), 1, "the invite");
    }

    #[test]
    fn an_invite_that_ran_out_is_cleared() {
        let (mut world, inviter, invitee) = two_players(NEAR_X);
        invite(&mut world, inviter, invitee, TRADE);
        world.server_ms += TRADE_SECONDS_MS;
        world.expire_invites();
        assert_eq!(
            invite_states(&world, inviter).last(),
            Some(&GenericInviteState::cleared())
        );
        reply(&mut world, invitee, true);
        assert_eq!(failures(&mut world, INVITEE), vec![end::ELIGIBILITY_FAILED]);
    }

    /// The `Duel` row's `MinLevel` (10 in the client's data): a player below it can neither
    /// invite nor be invited.
    #[test]
    fn a_duel_invite_below_the_lowest_level_is_refused() {
        let (mut world, inviter, invitee) = two_duelists(NEW_PLAYER_LEVEL + 1);
        invite(&mut world, inviter, invitee, DUEL);
        assert_eq!(failures(&mut world, INVITER), vec![end::ELIGIBILITY_FAILED]);
        assert!(invite_states(&world, invitee).is_empty());
        let (mut world, inviter, invitee) = two_duelists(NEW_PLAYER_LEVEL);
        invite(&mut world, inviter, invitee, DUEL);
        reply(&mut world, invitee, true);
        assert!(world.duels.dueling(INVITER) && world.duels.dueling(INVITEE));
    }

    /// The `Duel` row's `AllowInSanctuary` false (client tip: no duel in a settlement); the
    /// `Trade` row allows a sanctuary.
    #[test]
    fn a_duel_invite_in_a_sanctuary_is_refused_and_a_trade_is_not() {
        let mut world = players(
            vec![trade_row(), duel_row(NEW_PLAYER_LEVEL)],
            &[(INVITER, 0.0), (INVITEE, NEAR_X)],
        );
        Arc::make_mut(&mut world.content).settlements = Settlements::of(vec![Settlement {
            id: SETTLEMENT,
            x: 0.0,
            y: 0.0,
        }]);
        world.tick_pvp_flags(NOW);
        let inviter = world.player_by_number(INVITER).expect("inviter");
        let invitee = world.player_by_number(INVITEE).expect("invitee");
        invite(&mut world, inviter, invitee, DUEL);
        assert_eq!(failures(&mut world, INVITER), vec![end::ELIGIBILITY_FAILED]);
        invite(&mut world, inviter, invitee, TRADE);
        assert!(failures(&mut world, INVITER).is_empty());
        assert!(!invite_states(&world, invitee).is_empty());
    }

    /// a lake with its bed where the players stand
    struct LakeBed(f32);

    impl Ground for LakeBed {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(self.0)
        }
    }

    /// one input record of player `entity` standing in a lake `depth_m` deep, and the footing of
    /// its next own state
    fn stand_in_lake(world: &mut SimWorld, entity: Entity, depth_m: f32) {
        let mut player = world.world.get_mut::<Player>(entity).expect("player");
        let at = player.tracked.position();
        let (bed, surface_m) = (LakeBed(at.z), at.z + depth_m);
        let record = CharacterInput {
            intent: Intent::default(),
            yaw: 0.0,
            dt_s: RECORD_S,
        };
        let still = ScriptedStep {
            move_m: [0.0; 2],
            yaw: 0.0,
            lift_m: 0.0,
            gravity: 0.0,
        };
        player
            .tracked
            .record_scripted(record, still, &bed, surface_m);
        player.footing = Footing::of(&bed, player.tracked.position(), surface_m);
    }

    /// the `Duel` row's `DisallowedWaterDepths` is `Deep` and the `Trade` row lists none. retail
    /// swims from 1.40 m under the surface (`FUN_1421ad840`)
    #[test]
    fn a_swimmer_is_refused_a_duel_and_not_a_trade() {
        const SWIM_WATER_M: f32 = 1.6;
        let (mut world, inviter, invitee) = two_duelists(NEW_PLAYER_LEVEL);
        stand_in_lake(&mut world, invitee, SWIM_WATER_M);
        invite(&mut world, inviter, invitee, DUEL);
        assert_eq!(failures(&mut world, INVITER), vec![end::ELIGIBILITY_FAILED]);
        assert!(invite_states(&world, invitee).is_empty());
        invite(&mut world, inviter, invitee, TRADE);
        assert!(failures(&mut world, INVITER).is_empty());
        assert!(!invite_states(&world, invitee).is_empty());
    }

    /// the client's depth is `Shallow` from 0.90 to 1.80 m (`FUN_146a0eee0`), which the `Duel`
    /// row allows
    #[test]
    fn a_player_standing_in_1_3_m_of_water_can_duel() {
        const WADE_WATER_M: f32 = 1.3;
        let (mut world, inviter, invitee) = two_duelists(NEW_PLAYER_LEVEL);
        for entity in [inviter, invitee] {
            stand_in_lake(&mut world, entity, WADE_WATER_M);
        }
        invite(&mut world, inviter, invitee, DUEL);
        assert!(failures(&mut world, INVITER).is_empty());
        reply(&mut world, invitee, true);
        assert!(world.duels.dueling(INVITER) && world.duels.dueling(INVITEE));
    }

    /// A group duel: each side is its player and its group mates near it; a solo invite
    /// between the same players is a duel of the two.
    #[test]
    fn a_group_duel_invite_puts_each_group_on_a_side() {
        for (forward, joined) in [(GROUP_FORWARD, true), (FORWARD, false)] {
            let mut world = players(
                vec![duel_row(NEW_PLAYER_LEVEL)],
                &[
                    (INVITER, 0.0),
                    (INVITEE, NEAR_X),
                    (INVITER_MATE, -NEAR_X),
                    (INVITEE_MATE, NEAR_X * 2.0),
                    (FAR_MATE, FAR_X),
                ],
            );
            for (number, group) in [
                (INVITER, INVITER_GROUP),
                (INVITER_MATE, INVITER_GROUP),
                (FAR_MATE, INVITER_GROUP),
                (INVITEE, INVITEE_GROUP),
                (INVITEE_MATE, INVITEE_GROUP),
            ] {
                let entity = world.player_by_number(number).expect("player");
                let character = world.world.get::<Player>(entity).expect("player").character;
                join_group(&mut world, character, group);
            }
            let inviter = world.player_by_number(INVITER).expect("inviter");
            let invitee = world.player_by_number(INVITEE).expect("invitee");
            invite_as(&mut world, inviter, invitee, DUEL, forward);
            reply(&mut world, invitee, true);
            assert!(world.duels.dueling(INVITER) && world.duels.dueling(INVITEE));
            assert_eq!(world.duels.dueling(INVITER_MATE), joined);
            assert_eq!(world.duels.dueling(INVITEE_MATE), joined);
            assert!(!world.duels.dueling(FAR_MATE), "too far from its leader");
        }
    }
}
