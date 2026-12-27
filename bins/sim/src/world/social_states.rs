// SPDX-License-Identifier: AGPL-3.0-or-later
//! The replicated social states the world's social service sends for this sim's players (run 15
//! social2 study): the player's groups, social, company and chat states go into its next own
//! bundle, and its group entity (`GroupDataComponentReplicatedState` with the group's spawn
//! card) is one more entity in its bundles, in an entity slot of its own; so are a raid member's
//! raid entity (`RaidDataComponentReplicatedState` with its card) and its raid's other group
//! entities (Observed: `arvaysa_ES_attacker_war_45vs45` 27.039 s). This sim also tells
//! the service each change of a player's health and life and, at most every
//! [`GROUP_PLACE_INTERVAL_MS`], its place: its raid group shows them. A group entity goes to the
//! client whole in a new slot, then as its changes alone ([`GroupDataState::change_from`]).

use nw_bus::{
    GroupEntityDelivery, GroupEntityView, GroupFinderEntityDelivery, GroupFinderEntityView,
    OwnStateDelivery, PlayerPlace, PlayerVitals, RaidEntityDelivery, SocialDeliveries, SocialInput,
    SocialStateKind,
};
use nw_messages::payload::{BundleGroup, BundleMember, MemberState};
use nw_messages::social::group_data::{
    FULL_PERCENT, GROUP_DATA_TYPE_INDEX, GroupDataState, group_entity_members,
};
use nw_messages::social::group_finder::{
    GROUP_FINDER_DATA_TYPE_INDEX, GroupFinderGroupDataState, group_finder_entity_members,
};
use nw_messages::social::raid_data::{
    RAID_DATA_TYPE_INDEX, RAID_TYPE_PLAYER, RaidDataState, raid_entity_members,
};
use nw_messages::social::states::{
    CHAT_STATE_COMPONENT, CHAT_STATE_TYPE_INDEX, GROUPS_STATE_COMPONENT, GROUPS_STATE_TYPE_INDEX,
    GUILDS_STATE_COMPONENT, GUILDS_STATE_TYPE_INDEX,
};
use nw_messages::title_choice::{SOCIAL_COMPONENT, SOCIAL_TYPE_INDEX};
use nw_messages::wire::RAW_ID_LEN;
use uuid::Uuid;

use super::attack::Vitals;
use super::slots::Slot;
use super::{Body, Player, SimWorld};
use bevy_ecs::entity::Entity;

/// The entity numbers of the players' group entities: from the top of the mob numbers (below
/// `1 << 35`) to the musical performances.
pub(super) const GROUP_ENTITY_BASE: u64 = 1 << 35;
/// Percent of a full bar.
const PERCENT: u64 = 100;
/// The member count of a raid of one.
const ALONE: u8 = 1;
/// The `guildId` of no company.
const NO_COMPANY: [u8; RAW_ID_LEN] = [0; RAW_ID_LEN];
/// The least time between two places of a player told to the social service, milliseconds
/// (Observed, `raid_group_influence_race`, 17,070 group data bodies: a member's place changes
/// about 1000 times, every 832 ms at the median, 799 ms at p10 and 867 ms at p90).
pub(super) const GROUP_PLACE_INTERVAL_MS: u64 = 832;

/// The player component and class of a replicated social state.
const fn member_of(kind: SocialStateKind) -> (u64, u64) {
    match kind {
        SocialStateKind::Groups => (GROUPS_STATE_COMPONENT, GROUPS_STATE_TYPE_INDEX),
        SocialStateKind::Social => (SOCIAL_COMPONENT, SOCIAL_TYPE_INDEX),
        SocialStateKind::Guilds => (GUILDS_STATE_COMPONENT, GUILDS_STATE_TYPE_INDEX),
        SocialStateKind::Chat => (CHAT_STATE_COMPONENT, CHAT_STATE_TYPE_INDEX),
    }
}

/// What goes out of `state` in a slot: the whole state in a new slot (`new`), else its change
/// from `sent`, what the client has (`change_from`); `sent` takes `state`. `None` when nothing
/// changed.
fn state_to_send<S: Clone>(
    state: &S,
    sent: &mut Option<S>,
    new: bool,
    change_from: impl FnOnce(&S, &S) -> Option<S>,
) -> Option<S> {
    let out = match sent.as_ref().filter(|_| !new) {
        None => state.clone(),
        Some(sent) => change_from(state, sent)?,
    };
    *sent = Some(state.clone());
    Some(out)
}

