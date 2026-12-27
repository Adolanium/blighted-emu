// SPDX-License-Identifier: AGPL-3.0-or-later
//! The passive abilities that combat events fire on players ([`nw_content::passive_abilities`]):
//! a player's hit on a mob (`OnHit`, `OnCrit`, `OnKill`; on a mob whose block stops it,
//! `OnBlockedHit`, and `OnTargetBlockBreak` when it breaks the mob's guard), a mob's hit on a
//! player (`OnHitTaken`; `OnCritTaken` too for a crit of another player), its block
//! (`OnBlockedHitTaken`), its guard break (`OnBlockBreak`) and a hit that its dodge's
//! invulnerable time took (`OnHitTakenWhileInvulnerable`); and the player's own events with no
//! other side: a consumable's use (`OnUsedConsumable`), a weapon swap (`OnWeaponSwap`) and the
//! end of a gather with its harvest (`OnGatheringComplete`).
//!
//! A player holds the abilities of its mastery points, worn perks and attribute thresholds
//! ([`super::abilities::held_abilities`]), and the helpers of those
//! ([`nw_content::passive_abilities::PassiveAbility::helps`]). An event fires each held ability whose trigger it
//! is, whose required abilities the player also holds, whose `ActivationCooldown` ran out and
//! whose conditions the event meets.
//!
//! Two passes, both **Inferred** (no retail capture of a passive): before the hit lands, the
//! fired abilities' hit changes (`BaseDamage`, `BaseDamageReduction`, `CritChance`,
//! `CritDamage`) change it, with the state before the hit; after it lands, the fired abilities'
//! other effects run with the state after it, and their cooldowns start. A stackable ability
//! counts each held copy up to its `IsStackableMax`: its numbers grow with the copies, and with
//! what its row's scale names ([`Scale`]). A row that asks for a number of hits counts them here
//! ([`PlayWindows`]).
//!
//! The rows with no event stand while their conditions hold: [`super::standing`].
//!
//! The other side of an event is a mob or, in PvP, a player of this sim: its view, its status
//! effects and its distance are read the same way, and an ability's effect on the other side
//! goes on that player; a friend's takes the heals of its giver's weapon, as a spell's do
//! ([`SimWorld::spell_heal_base`]).
//!
//! A mob holds the abilities that its status effects equip (`EquipAbility`): a player's hit
//! on it fires those of `OnHitTaken` ([`SimWorld::run_mob_hit_taken`]), and so does the bite of a
//! vampire on a meatbag ([`SimWorld::run_mob_hit_by_mob`]). Its own landed hit, its
//! first target and its death fire the [`nw_content::passive_abilities::MOB_EVENT_ABILITIES`] only
//! ([`SimWorld::run_mob_hit`], [`SimWorld::run_mob_events`]).
//!
//! Not run: the other passives of the mobs' own tables (`AIAbilityTable`), a knockback of a player
//! (Unknown), and a hit on a mob of another sim gives no effect to that mob, as a mob's hit on a
//! player of another sim gives that player none.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use bevy_ecs::entity::Entity;
use nw_content::passive_abilities::{
    AppliedHit, Condition, CooldownScope, Effect, EffectMatch, HitRule, PassiveAbilities,
    PassiveAbility, Scale, Side, Trigger, Vital, runs_on_mob_events,
};
use nw_content::status_effects::{RowKey, StatusEffectRules};
use nw_formats::mannequin::CastKind;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::items::FIRST_VERSION;
use nw_messages::{AbilityState, AdjustFxScriptsMsg, PairVersions, ServerMessage};
use nw_sim_core::{EquipLoad, Position};

use super::abilities::{HeldAbility, PLAIN_ABILITY, held_abilities};
use super::attack::Vitals;
use super::gear::Gear;
use super::script_facts::held_status_effects;
use super::script_step::tree_of;
use super::status_effects::{Application, CastOf, StatusEffects, VitalsTick};
use super::{Body, Player, SimWorld};
use crate::mobs::spawn_index;
use crate::player_content::PlayerContent;

/// The vitals category of every player (`VitalsCategories` of `Player`), lowercase.
const PLAYER_CATEGORY: &str = "player";
/// Milliseconds per second.
const MS_PER_SECOND: f64 = 1_000.0;
/// How long a heal's cast is kept to tell its first heal of a target from the next ones: longer
/// than any heal area or heal effect of the players' spells lasts.
const CAST_KEPT_MS: u64 = 120_000;
/// An `ExcludeFromGameModes` entry that names every mutated instance.
const MUTATION_MODE: &str = "Mutation";
/// The other side of an event that has none (a consumable's use, a weapon swap): no player or
/// mob has this number (the world's entity sequence starts at 1, `nw_db::next_entity_number`),
/// so the other side's conditions do not hold and its effects go nowhere.
pub(super) const NO_OTHER: u64 = 0;
/// The markers of a script that rows ask for (`MySequenceMarker`, `TargetSequenceMarker`).
const BLOCK_EARLY_MARKER: &str = "sqmkrBlockEarly";
const KNOCKED_DOWN_MARKER: &str = "sqmkrIsKnockedDown";
/// The collision filter of a damageable structure (`TargetCollisionFilters`).
const STRUCTURE_FILTER: &str = "Structure";

/// One side of a combat event, as the engine reads it.
#[derive(Debug, Clone)]
pub(super) struct SideView {
    /// Its entity number.
    pub(super) number: u64,
    /// Its health as a share of its max.
    pub(super) health: f64,
    /// Its stamina as a share of its max; `None` for a mob.
    pub(super) stamina: Option<f64>,
    /// Its mana as a share of its max; `None` for a mob.
    pub(super) mana: Option<f64>,
    /// Its vitals categories, lowercase.
    pub(super) categories: Vec<String>,
    /// Its grit is on.
    pub(super) grit: bool,
    /// The markers its script has on; a mob runs no script.
    pub(super) markers: Vec<&'static str>,
    /// It is a structure with a hit box.
    pub(super) structure: bool,
}

/// What the holder of an ability holds in its hands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct HolderArms {
    /// The stance tags of its weapon.
    pub(super) weapon_tags: Vec<String>,
    /// The item classes of the item in its off hand.
    pub(super) off_hand: Vec<String>,
    /// The shots loaded in its weapon; `None` for one that loads none.
    pub(super) loaded: Option<u8>,
    /// Every mapped ability of its weapon is on its cooldown.
    pub(super) on_cooldown: bool,
}

/// One combat event, as the engine reads it.
#[derive(Debug, Clone)]
pub(super) struct PassiveEvent<'a> {
    /// The triggers it is.
    pub(super) triggers: &'a [Trigger],
    /// The hit's damage row.
    pub(super) row: Option<RowKey>,
    /// The hit dealt damage (`RequireReaction`).
    pub(super) dealt: bool,
    /// The distance between the two sides.
    pub(super) distance_m: f32,
    /// The ability's holder.
    pub(super) holder: SideView,
    /// The other side; `None` for a mob of another sim (its conditions do not hold).
    pub(super) other: Option<SideView>,
    /// What the holder holds in its hands.
    pub(super) arms: &'a HolderArms,
    /// How many characters stand in the crowd volumes of each of its abilities, by lowercase id
    /// ([`super::standing`]).
    pub(super) crowds: Option<&'a HashMap<String, u32>>,
    /// The holder's equip load.
    pub(super) equip_load: Option<EquipLoad>,
    /// The game mode of this sim's instance; `None` in the open world.
    pub(super) game_mode: Option<&'a str>,
    /// This sim's instance is mutated.
    pub(super) mutated: bool,
    /// The holder is in combat.
    pub(super) in_combat: bool,
    /// The fragments the holder plays; `None` for a mob, which runs no compiled script.
    pub(super) plays: Option<&'a PlayWindows>,
    /// The script conditions that hold for the holder
    /// ([`super::script_step::PlayerScript::conditions`]); `None` for a mob.
    pub(super) script: Option<&'a BTreeSet<u32>>,
    /// What the event applied or used.
    pub(super) cause: EventCause,
}

/// The other side of an event of a mob.
#[derive(Debug, Clone, Copy, PartialEq)]
enum MobEventSide {
    /// A player.
    Player(Entity),
    /// Another mob, by number.
    Mob(u64),
}

/// What an event applied or used, for the rows that name it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct EventCause {
    /// The status effect applied to the holder (`OnStatusEffectApplied`), by CRC-32 of the
    /// lowercase id ([`Condition::BeingApplied`]).
    pub(super) applied: Option<u32>,
    /// The ability the holder used or ended (`AbilityTrigger`), by CRC-32 of the lowercase id
    /// ([`Condition::Performed`]).
    pub(super) performed: Option<u32>,
    /// The consumable item the holder used (`OnUsedConsumable`), by CRC-32 of the lowercase
    /// item id ([`Condition::UsedConsumable`], [`Condition::NotUsedConsumable`]).
    pub(super) consumable: Option<u32>,
    /// The fragment whose play ended, by CRC-32 of the lowercase name
    /// ([`Condition::PlayEnded`]).
    pub(super) ended: Option<u32>,
    /// Why the holder came off its mount, by CRC-32 of the lowercase name
    /// ([`Condition::Dismounted`]).
    pub(super) dismounted: Option<u32>,
    /// The trade skill of the holder's gather, by CRC-32 of the lowercase id
    /// ([`Condition::Gathered`]).
    pub(super) gathered: Option<u32>,
    /// The heal is the first of its cast on its target ([`Condition::FirstHealOfCast`]).
    pub(super) first_heal: bool,
}

impl EventCause {
    /// The use of consumable item `item`.
    pub(super) fn used(item: &str) -> Self {
        Self {
            consumable: Some(lowercase_crc32(item)),
            ..Self::default()
        }
    }
}

/// The hits a player counts for one ability ([`HitRule`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HitCount {
    hits: u8,
    /// Its ability fired at the newest of them.
    succeeded: bool,
    /// The target of the newest of them.
    target: u64,
    /// The body started another play after the newest of them.
    earlier: bool,
}

/// Since when a player plays a fragment of each `InSequence` list
/// ([`Condition::PlaysFor`]), and the hits it counts for its abilities. Observed
/// (`FUN_146935600`): the client keeps such a time from the
/// first layer that plays one to the end of the last, and `FUN_146880e60` takes the list's time
/// away once the ability of [`Trigger::PlayedLongEnough`] ran.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PlayWindows {
    /// Each open list, with the server time of its start; `None` once its ability ran.
    open: HashMap<Vec<u32>, Option<u64>>,
    /// The hits counted, by lowercase ability id.
    counts: BTreeMap<String, HitCount>,
    /// The counts its client has.
    sent: SentPairs,
}

/// A list of abilities (id) with a count of each, as the player's client has it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct SentPairs {
    pub(super) pairs: Vec<(u32, u8)>,
    /// The versions of the counts and of the ids.
    versions: [u64; 2],
}

impl SentPairs {
    /// The versions to send `now` with, `None` when the client has it. The client has nothing
    /// before its `first` card.
    pub(super) fn change(&mut self, now: &[(u32, u8)], first: bool) -> Option<PairVersions> {
        if first {
            self.pairs.clear();
        }
        if self.pairs == now {
            return None;
        }
        let next = |version: &mut u64| {
            *version = (*version + 1).max(FIRST_VERSION);
            *version
        };
        let ids = |pairs: &[(u32, u8)]| pairs.iter().map(|(id, _)| *id).collect::<Vec<_>>();
        let [counts_version, ids_version] = &mut self.versions;
        let versions = PairVersions {
            counts: next(counts_version),
            ids: (ids(&self.pairs) != ids(now)).then(|| next(ids_version)),
        };
        self.pairs = now.to_vec();
        Some(versions)
    }
}

impl PlayWindows {
    /// The player's layers play the fragments `playing` from `now_ms` on, for the lists of
    /// `book`.
    pub(super) fn play(&mut self, book: &PassiveAbilities, playing: &[u32], now_ms: u64) {
        let plays = |list: &[u32]| list.iter().any(|fragment| playing.contains(fragment));
        self.open.retain(|list, _| plays(list));
        for list in book.play_conditions().filter(|list| plays(list)) {
            if !self.open.contains_key(list) {
                self.open.insert(list.to_vec(), Some(now_ms));
            }
        }
    }

    /// The body of the holder of the abilities `held` starts a play, which ends counts.
    pub(super) fn play_starts(&mut self, held: &[&PassiveAbility]) {
        self.keep_counts(held, |ability| !ability.count_ends_with_play());
        for count in self.counts.values_mut() {
            count.earlier = true;
        }
    }

    /// The player holds the abilities `held`: no other has a count. Observed (`FUN_146867360`,
    /// `FUN_14690c180`): an ability that goes, as with a weapon swap, loses its count.
    pub(super) fn holds(&mut self, held: &[&PassiveAbility]) {
        self.keep_counts(held, |_| true);
    }

    /// An attack with the damage row `row` (CRC-32 of its lowercase id) starts.
    pub(super) fn attack_starts(&mut self, book: &PassiveAbilities, row: u32) {
        self.counts.retain(|id, count| {
            let earlier = count.earlier.then_some(count.hits);
            book.get(id)
                .is_none_or(|ability| !ability.count_ends_with_attack(row, earlier))
        });
    }

    /// Keeps the counts of those of `held` that `keeps` picks.
    fn keep_counts(&mut self, held: &[&PassiveAbility], keeps: impl Fn(&PassiveAbility) -> bool) {
        self.counts.retain(|id, _| {
            held.iter()
                .any(|ability| ability.id.eq_ignore_ascii_case(id) && keeps(ability))
        });
    }

    /// `state` with the hit counts when they changed since the client got them, or all of them
    /// with its `first` card.
    pub(super) fn with_hit_change(
        &mut self,
        state: Option<AbilityState>,
        first: bool,
    ) -> Option<AbilityState> {
        let now: Vec<(u32, u8)> = self
            .counts
            .iter()
            .map(|(id, count)| (lowercase_crc32(id), count.hits))
            .collect();
        let Some(versions) = self.sent.change(&now, first) else {
            return state;
        };
        Some(state.unwrap_or_default().with_hits(versions, &now))
    }

    /// The hits counted for each ability, by the CRC-32 of its lowercase id: the script reads
    /// them.
    pub(super) fn hits_in_a_row(&self) -> BTreeMap<u32, u8> {
        self.counts
            .iter()
            .map(|(id, count)| (lowercase_crc32(id), count.hits))
            .collect()
    }

    /// The script starts the count of ability `ability` (CRC-32 of its lowercase id) again.
    pub(super) fn forget_hits(&mut self, ability: u32) {
        self.counts.retain(|id, _| lowercase_crc32(id) != ability);
    }

    /// The hits counted for `ability` so far.
    fn hits(&self, ability: &PassiveAbility) -> u8 {
        self.counts
            .get(&ability.id.to_lowercase())
            .map_or(0, |count| count.hits)
    }

    /// The count of `ability` with one more hit, on `target`: from 1 again after the hit it fired
    /// at, or on another target for a row of hits on one ([`HitRule`]).
    fn next_hit(&self, ability: &PassiveAbility, target: u64) -> HitCount {
        let goes_on = |count: &&HitCount| match ability.hit_rule() {
            Some(HitRule::Successful(_)) => !count.succeeded,
            Some(HitRule::InARow { restarts, .. }) => {
                count.target == target && !(restarts && count.succeeded)
            }
            Some(HitRule::Tracked(..)) | None => true,
        };
        let before = self
            .counts
            .get(&ability.id.to_lowercase())
            .filter(goes_on)
            .map_or(0, |count| count.hits);
        HitCount {
            hits: before
                .saturating_add(1)
                .min(ability.counted_hits.unwrap_or(u8::MAX)),
            succeeded: false,
            target,
            earlier: false,
        }
    }

    /// Whether a list is open.
    pub(super) fn any(&self) -> bool {
        !self.open.is_empty()
    }

