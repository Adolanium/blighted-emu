// SPDX-License-Identifier: AGPL-3.0-or-later
//! The PvP rank and reward track of a player ([`nw_content::pvp_track`]): the rewards drawn as the
//! `PvP_XP` points of the rank reach each stage, the take of one (4932), the rank up at the full
//! track (4910) and the reward track state (4913).
//!
//! **Observed** (the reward track states of the shared retail captures, their calls and the
//! progression, currency and bag changes after them):
//! - A player of no faction has no track (Inferred: the client's screen asks for a faction).
//! - A reward drawn with no item of its own shows as a new slot (quantity 1) and, in a whole
//!   list later, as an empty one (quantity 0).
//! - A 4932 names the slot, the reward and its cost; the azoth salt of the cost goes, the reward
//!   comes, and the slot joins the selected list. One reward of a stage is taken.
//! - A rank up takes the rank's `MaximumInfluence` of points (10,911 became 911), empties both
//!   lists and pays the salt of the new rank plus the skip salt of each stage with no reward
//!   taken, under the player's salt multiplier (1,050 became 1,155 at 1.1; 1,350 stayed at 1.0).

use nw_bus::{CarriedPvpTrack, CarriedTrackItem, CarriedTrackReward};
use nw_content::factions::faction_name;
use nw_content::loot::TABLE_PREFIX;
use nw_content::pvp_track::RewardGrant;
use nw_content::starter::StarterKits;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::BundleMember;
use nw_messages::items::{FIRST_VERSION, ItemRecord, SYNC_MOVED};
use nw_messages::list_delta::list_change;
use nw_messages::payload::MemberState;
use nw_messages::reward_track::{
    REWARD_TRACK_COMPONENT, REWARD_TRACK_TYPE_INDEX, RewardTrackState, RolledReward,
};
use nw_messages::wire::Writer;
use uuid::Uuid;

use std::sync::Arc;

use bevy_ecs::entity::Entity;

use super::economy::count_call;
use super::game_event_log::{GrantedEvent, PVP_XP, UMBRAL_CURRENCY};
use super::gear::ItemReason;
use super::loot_bag::{rolled_items, stored_record};
use super::seasons::SeasonEvent;
use super::status_effects::GainKind;
use super::tradeskill::{AZOTH_SALT_CURRENCY, ONE_FIRING};
use super::{Player, SimWorld};

/// The metric names of the two calls.
const TAKE_CALL: &str = "reward_track_purchase";
const RANK_UP_CALL: &str = "reward_track_reset";

/// One drawn reward and its record on the wire.
#[derive(Debug, Clone, PartialEq)]
struct Offer {
    saved: CarriedTrackReward,
    wire: RolledReward,
}

/// The reward track of one player; its rank is with its masteries.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct PvpTrack {
    offers: Vec<Offer>,
    selected: Vec<u8>,
    /// The lists its client has; `None` before the first state.
    sent: Option<(Vec<RolledReward>, Vec<u8>)>,
    /// The version of the newest list its client has.
    version: u64,
}

/// The offer of `saved` for the character `character` in slot `slot`, a plain reward with
/// `quantity` in its empty record (1 when drawn now, 0 when loaded; module note).
fn offer(
    saved: CarriedTrackReward,
    kits: &StarterKits,
    (character, slot): (Uuid, usize),
    quantity: u32,
) -> Offer {
    let rolled = saved.item.as_ref().and_then(|item| {
        let items = [(item.item.clone(), item.quantity)];
        rolled_items(kits, &items, std::slice::from_ref(&item.values))
            .pop()
            .map(|listed| {
                let index = u64::try_from(slot).unwrap_or_default();
                stored_record(character.into_bytes(), index, &listed)
            })
    });
    let wire = RolledReward {
        reward: lowercase_crc32(&saved.reward),
        value: 0,
        item: rolled.unwrap_or(ItemRecord {
            quantity,
            ..ItemRecord::NEW_SLOT
        }),
        stage: saved.stage,
    };
    Offer { saved, wire }
}

impl PvpTrack {
    /// The track of `carried` of the character `character`, as its sim keeps it.
    pub(super) fn arrive(carried: &CarriedPvpTrack, kits: &StarterKits, character: Uuid) -> Self {
        Self {
            offers: carried
                .rewards
                .iter()
                .enumerate()
                .map(|(slot, saved)| offer(saved.clone(), kits, (character, slot), 0))
                .collect(),
            selected: carried.selected.clone(),
            sent: None,
            version: FIRST_VERSION,
        }
    }