/// A group entity of a player on this sim: its own group's or a raid group's.
#[derive(Debug, Clone, PartialEq)]
struct GroupEntity {
    /// Its entity number for the player's slots.
    number: u64,
    group: Uuid,
    state: GroupDataState,
    /// What the client has of the state; `None` before its first body.
    sent: Option<GroupDataState>,
}

impl GroupEntity {
    /// A new group entity numbered `number`.
    const fn new(number: u64, group: Uuid, state: GroupDataState) -> Self {
        Self {
            number,
            group,
            state,
            sent: None,
        }
    }

    /// The bundle group of this entity in `slot`: the whole group data and the spawn card in a
    /// new slot, the change of the group data in a known slot.
    fn bundle_group(&mut self, slot: Slot) -> Option<BundleGroup> {
        let state = state_to_send(
            &self.state,
            &mut self.sent,
            slot.new,
            GroupDataState::change_from,
        )?;
        Some(BundleGroup {
            interest: u64::from(slot.interest),
            members: group_entity_members(*self.group.as_bytes(), state, slot.new),
        })
    }
}

/// The group data state of `view`; `None` when its body does not read.
fn group_state_of(character: Uuid, view: &GroupEntityView) -> Option<GroupDataState> {
    match MemberState::decode(GROUP_DATA_TYPE_INDEX, &view.body) {
        Ok(MemberState::GroupData(state)) => Some(*state),
        Ok(_) | Err(_) => {
            tracing::warn!(%character, "group entity does not read");
            None
        }
    }
}

/// A player's raid entity and its raid's other group entities on this sim
/// (`nw_social` raids).
#[derive(Debug, Clone, PartialEq)]
struct RaidEntities {
    /// The raid entity's number for the player's slots.
    number: u64,
    /// The raid entity's id.
    entity: [u8; RAW_ID_LEN],
    state: RaidDataState,
    /// What the client has of the raid data; `None` before its first body.
    sent: Option<RaidDataState>,
    groups: Vec<GroupEntity>,
}

/// A Group Finder entity (`1091`) of a player on this sim.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GroupFinderEntity {
    number: u64,
    group: Uuid,
    state: GroupFinderGroupDataState,
    changed: bool,
}

impl GroupFinderEntity {
    fn bundle_group(&mut self, slot: Slot) -> Option<BundleGroup> {
        if !slot.new && !self.changed {
            return None;
        }
        self.changed = false;
        Some(BundleGroup {
            interest: u64::from(slot.interest),
            members: group_finder_entity_members(
                *self.group.as_bytes(),
                self.state.clone(),
                slot.new,
            ),
        })
    }

    fn update(&mut self, state: GroupFinderGroupDataState) {
        self.changed |= self.state != state;
        self.state = state;
    }
}

fn group_finder_state_of(
    character: Uuid,
    view: &GroupFinderEntityView,
) -> Option<GroupFinderGroupDataState> {
    match MemberState::decode(GROUP_FINDER_DATA_TYPE_INDEX, &view.body) {
        Ok(MemberState::GroupFinderData(state)) => Some(*state),
        Ok(_) | Err(_) => {
            tracing::warn!(%character, "group finder entity does not read");
            None
        }
    }
}

/// A player's social side on this sim.
#[derive(Debug, Default)]
pub(super) struct PlayerSocial {
    group_entity: Option<GroupEntity>,
    group_finder_entity: Option<GroupFinderEntity>,
    raid: Option<RaidEntities>,
    /// Group and raid entities this player had on this sim: the next one gets a new number, so
    /// its client gets a new slot and card.
    groups_seen: u64,
    /// The vitals last told to the social service.
    vitals_sent: Option<(u8, u8, bool)>,
    /// The place last told to the social service (metres: east, north, up) and when, in
    /// milliseconds of the sim's clock.
    place_sent: Option<([f32; 3], u64)>,
    /// The company the player is in, from its company state (`guildId`; all zero is none).
    company: Option<[u8; RAW_ID_LEN]>,
}

impl PlayerSocial {
    /// The entity number of the player's group entity.
    pub(super) fn group_entity_number(&self) -> Option<u64> {
        self.group_entity.as_ref().map(|entity| entity.number)
    }

    /// The entity numbers of the player's group entity, Group Finder entity, raid entity and raid
    /// group entities.
    pub(super) fn entity_numbers(&self) -> Vec<u64> {
        let mut numbers: Vec<u64> = self.group_entity_number().into_iter().collect();
        if let Some(gf) = &self.group_finder_entity {
            numbers.push(gf.number);
        }
        if let Some(raid) = &self.raid {
            numbers.push(raid.number);
            numbers.extend(raid.groups.iter().map(|group| group.number));
        }
        numbers
    }