    /// Whether one of `fragments` plays for `ms` at `now_ms`.
    fn plays_for(&self, fragments: &[u32], ms: u64, now_ms: u64) -> bool {
        self.open
            .get(fragments)
            .copied()
            .flatten()
            .is_some_and(|since| since + ms <= now_ms)
    }

    /// The lists of `ability` count no more in this play.
    fn spend(&mut self, ability: &PassiveAbility) {
        for condition in &ability.conditions {
            if let Condition::PlaysFor { fragments, .. } = condition
                && let Some(since) = self.open.get_mut(fragments)
            {
                *since = None;
            }
        }
    }
}

/// When each passive ability of a player or a mob may fire again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PassiveReady {
    /// Server time from which each ability (lowercase id) fires again.
    ready_ms: HashMap<String, u64>,
    /// The casts of the player that healed others lately, each with the target.
    healed: HashSet<(CastOf, u64)>,
    /// The mob has had a target since it was last without one.
    in_fight: bool,
}

impl PassiveReady {
    /// Whether the mob is in the fight that its `OnTargetSet` abilities ran for.
    pub(super) const fn in_fight(&self) -> bool {
        self.in_fight
    }

    pub(super) fn ready(&self, id: &str, now_ms: u64) -> bool {
        self.ready_ms
            .get(&id.to_lowercase())
            .is_none_or(|ready| *ready <= now_ms)
    }

    /// Notes a heal of `target` by `cast` at `now_ms`; whether it is the first of that cast.
    fn first_heal(&mut self, cast: CastOf, target: u64, now_ms: u64) -> bool {
        self.healed
            .retain(|(cast, _)| now_ms.saturating_sub(cast.at_ms) < CAST_KEPT_MS);
        self.healed.insert((cast, target))
    }

    pub(super) fn fired(&mut self, ability: &PassiveAbility, now_ms: u64) {
        if ability.cooldown_ms > 0 {
            self.ready_ms
                .insert(ability.id.to_lowercase(), now_ms + ability.cooldown_ms);
        }
    }
}

/// A fired ability and how its numbers grow.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Fired<'a> {
    pub(super) ability: &'a PassiveAbility,
    /// What its held copies make of its numbers ([`PassiveAbility::potency`]).
    pub(super) potency: f64,
    /// The multiple its [`Scale`] gives at the event.
    pub(super) scale: f64,
    /// The health of its holder at the event, as a share of its max.
    pub(super) health: f64,
}

impl Fired<'_> {
    /// The multiple of its numbers.
    pub(super) fn share(&self) -> f64 {
        self.potency * self.scale
    }

    /// potency of an effect it puts on: times the stacks it counts on the target. retail's void
    /// blade heal at 3 disintegrate stacks is one stack of potency 3
    fn applied_potency(&self) -> f64 {
        match self.ability.scale {
            Scale::Effects {
                side: Side::Other,
                stacks: true,
                ..
            } => self.share(),
            _ => self.potency,
        }
    }
}

/// Where a hit met its target: on the head or the leg (a ranged shot), from behind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct HitAim {
    pub(super) headshot: bool,
    pub(super) behind: bool,
    pub(super) legshot: bool,
}

impl HitAim {
    /// The passive triggers of a hit so aimed, besides `OnHit`.
    pub(super) fn triggers(self) -> impl Iterator<Item = Trigger> {
        [
            self.headshot.then_some(Trigger::HeadShot),
            self.behind.then_some(Trigger::HitBehind),
            self.legshot.then_some(Trigger::LegShot),
        ]
        .into_iter()
        .flatten()
    }
}

/// What the fired abilities change in a hit.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct HitMods {
    /// A share added to the holder's hit.
    pub(super) damage_share: f64,
    /// A share taken from a hit on the holder.
    pub(super) taken_share: f64,
    /// Added to the holder's crit chance.
    pub(super) crit_chance: f64,
    /// Added to the holder's crit multiplier.
    pub(super) crit_damage: f64,
    /// A share added to the holder's head shot.
    pub(super) headshot_share: f64,
    /// A share added to the holder's hit from behind.
    pub(super) behind_share: f64,
    /// A share of the target's armor the holder's hit passes by.
    pub(super) armor_penetration: f64,
    /// The same, of its head shot alone.
    pub(super) headshot_penetration: f64,
    /// The same, of its hit from behind alone.
    pub(super) behind_penetration: f64,
    /// The power level of the holder's hit instead of its row's.
    pub(super) power_level: Option<u32>,
    /// A share added to the stamina the holder's blocked hit takes from the guard.
    pub(super) block_stamina: f64,
    /// A share added to the threat of the holder's hit.
    pub(super) threat: f64,
    /// A share taken from the extra damage of a crit on the holder.
    pub(super) crit_taken: f64,
    /// A share taken from the stamina a blocked hit takes from the holder.
    pub(super) block_taken: f64,
    /// The damage row the holder's hit has instead.
    pub(super) row: Option<String>,
    /// The attack the holder's shot is instead.
    pub(super) attack: Option<String>,
    /// The effects the holder's hit puts on its target instead of its row's.
    pub(super) effects: Option<Vec<String>>,
}

impl HitMods {
    /// The changes of the hit-changing effects of `fired`.
    pub(super) fn of(fired: &[Fired<'_>]) -> Self {
        let mut mods = Self::default();
        for fired in fired {
            let copies = fired.share();
            for effect in &fired.ability.effects {
                match effect {
                    Effect::DamageShare(share) => mods.damage_share += share * copies,
                    Effect::TakenShare(share) => mods.taken_share += share * copies,
                    Effect::CritChance(chance) => mods.crit_chance += chance * copies,
                    Effect::CritDamage(damage) => mods.crit_damage += damage * copies,
                    Effect::HeadshotShare(share) => mods.headshot_share += share * copies,
                    Effect::BehindShare(share) => mods.behind_share += share * copies,
                    Effect::ArmorPenetration(share) => mods.armor_penetration += share * copies,
                    Effect::HeadshotArmorPenetration(share) => {
                        mods.headshot_penetration += share * copies;
                    }
                    Effect::BehindArmorPenetration(share) => {
                        mods.behind_penetration += share * copies;
                    }
                    Effect::PowerLevel(level) => mods.power_level = Some(*level),
                    Effect::BlockStamina(share) => mods.block_stamina += share * copies,
                    Effect::ThreatShare(share) => mods.threat += share * copies,
                    Effect::CritTakenShare(share) => mods.crit_taken += share * copies,
                    Effect::BlockTakenShare(share) => mods.block_taken += share * copies,
                    // Inferred: it grows evenly with the health lost.
                    Effect::Mitigation { full, empty } => {
                        mods.taken_share += (full + (empty - full) * (1.0 - fired.health)) * copies;
                    }
                    Effect::HitRow(row) => mods.row = Some(row.clone()),
                    Effect::ShotAttack(attack) => mods.attack = Some(attack.clone()),
                    Effect::HitEffects(effects) => mods.effects = Some(effects.clone()),
                    _ => {}
                }
            }
        }
        mods
    }

    /// The scale of the armor the holder's hit aimed as `aim` meets: the share its armor
    /// penetration leaves.
    pub(super) fn armor_scale(&self, aim: HitAim) -> f64 {
        let on = |holds: bool, share: f64| if holds { share } else { 0.0 };
        (1.0 - self.armor_penetration
            - on(aim.headshot, self.headshot_penetration)
            - on(aim.behind, self.behind_penetration))
        .max(0.0)
    }

    /// The scale of the stamina the holder's blocked hit takes from the guard.
    pub(super) fn block_stamina_scale(&self) -> f64 {
        1.0 + self.block_stamina
    }

    /// The multiple of the stamina a blocked hit takes from the holder.
    pub(super) fn block_taken_scale(&self) -> f64 {
        (1.0 - self.block_taken).max(0.0)
    }

    /// The multiple of the threat of the holder's hit.
    pub(super) fn threat_scale(&self) -> f64 {
        (1.0 + self.threat).max(0.0)
    }

    /// The crit multiplier `multiplier` of a hit on the holder, less the share of its extra
    /// damage the holder does not take.
    pub(super) fn crit_multiplier_taken(&self, multiplier: f64) -> f64 {
        1.0 + (multiplier - 1.0) * (1.0 - self.crit_taken).max(0.0)
    }

    /// The share these abilities add to the holder's hit aimed as `aim`: its head shot and
    /// from-behind shares count only on such a hit. It goes into the additive sum of the hit's
    /// modifiers ([`nw_sim_core::player_hit`]; Observed: retail's attribute threshold abilities
    /// and base damage perks add there, as a crit does).
    pub(super) fn dealt_share_for(&self, aim: HitAim) -> f64 {
        let headshot = if aim.headshot {
            self.headshot_share
        } else {
            0.0
        };
        let behind = if aim.behind { self.behind_share } else { 0.0 };
        self.damage_share + headshot + behind
    }

    /// The multiple of a hit on the holder.
    pub(super) fn taken_scale(&self) -> f64 {
        (1.0 - self.taken_share).max(0.0)
    }
}

/// The abilities a side holds, with their copies, by their numbers in the book
/// ([`PassiveAbilities::number`]).
struct HeldAbilities {
    /// Those it holds itself, in order.
    own: Vec<usize>,
    /// The potency of each copy of each, the helper abilities too, in the order of the numbers.
    copies: Vec<(usize, f64)>,
}

impl HeldAbilities {
    /// Those of `held` (a copy per entry) by `book`.
    fn of(book: &PassiveAbilities, held: &[HeldAbility<'_>]) -> Self {
        let mut copies: Vec<(usize, f64)> = held
            .iter()
            .filter_map(|(id, potency)| Some((book.number(id)?, *potency)))
            .collect();
        let mut own: Vec<usize> = copies.iter().map(|(number, _)| *number).collect();
        own.sort_unstable();
        own.dedup();
        // A helper ability comes with the ability it helps.
        let helpers: BTreeSet<usize> = own
            .iter()
            .flat_map(|number| book.helper_numbers(*number))
            .filter(|helper| own.binary_search(helper).is_err())
            .copied()
            .collect();
        copies.extend(helpers.into_iter().map(|helper| (helper, PLAIN_ABILITY)));
        copies.sort_by_key(|(number, _)| *number);
        Self { own, copies }
    }

    /// The abilities of `book` it holds with all they require, and what their copies make of
    /// their numbers.
    fn usable<'a>(
        &self,
        book: &'a PassiveAbilities,
    ) -> impl Iterator<Item = (&'a PassiveAbility, f64)> {
        self.copies
            .chunk_by(|(number, _), (next, _)| number == next)
            .filter(|copies| {
                book.required_numbers(copies[0].0)
                    .iter()
                    .all(|required| self.own.binary_search(required).is_ok())
            })
            .filter_map(|copies| {
                let potencies: Vec<f64> = copies.iter().map(|(_, potency)| *potency).collect();
                let ability = book.numbered_ability(copies[0].0)?;
                Some((ability, ability.potency(&potencies)))
            })
    }
}

/// The abilities of `held` (ids, a copy per entry) that `event` fires at `now_ms` by `book`,
/// with the effects of each side read from `effects` (holder, other) by `rules`.
pub(super) fn fired<'a>(
    book: &'a PassiveAbilities,
    held: &[HeldAbility<'_>],
    ready: &PassiveReady,
    event: &PassiveEvent<'_>,
    (rules, effects): (
        &StatusEffectRules,
        (Option<&StatusEffects>, Option<&StatusEffects>),
    ),
    now_ms: u64,
) -> Vec<Fired<'a>> {
    let judge = Judge {
        book,
        event,
        rules,
        effects,
        now_ms,
    };
    judge.fired(ready, &HeldAbilities::of(book, held))
}

/// As [`fired`], for the abilities that stand by themselves ([`PassiveAbility::standing`]) and
/// those with an effect that lasts ([`Effect::lasts`]: the client tests no event of them).
fn standing<'a>(
    book: &'a PassiveAbilities,
    held: &[HeldAbility<'_>],
    ready: &PassiveReady,
    event: &PassiveEvent<'_>,
    (rules, effects): (
        &StatusEffectRules,
        (Option<&StatusEffects>, Option<&StatusEffects>),
    ),
    now_ms: u64,
) -> Vec<Fired<'a>> {
    let judge = Judge {
        book,
        event,
        rules,
        effects,
        now_ms,
    };
    let toward = event.other.is_some();
    judge.picked(
        ready,
        &HeldAbilities::of(book, held),
        |ability| ability.standing || ability.effects.iter().any(Effect::lasts),
        |ability, condition| ability.lasts_by(condition, toward),
    )
}

/// As [`fired`], for the abilities of an `AfterSequence` whose other conditions hold.
pub(super) fn after_play<'a>(
    book: &'a PassiveAbilities,
    held: &[HeldAbility<'_>],
    ready: &PassiveReady,
    event: &PassiveEvent<'_>,
    (rules, effects): (
        &StatusEffectRules,
        (Option<&StatusEffects>, Option<&StatusEffects>),
    ),
    now_ms: u64,
) -> Vec<Fired<'a>> {
    let judge = Judge {
        book,
        event,
        rules,
        effects,
        now_ms,
    };
    judge.picked(
        ready,
        &HeldAbilities::of(book, held),
        |ability| ability.fired_by(Trigger::AfterSequence),
        |_, condition| !matches!(condition, Condition::PlayEnded(_)),
    )
}

/// What decides whether an event meets the conditions of an ability of `book`.
struct Judge<'a, 'e> {
    book: &'a PassiveAbilities,
    event: &'e PassiveEvent<'e>,
    rules: &'e StatusEffectRules,
    /// The status effects of the holder and of the other side.
    effects: (Option<&'e StatusEffects>, Option<&'e StatusEffects>),
    now_ms: u64,
}

