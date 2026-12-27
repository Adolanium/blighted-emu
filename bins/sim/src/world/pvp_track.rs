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
//! - A reward with a `Quantity` gives one item in that number (`LB_PerkCharmDust`, 3: eleven
//!   draws, each one item in a stack of 3).
//! - The track's rolls give the items of the loot buckets tagged `equipped` (`LB_InfixOnlyItems`
//!   draws three items, `LB_BasicWeaponRolledTagged` one, a spear for a character with no spear
//!   worn in any of its captures). What more the tag means is Unknown: no client function, script
//!   or text reads it, so every item with the tag is open to the roll.
//! - A rank up takes the rank's `MaximumInfluence` of points (10,911 became 911), empties both
//!   lists and pays the salt of the new rank plus the skip salt of each stage with no reward
//!   taken, under the player's salt multiplier (1,050 became 1,155 at 1.1; 1,350 stayed at 1.0).
//!
//! **Our choice**: a take of a reward with an entitlement takes its salt when the global database
//! has saved the entitlement, so a failed save costs nothing.

use std::collections::BTreeSet;

use nw_bus::{CarriedPvpTrack, CarriedTrackItem, CarriedTrackReward};
use nw_content::factions::faction_name;
use nw_content::loot::LootContext;
use nw_content::pvp_track::{REWARDS_PER_STAGE, RewardGrant};
use nw_content::starter::StarterKits;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::BundleMember;
use nw_messages::items::{ItemRecord, SYNC_MOVED};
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
/// The bucket tag that the track's rolls hold (module note).
const EQUIPPED_TAG: &str = "equipped";

/// One drawn reward and its record on the wire.
#[derive(Debug, Clone, PartialEq)]
struct Offer {
    saved: CarriedTrackReward,
    wire: RolledReward,
}

/// What a take costs, and the slot it takes.
#[derive(Debug, Clone, PartialEq)]
struct Charge {
    slot: u8,
    currency: String,
    cost: u32,
}

/// A take that waits for the global database to save its entitlement.
#[derive(Debug, Clone, PartialEq)]
struct PendingTake {
    entitlement: String,
    charge: Charge,
    /// The game event of the reward and its umbral shards.
    event: Option<(String, u64)>,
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
    pending: Vec<PendingTake>,
    /// The stored track did not read: nothing is drawn or saved over it.
    unread: bool,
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
    /// Its client has lists up to `version`.
    pub(super) fn arrive(
        carried: &CarriedPvpTrack,
        kits: &StarterKits,
        character: Uuid,
        version: u64,
    ) -> Self {
        Self {
            offers: carried
                .rewards
                .iter()
                .enumerate()
                .map(|(slot, saved)| offer(saved.clone(), kits, (character, slot), 0))
                .collect(),
            selected: carried.selected.clone(),
            sent: None,
            version,
            pending: Vec::new(),
            unread: carried.unread,
        }
    }