    /// The group the player is in; `None` when it is in none.
    pub(super) fn group(&self) -> Option<Uuid> {
        self.group_entity.as_ref().map(|entity| entity.group)
    }

    /// How many members the player's group has; `None` in no group.
    pub(super) fn group_size(&self) -> Option<usize> {
        let entity = self.group_entity.as_ref()?;
        let members = entity.state.members.iter();
        let cards = members.filter_map(|member| member.card.as_ref());
        Some(cards.filter(|card| card.character.0.is_some()).count())
    }

    /// The raid entity id of the raid the player is in; `None` when it is in none.
    pub(super) fn raid(&self) -> Option<[u8; RAW_ID_LEN]> {
        self.raid.as_ref().map(|raid| raid.entity)
    }

    /// The raid id of the raid the player is in; `None` when it is in none.
    pub(super) fn raid_id(&self) -> Option<u64> {
        self.raid.as_ref().and_then(|raid| raid.state.raid_id)
    }

    /// The raid entity id of the players' raid that the player is alone in. Only a raid made for a
    /// solo entry is one: every other players' raid ends with its last but one member
    /// (`nw_social` player raids).
    pub(super) fn solo_raid(&self) -> Option<[u8; RAW_ID_LEN]> {
        let raid = self.raid.as_ref()?;
        let alone =
            raid.state.raid_type == Some(RAID_TYPE_PLAYER) && raid.state.members == Some(ALONE);
        alone.then_some(raid.entity)
    }

    /// The company the player is in; `None` when it is in none.
    pub(super) const fn company(&self) -> Option<[u8; RAW_ID_LEN]> {
        self.company
    }

    fn next_number(&mut self) -> u64 {
        self.groups_seen = self.groups_seen.wrapping_add(1);
        GROUP_ENTITY_BASE + self.groups_seen
    }

    /// The bundle group of the social entity `number` in `slot`: the group entity, the raid
    /// entity or a raid group entity; `None` when nothing goes out for it.
    pub(super) fn entity_group(&mut self, number: u64, slot: Slot) -> Option<BundleGroup> {
        if let Some(entity) = self
            .group_entity
            .as_mut()
            .filter(|entity| entity.number == number)
        {
            return entity.bundle_group(slot);
        }
        if let Some(entity) = self
            .group_finder_entity
            .as_mut()
            .filter(|entity| entity.number == number)
        {
            return entity.bundle_group(slot);
        }
        let raid = self.raid.as_mut()?;
        if raid.number != number {
            return raid
                .groups
                .iter_mut()
                .find(|group| group.number == number)?
                .bundle_group(slot);
        }
        let state = state_to_send(
            &raid.state,
            &mut raid.sent,
            slot.new,
            RaidDataState::change_from,
        )?;
        Some(BundleGroup {
            interest: u64::from(slot.interest),
            members: raid_entity_members(raid.entity, state, slot.new),
        })
    }

    fn set_group_entity(&mut self, delivery: &GroupEntityDelivery) {
        let Some(view) = &delivery.view else {
            self.group_entity = None;
            return;
        };
        let Some(state) = group_state_of(delivery.character, view) else {
            return;
        };
        match &mut self.group_entity {
            Some(entity) if entity.group == view.group => entity.state = state,
            _ => {
                let number = self.next_number();
                self.group_entity = Some(GroupEntity::new(number, view.group, state));
            }
        }
    }

    fn set_group_finder_entity(&mut self, delivery: &GroupFinderEntityDelivery) {
        let Some(view) = &delivery.view else {
            self.group_finder_entity = None;
            return;
        };
        let Some(state) = group_finder_state_of(delivery.character, view) else {
            return;
        };
        match &mut self.group_finder_entity {
            Some(entity) if entity.group == view.group => entity.update(state),
            _ => {
                let number = self.next_number();
                self.group_finder_entity = Some(GroupFinderEntity {
                    number,
                    group: view.group,
                    state,
                    changed: true,
                });
            }
        }
    }