impl<'a> Judge<'a, '_> {
    /// The abilities of `held` that the event fires.
    fn fired(&self, ready: &PassiveReady, held: &HeldAbilities) -> Vec<Fired<'a>> {
        self.picked(
            ready,
            held,
            |ability| {
                self.event
                    .triggers
                    .iter()
                    .any(|trigger| ability.fired_by(*trigger))
            },
            PassiveAbility::runs_by,
        )
    }

    /// The abilities of `held` that `pick` picks, are ready and whose conditions that `asks` asks
    /// of them hold.
    fn picked(
        &self,
        ready: &PassiveReady,
        held: &HeldAbilities,
        pick: impl Fn(&PassiveAbility) -> bool,
        asks: impl Fn(&PassiveAbility, &Condition) -> bool,
    ) -> Vec<Fired<'a>> {
        held.usable(self.book)
            .filter(|(ability, _)| {
                ability.fires() && pick(ability) && ready.ready(&ability.id, self.now_ms)
            })
            .filter_map(|(ability, potency)| {
                let hits = self.hits(ability);
                ability
                    .conditions
                    .iter()
                    .filter(|condition| asks(ability, condition))
                    .all(|condition| self.holds(ability, condition, hits))
                    .then(|| Fired {
                        ability,
                        potency,
                        scale: self.scale(ability, hits),
                        health: self.event.holder.health,
                    })
            })
            .collect()
    }

    /// The number of the other side.
    fn target(&self) -> u64 {
        self.event
            .other
            .as_ref()
            .map_or(NO_OTHER, |other| other.number)
    }

    /// Whether the event is a hit that counts for `ability`.
    fn counts(&self, ability: &PassiveAbility) -> bool {
        ability.counts(self.event.triggers)
            && ability
                .count_conditions()
                .all(|condition| self.holds(ability, condition, 0))
    }

    /// The hits counted for `ability`, the event's own too.
    fn hits(&self, ability: &PassiveAbility) -> u8 {
        self.event.plays.map_or(0, |plays| {
            if self.counts(ability) {
                plays.next_hit(ability, self.target()).hits
            } else {
                plays.hits(ability)
            }
        })
    }

    /// The hit counts of the holder of `held` after the event, which fired `fired`. Observed
    /// (`FUN_1467a2a80`, `FUN_1467a6760`): a hit that meets not every condition of its row ends
    /// its count, for a row that tracks hits only with `OnHit` (`FUN_1468804a0`). Retail kept the
    /// count of `GlobalPerk_Ability_Hatchet_RagingTorrent` through 7 attacks that hit nothing, and
    /// none through an attack that hit.
    fn counted(&self, held: &HeldAbilities, fired: &[Fired<'_>]) -> BTreeMap<String, HitCount> {
        let Some(plays) = self.event.plays else {
            return BTreeMap::new();
        };
        held.usable(self.book)
            .filter(|(ability, _)| ability.counted_hits.is_some())
            .filter_map(|(ability, _)| {
                let id = ability.id.to_lowercase();
                let kept = plays.counts.get(&id).copied();
                let count = if !ability.counts(self.event.triggers) {
                    kept
                } else if self.counts(ability) {
                    let succeeded = fired.iter().any(|fired| fired.ability.id == ability.id);
                    Some(HitCount {
                        succeeded,
                        ..plays.next_hit(ability, self.target())
                    })
                } else if matches!(ability.hit_rule(), Some(HitRule::Tracked(..)) | None)
                    && (ability.standing || !ability.fired_by(Trigger::Hit))
                {
                    kept
                } else {
                    None
                };
                let ends_with_target = matches!(
                    ability.hit_rule(),
                    Some(HitRule::InARow {
                        outlives_target: false,
                        ..
                    })
                );
                let killed = self.event.triggers.contains(&Trigger::Kill);
                Some((id, count.filter(|_| !(killed && ends_with_target))?))
            })
            .collect()
    }

    /// The characters in the crowd volumes of `ability`.
    fn crowd(&self, ability: &PassiveAbility) -> u32 {
        self.event
            .crowds
            .and_then(|crowds| crowds.get(&ability.id.to_lowercase()))
            .copied()
            .unwrap_or_default()
    }

    /// The multiple of the numbers of `ability` with `hits` hits counted (Observed for a crowd:
    /// `FUN_1467ead40`).
    fn scale(&self, ability: &PassiveAbility, hits: u8) -> f64 {
        let at_most =
            |count: u32, max: Option<u32>| f64::from(max.map_or(count, |max| count.min(max)));
        match &ability.scale {
            Scale::One => 1.0,
            Scale::Crowd { max } => at_most(self.crowd(ability).max(1), *max),
            Scale::Effects {
                side,
                matched,
                stacks,
                max,
            } => {
                let (_, effects) = self.side(*side);
                let count = effects.map_or(0, |effects| {
                    if *stacks {
                        effects.stacks_of(self.rules, matched, None)
                    } else {
                        effects.count_of(self.rules, matched)
                    }
                });
                at_most(count, *max)
            }
            Scale::HitsInARow { first, max } => {
                f64::from((hits.saturating_add(1)).saturating_sub(*first).min(*max))
            }
            Scale::Distance(metres) => (f64::from(self.event.distance_m) / metres).clamp(0.0, 1.0),
        }
    }

    /// The view and the status effects of a side.
    fn side(&self, side: Side) -> (Option<&SideView>, Option<&StatusEffects>) {
        match side {
            Side::Holder => (Some(&self.event.holder), self.effects.0),
            Side::Other => (self.event.other.as_ref(), self.effects.1),
        }
    }

    /// Whether the event meets `condition` of `ability`, with `hits` hits counted for it.
    fn holds(&self, ability: &PassiveAbility, condition: &Condition, hits: u8) -> bool {
        let Self { event, rules, .. } = self;
        let traits = event.row.and_then(|row| self.book.hit(row));
        let named = |names: &[String], name: Option<&str>| {
            name.is_some_and(|name| names.iter().any(|entry| entry.eq_ignore_ascii_case(name)))
        };
        match condition {
            Condition::WeaponTag(tag) => event
                .arms
                .weapon_tags
                .iter()
                .any(|own| own.eq_ignore_ascii_case(tag)),
            Condition::AttackTypes(types) => named(
                types,
                traits.and_then(|traits| traits.attack_type.as_deref()),
            ),
            Condition::NotAttackTypes(types) => !named(
                types,
                traits.and_then(|traits| traits.attack_type.as_deref()),
            ),
            Condition::DamageRows(rows) => event.row.is_some_and(|row| rows.contains(&row.row)),
            Condition::Melee => traits.is_some_and(|traits| !traits.ranged),
            Condition::Ranged => traits.is_some_and(|traits| traits.ranged),
            Condition::DamageTypes(types) => named(
                types,
                traits.and_then(|traits| traits.damage_type.as_deref()),
            ),
            Condition::DamageCategory(category) => {
                traits.is_some_and(|traits| traits.category == *category)
            }
            Condition::Vital {
                side: which,
                vital,
                compare,
                share,
            } => {
                let (view, _) = self.side(*which);
                let value = view.and_then(|view| match vital {
                    Vital::Health => Some(view.health),
                    Vital::Stamina => view.stamina,
                    Vital::Mana => view.mana,
                });
                value.is_some_and(|value| compare.holds(value, *share))
            }
            Condition::Effects {
                side: which,
                matched,
                stacks,
                owned,
            } => {
                let (_, effects) = self.side(*which);
                let source = owned.then_some(event.holder.number);
                let held = effects.map_or(0, |effects| effects.stacks_of(rules, matched, source));
                stacks.holds(held)
            }
            Condition::LacksEffects(ids) => self.effects.0.is_none_or(|effects| {
                effects.stacks_of(rules, &EffectMatch::Ids(ids.clone()), None) == 0
            }),
            Condition::Category {
                side: which,
                category,
            } => {
                let (view, _) = self.side(*which);
                view.is_some_and(|view| {
                    view.categories
                        .iter()
                        .any(|own| own.eq_ignore_ascii_case(category))
                })
            }
            Condition::Distance { compare, metres } => {
                compare.holds(f64::from(event.distance_m), *metres)
            }
            Condition::Reaction => event.dealt,
            Condition::NotInGameModes(modes) => !modes.iter().any(|mode| {
                (event.mutated && mode.eq_ignore_ascii_case(MUTATION_MODE))
                    || event.game_mode.is_some_and(|own| {
                        own.eq_ignore_ascii_case(mode)
                            || own.to_lowercase().starts_with(&mode.to_lowercase())
                    })
            }),
            Condition::EquipLoads(loads) => event
                .equip_load
                .is_some_and(|load| named(loads, Some(equip_load_name(load)))),
            Condition::BeingApplied(effects) => event
                .cause
                .applied
                .is_some_and(|effect| effects.contains(&effect)),
            Condition::Performed(abilities) => event
                .cause
                .performed
                .is_some_and(|ability| abilities.contains(&ability)),
            Condition::UsedConsumable(items) => event
                .cause
                .consumable
                .is_some_and(|item| items.contains(&item)),
            Condition::NotUsedConsumable(items) => event
                .cause
                .consumable
                .is_some_and(|item| !items.contains(&item)),
            Condition::PlaysFor { fragments, ms } => event
                .plays
                .is_some_and(|plays| plays.plays_for(fragments, *ms, self.now_ms)),
            Condition::PlayEnded(fragments) => event
                .cause
                .ended
                .is_some_and(|fragment| fragments.contains(&fragment)),
            Condition::InCombat(in_combat) => event.in_combat == *in_combat,
            Condition::Grit(which) => self.side(*which).0.is_some_and(|view| view.grit),
            Condition::Marker {
                side: which,
                marker,
            } => self.side(*which).0.is_some_and(|view| {
                view.markers
                    .iter()
                    .any(|own| own.eq_ignore_ascii_case(marker))
            }),
            Condition::Equipment(classes) => event
                .arms
                .off_hand
                .iter()
                .any(|own| named(classes, Some(own))),
            Condition::LoadedAmmo { compare, shots } => event
                .arms
                .loaded
                // A count of a few shots.
                .is_some_and(|loaded| compare.holds(f64::from(loaded), *shots as f64)),
            Condition::WeaponOnCooldown(on) => event.arms.on_cooldown == *on,
            Condition::Crowd { compare, count } => {
                // A count of a few characters.
                compare.holds(f64::from(self.crowd(ability)), *count as f64)
            }
            Condition::Hits(HitRule::Successful(least) | HitRule::InARow { hits: least, .. }) => {
                hits >= *least
            }
            Condition::Hits(HitRule::Tracked(compare, count)) => {
                compare.holds(f64::from(hits), f64::from(*count))
            }
            Condition::TargetFilters(filters) => event
                .other
                .as_ref()
                .is_some_and(|other| other.structure && named(filters, Some(STRUCTURE_FILTER))),
            Condition::Script(name) => event.script.is_some_and(|holding| holding.contains(name)),
            Condition::Dismounted(reasons) => event
                .cause
                .dismounted
                .is_some_and(|reason| reasons.contains(&reason)),
            Condition::Gathered(tradeskills) => event
                .cause
                .gathered
                .is_some_and(|tradeskill| tradeskills.contains(&tradeskill)),
            Condition::FirstHealOfCast => event.cause.first_heal,
        }
    }
}

/// The `EquipLoadCategory` name of `load`.
const fn equip_load_name(load: EquipLoad) -> &'static str {
    match load {
        EquipLoad::Fast => "Fast",
        EquipLoad::Normal => "Normal",
        EquipLoad::Slow => "Slow",
        EquipLoad::Overburdened => "Overburdened",
    }
}

/// What a player's side of an event is: its view, its abilities (borrowed from the player and
/// the content), what it holds in its hands and its equip load.
struct PlayerFacts<'a> {
    view: SideView,
    abilities: Vec<HeldAbility<'a>>,
    arms: HolderArms,
    equip_load: Option<EquipLoad>,
}

/// Whether `scope` names the cooldown of `ability` (CRC-32 of the lowercase id), with those of
/// the weapon in the hand `weapon_cooldowns`.
fn scope_holds(scope: &CooldownScope, weapon_cooldowns: &HashSet<u32>, ability: u32) -> bool {
    match scope {
        CooldownScope::Ability(id) => ability == lowercase_crc32(id),
        CooldownScope::ActiveWeapon => weapon_cooldowns.contains(&ability),
        CooldownScope::AllExcept(id) => {
            weapon_cooldowns.contains(&ability) && ability != lowercase_crc32(id)
        }
        CooldownScope::All => true,
    }
}

/// `seconds` of a cell in whole milliseconds, below 0 for a time taken away.
fn signed_ms(seconds: f64) -> i64 {
    // A few seconds.
    #[allow(clippy::cast_possible_truncation)]
    let ms = (seconds * MS_PER_SECOND).round() as i64;
    ms
}

/// The distance between two places.
pub(super) fn space_between(a: Position, b: Position) -> f32 {
    (a.x - b.x).hypot(a.y - b.y).hypot(a.z - b.z)
}