    /// The version of the newest list its client has, for a handoff.
    pub(super) const fn list_version(&self) -> u64 {
        self.version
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
            unread: self.unread,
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

    /// Whether a reward of stage `stage` (from 1) is taken or its take waits.
    fn stage_taken(&self, stage: u8) -> bool {
        self.selected
            .iter()
            .chain(self.pending.iter().map(|take| &take.charge.slot))
            .any(|slot| {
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
                if player.pvp_track.unread {
                    return None;
                }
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
    /// each reward that shows one (`RollOnPresent`). A reward that gives nothing, or an
    /// entitlement the account holds, is passed over.
    fn draw_pvp_stage(&mut self, entity: Entity, number: u64, stage: usize) {
        let content = Arc::clone(&self.content);
        let Some(player) = self.world.get::<Player>(entity) else {
            return;
        };
        let character = player.character;
        let held: BTreeSet<String> = player
            .entitlements
            .iter()
            .chain(
                player
                    .pvp_track
                    .pending
                    .iter()
                    .map(|take| &take.entitlement),
            )
            .cloned()
            .collect();
        let taken: Vec<&str> = player.pvp_track.taken().collect();
        let dice = &mut self.dice;
        let order = content
            .pvp_track
            .draw_order(stage, &taken, &mut |below| dice.below(below));
        let number_of_stage = u8::try_from(stage + 1).unwrap_or(u8::MAX);
        let mut rolled: Vec<CarriedTrackReward> = Vec::with_capacity(REWARDS_PER_STAGE);
        for reward in order {
            if rolled.len() == REWARDS_PER_STAGE {
                break;
            }
            let item = match &reward.grant {
                RewardGrant::Item {
                    item,
                    quantity,
                    rolled_on_present,
                } => {
                    let Some(given) = self.roll_track_item(number, item, *quantity) else {
                        continue;
                    };
                    rolled_on_present.then_some(given)
                }
                RewardGrant::Event {
                    entitlement: Some(entitlement),
                    ..
                }
                | RewardGrant::Entitlement(entitlement)
                    if held.contains(entitlement) =>
                {
                    continue;
                }
                RewardGrant::Event { .. } | RewardGrant::Entitlement(_) => None,
            };
            rolled.push(CarriedTrackReward {
                reward: reward.id.clone(),
                stage: number_of_stage,
                item,
            });
        }
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            for saved in rolled {
                let slot = player.pvp_track.offers.len();
                let drawn = offer(saved, &content.kits, (character, slot), 1);
                player.pvp_track.offers.push(drawn);
            }
        }
    }

    /// The item that the `Item` cell `cell` gives player `number`, in `quantity` of what one
    /// roll drops and with the gear score of its loot table entry; `None` when it drops no item
    /// with a master row.
    fn roll_track_item(
        &mut self,
        number: u64,
        cell: &str,
        quantity: u32,
    ) -> Option<CarriedTrackItem> {
        let content = Arc::clone(&self.content);
        let reached = self.reached_loot_limits(number);
        let tags = [EQUIPPED_TAG.to_owned()];
        let context = LootContext {
            tags: &tags,
            ..self.loot_context(number, None, &reached)
        };
        let dice = &mut self.dice;
        let rolled = content
            .loot
            .roll_cell(cell, context, &mut |below| dice.below(below));
        let hints = rolled.gear_scores.clone();
        let (item, count) = self.limit_loot(number, rolled).into_iter().next()?;
        content.kits.item(&item)?;
        let (entries, values) = self.roll_drops(number, None, vec![(item, 1)], &hints);
        let ((item, _), values) = entries.into_iter().zip(values).next()?;
        Some(CarriedTrackItem {
            item,
            quantity: count.saturating_mul(quantity),
            values,
        })
    }

    /// Player `entity` takes the reward in slot `slot` (4932, the reward's CRC-32 `reward_crc`
    /// and its cost `cost`): the cost in its currency goes and the reward comes. A slot that does
    /// not hold that reward at that cost, a stage it took from, a balance below the cost, or a
    /// reward that would give nothing is refused and costs nothing.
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
            let waiting: u32 = player
                .pvp_track
                .pending
                .iter()
                .filter(|take| take.charge.currency == reward.currency)
                .map(|take| take.charge.cost)
                .sum();
            let free = player.masteries.balance(currency).saturating_sub(waiting);
            let charge = Charge {
                slot,
                currency: reward.currency.clone(),
                cost,
            };
            (reward.cost == cost && free >= cost).then(|| {
                let item = offer.saved.item.clone();
                (item, reward.grant.clone(), charge)
            })
        });
        let given = taken.is_some_and(|(rolled, grant, charge)| {
            self.give_track_reward(entity, number, rolled, grant, charge)
        });
        if !given {
            count_call(TAKE_CALL, false);
            tracing::info!(
                player = number,
                slot,
                reward_crc,
                cost,
                "reward track take refused"
            );
        }
    }

    /// Gives player `entity` (`number`) the reward of `grant`, whose item `rolled` was rolled at
    /// its draw, for `charge`; `false` when it would give nothing.
    fn give_track_reward(
        &mut self,
        entity: Entity,
        number: u64,
        rolled: Option<CarriedTrackItem>,
        grant: RewardGrant,
        charge: Charge,
    ) -> bool {
        match grant {
            RewardGrant::Item { item, quantity, .. } => {
                let Some(given) = rolled.or_else(|| self.roll_track_item(number, &item, quantity))
                else {
                    return false;
                };
                if self.content.kits.item(&given.item).is_none() {
                    return false;
                }
                self.charge_track_take(entity, &charge);
                let listed = ((given.item, given.quantity), given.values);
                let reason = (SYNC_MOVED, ItemReason::GameEvent);
                self.give_drops(number, vec![listed], reason, self.last_now_ms);
                true
            }
            RewardGrant::Event {
                event,
                umbral,
                entitlement: None,
            } => {
                self.charge_track_take(entity, &charge);
                self.give_track_event(number, &event, umbral);
                true
            }
            RewardGrant::Event {
                event,
                umbral,
                entitlement: Some(entitlement),
            } => self.wait_for_entitlement(
                entity,
                PendingTake {
                    entitlement,
                    charge,
                    event: Some((event, umbral)),
                },
            ),
            RewardGrant::Entitlement(entitlement) => self.wait_for_entitlement(
                entity,
                PendingTake {
                    entitlement,
                    charge,
                    event: None,
                },
            ),
        }
    }