    /// Takes the raid entity of `delivery`: a new raid gets new entities, the raid it is in
    /// keeps their numbers.
    fn set_raid_entity(&mut self, delivery: &RaidEntityDelivery) {
        let Some(view) = &delivery.view else {
            self.raid = None;
            return;
        };
        let state = match MemberState::decode(RAID_DATA_TYPE_INDEX, &view.body) {
            Ok(MemberState::RaidData(state)) => state,
            Ok(_) | Err(_) => {
                tracing::warn!(character = %delivery.character, "raid entity does not read");
                return;
            }
        };
        let (kept, sent, mut known) =
            match self.raid.take().filter(|raid| raid.entity == view.entity) {
                Some(raid) => (Some(raid.number), raid.sent, raid.groups),
                None => (None, None, Vec::new()),
            };
        let mut groups = Vec::with_capacity(view.groups.len());
        for group_view in &view.groups {
            let Some(group_state) = group_state_of(delivery.character, group_view) else {
                continue;
            };
            match known
                .iter()
                .position(|group| group.group == group_view.group)
            {
                Some(index) => {
                    let mut group = known.swap_remove(index);
                    group.state = group_state;
                    groups.push(group);
                }
                None => {
                    let number = self.next_number();
                    groups.push(GroupEntity::new(number, group_view.group, group_state));
                }
            }
        }
        let number = match kept {
            Some(number) => number,
            None => self.next_number(),
        };
        self.raid = Some(RaidEntities {
            number,
            entity: view.entity,
            state,
            sent,
            groups,
        });
    }
}

/// Health in percent of `max`, rounded up: a living player never shows 0.
fn percent(current: u32, max: u32) -> u8 {
    if max == 0 {
        return 0;
    }
    let percent = (u64::from(current) * PERCENT).div_ceil(u64::from(max));
    u8::try_from(percent.min(PERCENT)).unwrap_or(FULL_PERCENT)
}

impl SimWorld {
    /// Whether player `other` is player `player` or in its group.
    pub(super) fn group_mates(&self, player: Entity, other: Entity) -> bool {
        let group = |entity| {
            self.world
                .get::<Player>(entity)
                .and_then(|player| player.social.group())
        };
        player == other || group(player).is_some_and(|own| group(other) == Some(own))
    }

    /// Puts the social service's states of `deliveries` into their players: the own states into
    /// the next own bundle, the group entities into the players' entities, and the paid territory
    /// upkeep answers into the claims and the desks ([`SimWorld::upkeep_answered`]), the town
    /// project answers into the boards ([`SimWorld::project_answered`]), and the raid
    /// invite answers into the war moves ([`SimWorld::raid_invites_answered`]); a run whose
    /// players voted to leave it is to close ([`SimWorld::run_abandoned`]). A player that is not
    /// here is skipped.
    pub fn apply_social_states(&mut self, deliveries: &SocialDeliveries) {
        if !deliveries.upkeep_answers.is_empty() {
            self.upkeep_answered(&deliveries.upkeep_answers);
        }
        if !deliveries.project_answers.is_empty() {
            self.project_answered(&deliveries.project_answers);
        }
        if !deliveries.company_answers.is_empty() {
            self.company_answered(&deliveries.company_answers);
        }
        if !deliveries.raid_invite_answers.is_empty() {
            self.raid_invites_answered(&deliveries.raid_invite_answers);
        }
        for raid in &deliveries.abandoned_runs {
            self.run_abandoned(*raid);
        }
        for delivery in &deliveries.own_states {
            self.apply_own_state(delivery);
        }
        for delivery in &deliveries.group_entities {
            let Some(entity) = self.player_of_character(delivery.character) else {
                continue;
            };
            if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                player.social.set_group_entity(delivery);
            }
        }
        for delivery in &deliveries.group_finder_entities {
            let Some(entity) = self.player_of_character(delivery.character) else {
                continue;
            };
            if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                player.social.set_group_finder_entity(delivery);
            }
        }
        for delivery in &deliveries.raid_entities {
            let Some(entity) = self.player_of_character(delivery.character) else {
                continue;
            };
            if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                player.social.set_raid_entity(delivery);
            }
        }
    }

    fn apply_own_state(&mut self, delivery: &OwnStateDelivery) {
        let (component, class) = member_of(delivery.kind);
        let state = match MemberState::decode(class, &delivery.body) {
            Ok(state) => state,
            Err(error) => {
                tracing::warn!(character = %delivery.character, class, %error, "social state does not read");
                return;
            }
        };
        let Some(entity) = self.player_of_character(delivery.character) else {
            return;
        };
        let mut joined = None;
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            if let MemberState::Guilds(guilds) = &state
                && let Some(company) = guilds.guild_id
            {
                joined = (company != NO_COMPANY).then_some(company);
                player.social.company = joined;
            }
            player.extra_members.push(BundleMember { component, state });
        }
        if let Some(company) = joined {
            self.read_company(Uuid::from_bytes(company));
        }
    }

    /// The entity of the player of `character`, when it is on this sim.
    pub(super) fn player_of_character(&self, character: Uuid) -> Option<bevy_ecs::entity::Entity> {
        self.by_connection.values().copied().find(|entity| {
            self.world
                .get::<Player>(*entity)
                .is_some_and(|player| player.character == character)
        })
    }

    /// The health and life changes of this sim's players since the last call, for the social
    /// service. The sim keeps no mana pool: mana is full.
    pub fn social_vitals(&mut self) -> Vec<SocialInput> {
        let entities: Vec<bevy_ecs::entity::Entity> =
            self.by_connection.values().copied().collect();
        let mut inputs = Vec::new();
        for entity in entities {
            let Some(vitals) = self.world.get::<Vitals>(entity).copied() else {
                continue;
            };
            let Some(mut player) = self.world.get_mut::<Player>(entity) else {
                continue;
            };
            let health = vitals.health;
            let now = (
                percent(health.current(), health.max()),
                FULL_PERCENT,
                health.current() == 0,
            );
            if player.social.vitals_sent == Some(now) {
                continue;
            }
            player.social.vitals_sent = Some(now);
            inputs.push(SocialInput::Vitals(PlayerVitals {
                character: player.character,
                health_percent: now.0,
                mana_percent: now.1,
                dead: now.2,
            }));
        }
        inputs
    }

    /// The places of this sim's players for the social service at `now_ms` (milliseconds of the
    /// sim's clock):
    /// a player's place goes when it moved since its last one and at least
    /// [`GROUP_PLACE_INTERVAL_MS`] after it.
    pub fn social_places(&mut self, now_ms: u64) -> Vec<SocialInput> {
        let mut inputs = Vec::new();
        for entity in self.by_connection.values().copied() {
            let Some(at) = self
                .world
                .get::<Body>(entity)
                .map(|body| body.motion.position())
            else {
                continue;
            };
            let Some(mut player) = self.world.get_mut::<Player>(entity) else {
                continue;
            };
            let position = [at.x, at.y, at.z];
            let due = player.social.place_sent.is_none_or(|(sent, sent_ms)| {
                sent != position && now_ms.saturating_sub(sent_ms) >= GROUP_PLACE_INTERVAL_MS
            });
            if !due {
                continue;
            }
            player.social.place_sent = Some((position, now_ms));
            inputs.push(SocialInput::Place(PlayerPlace {
                character: player.character,
                position,
            }));
        }
        inputs
    }
}