impl SimWorld {
    /// The view of player `entity` at `now_ms`, its abilities by `content` and what it holds.
    fn player_facts<'a>(
        &'a self,
        entity: Entity,
        content: &'a PlayerContent,
        now_ms: u64,
    ) -> Option<PlayerFacts<'a>> {
        let player = self.world.get::<Player>(entity)?;
        let vitals = self.world.get::<Vitals>(entity)?;
        let share = |current: f64, max: f64| if max > 0.0 { current / max } else { 0.0 };
        let view = SideView {
            number: player.number,
            health: share(
                f64::from(vitals.health.current()),
                f64::from(vitals.health.max()),
            ),
            stamina: Some(player.stamina.share()),
            mana: Some(share(
                f64::from(player.abilities.mana.current),
                f64::from(player.abilities.mana.max),
            )),
            categories: vec![PLAYER_CATEGORY.to_owned()],
            grit: player.script.grit,
            markers: [
                (player.script.blocks_early, BLOCK_EARLY_MARKER),
                (player.script.knocked_down, KNOCKED_DOWN_MARKER),
            ]
            .into_iter()
            .filter_map(|(on, marker)| on.then_some(marker))
            .collect(),
            structure: false,
        };
        let mut abilities = held_abilities(
            (
                &player.masteries,
                player.gear.as_ref(),
                &player.attributes,
                &player.status_effects,
            ),
            content,
        );
        let own = content.passive_abilities.held_by_default();
        abilities.extend(own.map(|ability| (ability.id.as_str(), PLAIN_ABILITY)));
        Some(PlayerFacts {
            view,
            abilities,
            arms: self.holder_arms(player, now_ms),
            equip_load: player.status_effects.equip_load(),
        })
    }

    /// What `player` holds in its hands at `now_ms`.
    fn holder_arms(&self, player: &Player, now_ms: u64) -> HolderArms {
        let Some(gear) = player.gear.as_ref() else {
            return HolderArms::default();
        };
        let data = &self.combat.data;
        let weapon = gear.main_weapon().map(|(item, _)| item);
        let pool = weapon.and_then(|item| tree_of(&self.content, item));
        let mapped: Vec<u32> = player
            .masteries
            .mapped()
            .filter(|(tree, _)| Some(*tree) == pool)
            .flat_map(|(_, slots)| slots.into_iter().flatten())
            .collect();
        let running = player.abilities.running_cooldowns();
        HolderArms {
            weapon_tags: weapon
                .and_then(|item| data.weapon_tags_of_item(item))
                .unwrap_or_default(),
            off_hand: gear
                .off_hand_weapon()
                .map(|item| data.weapon_item_classes(item).to_vec())
                .unwrap_or_default(),
            loaded: gear.held_loaded(),
            on_cooldown: !mapped.is_empty()
                && mapped.iter().all(|ability| {
                    running
                        .iter()
                        .any(|(other, end_ms)| other == ability && *end_ms > now_ms)
                }),
        }
    }

    /// The view of mob `mob` of this sim at `now_ms`.
    fn mob_view(&self, mob: u64, now_ms: u64) -> Option<SideView> {
        let live = self.mobs.get(mob)?;
        let max = f64::from(live.health.max());
        let categories = self
            .mobs
            .vitals_of(mob)
            .and_then(|vitals| self.content.kill_types.of(vitals))
            .map_or_else(Vec::new, |(_, categories)| {
                categories
                    .iter()
                    .map(|category| category.to_lowercase())
                    .collect()
            });
        Some(SideView {
            number: mob,
            health: if max > 0.0 {
                f64::from(live.health.current()) / max
            } else {
                0.0
            },
            stamina: None,
            mana: None,
            categories,
            grit: self.mobs.grit_on(mob, now_ms),
            markers: Vec::new(),
            structure: self.mobs.hit_box(mob).is_some(),
        })
    }

    /// The player of this sim with entity number `number`.
    pub(super) fn player_entity(&self, number: u64) -> Option<Entity> {
        self.by_connection.values().copied().find(|entity| {
            self.world
                .get::<Player>(*entity)
                .is_some_and(|player| player.number == number)
        })
    }

    /// The view at `now_ms` of the other side `other` of an event: a mob or a siege structure of
    /// this sim, or a player.
    fn other_view(&self, other: u64, content: &PlayerContent, now_ms: u64) -> Option<SideView> {
        if spawn_index(other).is_some() {
            return self.mob_view(other, now_ms);
        }
        if let Some(health) = self.structure_health(other) {
            return Some(SideView {
                number: other,
                health,
                stamina: None,
                mana: None,
                categories: Vec::new(),
                grit: false,
                markers: Vec::new(),
                structure: true,
            });
        }
        let entity = self.player_entity(other)?;
        self.player_facts(entity, content, now_ms)
            .map(|facts| facts.view)
    }

    /// The status effects the other side `other` of an event holds.
    fn other_effects(&self, other: u64) -> Option<&StatusEffects> {
        if spawn_index(other).is_some() {
            return self.mob_effects.get(&other);
        }
        let entity = self.player_entity(other)?;
        self.world
            .get::<Player>(entity)
            .map(|player| &player.status_effects)
    }

    /// The distance between player `entity` and the other side `other` of an event (Observed:
    /// `FUN_1467a2bc0` takes it in space).
    fn distance_to_other(&self, entity: Entity, other: u64) -> f32 {
        let place = |entity: Entity| {
            self.world
                .get::<Body>(entity)
                .map(|body| body.motion.position())
        };
        let other_at = if spawn_index(other).is_some() {
            self.mobs.get(other).map(|live| live.position)
        } else {
            self.player_entity(other).and_then(place).or_else(|| {
                let structures = self.structure_places(entity).into_iter();
                structures
                    .filter(|(number, _, _)| *number == other)
                    .map(|(_, at, _)| at)
                    .next()
            })
        };
        place(entity)
            .zip(other_at)
            .map_or(f32::MAX, |(at, other_at)| space_between(at, other_at))
    }

    /// Calls `judge` with the abilities of player `entity`, its event `triggers` (by `cause`)
    /// between it and the other side `mob` (a mob, or a player in PvP; of damage row `row`;
    /// `dealt` whether it dealt damage) at `now_ms` by `content`, when its passives may fire
    /// again and the effects of both sides; `None` for a player with no ability.
    pub(super) fn with_event<T>(
        &self,
        content: &PlayerContent,
        (entity, mob): (Entity, u64),
        (triggers, cause): (&[Trigger], EventCause),
        (row, dealt): (Option<RowKey>, bool),
        now_ms: u64,
        judge: impl FnOnce(
            &[HeldAbility<'_>],
            &PassiveReady,
            &PassiveEvent<'_>,
            (
                &StatusEffectRules,
                (Option<&StatusEffects>, Option<&StatusEffects>),
            ),
        ) -> T,
    ) -> Option<T> {
        let facts = self.player_facts(entity, content, now_ms)?;
        if facts.abilities.is_empty() {
            return None;
        }
        let player = self.world.get::<Player>(entity)?;
        let event = PassiveEvent {
            triggers,
            row,
            dealt,
            distance_m: self.distance_to_other(entity, mob),
            holder: facts.view,
            other: self.other_view(mob, content, now_ms),
            arms: &facts.arms,
            crowds: Some(&player.standing.crowds),
            equip_load: facts.equip_load,
            game_mode: self.instance_run.as_ref().map(|run| run.game_mode()),
            mutated: self.instance_mutation().is_some(),
            in_combat: player.combat.in_combat(),
            plays: Some(&player.plays),
            script: Some(&player.script.conditions),
            cause,
        };
        Some(judge(
            &facts.abilities,
            &player.passives,
            &event,
            (
                &content.status_effects,
                (Some(&player.status_effects), self.other_effects(mob)),
            ),
        ))
    }

    /// The abilities of player `entity` that `triggers` of a hit between it and the other side
    /// `mob` fire ([`Self::with_event`]).
    fn fired_on_player<'a>(
        &self,
        content: &'a PlayerContent,
        sides: (Entity, u64),
        event: (&[Trigger], EventCause),
        hit: (Option<RowKey>, bool),
        now_ms: u64,
    ) -> Vec<Fired<'a>> {
        self.with_event(
            content,
            sides,
            event,
            hit,
            now_ms,
            |held, ready, event, effects| {
                let book = &content.passive_abilities;
                fired(book, held, ready, event, effects, now_ms)
            },
        )
        .unwrap_or_default()
    }

    /// The abilities of player `entity` that stand at `now_ms` ([`PassiveAbility::standing`]),
    /// toward the other side `other` ([`NO_OTHER`] for none).
    pub(super) fn standing_on_player<'a>(
        &self,
        content: &'a PlayerContent,
        (entity, other): (Entity, u64),
        now_ms: u64,
    ) -> Vec<Fired<'a>> {
        self.with_event(
            content,
            (entity, other),
            (&[], EventCause::default()),
            (None, false),
            now_ms,
            |held, ready, event, effects| {
                let book = &content.passive_abilities;
                standing(book, held, ready, event, effects, now_ms)
            },
        )
        .unwrap_or_default()
    }

    /// The abilities of the weapon in the hand of player `entity`, or of none, that it holds with
    /// all they require.
    pub(super) fn usable_abilities<'a>(
        &self,
        content: &'a PlayerContent,
        entity: Entity,
        now_ms: u64,
    ) -> Vec<&'a PassiveAbility> {
        let Some(facts) = self.player_facts(entity, content, now_ms) else {
            return Vec::new();
        };
        let book = &content.passive_abilities;
        HeldAbilities::of(book, &facts.abilities)
            .usable(book)
            .map(|(ability, _)| ability)
            .filter(|ability| {
                ability.conditions.iter().all(|condition| match condition {
                    Condition::WeaponTag(tag) => facts
                        .arms
                        .weapon_tags
                        .iter()
                        .any(|own| own.eq_ignore_ascii_case(tag)),
                    _ => true,
                })
            })
            .collect()
    }

    /// Ends the hit counts of player `entity` for the abilities it does not hold with the weapon
    /// drawn at `now_ms`.
    pub(super) fn end_lost_counts(&mut self, entity: Entity, now_ms: u64) {
        let Some(player) = self
            .world
            .get::<Player>(entity)
            .filter(|player| !player.plays.counts.is_empty())
        else {
            return;
        };
        let drawn = player.gear.as_ref().and_then(Gear::drawn).is_some();
        let content = Arc::clone(&self.content);
        let book = &content.passive_abilities;
        let Some(facts) = self.player_facts(entity, &content, now_ms) else {
            return;
        };
        let weapon_tags = if drawn {
            facts.arms.weapon_tags.as_slice()
        } else {
            &[]
        };
        let held: Vec<&PassiveAbility> = HeldAbilities::of(book, &facts.abilities)
            .usable(book)
            .map(|(ability, _)| ability)
            .filter(|ability| ability.keeps_count_with(weapon_tags))
            .collect();
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.plays.holds(&held);
        }
    }

    /// Counts a landed hit of `event` for the abilities of player `entity`, which fired `fired`.
    fn count_hit(
        &mut self,
        content: &PlayerContent,
        (entity, mob): (Entity, u64),
        event: (&[Trigger], EventCause),
        hit: (Option<RowKey>, bool),
        (fired, now_ms): (&[Fired<'_>], u64),
    ) {
        let counts = self.with_event(
            content,
            (entity, mob),
            event,
            hit,
            now_ms,
            |held, _, event, (rules, effects)| {
                let book = &content.passive_abilities;
                let judge = Judge {
                    book,
                    event,
                    rules,
                    effects,
                    now_ms,
                };
                judge.counted(&HeldAbilities::of(book, held), fired)
            },
        );
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.plays.counts = counts.unwrap_or_default();
        }
    }

    /// What the passives of player `entity` change in its hit on mob `mob` (damage row `row`)
    /// before it lands at `now_ms`.
    pub(super) fn passive_hit_mods(
        &self,
        entity: Entity,
        mob: u64,
        triggers: &[Trigger],
        row: Option<RowKey>,
        now_ms: u64,
    ) -> HitMods {
        let content = Arc::clone(&self.content);
        HitMods::of(&self.fired_on_player(
            &content,
            (entity, mob),
            (triggers, EventCause::default()),
            (row, true),
            now_ms,
        ))
    }

    /// The health a fatal hit of `attacker` (damage row `row`) at `now_ms` leaves player `entity` by
    /// its passives ([`Effect::SurviveAt`]); `None` when it kills.
    pub(super) fn fatal_hit_health(
        &self,
        (entity, attacker): (Entity, u64),
        row: Option<RowKey>,
        now_ms: u64,
    ) -> Option<u32> {
        let content = Arc::clone(&self.content);
        let cause = EventCause::default();
        self.fired_on_player(
            &content,
            (entity, attacker),
            (&[Trigger::FatalDamageTaken], cause),
            (row, true),
            now_ms,
        )
        .iter()
        .flat_map(|fired| &fired.ability.effects)
        .filter_map(|effect| match effect {
            Effect::SurviveAt(health) => Some(*health),
            _ => None,
        })
        .max()
    }

    /// The status effects of `other`, the other side of a passive's event: a mob of this sim, or
    /// a player.
    fn other_effects_mut(&mut self, other: u64) -> Option<&mut StatusEffects> {
        if spawn_index(other).is_some() {
            self.mobs
                .get(other)
                .is_some()
                .then(|| self.mob_effects.entry(other).or_default())
        } else {
            self.player_entity(other)
                .and_then(|entity| self.world.get_mut::<Player>(entity))
                .map(|player| &mut player.into_inner().status_effects)
        }
    }

    /// What a hit of damage row `row` with the weapon in the hand of player `entity` deals,
    /// without a crit and before the target's armor; `None` for an unknown row.
    fn row_hit(&self, entity: Entity, row: &str) -> Option<f64> {
        let row = self.combat.data.attack(row)?;
        Some(self.spell_damage_base(entity) * row.coefficient)
    }

    /// hit of a self heal with a damage row and `UseHealScalingValue`: the row's share of the
    /// heal base, as for a friend
    fn own_row_heal(
        &mut self,
        (entity, number): (Entity, u64),
        id: &str,
        applied: &AppliedHit,
    ) -> Option<f64> {
        let AppliedHit::Row(row) = applied else {
            return None;
        };
        let scales = self
            .content
            .status_effects
            .by_id(id)
            .is_some_and(|rule| rule.scales_with_healer);
        let coefficient = self.combat.data.attack(row).filter(|_| scales)?.coefficient;
        let base = self.spell_heal_base(entity) * coefficient;
        Some(self.effect_heal(id, (number, base), number))
    }

    /// Carries out `effect`, a [`Effect::Cleanse`] or a [`Effect::EffectTime`] of an ability of
    /// `giver`, on the effects of `on` (a mob of this sim or a player) at `now_ms`. The damage that
    /// the effects a cleanse burns up had left lands at once. Gives back how many effects a
    /// cleanse took from.
    fn change_effects(&mut self, (giver, on): (u64, u64), effect: &Effect, now_ms: u64) -> usize {
        let content = Arc::clone(&self.content);
        let rules = &content.status_effects;
        let server_ms = self.server_ms;
        match effect {
            Effect::EffectTime {
                matched,
                share,
                owned,
                ..
            } => {
                if let Some(effects) = self.other_effects_mut(on) {
                    let source = owned.then_some(giver);
                    effects.change_time(rules, (matched, source), *share, server_ms);
                }
                0
            }
            Effect::Cleanse {
                matched,
                effects: count,
                stacks,
                burst,
                ..
            } => {
                let player = self.player_entity(on);
                let max_health = match player {
                    Some(entity) => self
                        .world
                        .get::<Vitals>(entity)
                        .map(|vitals| vitals.health.max()),
                    None => self.mobs.get(on).map(|mob| mob.health.max()),
                };
                let Some(max_health) = max_health else {
                    return 0;
                };
                let (taken_from, left) =
                    self.other_effects_mut(on)
                        .map_or_else(Default::default, |effects| {
                            effects.cleanse(
                                rules,
                                (matched, giver),
                                (*count, *stacks),
                                (server_ms, f64::from(max_health)),
                            )
                        });
                let Some(burst) = burst else {
                    return taken_from;
                };
                for tick in left {
                    let tick = VitalsTick {
                        source: giver,
                        health: tick.health * burst,
                        ..tick
                    };
                    match player {
                        Some(entity) => self.player_vitals_tick(entity, on, tick, now_ms),
                        None => self.mob_vitals_tick(on, tick, now_ms),
                    }
                }
                taken_from
            }
            _ => 0,
        }
    }

    /// Runs the passives of player `entity` that `triggers` of a landed hit between it and mob
    /// `mob` fire at `now_ms`: the hit was of damage row `row` and dealt `amount` (0: none). Their
    /// effects other than the hit's changes run, and their cooldowns start.
    pub(super) fn run_passives(
        &mut self,
        (entity, mob): (Entity, u64),
        triggers: &[Trigger],
        (row, amount): (Option<RowKey>, u32),
        now_ms: u64,
    ) {
        self.run_caused_passives(
            (entity, mob),
            (triggers, EventCause::default()),
            (row, amount),
            now_ms,
        );
    }

    /// As [`SimWorld::run_passives`], for an event that applied or used `cause`.
    fn run_caused_passives(
        &mut self,
        (entity, mob): (Entity, u64),
        (triggers, cause): (&[Trigger], EventCause),
        (row, amount): (Option<RowKey>, u32),
        now_ms: u64,
    ) {
        let content = Arc::clone(&self.content);
        let hit = (row, amount > 0);
        let fired = self.fired_on_player(&content, (entity, mob), (triggers, cause), hit, now_ms);
        self.count_hit(
            &content,
            (entity, mob),
            (triggers, cause),
            hit,
            (&fired, now_ms),
        );
        let (after_hit, at_once): (Vec<_>, Vec<_>) = fired
            .into_iter()
            .partition(|fired| !fired.ability.after_hit.is_empty());
        self.run_fired(
            &content,
            (entity, mob),
            triggers,
            (row, amount),
            (&at_once, now_ms),
        );
        if after_hit.is_empty() {
            return;
        }
        let holding = self.script_conditions_now(entity);
        let after_hit: Vec<Fired<'_>> = after_hit
            .into_iter()
            .filter(|fired| {
                fired.ability.after_hit.iter().all(|condition| {
                    matches!(condition, Condition::Script(name) if holding.contains(name))
                })
            })
            .collect();
        self.run_fired(
            &content,
            (entity, mob),
            triggers,
            (row, amount),
            (&after_hit, now_ms),
        );
    }

    /// The script conditions of the passives of player `entity` that hold with the status effects
    /// it holds now, after a hit's other rows ran. A script that stops with an error holds none.
    fn script_conditions_now(&mut self, entity: Entity) -> BTreeSet<u32> {
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return BTreeSet::new();
        };
        let player = &mut *player;
        let held = held_status_effects(&player.status_effects, &self.content.status_effects, None);
        if let Err(error) = player.script.ask_conditions(held) {
            tracing::error!(player = player.number, %error, "player script condition stopped");
            return BTreeSet::new();
        }
        player.script.conditions.clone()
    }

    /// Carries out the effects of `fired`, abilities of player `entity` that `triggers` of a landed
    /// hit between it and `mob` (damage row `row`, `amount` dealt) fired at `now_ms`, and starts
    /// their cooldowns.
    fn run_fired(
        &mut self,
        content: &PlayerContent,
        (entity, mob): (Entity, u64),
        triggers: &[Trigger],
        (row, amount): (Option<RowKey>, u32),
        (fired, now_ms): (&[Fired<'_>], u64),
    ) {
        if fired.is_empty() {
            return;
        }
        let rules = &content.status_effects;
        let server_ms = self.server_ms;
        let data = Arc::clone(&self.combat.data);
        let weapon_cooldowns = self
            .world
            .get::<Player>(entity)
            .and_then(|player| {
                player
                    .gear
                    .as_ref()
                    .and_then(Gear::main_weapon)
                    .map(|(item, _)| {
                        data.player_abilities()
                            .weapon_cooldowns(data.weapon_item_classes(item))
                    })
            })
            .unwrap_or_default();
        let Some(number) = self.world.get::<Player>(entity).map(|player| player.number) else {
            return;
        };
        let by_holder = triggers.iter().any(|trigger| trigger.by_holder());
        let mut knockback_m = 0.0;
        let friend = self
            .player_entity(mob)
            .filter(|other| !self.pvp_foes(entity, *other));
        for fired in fired {
            let ability = fired.ability;
            let copies_f = fired.share();
            let potency = fired.applied_potency();
            let mut taken_off = 0;
            let hit_amount = match &ability.applied_hit {
                AppliedHit::Row(row) => self.row_hit(entity, row),
                AppliedHit::Hit => None,
            }
            .unwrap_or(f64::from(amount));
            let runs = |effect: &&Effect| !ability.holds_on(effect) && !effect.lasts();
            for effect in ability.effects.iter().filter(runs) {
                match effect {
                    Effect::Knockback(metres) => {
                        if by_holder {
                            knockback_m += metres * copies_f;
                        }
                    }
                    Effect::Apply {
                        side: Side::Holder,
                        ids,
                    } => {
                        for id in ids {
                            let application = Application {
                                potency,
                                hit_amount: self
                                    .own_row_heal((entity, number), id, &ability.applied_hit)
                                    .unwrap_or(hit_amount),
                                ..Application::plain(number)
                            };
                            if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                                player
                                    .status_effects
                                    .add_named(rules, id, application, server_ms);
                            }
                        }
                    }
                    Effect::Apply {
                        side: Side::Other,
                        ids,
                    } => {
                        for id in ids {
                            let hit_amount = if friend.is_some() {
                                let base = self.spell_heal_base(entity);
                                self.effect_heal(id, (number, base), mob)
                            } else {
                                hit_amount
                            };
                            let given = self.given_by(number, lowercase_crc32(id));
                            let application = Application {
                                potency: potency * given.potency,
                                hit_amount,
                                ..given
                            };
                            if let Some(effects) = self.other_effects_mut(mob) {
                                effects.add_named(rules, id, application, server_ms);
                            }
                        }
                    }
                    Effect::Lengthen {
                        side,
                        matched,
                        seconds,
                    } => {
                        let on = match side {
                            Side::Holder => number,
                            Side::Other => mob,
                        };
                        if let Some(effects) = self.other_effects_mut(on) {
                            effects.lengthen(
                                rules,
                                matched,
                                signed_ms(seconds * copies_f),
                                server_ms,
                            );
                        }
                    }
                    Effect::RemoveOwn(ids) => {
                        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                            for id in ids {
                                let removed = player.status_effects.remove(lowercase_crc32(id));
                                taken_off += u32::from(removed);
                            }
                        }
                    }
                    Effect::LifeSteal(share) => {
                        if let Some(mut vitals) = self.world.get_mut::<Vitals>(entity)
                            && !vitals.health.is_dead()
                        {
                            // A share of a hit of a few thousand points.
                            let healed = (f64::from(amount) * share * copies_f).round() as u32;
                            vitals.health.heal(healed);
                        }
                    }
                    Effect::ManaShare(share) => {
                        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                            let max = player.abilities.mana.max;
                            // A share of a mana max of about a hundred.
                            player.abilities.mana.add(max * (share * copies_f) as f32);
                        }
                    }
                    Effect::Stamina(points) => {
                        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                            // A few dozen stamina points.
                            player.stamina.gain((points * copies_f) as f32);
                        }
                    }
                    Effect::ComboPoints(points) => {
                        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                            // One point for each hit.
                            let points = (points * copies_f) as f32;
                            player.combo.add(points, true, server_ms);
                        }
                    }
                    Effect::Cooldown { scope, seconds } => {
                        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                            let cut = |ability: u32| scope_holds(scope, &weapon_cooldowns, ability);
                            let table_ms =
                                |ability: u32| data.player_abilities().cooldown_ms(ability);
                            player.abilities.cut_cooldowns(
                                (cut, table_ms),
                                seconds * copies_f,
                                (now_ms, server_ms),
                            );
                        }
                    }
                    Effect::CastSpell(id) => {
                        // A spell cast by id has no projectile, so its area gives its hits
                        // later ([`SimWorld::tick_spell_areas`]) and the cast returns none.
                        if let Some(spell) = data.spell_by_id(id) {
                            self.cast_ability_spell(
                                entity,
                                &ability.id,
                                &spell.row,
                                CastKind::Plain,
                                now_ms,
                            );
                        }
                    }
                    Effect::Cleanse { side, .. } | Effect::EffectTime { side, .. } => {
                        let on = match side {
                            Side::Holder => number,
                            Side::Other => mob,
                        };
                        let taken = self.change_effects((number, on), effect, now_ms);
                        if *side == Side::Holder {
                            // A few dozen effects.
                            taken_off += taken as u32;
                        }
                    }
                    Effect::ReadyCooldowns(scope) => {
                        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
                            player.abilities.ready_where(
                                |ability| scope_holds(scope, &weapon_cooldowns, ability),
                                (now_ms, server_ms),
                            );
                        }
                    }
                    Effect::Transfer {
                        category,
                        effects: count,
                    } => self.transfer_effects((entity, number), mob, (category, *count)),
                    Effect::ExtendCooldowns(share) => {
                        let foe = self.player_entity(mob);
                        if let Some(mut foe) = foe.and_then(|foe| self.world.get_mut::<Player>(foe))
                        {
                            let table_ms =
                                |ability: u32| data.player_abilities().cooldown_ms(ability);
                            foe.abilities.cut_cooldowns(
                                (|_| true, table_ms),
                                share * copies_f,
                                (now_ms, server_ms),
                            );
                        }
                    }
                    Effect::RefundAmmo(chance) => {
                        let ranged = row
                            .and_then(|row| content.passive_abilities.hit(row))
                            .is_some_and(|hit| hit.ranged);
                        if ranged && self.dice.chance(chance * copies_f) {
                            let player = self.world.get_mut::<Player>(entity);
                            if let Some(gear) =
                                player.and_then(|player| player.into_inner().gear.as_mut())
                            {
                                gear.give_shot(now_ms);
                            }
                        }
                    }
                    Effect::Azoth { amount, chance } => {
                        if self.dice.chance(chance * copies_f) {
                            self.give_azoth(entity, *amount);
                        }
                    }
                    // The hit's changes ran before it, the health a fatal hit leaves with it
                    // ([`super::attack`]), a consumable is given back at its use
                    // ([`Self::refunds_consumable`]), and the others stand ([`super::standing`]).
                    Effect::DamageShare(_)
                    | Effect::TakenShare(_)
                    | Effect::CritChance(_)
                    | Effect::CritDamage(_)
                    | Effect::HeadshotShare(_)
                    | Effect::BehindShare(_)
                    | Effect::ArmorPenetration(_)
                    | Effect::BlockStamina(_)
                    | Effect::ThreatShare(_)
                    | Effect::CritTakenShare(_)
                    | Effect::BlockTakenShare(_)
                    | Effect::Mitigation { .. }
                    | Effect::HitRow(_)
                    | Effect::ShotAttack(_)
                    | Effect::HitEffects(_)
                    | Effect::Armor { .. }
                    | Effect::HealShare(_)
                    | Effect::ManaCostShare { .. }
                    | Effect::ArmorHealth(_)
                    | Effect::BlocksRanged
                    | Effect::SurviveAt(_)
                    | Effect::HeadshotArmorPenetration(_)
                    | Effect::BehindArmorPenetration(_)
                    | Effect::PowerLevel(_)
                    | Effect::MaxHealth(_)
                    | Effect::ConsumableHeal(_)
                    | Effect::KnockbackTaken { .. }
                    | Effect::GivenPotency { .. }
                    | Effect::Taunts
                    | Effect::RefundConsumable(_) => {}
                }
            }
            let ran = ability.effects.iter().any(|effect| runs(&effect));
            if let Some(mut player) = self.world.get_mut::<Player>(entity).filter(|_| ran) {
                player.passives.fired(ability, now_ms);
                player.action_list.fired(ability, taken_off);
                if triggers.contains(&Trigger::PlayedLongEnough) {
                    player.plays.spend(ability);
                }
            }
        }
        if knockback_m > 0.0 && spawn_index(mob).is_some() {
            self.knock_back_mob(entity, mob, knockback_m);
        }
    }

    /// The abilities that mob `mob` holds by its slice ([`Mobs::own_abilities`]) or that its status
    /// effects equip (`EquipAbility`) and that an event of `triggers` and `cause` with `other`
    /// (`None`: with no other side) fires at `now_ms`, by `content`; the hit has the damage row `row`
    /// and `dealt` damage. Client data (build 25810808): `VoidGauntlet_EssenceRupture` equips
    /// `VoidGauntlet_EssenceRupture_HealAttacker`
    /// (`OnHitTaken`, `OtherApplyStatusEffect` `VoidGauntlet_EssenceRupture_Heal`): each hit on
    /// the ruptured mob heals its attacker. A hit of another mob fires the abilities of
    /// [`runs_on_mob_events`] only, and so does any other event for the abilities of its effects.
    fn fired_of_mob<'a>(
        &self,
        content: &'a PlayerContent,
        (mob, other): (u64, Option<MobEventSide>),
        (triggers, cause): (&[Trigger], EventCause),
        (row, dealt): (Option<RowKey>, bool),
        now_ms: u64,
    ) -> Vec<Fired<'a>> {
        let effects = self.mob_effects.get(&mob);
        let by_mob = matches!(other, Some(MobEventSide::Mob(_)));
        let own = self
            .mobs
            .own_abilities(mob)
            .filter(|ability| runs_on_mob_events(ability));
        let held: Vec<HeldAbility<'_>> = effects
            .map(|effects| effects.equip_abilities(&content.status_effects))
            .into_iter()
            .flatten()
            .filter(|ability| triggers.contains(&Trigger::HitTaken) || runs_on_mob_events(ability))
            .chain(own)
            .filter(|ability| !by_mob || runs_on_mob_events(ability))
            .map(|ability| (ability, PLAIN_ABILITY))
            .collect();
        if held.is_empty() {
            return Vec::new();
        }
        let Some(holder) = self.mob_view(mob, now_ms) else {
            return Vec::new();
        };
        let (distance_m, other_view, other_effects) = match other {
            None => (0.0, None, None),
            Some(MobEventSide::Player(entity)) => {
                let Some(player) = self.world.get::<Player>(entity) else {
                    return Vec::new();
                };
                let facts = self.player_facts(entity, content, now_ms);
                (
                    self.distance_to_other(entity, mob),
                    facts.map(|facts| facts.view),
                    Some(&player.status_effects),
                )
            }
            Some(MobEventSide::Mob(other)) => {
                let place = |mob: u64| self.mobs.get(mob).map(|live| live.position);
                let Some((at, other_at)) = place(mob).zip(place(other)) else {
                    return Vec::new();
                };
                (
                    space_between(at, other_at),
                    self.mob_view(other, now_ms),
                    self.mob_effects.get(&other),
                )
            }
        };
        let arms = HolderArms::default();
        let event = PassiveEvent {
            triggers,
            row,
            dealt,
            distance_m,
            holder,
            other: other_view,
            arms: &arms,
            crowds: None,
            equip_load: None,
            game_mode: self.instance_run.as_ref().map(|run| run.game_mode()),
            mutated: self.instance_mutation().is_some(),
            in_combat: true,
            plays: None,
            script: None,
            cause,
        };
        let unfired = PassiveReady::default();
        fired(
            &content.passive_abilities,
            &held,
            self.mob_passives.get(&mob).unwrap_or(&unfired),
            &event,
            (&content.status_effects, (effects, other_effects)),
            now_ms,
        )
    }

    /// The share of the hit of player `attacker` (damage row `row`) on mob `mob` at `now_ms`
    /// that the abilities of the mob's effects let through ([`Self::fired_of_mob`]).
    pub(super) fn mob_taken_scale(
        &self,
        (mob, attacker): (u64, Entity),
        row: Option<RowKey>,
        now_ms: u64,
    ) -> f64 {
        let content = Arc::clone(&self.content);
        HitMods::of(&self.fired_of_mob(
            &content,
            (mob, Some(MobEventSide::Player(attacker))),
            (&[Trigger::HitTaken], EventCause::default()),
            (row, true),
            now_ms,
        ))
        .taken_scale()
    }

    /// Runs the abilities of the effects mob `mob` holds that the landed hit of player
    /// `attacker` (damage row `row`, `amount` dealt) fires at `now_ms` ([`Self::fired_of_mob`]):
    /// their effects on the mob and on the attacker, the mob effects they end, and their
    /// cooldowns. Their hit changes ran before the hit ([`Self::mob_taken_scale`]). An effect on the
    /// attacker is the mob's and takes `amount` as its hit. Observed (retail 3601 of a thorny
    /// boar): the player hit it for 227.0, its thorns took 0.2 of that times 0.88, a resistance,
    /// without armor
    pub(super) fn run_mob_hit_taken(
        &mut self,
        (mob, attacker): (u64, Entity),
        (row, amount): (Option<RowKey>, u32),
        now_ms: u64,
    ) {
        let hit = Application {
            hit_amount: f64::from(amount),
            given_back: true,
            ..Application::plain(mob)
        };
        self.run_of_mob(
            (mob, Some(MobEventSide::Player(attacker))),
            (&[Trigger::HitTaken], EventCause::default()),
            ((row, amount), hit),
            now_ms,
        );
    }

    /// Runs the abilities of the effects mob `mob` holds that the landed hit of mob `attacker`
    /// (damage row `row`, `amount` dealt) fires at `now_ms`: a vampire that eats of a coloured
    /// meatbag gets its colour (`AI_Meatbag_Green_Consumed`: `OnHitTaken`, `DamageTableRow`
    /// `Consume_Meatbag`, `OtherApplyStatusEffect` `AI_Upyr_ConsumedGreenMeatbag`). None of these
    /// effects takes a share of the hit.
    pub(super) fn run_mob_hit_by_mob(
        &mut self,
        (mob, attacker): (u64, u64),
        (row, amount): (RowKey, u32),
        now_ms: u64,
    ) {
        let hit = Application::plain(attacker);
        self.run_of_mob(
            (mob, Some(MobEventSide::Mob(attacker))),
            (&[Trigger::HitTaken], EventCause::default()),
            ((Some(row), amount), hit),
            now_ms,
        );
    }

    /// Runs the buff abilities of mob `mob` that its landed hit (damage row `row`, `amount` dealt)
    /// on player `target` fires at `now_ms` (`OnHit`): the poison of `AI_PoisonOnHit`. What it puts
    /// on takes the mob's plain hit as its base, not this hit. Observed (18 retail poisonings): each
    /// tick is 5 % of the base before armor, whatever the hit's row, and the mob's damage buffs do
    /// not raise it. Inferred: a blocked hit gives none; the caller leaves it out.
    pub(super) fn run_mob_hit(
        &mut self,
        (mob, target): (u64, Entity),
        (row, amount): (Option<RowKey>, u32),
        now_ms: u64,
    ) {
        if self.world.get::<Player>(target).is_none() {
            return;
        }
        let Some(base) = self.mob_plain_hit(mob) else {
            return;
        };
        let hit = Application {
            hit_amount: base,
            ..Application::plain(mob)
        };
        self.run_of_mob(
            (mob, Some(MobEventSide::Player(target))),
            (&[Trigger::Hit], EventCause::default()),
            ((row, amount), hit),
            now_ms,
        );
    }

    /// Runs the abilities of mob `mob` that the effects `applied`, that came on it, fire at `now_ms`.
    pub(super) fn run_mob_applied(&mut self, mob: u64, applied: &[u32], now_ms: u64) {
        let content = Arc::clone(&self.content);
        let holders = self.mob_effects.event_holders(&content.status_effects);
        if !holders.contains(&mob) {
            return;
        }
        let no_hit = ((None, 0), Application::plain(mob));
        for effect in applied {
            let cause = EventCause {
                applied: Some(*effect),
                ..EventCause::default()
            };
            let event = (&[Trigger::StatusEffectApplied][..], cause);
            self.run_of_mob((mob, None), event, no_hit, now_ms);
        }
    }

    /// Runs the buff abilities of the mobs that a death or the first target of a fight fires at
    /// `now_ms`. It runs before a dead mob loses its effects, so each death fires once, and a mob
    /// without a target is out of its fight: its next target starts another.
    pub(super) fn run_mob_events(&mut self, now_ms: u64) {
        let content = Arc::clone(&self.content);
        let holders: Vec<u64> = self
            .mob_effects
            .event_holders(&content.status_effects)
            .iter()
            .copied()
            .collect();
        for mob in holders {
            if self.mobs.get(mob).is_none() {
                continue;
            }
            let dead = !self.mobs.lives(mob);
            let no_hit = ((None, 0), Application::plain(mob));
            let fights = !dead && self.mobs.target(mob).is_some();
            // most holders sleep: they need no entry
            let starts = if fights {
                let ready = self.mob_passives.entry(mob).or_default();
                !std::mem::replace(&mut ready.in_fight, true)
            } else {
                if let Some(ready) = self.mob_passives.get_mut(&mob) {
                    ready.in_fight = false;
                }
                false
            };
            let triggers: &[Trigger] = if dead {
                &[Trigger::HasDied, Trigger::Death]
            } else if starts {
                &[Trigger::TargetSet]
            } else {
                continue;
            };
            let event = (triggers, EventCause::default());
            self.run_of_mob((mob, None), event, no_hit, now_ms);
        }
    }

    /// Runs what an event (its triggers and cause) of mob `mob` with `other` fires at `now_ms`
    /// ([`Self::fired_of_mob`]); the event's hit has a damage row and dealt an amount, and an effect
    /// on the other side goes on as `hit`.
    fn run_of_mob(
        &mut self,
        (mob, other): (u64, Option<MobEventSide>),
        event: (&[Trigger], EventCause),
        ((row, amount), hit): ((Option<RowKey>, u32), Application),
        now_ms: u64,
    ) {
        let content = Arc::clone(&self.content);
        let other_number = other.and_then(|other| match other {
            MobEventSide::Player(entity) => {
                self.world.get::<Player>(entity).map(|player| player.number)
            }
            MobEventSide::Mob(number) => Some(number),
        });
        let side_of = |side: Side| match side {
            Side::Holder => Some(mob),
            Side::Other => other_number,
        };
        let fired = self.fired_of_mob(&content, (mob, other), event, (row, amount > 0), now_ms);
        let rules = &content.status_effects;
        let server_ms = self.server_ms;
        let data = Arc::clone(&self.combat.data);
        for Fired {
            ability, potency, ..
        } in &fired
        {
            for effect in &ability.effects {
                match effect {
                    Effect::Apply {
                        side: Side::Holder,
                        ids,
                    } => {
                        let effects = self.mob_effects.entry(mob).or_default();
                        for id in ids {
                            effects.add_by_id(rules, id, *potency, mob, server_ms);
                        }
                    }
                    Effect::Apply {
                        side: Side::Other,
                        ids,
                    } => {
                        if let Some(on) = side_of(Side::Other)
                            && let Some(effects) = self.other_effects_mut(on)
                        {
                            for id in ids {
                                effects.add_named(rules, id, hit, server_ms);
                            }
                        }
                    }
                    Effect::Lengthen {
                        side,
                        matched,
                        seconds,
                    } => {
                        if let Some(on) = side_of(*side)
                            && let Some(effects) = self.other_effects_mut(on)
                        {
                            effects.lengthen(rules, matched, signed_ms(*seconds), server_ms);
                        }
                    }
                    Effect::RemoveOwn(ids) => {
                        if let Some(effects) = self.mob_effects.get_mut(&mob) {
                            for id in ids {
                                effects.remove(lowercase_crc32(id));
                            }
                        }
                    }
                    Effect::CastSpell(id) => {
                        if let Some(spell) = data.spell_by_id(id)
                            && let Some(at) = self.mobs.get(mob).map(|state| state.position)
                        {
                            self.cast_mob_spell(mob, spell, None, (at, now_ms));
                        }
                    }
                    Effect::Cleanse { side, .. } | Effect::EffectTime { side, .. } => {
                        if let Some(on) = side_of(*side) {
                            self.change_effects((mob, on), effect, now_ms);
                        }
                    }
                    // Observed (retail, the grave digger's siphon): 282 of 299 heals are the
                    // amount of the hit before them.
                    Effect::LifeSteal(share) => {
                        if let Some(state) = self.mobs.get_mut(mob)
                            && !state.health.is_dead()
                        {
                            // A share of a hit of a few thousand points.
                            let healed = (f64::from(amount) * share).round() as u32;
                            state.health.heal(healed);
                        }
                    }
                    // A mob holds no mana, stamina, combo points or cooldowns of the player tables,
                    // and a mob's knockback of its attacker is not run (module text); the hit
                    // changes ran before the hit.
                    Effect::Knockback(_)
                    | Effect::ManaShare(_)
                    | Effect::Stamina(_)
                    | Effect::ComboPoints(_)
                    | Effect::Cooldown { .. }
                    | Effect::ReadyCooldowns(_)
                    | Effect::DamageShare(_)
                    | Effect::TakenShare(_)
                    | Effect::CritChance(_)
                    | Effect::CritDamage(_)
                    | Effect::HeadshotShare(_)
                    | Effect::BehindShare(_)
                    | Effect::ArmorPenetration(_)
                    | Effect::BlockStamina(_)
                    | Effect::ThreatShare(_)
                    | Effect::CritTakenShare(_)
                    | Effect::BlockTakenShare(_)
                    | Effect::Mitigation { .. }
                    | Effect::HitRow(_)
                    | Effect::ShotAttack(_)
                    | Effect::HitEffects(_)
                    | Effect::Armor { .. }
                    | Effect::HealShare(_)
                    | Effect::ManaCostShare { .. }
                    | Effect::ArmorHealth(_)
                    | Effect::BlocksRanged
                    | Effect::SurviveAt(_)
                    | Effect::HeadshotArmorPenetration(_)
                    | Effect::BehindArmorPenetration(_)
                    | Effect::PowerLevel(_)
                    | Effect::MaxHealth(_)
                    | Effect::ConsumableHeal(_)
                    | Effect::KnockbackTaken { .. }
                    | Effect::GivenPotency { .. }
                    | Effect::Taunts
                    | Effect::Transfer { .. }
                    | Effect::ExtendCooldowns(_)
                    | Effect::RefundAmmo(_)
                    | Effect::Azoth { .. }
                    | Effect::RefundConsumable(_) => {}
                }
            }
            self.mob_passives
                .entry(mob)
                .or_default()
                .fired(ability, now_ms);
        }
    }

    /// Runs the passives of player `entity` that `trigger`, an event of its own with no other
    /// side, fires at `now_ms`: a consumable's use (`OnUsedConsumable`), a weapon swap
    /// (`OnWeaponSwap`), a gather's end (`OnGatheringComplete`), a credited kill
    /// (`OnContributedKill`, [`SimWorld::reward_kill`]).
    pub(super) fn run_own_passives(
        &mut self,
        entity: Entity,
        (trigger, cause): (Trigger, EventCause),
        now_ms: u64,
    ) {
        self.run_caused_passives((entity, NO_OTHER), (&[trigger], cause), (None, 0), now_ms);
    }

    /// The use or the end of ability `ability` (CRC-32 of the lowercase id) by player `entity`
    /// at `now_ms` fires its passives of `trigger` (`AbilityTrigger` `OnPerform`,
    /// `AfterPerform`) whose `AbilityList` holds it (or that name none).
    ///
    /// Observed (own status effect maps and ability key presses of 1,220 retail ledgers,
    /// 2026-11-29): the `OnPerform` effects came soon after the press: `Status_SkillPerk_Rapier_
    /// Evade` a median 180 ms (66 times, p90 331 ms), `Status_SkillPerk_Rapier_Flurry_DmgRed`
    /// 202 ms (30), `VoidGauntlet_VoidBlade_Fortify` 220 ms, `Blunderbuss_ClawShot_Mod1`
    /// 443 ms; the `AfterPerform` effect `Status_Perk_Musket_Traps_Haste` later, a median
    /// 1,367 ms (153 times, p10 783, p90 1,517 ms). Inferred: `AfterPerform` is the end of the
    /// ability's action ([`super::abilities::AbilityEvent::Ended`]). The hits counted for the
    /// ability itself go with it (`FUN_1467e6fd0`): retail ended those of
    /// `Ability_Sword_WhirlingBlade` in 183 of 183.
    pub(super) fn performed_passives(
        &mut self,
        entity: Entity,
        (trigger, ability): (Trigger, u32),
        now_ms: u64,
    ) {
        let cause = EventCause {
            performed: Some(ability),
            ..EventCause::default()
        };
        self.run_own_passives(entity, (trigger, cause), now_ms);
        if trigger == Trigger::AfterPerformed
            && let Some(mut player) = self.world.get_mut::<Player>(entity)
        {
            player.plays.forget_hits(ability);
        }
    }

    /// The play of fragment `fragment` (CRC-32 of the lowercase name) by player `entity` ended at
    /// `now_ms` ([`Trigger::AfterSequence`]).
    pub(super) fn play_ended_passives(&mut self, entity: Entity, fragment: u32, now_ms: u64) {
        let cause = EventCause {
            ended: Some(fragment),
            ..EventCause::default()
        };
        self.run_own_passives(entity, (Trigger::AfterSequence, cause), now_ms);
    }

    /// The heal of `healed` points that player `healer` gave player `target` at `now_ms` fires
    /// the healer's `OnHealed` passives, the target being the other side. Observed
    /// (`general-other-01`, findings 2026-10-31 ability use wire): retail sent the healer a
    /// 4298 `OnHealed` 70 to 95 ms after each tick of its Sacred Ground heal, and no 4298 of
    /// 8,991 in 14 ledgers named the player it went to; Inferred: the rows fire at the same
    /// event, for a heal of another player only. `cast` is the cast of the spell that heals: its
    /// damage row is the event's.
    pub(super) fn healed_passives(
        &mut self,
        (healer, target): (u64, u64),
        (healed, cast): (u32, Option<CastOf>),
        now_ms: u64,
    ) {
        if healer == target || healed == 0 {
            return;
        }
        let Some(entity) = self.player_entity(healer) else {
            return;
        };
        let first_heal = cast
            .zip(self.world.get_mut::<Player>(entity))
            .is_some_and(|(cast, mut player)| player.passives.first_heal(cast, target, now_ms));
        let cause = EventCause {
            first_heal,
            ..EventCause::default()
        };
        self.run_caused_passives(
            (entity, target),
            (&[Trigger::Healed], cause),
            (cast.and_then(|cast| cast.row), healed),
            now_ms,
        );
    }

    /// Plays the visual script (608) of each instant effect applied to a player since the last
    /// call ([`nw_content::status_effects::StatusEffectRule::instant`]), for it and the players
    /// that see it, and runs the passives of those players (`OnStatusEffectApplied`), one event
    /// per application, with the effects held after it.
    /// Observed (heavy hold study 2026-11-29, own status effect maps of 1,220 retail ledgers):
    /// `Passive_Greatsword_Off_4` (`StatusEffectBeingApplied` `Greatsword_Stance_Offense`)
    /// added `Greatsword_Passive_NextHitCrit` a median 52 ms after the stance (3,461 times,
    /// p90 230 ms), `Passive_Greatsword_Def_4` `Greatsword_Passive_NextHitReduce` 50 ms after
    /// `Greatsword_Stance_Defense` (1,293). An effect a passive applies here fires the next
    /// call's events. A debuff that another player took off a player since the last call fires the
    /// passives of that other player (`OnTargetStatusEffectRemoved`), one event per debuff.
    pub(super) fn run_applied_effects(&mut self, now_ms: u64) {
        let mut query = self.world.query::<(Entity, &mut Player)>();
        let mut debuffs_removed: Vec<(u64, u64, Option<CastOf>)> = Vec::new();
        let applied: Vec<(Entity, u64, Vec<u32>)> = query
            .iter_mut(&mut self.world)
            .map(|(entity, mut player)| {
                let number = player.number;
                let removed = player.status_effects.take_debuffs_removed();
                debuffs_removed.extend(removed.into_iter().map(|(by, cast)| (by, number, cast)));
                (entity, number, player.status_effects.take_applied())
            })
            .filter(|(_, _, applied)| !applied.is_empty())
            .collect();
        for (by, target, cast) in debuffs_removed {
            if let Some(entity) = self.player_entity(by).filter(|_| by != target) {
                let removed = [Trigger::TargetEffectRemoved];
                let row = cast.and_then(|cast| cast.row);
                self.run_passives((entity, target), &removed, (row, 0), now_ms);
            }
        }
        for (entity, number, effects) in applied {
            let rules = &self.content.status_effects;
            let scripts: Vec<ServerMessage> = effects
                .iter()
                .filter(|crc| rules.get(**crc).is_some_and(|rule| rule.instant))
                .map(|crc| ServerMessage::AdjustFxScripts(AdjustFxScriptsMsg::on(number, *crc)))
                .collect();
            if !scripts.is_empty() {
                self.send_with_seers(entity, &scripts);
            }
            self.cast_player_effects(entity, &effects, now_ms);
            for effect in effects {
                let cause = EventCause {
                    applied: Some(effect),
                    ..EventCause::default()
                };
                self.run_own_passives(entity, (Trigger::StatusEffectApplied, cause), now_ms);
            }
        }
    }

    /// The chance of its passives gives player `entity` the consumable `item` back that it uses at
    /// `now_ms` ([`Effect::RefundConsumable`]).
    pub(super) fn refunds_consumable(&mut self, entity: Entity, item: &str, now_ms: u64) -> bool {
        let content = Arc::clone(&self.content);
        let chance: f64 = self
            .fired_on_player(
                &content,
                (entity, NO_OTHER),
                (&[Trigger::UsedConsumable], EventCause::used(item)),
                (None, false),
                now_ms,
            )
            .iter()
            .flat_map(|fired| {
                fired.ability.effects.iter().map(|effect| match effect {
                    Effect::RefundConsumable(chance) => chance * fired.share(),
                    _ => 0.0,
                })
            })
            .sum();
        self.dice.chance(chance)
    }

    /// The first `count` effects of `category` that player `holder` holds go to `other`
    /// ([`Effect::Transfer`]).
    fn transfer_effects(
        &mut self,
        (holder, number): (Entity, u64),
        other: u64,
        (category, count): (&str, u32),
    ) {
        let content = Arc::clone(&self.content);
        let rules = &content.status_effects;
        let server_ms = self.server_ms;
        if self.other_effects_mut(other).is_none() {
            return;
        }
        let given = self
            .world
            .get_mut::<Player>(holder)
            .map_or_else(Vec::new, |mut player| {
                player
                    .status_effects
                    .give_away(rules, (category, count), number, server_ms)
            });
        if let Some(effects) = self.other_effects_mut(other) {
            for (crc, application) in given {
                effects.add(rules, crc, application, server_ms);
            }
        }
    }

    /// Mob `mob` goes `metres` back from player `entity`, stopped by the first wall on its way
    /// ([`crate::mobs::Mobs::knock_back`]).
    fn knock_back_mob(&mut self, entity: Entity, mob: u64, metres: f64) {
        let Some(from) = self
            .world
            .get::<Body>(entity)
            .map(|body| body.motion.position())
        else {
            return;
        };
        // A knockback of a few metres.
        #[allow(
            clippy::cast_possible_truncation,
            reason = "a knockback of a few metres"
        )]
        let landed = self
            .mobs
            .knock_back(mob, from, metres as f32, &*self.mob_ground);
        tracing::debug!(mob, metres, ?landed, "mob knocked back");
    }
}