    /// Asks for the entitlement of `take` for player `entity`; `false` when its account holds it
    /// or a take already waits for it.
    fn wait_for_entitlement(&mut self, entity: Entity, take: PendingTake) -> bool {
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return false;
        };
        let waits = player
            .pvp_track
            .pending
            .iter()
            .any(|pending| pending.entitlement == take.entitlement);
        if waits || player.entitlements.contains(&take.entitlement) {
            return false;
        }
        let (number, entitlement) = (player.number, take.entitlement.clone());
        player.pvp_track.pending.push(take);
        self.grant_reward_entitlement(number, entitlement);
        true
    }

    /// The global database answered for `entitlement` of player `number`: when the account got
    /// it now (`bought`), the take that waits for it is paid and done; else it is dropped.
    pub(super) fn settle_track_take(&mut self, number: u64, entitlement: &str, bought: bool) {
        let Some(entity) = self.player_by_number(number) else {
            return;
        };
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let waiting = &mut player.pvp_track.pending;
        let Some(at) = waiting
            .iter()
            .position(|take| take.entitlement == entitlement)
        else {
            return;
        };
        let take = waiting.remove(at);
        if !bought {
            count_call(TAKE_CALL, false);
            tracing::info!(player = number, entitlement, "reward track take not paid");
            return;
        }
        self.charge_track_take(entity, &take.charge);
        if let Some((event, umbral)) = take.event {
            self.give_track_event(number, &event, umbral);
        }
    }

    /// Player `entity` pays `charge` and its slot is taken.
    fn charge_track_take(&mut self, entity: Entity, charge: &Charge) {
        let content = Arc::clone(&self.content);
        let Some(currency) = content.progression.categorical(&charge.currency) else {
            return;
        };
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        let left = player
            .masteries
            .balance(currency)
            .saturating_sub(charge.cost);
        player.masteries.set_balance(currency, left);
        player.pvp_track.selected.push(charge.slot);
        count_call(TAKE_CALL, true);
        tracing::info!(
            player = player.number,
            slot = charge.slot,
            cost = charge.cost,
            "reward track reward taken"
        );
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
        let idle = player.pvp_track.pending.is_empty() && !player.pvp_track.unread;
        let mastery = content.progression.categorical(PVP_XP).filter(|_| idle);
        let ready = mastery.and_then(|mastery| {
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
    use nw_db::{AccountEntitlement, DbError, Purchase, Wallet};
    use nw_messages::items::FIRST_VERSION;

    use super::*;
    use crate::player_content::PlayerContent;
    use crate::world::gear::tests::{POTION, kits};
    use crate::world::store_purchase::GrantAnswer;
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
            unread: false,
        }
    }

    #[test]
    fn a_loaded_track_goes_whole_in_the_retail_bytes() {
        let kits = StarterKits::default();
        let before = FIRST_VERSION_SENT - 1;
        let mut track = PvpTrack::arrive(&carried(&FIRST_REWARDS), &kits, Uuid::nil(), before);
        assert_eq!(track.member().map(body).as_deref(), Some(FIRST));
        assert!(track.member().is_none(), "nothing new");
        assert_eq!(track.list_version(), FIRST_VERSION_SENT);
    }

    #[test]
    fn a_rank_up_empties_both_lists_in_the_retail_bytes() {
        let kits = StarterKits::default();
        let mut track =
            PvpTrack::arrive(&carried(&FIRST_REWARDS), &kits, Uuid::nil(), FIRST_VERSION);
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

    /// The global database answers each waiting request: the account got the entitlement, or the
    /// write failed.
    fn answer(world: &mut SimWorld, saved: bool) {
        for grant in world.take_store_grants() {
            let wallet = Wallet {
                marks: 0,
                updated_at_ms: 0,
            };
            let answer = if saved {
                let held = AccountEntitlement {
                    entitlement: String::new(),
                    instance: Uuid::nil(),
                    granted_at_ms: 0,
                };
                Ok(Purchase::Bought { held, wallet })
            } else {
                Err(DbError::NoSuchCharacter)
            };
            world.store_answered(&grant, GrantAnswer::Reward(answer));
        }
    }

    #[test]
    fn an_item_reward_comes_as_one_stack_and_an_unknown_item_is_not_drawn() {
        const QUANTITY: u32 = 3;
        let (mut world, entity) = world_of(FACTION);
        let reward = |id: &str, item: &str| TrackReward {
            id: id.to_owned(),
            currency: AZOTH_SALT_CURRENCY.to_owned(),
            cost: COST,
            grant: RewardGrant::Item {
                item: item.to_owned(),
                quantity: QUANTITY,
                rolled_on_present: true,
            },
        };
        let entry = |id: &str| PoolEntry {
            reward: id.to_owned(),
            weight: 1,
            once: true,
            kind: None,
        };
        let pool = vec![entry("none"), entry("potion")];
        let content = Arc::make_mut(&mut world.content);
        content.kits = kits();
        content.pvp_track = PvpTrackCatalog::build(
            [(
                RANK,
                PvpRank {
                    stage_points: [2_000, 5_000, 10_000],
                    ..PvpRank::default()
                },
            )],
            [reward("none", "made_up_item"), reward("potion", POTION)],
            [pool, Vec::new(), Vec::new()],
        );
        world.tick_pvp_track();
        let drawn = track(&world, entity).rewards;
        assert_eq!(drawn.len(), 1);
        let item = drawn[0].item.as_ref().expect("rolled item");
        assert_eq!((item.item.as_str(), item.quantity), (POTION, QUANTITY));
        take(&mut world, entity, 0, COST);
        assert_eq!(held(&world, entity, AZOTH_SALT_CURRENCY), SALT_HELD - COST);
    }

    #[test]
    fn a_skin_that_does_not_save_costs_no_salt() {
        let (mut world, entity) = world_of(FACTION);
        world.tick_pvp_track();
        take(&mut world, entity, 0, COST);
        assert_eq!(held(&world, entity, AZOTH_SALT_CURRENCY), SALT_HELD);
        answer(&mut world, false);
        assert!(track(&world, entity).selected.is_empty());
        assert_eq!(held(&world, entity, AZOTH_SALT_CURRENCY), SALT_HELD);
    }

    #[test]
    fn a_held_entitlement_is_not_drawn() {
        let (mut world, entity) = world_of(FACTION);
        let mut player = world.world.get_mut::<Player>(entity).expect("player");
        player
            .entitlements
            .extend((0..6).map(|number| format!("made_up_{number}")));
        world.tick_pvp_track();
        let mut drawn: Vec<String> = track(&world, entity)
            .rewards
            .into_iter()
            .map(|reward| reward.reward)
            .collect();
        drawn.sort();
        assert_eq!(drawn, ["made_up_6", "made_up_7", "made_up_8"]);
    }

    #[test]
    fn a_track_that_did_not_read_is_left_alone() {
        let (mut world, entity) = world_of(FACTION);
        let kits = StarterKits::default();
        let unread = CarriedPvpTrack {
            unread: true,
            ..CarriedPvpTrack::default()
        };
        let mut player = world.world.get_mut::<Player>(entity).expect("player");
        player.pvp_track = PvpTrack::arrive(&unread, &kits, Uuid::nil(), FIRST_VERSION);
        world.tick_pvp_track();
        world.pvp_rank_up(entity);
        let after = track(&world, entity);
        assert!(after.unread && after.rewards.is_empty());
        assert_eq!(held(&world, entity, PVP_XP), POINTS);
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
        answer(&mut world, true);
        assert_eq!(track(&world, entity).selected, [0]);
        assert_eq!(held(&world, entity, AZOTH_SALT_CURRENCY), SALT_HELD - COST);
        take(&mut world, entity, 1, COST);
        assert_eq!(track(&world, entity).selected, [0], "one of a stage");
        take(&mut world, entity, 6, COST);
        assert_eq!(track(&world, entity).selected, [0], "too little salt");
        assert!(
            world.take_store_grants().is_empty(),
            "a refused take asks nothing"
        );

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