#[cfg(test)]
pub(super) mod tests {
    use nw_bus::RaidEntityView;
    use nw_messages::SlotRead;
    use nw_messages::appearance::PlayerIconData;
    use nw_messages::client_input::InputPosition;
    use nw_messages::social::group_data::{GROUP_CARD_COMPONENT, GroupMemberView, GroupPlace};
    use nw_messages::social::states::{GroupsState, GuildsState};
    use nw_messages::wire::Writer;

    use super::*;
    use crate::world::tests::{
        CELL_M, NOW, SERVER_TIME, admit_at, bundle_in, connection, join, table, tick,
        world_with_spawns,
    };
    use crate::world::{Motion, OWN_CARD_DELAY_MS, Position, REPLICATION_CHANNEL};

    const PLAYER: u64 = 3;
    const GROUP: u128 = 77;
    const INTEREST: u16 = 40;

    fn admitted() -> (SimWorld, Uuid) {
        let mut world = world_with_spawns(Vec::new());
        let admit = admit_at(PLAYER, 0.0, true);
        world.admit(&admit, NOW, SERVER_TIME).expect("admit");
        (world, admit.character)
    }

    fn entity_view(character: Uuid, health: u8) -> GroupEntityView {
        group_view(character, health, GROUP, GroupPlace::default())
    }

    /// Puts player `character` into the group of id `group`, as the social service does.
    pub(in crate::world) fn join_group(world: &mut SimWorld, character: Uuid, group: u128) {
        world.apply_social_states(&SocialDeliveries {
            group_entities: vec![GroupEntityDelivery {
                character,
                view: Some(group_view(
                    character,
                    FULL_PERCENT,
                    group,
                    GroupPlace::default(),
                )),
            }],
            ..SocialDeliveries::default()
        });
    }