#[cfg(test)]
pub(super) mod tests {
    use nw_content::combat::MobSpell;
    use nw_content::generated::AbilityData;
    use nw_content::player_abilities::SpellRow;
    use nw_content::status_effects::{EffectSourceRow, StatusEffectSource};
    use nw_sim_core::mob_hit;

    use super::*;
    use crate::combat::test_support::{test_data_of, test_source};
    use crate::mob_ai::test_support::{TEST_MOB_ROW, TEST_MOB_TABLE};
    use crate::mobs::mob_entity;
    use crate::world::mob_shot::RowHit;
    use crate::world::spell_areas::NO_ARMOR_SHARE;
    use crate::world::tests::{
        CELL_M, NOW as FIGHT_MS, connection, hold_block, join, table, test_spawn, tick,
        world_with_spawns,
    };

    const NOW: u64 = 10_000;
    static NO_ARMS: HolderArms = HolderArms {
        weapon_tags: Vec::new(),
        off_hand: Vec::new(),
        loaded: None,
        on_cooldown: false,
    };
    const EXECUTE: &str = "Passive_Test_Execute";
    const PARENT: &str = "Passive_Test_Parent";
    const HELPER: &str = "Passive_Test_Parent_Helper";
    const KILL: &str = "Passive_Test_OnKill";