    /// What a save or a handoff keeps, with the PvP rank `rank`.
    pub(super) fn carried(&self, rank: u16) -> CarriedPvpTrack {
        CarriedPvpTrack {
            rank,
            rewards: self
                .offers
                .iter()
                .map(|offer| offer.saved.clone())
                .collect(),
            selected: self.selected.clone(),
        }
    }

    /// The last stage drawn, from 1; 0 before the first.
    fn stages_drawn(&self) -> usize {
        self.offers
            .last()
            .map_or(0, |offer| usize::from(offer.saved.stage))
    }

    /// The `RewardId`s taken.
    fn taken(&self) -> impl Iterator<Item = &str> {
        self.selected
            .iter()
            .filter_map(|slot| self.offers.get(usize::from(*slot)))
            .map(|offer| offer.saved.reward.as_str())
    }

    /// Whether a reward of stage `stage` (from 1) is taken.
    fn stage_taken(&self, stage: u8) -> bool {
        self.selected.iter().any(|slot| {
            self.offers
                .get(usize::from(*slot))
                .is_some_and(|offer| offer.saved.stage == stage)
        })
    }

    /// The state of the lists its client has not had; `None` when it has them. The first list of
    /// each goes whole (retail: the empty lists of the card stand until then).
    fn member(&mut self) -> Option<BundleMember> {
        let rolled: Vec<RolledReward> =
            self.offers.iter().map(|offer| offer.wire.clone()).collect();
        let before = self.sent.as_ref();
        if before.is_none() && rolled.is_empty() {
            return None;
        }
        let version = self.version + 1;
        let rolled_change = list_change(before.map(|sent| sent.0.as_slice()), &rolled, version);
        let had_selected = before
            .map(|sent| sent.1.as_slice())
            .filter(|selected| !selected.is_empty());
        let selected_change = if had_selected.is_none() && self.selected.is_empty() {
            None
        } else {
            list_change(had_selected, &self.selected, version)
        };
        if rolled_change.is_none() && selected_change.is_none() {
            return None;
        }
        let state = RewardTrackState {
            rolled: rolled_change,
            selected: selected_change,
        };
        let mut writer = Writer::new();
        if let Err(error) = state.write(&mut writer) {
            tracing::warn!(%error, "reward track state not written");
            return None;
        }
        self.version = version;
        self.sent = Some((rolled, self.selected.clone()));
        Some(BundleMember {
            component: REWARD_TRACK_COMPONENT,
            state: MemberState::Recorded {
                class: REWARD_TRACK_TYPE_INDEX,
                body: writer.finish(),
            },
        })
    }
}

impl SimWorld {
    /// Draws each stage whose points a player has reached, and queues the reward track state of
    /// each player in game whose lists changed. A change waits while an earlier one is queued
    /// (one member per component goes in a bundle).
    pub(super) fn tick_pvp_track(&mut self) {
        let content = Arc::clone(&self.content);
        let Some(mastery) = content.progression.categorical(PVP_XP) else {
            return;
        };
        let mut query = self.world.query::<(Entity, &Player)>();
        let due: Vec<(Entity, u64, usize)> = query
            .iter(&self.world)
            .filter_map(|(entity, player)| {
                faction_name(player.faction.faction)?;
                let stage = player.pvp_track.stages_drawn();
                let row = content.pvp_track.rank(player.masteries.pvp_rank())?;
                let needed = *row.stage_points.get(stage)?;
                let points = u64::from(player.masteries.balance(mastery));
                (points >= needed).then_some((entity, player.number, stage))
            })
            .collect();
        for (entity, number, stage) in due {
            self.draw_pvp_stage(entity, number, stage);
        }
        let mut query = self.world.query::<(&mut Player, &super::Vitals)>();
        for (mut player, vitals) in query.iter_mut(&mut self.world) {
            if !player.own_card_sent || !vitals.spawned {
                continue;
            }
            if player
                .extra_members
                .iter()
                .any(|member| member.component == REWARD_TRACK_COMPONENT)
            {
                continue;
            }
            if let Some(member) = player.pvp_track.member() {
                player.extra_members.push(member);
            }
        }
    }