    /// The entity view of the group of id `group` with `character` as its one member, at
    /// `health` percent and at the place `place`.
    fn group_view(character: Uuid, health: u8, group: u128, place: GroupPlace) -> GroupEntityView {
        let member = GroupMemberView {
            character: *character.as_bytes(),
            name: "Ann".to_owned(),
            icon: PlayerIconData::default(),
            role: nw_messages::social::group_data::ROLE_NONE,
            health,
            mana: FULL_PERCENT,
            connected: true,
            dead: false,
            leader: true,
            raid_leader: false,
            raid_assistant: false,
            faction: 0,
            level: 1,
        };
        let state = GroupDataState::whole(*Uuid::from_u128(group).as_bytes(), &[member])
            .with_places(|_| place);
        let mut writer = Writer::new();
        state.write(&mut writer).expect("writes");
        GroupEntityView {
            group: Uuid::from_u128(group),
            body: writer.finish(),
        }
    }

    fn side(world: &mut SimWorld) -> &mut PlayerSocial {
        let entity = world.player_by_number(PLAYER).expect("player");
        &mut world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .into_inner()
            .social
    }

    /// A `Group` spell's friends ([`super::super::abilities::GROUP_TARGET`]): the player itself
    /// and the players of its group, not a player of no group or of another.
    #[test]
    fn group_mates_are_the_player_and_its_group() {
        const MATE: u64 = 4;
        const STRANGER: u64 = 5;
        const OTHER_GROUP: u128 = 78;
        let mut world = world_with_spawns(Vec::new());
        let characters: Vec<Uuid> = [PLAYER, MATE, STRANGER]
            .into_iter()
            .map(|number| {
                let admit = admit_at(number, 0.0, true);
                world.admit(&admit, NOW, SERVER_TIME).expect("admit");
                admit.character
            })
            .collect();
        let in_group = |character: Uuid, group: u128| {
            let view = entity_view(character, FULL_PERCENT);
            GroupEntityDelivery {
                character,
                view: Some(GroupEntityView {
                    group: Uuid::from_u128(group),
                    ..view
                }),
            }
        };
        world.apply_social_states(&SocialDeliveries {
            group_entities: vec![
                in_group(characters[0], GROUP),
                in_group(characters[1], GROUP),
            ],
            ..SocialDeliveries::default()
        });
        let [player, mate, stranger] =
            [PLAYER, MATE, STRANGER].map(|number| world.player_by_number(number).expect("player"));
        assert!(world.group_mates(player, player));
        assert!(world.group_mates(player, mate));
        assert!(!world.group_mates(player, stranger), "in no group");
        assert!(world.group_mates(stranger, stranger), "itself, in no group");
        world.apply_social_states(&SocialDeliveries {
            group_entities: vec![in_group(characters[2], OTHER_GROUP)],
            ..SocialDeliveries::default()
        });
        assert!(!world.group_mates(player, stranger), "in another group");
        let size = |entity| {
            let player = world.world.get::<Player>(entity).expect("player");
            player.social.group_size()
        };
        // the view of a delivery names its own player alone
        assert_eq!(size(player), Some(1));
    }

    #[test]
    fn an_own_state_goes_into_the_next_own_bundle() {
        let (mut world, character) = admitted();
        let mut writer = Writer::new();
        let state = GroupsState {
            group_id: Some([4; 16]),
            ..GroupsState::default()
        };
        state.write(&mut writer).expect("writes");
        world.apply_social_states(&SocialDeliveries {
            own_states: vec![OwnStateDelivery {
                character,
                kind: SocialStateKind::Groups,
                body: writer.finish(),
            }],
            ..SocialDeliveries::default()
        });
        let entity = world.player_by_number(PLAYER).expect("player");
        let player = world.world.get::<Player>(entity).expect("player");
        assert!(player.extra_members.iter().any(|member| {
            member.component == GROUPS_STATE_COMPONENT
                && member.state == MemberState::Groups(state.clone())
        }));
    }

    #[test]
    fn a_company_state_names_the_players_company_and_a_zero_id_none() {
        /// A made-up company id.
        const COMPANY: [u8; RAW_ID_LEN] = [7; RAW_ID_LEN];
        let (mut world, character) = admitted();
        let deliver = |world: &mut SimWorld, guild_id| {
            let mut writer = Writer::new();
            GuildsState {
                guild_id: Some(guild_id),
                ..GuildsState::default()
            }
            .write(&mut writer)
            .expect("writes");
            world.apply_social_states(&SocialDeliveries {
                own_states: vec![OwnStateDelivery {
                    character,
                    kind: SocialStateKind::Guilds,
                    body: writer.finish(),
                }],
                ..SocialDeliveries::default()
            });
        };
        assert_eq!(side(&mut world).company(), None);
        deliver(&mut world, COMPANY);
        assert_eq!(side(&mut world).company(), Some(COMPANY));
        deliver(&mut world, NO_COMPANY);
        assert_eq!(side(&mut world).company(), None, "it left");
    }