    const ELITE_BUFF: &str = "Test_Elite_Buff";
    const POISON: &str = "AI_PoisonOnHit_Damage";
    const MOB_X: f32 = CELL_M / 2.0;
    const PLAYER_AWAY_M: f32 = 2.0;
    const ATTACK: &str = "1H_Sword_Attack1";
    const TICK_MS: u64 = 33;

    /// The status effect `id` that lasts until it is taken off.
    pub(in crate::world) fn effect_row(id: &str) -> EffectSourceRow {
        EffectSourceRow {
            status_id: id.to_owned(),
            ..EffectSourceRow::default()
        }
    }

    /// A mob that fights player 1 and holds a buff that equips the ability `row`; it knows the
    /// spells `spells`, and there are the status effects `effects`.
    pub(in crate::world) fn fighting_mob(
        row: AbilityData,
        spells: Vec<SpellRow>,
        mut effects: Vec<EffectSourceRow>,
    ) -> SimWorld {
        let mut world = world_with_spawns(vec![test_spawn(MOB_X)]);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, 1, MOB_X + PLAYER_AWAY_M);
        let mut source = test_source();
        source
            .mob_spells
            .extend(spells.into_iter().map(|row| MobSpell {
                row,
                ranged: false,
                table: Some(TEST_MOB_TABLE.to_owned()),
                channel_s: None,
                place: nw_content::combat::SpellPlace::default(),
            }));
        world.combat.data = Arc::new(test_data_of(source));
        effects.push(EffectSourceRow {
            equip_ability: Some(row.ability_id.clone()),
            ..effect_row(ELITE_BUFF)
        });
        let content = Arc::make_mut(&mut world.content);
        content.status_effects = StatusEffectRules::build(StatusEffectSource {
            effects,
            ..StatusEffectSource::default()
        });
        content.passive_abilities = PassiveAbilities::build(&[row], []);
        fight(&mut world, FIGHT_MS);
        let rules = world.content.status_effects.clone();
        let server_ms = world.server_ms;
        assert!(
            world
                .mob_effects
                .entry(mob_entity(0))
                .or_default()
                .add_by_id(&rules, ELITE_BUFF, 1.0, mob_entity(0), server_ms)
        );
        world
    }

    /// Player 1 hits the mob at `now_ms`, which takes it as its target.
    fn fight(world: &mut SimWorld, now_ms: u64) {
        world
            .attack(&connection(1), mob_entity(0), ATTACK, now_ms)
            .expect("hit");
        tick(world, now_ms + TICK_MS);
        assert_eq!(world.mobs.target(mob_entity(0)), Some(1));
    }

    /// [`fighting_mob`] whose ability `id` casts `spell` on `event`.
    pub(in crate::world) fn elite(
        (id, event): (&str, &str),
        spell: SpellRow,
        effects: Vec<EffectSourceRow>,
    ) -> SimWorld {
        let ability = row(serde_json::json!({
            "ability_id": id, event: true, "cast_spell": spell.id,
        }));
        fighting_mob(ability, vec![spell], effects)
    }

    /// An area of a mob with the id `id`.
    fn area_spell(id: &str) -> SpellRow {
        SpellRow {
            id: id.to_owned(),
            types: None,
            shape: None,
            radius_m: Some(5.0),
            cast_distance_m: None,
            duration_ms: Some(5_000),
            damage_row: None,
            status_effects: Vec::new(),
            target_types: Some("Enemy".to_owned()),
            mana_cost: None,
            projectile: None,
            clear_on_exit: false,
            clear_on_end: false,
            secondary: None,
            tertiary: None,
            slice_lasting_ms: None,
            attach_to_owner: false,
            siphon: false,
            blasts: Vec::new(),
            ahead_box: None,
            slice_life_ms: None,
            areas_from_ms: None,
            keeps_old_life: false,
            split: None,
            pulses: Vec::new(),
            structures: false,
            spares_downed: false,
            rain: None,
            touch: None,
            thrown: None,
            gifts: Vec::new(),
            trail: None,
            casts: Vec::new(),
        }
    }

    /// `AI_PoisonOnHit_Damage` of build 25810808: 20 s, a tick each second, 0.05 of the hit.
    fn poison() -> EffectSourceRow {
        EffectSourceRow {
            base_duration_s: Some(20.0),
            tick_s: Some(1.0),
            stack_max: Some(1),
            hit_share: Some(-0.05),
            ..effect_row(POISON)
        }
    }

    /// A mob whose ability `id` puts [`POISON`] on who it hits.
    fn poisoner(id: &str) -> SimWorld {
        let ability = row(serde_json::json!({
            "ability_id": id, "on_hit": true, "other_apply_status_effect": POISON,
        }));
        fighting_mob(ability, Vec::new(), vec![poison()])
    }

    fn poisoned(world: &mut SimWorld) -> bool {
        let entity = world.player_by_number(1).expect("player");
        world
            .world
            .get::<Player>(entity)
            .expect("player")
            .status_effects
            .holds(lowercase_crc32(POISON))
    }

    /// A hit of the mob's test row lands on player 1.
    fn mob_hits(world: &mut SimWorld, now_ms: u64) {
        let at = world.mobs.get(mob_entity(0)).expect("mob").position;
        let row = RowHit::of(TEST_MOB_TABLE, TEST_MOB_ROW);
        world.mob_row_hit(mob_entity(0), (1, at), row, now_ms);
    }

    /// Retail (18 poisonings): the hit of `AI_PoisonOnHit` poisons. Inferred: a blocked one does
    /// not.
    #[test]
    fn a_landed_hit_of_a_poisoner_poisons_and_a_blocked_one_does_not() {
        for blocks in [false, true] {
            let mut world = poisoner("AI_PoisonOnHit");
            hold_block(&mut world, 1, blocks);
            assert!(!poisoned(&mut world));
            mob_hits(&mut world, FIGHT_MS + 2 * TICK_MS);
            assert_eq!(poisoned(&mut world), !blocks, "blocks: {blocks}");
        }
    }

    /// Retail (18 poisonings): a tick is 5 % of the mob's base before armor, whatever the hit dealt.
    #[test]
    fn a_poison_tick_is_a_share_of_the_mob_s_base_and_not_of_its_hit() {
        const POISON_SHARE: f64 = 0.05;
        for dealt in [1, 999] {
            let mut world = poisoner("AI_PoisonOnHit");
            let entity = world.player_by_number(1).expect("player");
            let health = |world: &SimWorld| {
                let vitals = world.world.get::<Vitals>(entity).expect("vitals");
                vitals.health.current()
            };
            let base = mob_hit(
                &world.mobs.get(mob_entity(0)).expect("mob").attack,
                NO_ARMOR_SHARE,
            );
            let tick = (f64::from(base.amount) * POISON_SHARE).round() as u32;
            let before = health(&world);
            world.run_mob_hit((mob_entity(0), entity), (None, dealt), FIGHT_MS + TICK_MS);
            world.tick_status_effects(FIGHT_MS + TICK_MS);
            assert!(tick > 0);
            assert_eq!(before - health(&world), tick, "a hit of {dealt}");
        }
    }

    /// Retail (a thorny boar): the player hit it for 227.0 and its thorns took 0.2 of that, times a
    /// resistance, without armor. Before, the thorns were the player's own.
    #[test]
    fn thorns_are_the_mob_s_and_take_a_share_of_the_player_s_hit_without_armor() {
        const THORNS: &str = "AI_HercyneBoar_ReturnDmg";
        const DEALT: u32 = 200;
        let ability = row(serde_json::json!({
            "ability_id": "Test_Thorns", "on_hit_taken": true,
            "other_apply_status_effect": THORNS,
        }));
        let effect = EffectSourceRow {
            base_duration_s: Some(20.0),
            tick_s: Some(1.0),
            hit_share: Some(-0.2),
            ..effect_row(THORNS)
        };
        let mut world = fighting_mob(ability, Vec::new(), vec![effect]);
        let entity = world.player_by_number(1).expect("player");
        world.run_mob_hit_taken((mob_entity(0), entity), (None, DEALT), FIGHT_MS + TICK_MS);
        let rules = world.content.status_effects.clone();
        let server_ms = world.server_ms;
        let mut player = world.world.get_mut::<Player>(entity).expect("player");
        let ticks = player
            .status_effects
            .tick(&rules, server_ms, f64::from(DEALT));
        let [tick] = ticks[..] else {
            panic!("one tick: {ticks:?}");
        };
        assert_eq!(tick.source, mob_entity(0));
        assert!((tick.health + 40.0).abs() < 1e-9, "{}", tick.health);
        assert_eq!(tick.armor, None);
    }

    /// Retail: an aura comes at the first target of a fight, and again only for a target after the
    /// mob had none.
    #[test]
    fn a_target_ability_runs_once_in_a_fight() {
        const LATER_MS: u64 = 5_000;
        let mut world = elite(
            ("AI_Frost_Aura", "on_target_set"),
            area_spell("AI_FrostAura"),
            Vec::new(),
        );
        world.tick_status_effects(FIGHT_MS);
        world.tick_status_effects(FIGHT_MS);
        assert_eq!(world.spell_areas.len(), 1, "once");
        world.mobs.forget(1);
        world.tick_status_effects(FIGHT_MS);
        world.tick_spell_areas(FIGHT_MS);
        assert!(world.spell_areas.is_empty(), "the fight is over");
        fight(&mut world, FIGHT_MS + LATER_MS);
        world.tick_status_effects(FIGHT_MS + LATER_MS);
        assert_eq!(world.spell_areas.len(), 1, "a new fight");
    }

    /// The buff's name shows and its ability does nothing: `ability` on a first target.
    fn starts_nothing_on_a_target(ability: &str) {
        let mut world = elite((ability, "on_target_set"), area_spell(ability), Vec::new());
        world.tick_status_effects(FIGHT_MS);
        assert!(world.spell_areas.is_empty(), "{ability}");
        assert!(
            world.mob_effects[&mob_entity(0)].holds(lowercase_crc32(ELITE_BUFF)),
            "{ability}: the buff stays"
        );
    }

    #[test]
    fn the_projectile_shield_buff_starts_nothing() {
        starts_nothing_on_a_target("AI_ProjectileShield");
    }

    #[test]
    fn the_pillar_goat_buff_does_nothing_on_a_hit() {
        let mut world = poisoner("AI_PillarGoat_Knockback");
        mob_hits(&mut world, FIGHT_MS + 2 * TICK_MS);
        assert!(!poisoned(&mut world));
    }

    pub(in crate::world) fn row(fields: serde_json::Value) -> AbilityData {
        serde_json::from_value(fields).expect("row")
    }

    /// An execute (more damage on a target below 30 %, stackable twice, a 2 s cooldown), a
    /// parent and its helper, and a kill passive that needs the parent.
    fn book() -> PassiveAbilities {
        let rows = [
            row(serde_json::json!({
                "ability_id": EXECUTE,
                "on_hit": true,
                "base_damage": 0.1,
                "target_comparison_type": "LessThan",
                "target_health_percent": 30,
                "is_stackable_ability": true,
                "is_stackable_max": 2,
                "activation_cooldown": 2.0
            })),
            row(serde_json::json!({
                "ability_id": PARENT,
                "on_hit_taken": true,
                "stamina": 5
            })),
            row(serde_json::json!({
                "ability_id": HELPER,
                "on_hit_taken": true,
                "required_equipped_ability_id": PARENT,
                "mana": 0.05
            })),
            row(serde_json::json!({
                "ability_id": KILL,
                "on_kill": true,
                "required_ability_id": PARENT,
                "dmg_pct_to_health": 0.1
            })),
        ];
        PassiveAbilities::build(&rows, [])
    }

    fn side(number: u64, health: f64) -> SideView {
        SideView {
            number,
            health,
            stamina: Some(1.0),
            mana: Some(1.0),
            categories: Vec::new(),
            grit: false,
            markers: Vec::new(),
            structure: false,
        }
    }

    fn event(triggers: &[Trigger], other_health: f64) -> PassiveEvent<'_> {
        PassiveEvent {
            triggers,
            row: None,
            dealt: true,
            distance_m: 1.0,
            holder: side(1, 1.0),
            other: Some(side(2, other_health)),
            arms: &NO_ARMS,
            crowds: None,
            equip_load: None,
            game_mode: None,
            mutated: false,
            in_combat: false,
            plays: None,
            script: None,
            cause: EventCause::default(),
        }
    }

    fn fired_ids(
        book: &PassiveAbilities,
        held: &[&str],
        ready: &PassiveReady,
        event: &PassiveEvent<'_>,
    ) -> Vec<(String, f64)> {
        let held: Vec<HeldAbility<'_>> = held.iter().map(|id| (*id, PLAIN_ABILITY)).collect();
        fired(
            book,
            &held,
            ready,
            event,
            (&StatusEffectRules::default(), (None, None)),
            NOW,
        )
        .into_iter()
        .map(|fired| (fired.ability.id.clone(), fired.potency))
        .collect()
    }

    #[test]
    fn a_side_holds_its_abilities_with_their_helpers_in_the_order_of_their_ids() {
        const HALF_POTENCY: f64 = 0.5;
        let of = |id: &str, required: &str, helped: &str| -> AbilityData {
            serde_json::from_value(serde_json::json!({
                "ability_id": id, "on_hit": true, "base_damage": 0.1,
                "is_stackable_ability": true, "is_stackable_max": 3,
                "required_ability_id": required, "required_equipped_ability_id": helped,
            }))
            .expect("row")
        };
        let book = PassiveAbilities::build(
            &[
                of("Z_Own", "", ""),
                of("M_Helper", "", "z_own"),
                of("A_Needs", "Point_No_Row", ""),
            ],
            [],
        );
        let usable = |held: &[HeldAbility<'_>]| -> Vec<(String, f64)> {
            HeldAbilities::of(&book, held)
                .usable(&book)
                .map(|(ability, potency)| (ability.id.clone(), potency))
                .collect()
        };
        let named = |id: &str, potency: f64| (id.to_owned(), potency);
        let own = [("Z_OWN", PLAIN_ABILITY), ("z_own", HALF_POTENCY)];
        assert_eq!(
            usable(&own),
            [
                named("M_Helper", PLAIN_ABILITY),
                named("Z_Own", PLAIN_ABILITY + HALF_POTENCY)
            ]
        );
        let needs = ("A_Needs", PLAIN_ABILITY);
        assert_eq!(usable(&[needs]), [], "without what it requires");
        assert_eq!(
            usable(&[needs, ("point_no_row", PLAIN_ABILITY)]),
            [named("A_Needs", PLAIN_ABILITY)]
        );
        assert_eq!(usable(&[("m_helper", PLAIN_ABILITY)]), [], "a helper alone");
    }

    /// Build 25810808 `Ability_Spear_BonusHvyDmgConsec`: "Deal 10% increased base damage on
    /// consecutive heavy attacks against a single target. (Max 3 stacks.)" The first success is
    /// the second hit (`FUN_1468a32f0`), and another target starts again.
    #[test]
    fn heavy_hits_in_a_row_on_one_target_grow_to_three_stacks() {
        const CONSECUTIVE: &str = "Ability_Spear_BonusHvyDmgConsec";
        const OTHER_TARGET: u64 = 9;
        let book = PassiveAbilities::build(
            &[row(serde_json::json!({
                "ability_id": CONSECUTIVE,
                "base_damage": 0.1,
                "max_consecutive_hits": 3,
                "num_consecutive_hits": 2,
                "on_hit": true
            }))],
            [],
        );
        let rules = StatusEffectRules::default();
        let ready = PassiveReady::default();
        let held = [(CONSECUTIVE, PLAIN_ABILITY)];
        let mut plays = PlayWindows::default();
        let mut hit = |target: u64| {
            let mut event = event(&[Trigger::Hit], 1.0);
            event.other = Some(side(target, 1.0));
            event.plays = Some(&plays);
            let fired = fired(&book, &held, &ready, &event, (&rules, (None, None)), NOW);
            let share = HitMods::of(&fired).damage_share;
            let judge = Judge {
                book: &book,
                event: &event,
                rules: &rules,
                effects: (None, None),
                now_ms: NOW,
            };
            let counts = judge.counted(&HeldAbilities::of(&book, &held), &fired);
            plays.counts = counts;
            share
        };
        let shares: Vec<f64> = [2, 2, 2, 2, 2, OTHER_TARGET]
            .into_iter()
            .map(&mut hit)
            .collect();
        for (share, stacks) in shares.iter().zip([0.0, 1.0, 2.0, 3.0, 3.0, 0.0]) {
            assert!((share - 0.1 * stacks).abs() < 1e-9, "{shares:?}");
        }
    }

    /// `Passive_WarHammer_CrowdCrusher_HPOnCCHit` (build 25810808): each hit of its ability counts,
    /// the start of another play leaves the count, and a hit of another attack ends it. Retail kept
    /// it through 144 starts of the body. Without `OnHit` the other hit leaves it too.
    #[test]
    fn a_hit_of_another_attack_ends_a_tracked_count() {
        const ON_ABILITY: &str = "Passive_WarHammer_CrowdCrusher_HPOnCCHit";
        const SHOCKWAVE: &str = "Warhammer_Damage_Shockwave";
        const LIGHT: &str = "Warhammer_Light1";
        let rules = StatusEffectRules::default();
        for (on_hit, after_other) in [(true, 0), (false, 2)] {
            let book = PassiveAbilities::build(
                &[row(serde_json::json!({
                    "ability_id": ON_ABILITY,
                    "damage_table_row": SHOCKWAVE,
                    "dmg_pct_to_health": 0.35,
                    "is_active_ability": !on_hit,
                    "number_of_hits_comparison_type": "LessThanOrEqual",
                    "number_of_tracked_hits": 3,
                    "on_hit": on_hit,
                    "track_hit_count": true
                }))],
                [],
            );
            let ability = book.get(ON_ABILITY).expect("the row");
            let held = HeldAbilities::of(&book, &[(ON_ABILITY, PLAIN_ABILITY)]);
            let mut plays = PlayWindows::default();
            let mut after = |row: &str| {
                let mut event = event(&[Trigger::Hit], 1.0);
                event.row = Some(RowKey::of("WarHammer", row));
                event.plays = Some(&plays);
                let judge = Judge {
                    book: &book,
                    event: &event,
                    rules: &rules,
                    effects: (None, None),
                    now_ms: NOW,
                };
                let counts = judge.counted(&held, &[]);
                plays.counts = counts;
                plays.play_starts(&[ability]);
                plays.hits(ability)
            };
            assert_eq!(
                [SHOCKWAVE, SHOCKWAVE, LIGHT].map(&mut after),
                [1, 2, after_other]
            );
        }
    }

    /// `Rapier_Slash_Mod2` (build 25810808) counts for its next slash from 1 again, hit or miss,
    /// and a second hit of one slash counts on.
    #[test]
    fn a_new_play_of_its_attack_starts_a_full_count_again() {
        const SLASH_COUNT: &str = "Rapier_Slash_Mod2";
        const SLASH: &str = "1H_Rapier_Slash";
        const TARGET: u64 = 2;
        let book = PassiveAbilities::build(
            &[row(serde_json::json!({
                "ability_id": SLASH_COUNT,
                "base_damage": 0.1,
                "damage_table_row": SLASH,
                "number_of_hits_comparison_type": "Equal",
                "number_of_tracked_hits": 1,
                "on_hit": true,
                "track_hit_count": true
            }))],
            [],
        );
        let ability = book.get(SLASH_COUNT).expect("the row");
        let mut plays = PlayWindows::default();
        let mut attack = |new_play: bool, hits: bool| {
            if new_play {
                plays.play_starts(&[ability]);
            }
            plays.attack_starts(&book, lowercase_crc32(SLASH));
            if hits {
                let count = plays.next_hit(ability, TARGET);
                plays.counts.insert(SLASH_COUNT.to_lowercase(), count);
            }
            plays.hits(ability)
        };
        assert_eq!(attack(true, true), 1);
        assert_eq!(attack(false, true), 2);
        assert_eq!(attack(true, true), 1);
        assert_eq!(attack(true, false), 0);
    }

    /// The client's list of the counts: whole at a change, without the ids when only a count
    /// changed, and none for the same counts.
    #[test]
    fn a_changed_hit_count_goes_to_the_client_once() {
        const COUNTED: &str = "passive_hatchet_berserk_3lightstoheavydmg";
        let mut plays = PlayWindows::default();
        assert_eq!(plays.with_hit_change(None, true), None);
        let ability = lowercase_crc32(COUNTED);
        let sent = |counts, ids, hits: &[(u32, u8)]| {
            Some(AbilityState::default().with_hits(PairVersions { counts, ids }, hits))
        };
        let hit = |plays: &mut PlayWindows, hits| {
            let count = HitCount {
                hits,
                succeeded: false,
                target: 2,
                earlier: false,
            };
            plays.counts.insert(COUNTED.to_owned(), count);
            plays.with_hit_change(None, false)
        };
        assert_eq!(
            hit(&mut plays, 1),
            sent(FIRST_VERSION, Some(FIRST_VERSION), &[(ability, 1)])
        );
        assert_eq!(plays.with_hit_change(None, false), None);
        assert_eq!(
            hit(&mut plays, 2),
            sent(FIRST_VERSION + 1, None, &[(ability, 2)])
        );
        plays.forget_hits(ability);
        assert_eq!(
            plays.with_hit_change(None, false),
            sent(FIRST_VERSION + 2, Some(FIRST_VERSION + 1), &[])
        );
    }

    /// `Global_Armor_RangeDefense_Physical` (build 25810808: `IsStackableAbility`, no
    /// `IsStackableMax`, `BaseDamageReduction` 0.016). The client's `FUN_1467ead40` adds the
    /// potencies of all its copies, those of gear score 700 armor (`ScalingPerGearScore`) here.
    #[test]
    fn a_stackable_perk_ability_adds_the_potency_of_each_worn_copy() {
        const PERK_ABILITY: &str = "Global_Armor_RangeDefense_Physical";
        const POTENCY: f64 = 2.0;
        let book = PassiveAbilities::build(
            &[row(serde_json::json!({
                "ability_id": PERK_ABILITY,
                "base_damage_reduction": 0.016,
                "is_stackable_ability": true,
                "on_hit_taken": true
            }))],
            [],
        );
        let taken = |held: &[HeldAbility<'_>]| {
            HitMods::of(&fired(
                &book,
                held,
                &PassiveReady::default(),
                &event(&[Trigger::HitTaken], 1.0),
                (&StatusEffectRules::default(), (None, None)),
                NOW,
            ))
            .taken_share
        };
        let two = [(PERK_ABILITY, POTENCY), (PERK_ABILITY, PLAIN_ABILITY)];
        assert!((taken(&two) - 0.016 * 3.0).abs() < 1e-9);
    }

    /// A row whose script condition does not hold does not fire (`WeaponHeldTenSeconds` of
    /// `AbilityTable_SetBonus_Focused_Perk2_NoSwap`, client `FUN_141827f50`), and its first heal
    /// of a cast on a target is one.
    #[test]
    fn a_script_condition_and_a_first_heal_gate_their_rows() {
        const HELD_LONG: &str = "WeaponHeldTenSeconds";
        const FOCUSED: &str = "AbilityTable_SetBonus_Focused_Perk2_NoSwap";
        let book = PassiveAbilities::build(
            &[row(serde_json::json!({
                "ability_id": FOCUSED,
                "limit_on_healed_to_first_cast": true,
                "on_healed": true,
                "slayer_script_condition": HELD_LONG,
                "stamina": 5
            }))],
            [],
        );
        let holding = BTreeSet::from([lowercase_crc32(HELD_LONG)]);
        assert_eq!(book.script_conditions_of([FOCUSED]), holding);
        let ready = PassiveReady::default();
        let fires = |script, first_heal| {
            let mut event = event(&[Trigger::Healed], 1.0);
            event.script = script;
            event.cause.first_heal = first_heal;
            !fired_ids(&book, &[FOCUSED], &ready, &event).is_empty()
        };
        assert!(fires(Some(&holding), true));
        assert!(!fires(None, true), "the script says no");
        assert!(!fires(Some(&holding), false), "a later heal");
        let mut ready = PassiveReady::default();
        let cast = CastOf {
            row: None,
            at_ms: NOW,
        };
        assert!(ready.first_heal(cast, 2, NOW));
        assert!(!ready.first_heal(cast, 2, NOW + 1));
        assert!(ready.first_heal(cast, 3, NOW + 1), "another ally");
    }

    /// `GlobalPerk_Artifact_Set1_TowerShieldPerk` (build 25810808): its `ElementalArmor` holds
    /// with no hit, though its row names `OnHitTaken` and asks for elemental damage (client
    /// `FUN_1467a2970` tests the holder's own conditions alone).
    #[test]
    fn a_lasting_effect_of_an_event_row_holds_with_no_event() {
        const SHIELD: &str = "GlobalPerk_Artifact_Set1_TowerShieldPerk";
        let book = PassiveAbilities::build(
            &[row(serde_json::json!({
                "ability_id": SHIELD,
                "base_damage_reduction": 0.13,
                "damage_category": "Elemental",
                "elemental_armor": 0.1,
                "on_hit_taken": true,
                "require_reaction": true
            }))],
            [],
        );
        let mut nothing = event(&[], 1.0);
        nothing.other = None;
        nothing.dealt = false;
        let effects = (&StatusEffectRules::default(), (None, None));
        let held = [(SHIELD, PLAIN_ABILITY)];
        let ready = PassiveReady::default();
        assert_eq!(
            standing(&book, &held, &ready, &nothing, effects, NOW).len(),
            1
        );
        assert!(fired(&book, &held, &ready, &nothing, effects, NOW).is_empty());
    }

    #[test]
    fn a_hit_fires_the_held_ability_whose_condition_holds_with_its_copies_capped() {
        let book = book();
        let ready = PassiveReady::default();
        let held = [EXECUTE, EXECUTE, EXECUTE];
        assert!(
            fired_ids(&book, &held, &ready, &event(&[Trigger::Hit], 0.5)).is_empty(),
            "a target above 30 %"
        );
        assert_eq!(
            fired_ids(&book, &held, &ready, &event(&[Trigger::Hit], 0.2)),
            [(EXECUTE.to_owned(), 2.0)],
            "three copies, at most two count"
        );
        assert!(
            fired_ids(&book, &[], &ready, &event(&[Trigger::Hit], 0.2)).is_empty(),
            "not held"
        );
        assert!(
            fired_ids(&book, &held, &ready, &event(&[Trigger::HitTaken], 0.2)).is_empty(),
            "another trigger"
        );
    }

    /// Build 25810808 `Passive_Musket_Trapper_StamDMGPenetrate` (Weakened Defense): its hit
    /// meets 0.9 of the armor, and its blocked hit takes 1.5 times the guard's stamina.
    #[test]
    fn weakened_defense_passes_armor_and_takes_more_guard_stamina() {
        let row: AbilityData = serde_json::from_value(serde_json::json!({
            "ability_id": "Passive_Musket_Trapper_StamDMGPenetrate",
            "on_hit": true,
            "on_blocked_hit": true,
            "attack_type": "Light",
            "damage_is_ranged": true,
            "weapon_tag": "Rifle",
            "armor_penetration": 0.1,
            "block_damage": 0.5
        }))
        .expect("row");
        let ability = PassiveAbility::of_row(&row).expect("passive");
        assert!(
            ability.unread_effects.is_empty(),
            "{:?}",
            ability.unread_effects
        );
        let mods = HitMods::of(&[Fired {
            ability: &ability,
            potency: PLAIN_ABILITY,
            scale: 1.0,
            health: 1.0,
        }]);
        assert!((mods.armor_scale(HitAim::default()) - 0.9).abs() < 1e-9);
        assert!((mods.block_stamina_scale() - 1.5).abs() < 1e-9);
        let plain = HitMods::default();
        assert!((plain.armor_scale(HitAim::default()) - 1.0).abs() < 1e-9);
        assert!((plain.block_stamina_scale() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn a_fired_ability_waits_its_activation_cooldown() {
        let book = book();
        let mut ready = PassiveReady::default();
        let execute = book.get(EXECUTE).expect("execute");
        ready.fired(execute, NOW - 1);
        assert!(
            fired_ids(&book, &[EXECUTE], &ready, &event(&[Trigger::Hit], 0.2)).is_empty(),
            "inside its 2 s"
        );
        ready.fired(execute, NOW - 2_000);
        assert_eq!(
            fired_ids(&book, &[EXECUTE], &ready, &event(&[Trigger::Hit], 0.2)).len(),
            1,
            "after it"
        );
    }

    #[test]
    fn a_helper_comes_with_its_ability_and_a_required_ability_must_be_held() {
        let book = book();
        let ready = PassiveReady::default();
        assert_eq!(
            fired_ids(&book, &[PARENT], &ready, &event(&[Trigger::HitTaken], 1.0)),
            [(PARENT.to_owned(), 1.0), (HELPER.to_owned(), 1.0)]
        );
        assert!(
            fired_ids(&book, &[KILL], &ready, &event(&[Trigger::Kill], 0.0)).is_empty(),
            "the kill passive needs its parent"
        );
        assert_eq!(
            fired_ids(
                &book,
                &[KILL, PARENT],
                &ready,
                &event(&[Trigger::Kill], 0.0)
            ),
            [(KILL.to_owned(), 1.0)]
        );
    }

    #[test]
    fn the_hit_changes_add_up_by_copies() {
        let book = book();
        let execute = book.get(EXECUTE).expect("execute");
        let mods = HitMods::of(&[Fired {
            ability: execute,
            potency: 2.0,
            scale: 1.0,
            health: 1.0,
        }]);
        assert!((mods.damage_share - 0.2).abs() < 1e-9);
        assert!((mods.dealt_share_for(HitAim::default()) - 0.2).abs() < 1e-9);
        let aimed = HitMods {
            headshot_share: 0.1,
            headshot_penetration: 0.045,
            behind_share: 0.3,
            ..mods.clone()
        };
        assert!(
            (aimed.dealt_share_for(HitAim::default()) - 0.2).abs() < 1e-9,
            "a plain hit"
        );
        let head = HitAim {
            headshot: true,
            ..HitAim::default()
        };
        assert!((aimed.armor_scale(head) - 0.955).abs() < 1e-9);
        assert!((aimed.armor_scale(HitAim::default()) - 1.0).abs() < 1e-9);
        assert!((aimed.dealt_share_for(head) - 0.3).abs() < 1e-9);
        assert_eq!(
            head.triggers().collect::<Vec<_>>(),
            [Trigger::HeadShot],
            "its own trigger"
        );
        assert!((mods.taken_scale() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn a_condition_on_a_mob_of_another_sim_does_not_hold() {
        let book = book();
        let mut remote = event(&[Trigger::Hit], 0.2);
        remote.other = None;
        assert!(fired_ids(&book, &[EXECUTE], &PassiveReady::default(), &remote).is_empty());
    }
}