    /// Draws stage `stage` (from 0) of the track of player `entity` (`number`), with the item of
    /// each reward that shows one (`RollOnPresent`).
    fn draw_pvp_stage(&mut self, entity: Entity, number: u64, stage: usize) {
        let content = Arc::clone(&self.content);
        let Some(player) = self.world.get::<Player>(entity) else {
            return;
        };
        let character = player.character;
        let taken: Vec<&str> = player.pvp_track.taken().collect();
        let dice = &mut self.dice;
        let drawn: Vec<(String, RewardGrant)> = content
            .pvp_track
            .draw(stage, &taken, &mut |below| dice.below(below))
            .into_iter()
            .map(|reward| (reward.id.clone(), reward.grant.clone()))
            .collect();
        let number_of_stage = u8::try_from(stage + 1).unwrap_or(u8::MAX);
        let rolled: Vec<CarriedTrackReward> = drawn
            .into_iter()
            .map(|(reward, grant)| {
                let item = match grant {
                    RewardGrant::Item {
                        item,
                        quantity,
                        rolled_on_present: true,
                    } => self.roll_track_item(number, &item, quantity),
                    _ => None,
                };
                CarriedTrackReward {
                    reward,
                    stage: number_of_stage,
                    item,
                }
            })
            .collect();
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            for saved in rolled {
                let slot = player.pvp_track.offers.len();
                let drawn = offer(saved, &content.kits, (character, slot), 1);
                player.pvp_track.offers.push(drawn);
            }
        }
    }

    /// The item that the `Item` cell `cell` (`quantity` rolls) gives player `number`, with the
    /// gear score of its loot table entry; the first item when a roll gives more.
    fn roll_track_item(
        &mut self,
        number: u64,
        cell: &str,
        quantity: u32,
    ) -> Option<CarriedTrackItem> {
        let content = Arc::clone(&self.content);
        let (items, hints) = if let Some(table) = cell.strip_prefix(TABLE_PREFIX) {
            let reached = self.reached_loot_limits(number);
            let context = self.loot_context(number, None, &reached);
            let dice = &mut self.dice;
            let rolled = content
                .loot
                .roll(table, context, &mut |below| dice.below(below));
            let hints = rolled.gear_scores.clone();
            (self.limit_loot(number, rolled), hints)
        } else {
            (vec![(cell.to_owned(), quantity)], Default::default())
        };
        let (entries, values) = self.roll_drops(number, None, items, &hints);
        let ((item, quantity), values) = entries.into_iter().zip(values).next()?;
        Some(CarriedTrackItem {
            item,
            quantity,
            values,
        })
    }

    /// Player `entity` takes the reward in slot `slot` (4932, the reward's CRC-32 `reward_crc`
    /// and its cost `cost`): the cost in its currency goes and the reward comes. A slot that does
    /// not hold that reward at that cost, a stage it took from, or a balance below the cost is
    /// refused.
    pub(super) fn take_track_reward(
        &mut self,
        entity: Entity,
        slot: u8,
        reward_crc: u32,
        cost: u32,
    ) {
        let content = Arc::clone(&self.content);
        let Some(player) = self.world.get::<Player>(entity) else {
            return;
        };
        let number = player.number;
        let held = player
            .pvp_track
            .offers
            .get(usize::from(slot))
            .filter(|offer| {
                offer.wire.reward == reward_crc && !player.pvp_track.stage_taken(offer.saved.stage)
            });
        let taken = held.and_then(|offer| {
            let reward = content.pvp_track.reward(&offer.saved.reward)?;
            let currency = content.progression.categorical(&reward.currency)?;
            let balance = player.masteries.balance(currency);
            let left = balance.checked_sub(cost).filter(|_| reward.cost == cost)?;
            Some((offer.saved.clone(), reward.grant.clone(), currency, left))
        });
        let Some((saved, grant, currency, left)) = taken else {
            count_call(TAKE_CALL, false);
            tracing::info!(
                player = number,
                slot,
                reward_crc,
                cost,
                "reward track take refused"
            );
            return;
        };
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.masteries.set_balance(currency, left);
            player.pvp_track.selected.push(slot);
        }
        count_call(TAKE_CALL, true);
        tracing::info!(player = number, reward = %saved.reward, cost, "reward track reward taken");
        match grant {
            RewardGrant::Item { item, quantity, .. } => match saved.item {
                Some(rolled) => {
                    let listed = ((rolled.item, rolled.quantity), rolled.values);
                    let reason = (SYNC_MOVED, ItemReason::GameEvent);
                    self.give_drops(number, vec![listed], reason, self.last_now_ms);
                }
                None => {
                    let loot = vec![(item, quantity)];
                    self.give_loot(number, loot, ItemReason::GameEvent, self.last_now_ms);
                }
            },
            RewardGrant::Event {
                event,
                umbral,
                entitlement,
            } => {
                self.give_track_event(number, &event, umbral);
                if let Some(entitlement) = entitlement {
                    self.grant_reward_entitlement(number, entitlement);
                }
            }
            RewardGrant::Entitlement(entitlement) => {
                self.grant_reward_entitlement(number, entitlement);
            }
        }
    }

    /// Player `number` gets the game event `event` of a reward: its coins, item, tokens and
    /// umbral shards, and its entry in the log (Observed: the coin reward's entry holds the
    /// coins).
    fn give_track_event(&mut self, number: u64, event: &str, umbral: u64) {
        self.fire_game_event(number, event, self.last_now_ms);
        self.grant_event_progression(number, event, self.last_now_ms);
        #[allow(clippy::cast_precision_loss, reason = "a few hundred shards")]
        let shards = umbral as f64;
        if shards > 0.0 {
            let kind = GainKind::Progression;
            self.gain_categorical(number, event, UMBRAL_CURRENCY, kind, shards, ONE_FIRING);
        }
        let coins = self
            .content
            .event_grants
            .get(event)
            .map_or(0, |grant| grant.coins.0);
        self.log_game_event(
            number,
            &GrantedEvent {
                coins,
                umbral: shards,
                ..GrantedEvent::of(event)
            },
        );
    }

    /// Player `entity` ranks up its PvP track (4910): with the points of its rank it goes up one
    /// rank (at the top rank it stays, `RepeatMaxLevel`), the points of the old rank go, a new
    /// track begins and the salt and event of the new rank come.
    pub(super) fn pvp_rank_up(&mut self, entity: Entity) {
        let content = Arc::clone(&self.content);
        let Some(player) = self.world.get::<Player>(entity) else {
            return;
        };
        let number = player.number;
        let rank = player.masteries.pvp_rank();
        let ready = content.progression.categorical(PVP_XP).and_then(|mastery| {
            let row = content.pvp_track.rank(rank)?;
            let points = player.masteries.balance(mastery);
            let left = points.checked_sub(u32::try_from(row.points).ok()?)?;
            let new_rank = rank.saturating_add(1).min(content.pvp_track.top_rank());
            let new_row = content.pvp_track.rank(new_rank)?;
            let skipped: u64 = (1..)
                .zip(new_row.skip_salt)
                .filter(|(stage, _)| !player.pvp_track.stage_taken(*stage))
                .map(|(_, salt)| salt)
                .sum();
            let salt = new_row.salt.saturating_add(skipped);
            Some((mastery, left, new_rank, salt, new_row.event.clone()))
        });
        let Some((mastery, left, new_rank, salt, event)) = ready else {
            count_call(RANK_UP_CALL, false);
            tracing::info!(
                player = number,
                rank,
                "rank up refused: the track is not full"
            );
            return;
        };
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.masteries.set_balance(mastery, left);
            player.masteries.set_pvp_rank(mastery, new_rank);
            player.pvp_track.offers.clear();
            player.pvp_track.selected.clear();
        }
        count_call(RANK_UP_CALL, true);
        tracing::info!(player = number, rank = new_rank, salt, "pvp rank up");
        self.season_event(
            entity,
            SeasonEvent::Progression {
                id: &mastery.id,
                points: 0,
                ranks: u32::from(new_rank.saturating_sub(rank)),
            },
        );
        let event_name = event.as_deref().unwrap_or(PVP_XP);
        if salt > 0 {
            #[allow(clippy::cast_precision_loss, reason = "a few thousand salt")]
            let salt = salt as f64;
            let kind = GainKind::Progression;
            self.gain_categorical(
                number,
                event_name,
                AZOTH_SALT_CURRENCY,
                kind,
                salt,
                ONE_FIRING,
            );
        }
        if let Some(event) = event {
            self.fire_game_event(number, &event, self.last_now_ms);
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_content::progression::{Progression, ProgressionSource};
    use nw_content::pvp_track::{PoolEntry, PvpRank, PvpTrackCatalog, STAGES, TrackReward};

    use super::*;
    use crate::player_content::PlayerContent;
    use crate::world::tests::{NOW, SERVER_TIME, admit_at, world_with_spawns};

    const PLAYER: u64 = 1;
    const FACTION: u8 = 1;
    const SALT_HELD: u32 = 60_000;
    const COST: u32 = 50_000;
    const HIGH_CAP: i64 = 10_000_000;
    /// The retail rank up of the module note.
    const RANK: u16 = 157;
    const POINTS: u32 = 11_307;
    const POINTS_LEFT: u32 = 1_307;
    const SALT_PAID: u32 = 1_350;
    /// The first state of a retail track (CAP-0058, 1794066124047 ms): its rewards and the
    /// version of its list.
    const FIRST: &str = "040100010303c41bc77600000000000044f0b0b00000000000000000000000000000000000000000000000000000000000000000000000000000000145a910fb00000000000044f0b0b000000000000000000000000000000000000000000000000000000000000000000000000000000001d8c0ed4a00000000000044f0b0b000000000000000000000000000000000000000000000000000000000000000000000000000000001";
    const FIRST_REWARDS: [&str; 3] = [
        "GE_FactionTokensLarge_200",
        "ITM_AzothSaltVialT1_3",
        "ENT_Skin_Ninja_Hanya_chest",
    ];
    const FIRST_VERSION_SENT: u64 = 3;
    /// Both lists emptied (`pvp_track_unlocked`, 1781926433909 ms) and their version.
    const EMPTIED: &str = "040300018618000001861800";
    const EMPTIED_VERSION: u64 = 1_542;

    fn body(member: BundleMember) -> String {
        match member.state {
            MemberState::Recorded { class, body } => {
                assert_eq!(class, REWARD_TRACK_TYPE_INDEX);
                body.iter().map(|byte| format!("{byte:02x}")).collect()
            }
            other => panic!("not a reward track: {other:?}"),
        }
    }

    fn carried(rewards: &[&str]) -> CarriedPvpTrack {
        CarriedPvpTrack {
            rank: 0,
            rewards: rewards
                .iter()
                .map(|reward| CarriedTrackReward {
                    reward: (*reward).to_owned(),
                    stage: 1,
                    item: None,
                })
                .collect(),
            selected: Vec::new(),
        }
    }

    #[test]
    fn a_loaded_track_goes_whole_in_the_retail_bytes() {
        let kits = StarterKits::default();
        let mut track = PvpTrack::arrive(&carried(&FIRST_REWARDS), &kits, Uuid::nil());
        track.version = FIRST_VERSION_SENT - 1;
        assert_eq!(track.member().map(body).as_deref(), Some(FIRST));
        assert!(track.member().is_none(), "nothing new");
    }

    #[test]
    fn a_rank_up_empties_both_lists_in_the_retail_bytes() {
        let kits = StarterKits::default();
        let mut track = PvpTrack::arrive(&carried(&FIRST_REWARDS), &kits, Uuid::nil());
        track.selected.push(1);
        assert!(track.member().is_some());
        track.offers.clear();
        track.selected.clear();
        track.version = EMPTIED_VERSION - 1;
        assert_eq!(track.member().map(body).as_deref(), Some(EMPTIED));
    }

    /// Nine made-up entitlement rewards, one of them with a price, and the retail numbers of
    /// ranks 157 and 158.
    fn catalog() -> PvpTrackCatalog {
        let row = |points, salt| PvpRank {
            points,
            stage_points: [2_000, 5_000, 10_000],
            salt,
            skip_salt: [300; STAGES],
            event: None,
        };
        let ids: Vec<String> = (0..9).map(|number| format!("made_up_{number}")).collect();
        let rewards = ids.iter().map(|id| TrackReward {
            id: id.clone(),
            currency: AZOTH_SALT_CURRENCY.to_owned(),
            cost: COST,
            grant: RewardGrant::Entitlement(id.clone()),
        });
        let pool: Vec<PoolEntry> = ids
            .iter()
            .map(|id| PoolEntry {
                reward: id.clone(),
                weight: 1,
                once: true,
                kind: None,
            })
            .collect();
        PvpTrackCatalog::build(
            [(RANK, row(10_000, 0)), (RANK + 1, row(10_000, 750))],
            rewards,
            [pool.clone(), pool.clone(), pool],
        )
    }

    /// A world with one player of `faction` at rank [`RANK`] with [`POINTS`] and
    /// [`SALT_HELD`] salt.
    fn world_of(faction: u8) -> (SimWorld, Entity) {
        let currency = |id: &str, cap| ProgressionSource {
            id: id.to_owned(),
            max_level: 0,
            auto_rank_up: false,
            ranks: vec![(0, cap)],
        };
        let mut world = world_with_spawns(Vec::new());
        world.content = Arc::new(PlayerContent {
            progression: Progression::default().with_progressions([
                currency(PVP_XP, i64::from(u32::MAX)),
                currency(AZOTH_SALT_CURRENCY, HIGH_CAP),
            ]),
            pvp_track: catalog(),
            ..PlayerContent::default()
        });
        world
            .admit(&admit_at(PLAYER, 0.0, true), NOW, SERVER_TIME)
            .expect("admit");
        let entity = world.player_by_number(PLAYER).expect("player");
        let content = Arc::clone(&world.content);
        let mut player = world.world.get_mut::<Player>(entity).expect("player");
        player.faction.faction = faction;
        player
            .masteries
            .set_pvp_rank(mastery(&content, PVP_XP), RANK);
        player.masteries.set(mastery(&content, PVP_XP), POINTS);
        player
            .masteries
            .set(mastery(&content, AZOTH_SALT_CURRENCY), SALT_HELD);
        (world, entity)
    }

    fn mastery<'a>(content: &'a PlayerContent, id: &str) -> &'a nw_content::progression::Mastery {
        content.progression.categorical(id).expect("progression")
    }

    fn held(world: &SimWorld, entity: Entity, id: &str) -> u32 {
        let player = world.world.get::<Player>(entity).expect("player");
        player.masteries.balance(mastery(&world.content, id))
    }

    fn track(world: &SimWorld, entity: Entity) -> CarriedPvpTrack {
        let player = world.world.get::<Player>(entity).expect("player");
        player.pvp_track.carried(player.masteries.pvp_rank())
    }

    fn take(world: &mut SimWorld, entity: Entity, slot: u8, cost: u32) {
        let crc = lowercase_crc32(&track(world, entity).rewards[usize::from(slot)].reward);
        world.take_track_reward(entity, slot, crc, cost);
    }

    #[test]
    fn stages_take_and_rank_up_as_retail() {
        let (mut world, entity) = world_of(FACTION);
        for _ in 0..STAGES + 1 {
            world.tick_pvp_track();
        }
        let drawn = track(&world, entity);
        let stages: Vec<u8> = drawn.rewards.iter().map(|reward| reward.stage).collect();
        assert_eq!(stages, [1, 1, 1, 2, 2, 2, 3, 3, 3]);

        take(&mut world, entity, 0, COST - 1);
        assert!(track(&world, entity).selected.is_empty(), "another cost");
        take(&mut world, entity, 0, COST);
        assert_eq!(track(&world, entity).selected, [0]);
        assert_eq!(held(&world, entity, AZOTH_SALT_CURRENCY), SALT_HELD - COST);
        take(&mut world, entity, 1, COST);
        assert_eq!(track(&world, entity).selected, [0], "one of a stage");
        take(&mut world, entity, 6, COST);
        assert_eq!(track(&world, entity).selected, [0], "too little salt");
        assert_eq!(world.take_store_grants().len(), 1);

        // stages 2 and 3 are not taken: 750 of rank 158 and two skip salts
        world.pvp_rank_up(entity);
        let after = track(&world, entity);
        assert_eq!(after.rank, RANK + 1);
        assert!(after.rewards.is_empty() && after.selected.is_empty());
        assert_eq!(held(&world, entity, PVP_XP), POINTS_LEFT);
        assert_eq!(
            held(&world, entity, AZOTH_SALT_CURRENCY),
            SALT_HELD - COST + SALT_PAID
        );
        world.pvp_rank_up(entity);
        assert_eq!(
            track(&world, entity).rank,
            RANK + 1,
            "the track is not full"
        );
    }

    #[test]
    fn a_player_of_no_faction_has_no_track() {
        let (mut world, entity) = world_of(0);
        world.tick_pvp_track();
        assert!(track(&world, entity).rewards.is_empty());
    }
}