    #[test]
    fn the_group_entity_gets_its_card_once_then_its_changes() {
        let (mut world, character) = admitted();
        let deliver = |world: &mut SimWorld, health| {
            world.apply_social_states(&SocialDeliveries {
                group_entities: vec![GroupEntityDelivery {
                    character,
                    view: Some(entity_view(character, health)),
                }],
                ..SocialDeliveries::default()
            });
        };
        deliver(&mut world, FULL_PERCENT);
        let number = side(&mut world).group_entity_number().expect("an entity");
        let new = Slot {
            interest: INTEREST,
            new: true,
        };
        let known = Slot {
            interest: INTEREST,
            new: false,
        };
        let card = side(&mut world)
            .entity_group(number, new)
            .expect("the card");
        assert_eq!(card.members.len(), 2);
        assert_eq!(card.members[1].component, GROUP_CARD_COMPONENT);
        assert!(side(&mut world).entity_group(number, known).is_none());
        deliver(&mut world, 50);
        let change = side(&mut world)
            .entity_group(number, known)
            .expect("the change");
        assert_eq!(change.members.len(), 1, "no card again");
        world.apply_social_states(&SocialDeliveries {
            group_entities: vec![GroupEntityDelivery {
                character,
                view: None,
            }],
            ..SocialDeliveries::default()
        });
        assert_eq!(side(&mut world).group_entity_number(), None);
    }

    /// A raid entity view of a raid of `members` with one other group of `character`.
    fn raid_view(character: Uuid, members: u8) -> RaidEntityView {
        let state = RaidDataState::whole(
            9428,
            nw_messages::social::raid_data::RAID_TYPE_WAR,
            members,
            vec![[1; RAW_ID_LEN], [2; RAW_ID_LEN]],
        );
        let mut writer = Writer::new();
        state.write(&mut writer).expect("writes");
        RaidEntityView {
            entity: [0x24; RAW_ID_LEN],
            body: writer.finish(),
            groups: vec![entity_view(character, FULL_PERCENT)],
        }
    }

    #[test]
    fn the_raid_entity_gets_its_card_once_then_its_member_count_alone() {
        let (mut world, character) = admitted();
        let deliver = |world: &mut SimWorld, view: Option<RaidEntityView>| {
            world.apply_social_states(&SocialDeliveries {
                raid_entities: vec![RaidEntityDelivery { character, view }],
                ..SocialDeliveries::default()
            });
        };
        deliver(&mut world, Some(raid_view(character, 1)));
        assert_eq!(side(&mut world).raid(), Some([0x24; RAW_ID_LEN]));
        let numbers = side(&mut world).entity_numbers();
        assert_eq!(numbers.len(), 2, "the raid entity and its other group");
        let new = Slot {
            interest: INTEREST,
            new: true,
        };
        let known = Slot {
            interest: INTEREST,
            new: false,
        };
        let card = side(&mut world)
            .entity_group(numbers[0], new)
            .expect("the raid card");
        assert_eq!(card.members.len(), 2);
        assert_eq!(
            card.members[1].component,
            nw_messages::social::raid_data::RAID_CARD_COMPONENT
        );
        let group = side(&mut world)
            .entity_group(numbers[1], new)
            .expect("the group card");
        assert_eq!(group.members[1].component, GROUP_CARD_COMPONENT);
        assert!(side(&mut world).entity_group(numbers[0], known).is_none());
        deliver(&mut world, Some(raid_view(character, 2)));
        assert_eq!(side(&mut world).entity_numbers(), numbers, "same entities");
        let change = side(&mut world)
            .entity_group(numbers[0], known)
            .expect("the change");
        assert_eq!(
            change.members[0].state,
            MemberState::RaidData(RaidDataState {
                members: Some(2),
                ..RaidDataState::default()
            })
        );
        deliver(&mut world, None);
        assert_eq!(side(&mut world).raid(), None);
        assert!(side(&mut world).entity_numbers().is_empty());
    }

    #[test]
    fn health_changes_go_to_the_social_service_once() {
        let (mut world, character) = admitted();
        let first = world.social_vitals();
        let [SocialInput::Vitals(vitals)] = first.as_slice() else {
            panic!("one vitals input: {first:?}");
        };
        assert_eq!(vitals.character, character);
        assert!(world.social_vitals().is_empty(), "no change");
        assert_eq!(percent(1, 1000), 1);
        assert_eq!(percent(1000, 1000), FULL_PERCENT);
        assert_eq!(percent(0, 0), 0);
    }

    /// Puts the player at `at` (metres: east, north, up).
    fn move_player(world: &mut SimWorld, at: [f32; 3]) {
        let entity = world.player_by_number(PLAYER).expect("player");
        let limits = world.settings.limits;
        let [x, y, z] = at;
        world.world.get_mut::<Body>(entity).expect("body").motion =
            Motion::new(Position { x, y, z }, NOW, &limits);
    }

    #[test]
    fn a_place_goes_to_the_social_service_at_most_every_interval_and_only_when_moved() {
        /// A test place in metres (east, north, up).
        const MOVED: [f32; 3] = [12.0, 34.0, 56.0];
        let (mut world, character) = admitted();
        let first = world.social_places(NOW);
        let [SocialInput::Place(place)] = first.as_slice() else {
            panic!("one place input: {first:?}");
        };
        assert_eq!(place.character, character);
        let entity = world.player_by_number(PLAYER).expect("player");
        let at = world
            .world
            .get::<Body>(entity)
            .expect("body")
            .motion
            .position();
        assert_eq!(place.position, [at.x, at.y, at.z]);
        assert!(
            world
                .social_places(NOW + GROUP_PLACE_INTERVAL_MS)
                .is_empty(),
            "not moved"
        );
        move_player(&mut world, MOVED);
        assert!(
            world
                .social_places(NOW + GROUP_PLACE_INTERVAL_MS - 1)
                .is_empty(),
            "too soon"
        );
        let moved = world.social_places(NOW + GROUP_PLACE_INTERVAL_MS);
        let [SocialInput::Place(place)] = moved.as_slice() else {
            panic!("one place input: {moved:?}");
        };
        assert_eq!(place.position, MOVED);
    }

    #[test]
    fn the_client_bundle_carries_the_member_place_then_its_change_alone() {
        /// Ticks to wait for the group entity in a bundle.
        const TICKS: u64 = 30;
        /// Milliseconds of one test tick.
        const TICK_MS: u64 = 33;
        let mut world = world_with_spawns(Vec::new());
        world.set_table(&table(&["sim-a"])).expect("table");
        // In the world, so the client gets other entities than its own player.
        join(&mut world, PLAYER, CELL_M / 2.0);
        let who = connection(PLAYER);
        let entity = world.player_by_number(PLAYER).expect("player");
        let character = world.world.get::<Player>(entity).expect("player").character;
        let anchor = InputPosition::from_metres(100.0, 200.0, 30.0).expect("finite");
        let first = GroupPlace::default().moved_to(anchor);
        let walked =
            first.moved_to(InputPosition::from_metres(101.0, 200.0, 30.0).expect("finite"));
        let mut now = NOW + OWN_CARD_DELAY_MS;
        let mut group_data_in_bundles = |world: &mut SimWorld| {
            let mut found = Vec::new();
            for _ in 0..TICKS {
                now += TICK_MS;
                let messages = tick(world, now).messages;
                let bundles = messages
                    .iter()
                    .filter(|out| out.connection == who && out.channel == REPLICATION_CHANNEL)
                    .flat_map(|out| &out.envelopes)
                    .map(|bytes| bundle_in(bytes));
                for bundle in bundles {
                    for update in SlotRead::of(&bundle).expect("read").updates {
                        found.extend(update.members.into_iter().filter_map(|member| {
                            match member.state {
                                MemberState::GroupData(state) => Some(*state),
                                _ => None,
                            }
                        }));
                    }
                }
                if !found.is_empty() {
                    break;
                }
            }
            found
        };
        world.apply_social_states(&SocialDeliveries {
            group_entities: vec![GroupEntityDelivery {
                character,
                view: Some(group_view(character, FULL_PERCENT, GROUP, first)),
            }],
            ..SocialDeliveries::default()
        });
        let card = group_data_in_bundles(&mut world);
        let [card] = card.as_slice() else {
            panic!("one group data: {card:?}");
        };
        assert_eq!(card.places[0].place, first, "the whole place in the card");
        world.apply_social_states(&SocialDeliveries {
            group_entities: vec![GroupEntityDelivery {
                character,
                view: Some(group_view(character, FULL_PERCENT, GROUP, walked)),
            }],
            ..SocialDeliveries::default()
        });
        let change = group_data_in_bundles(&mut world);
        let mut expected = GroupDataState::default();
        expected.places[0].place.relative = walked.relative;
        assert_eq!(change, [expected], "the relative place alone");
    }
}
