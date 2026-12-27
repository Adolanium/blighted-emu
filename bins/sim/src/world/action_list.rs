// SPDX-License-Identifier: AGPL-3.0-or-later
//! The action list of a player: the held abilities that its client counts as under way, each with
//! a count (children 3 and 4 of [`AbilityState`]).
//!
//! Observed (`FUN_146935600`, `FUN_1468a32f0`, `FUN_146772650`, `FUN_146768520`,
//! `FUN_1469098f0`; 149,094 lists of 776 retail ledgers, in which each of the 317 abilities has one
//! of these reasons): an entry comes, at the end of the list, when
//! - a fragment of its `InSequence` starts, and goes when an attack starts while none plays;
//! - a fragment of its `AfterSequence` starts, and goes when an attack starts after its `Duration`
//!   or while its other conditions do not hold;
//! - it fires and has an `ActivationCooldown`, and goes when an attack starts after that time;
//! - it fires and takes status effects off its holder: the count is how many it took, and it
//!   stays;
//! - a character comes into its crowd volume: the count is how many are there, and it stays;
//! - its `MaxHealth` counts for its holder, and it stays.
//!
//! An attack starts in the record in which its damage window opens, with its shot, or with its
//! spell. An entry goes too when its ability is no longer held and its cooldown is over.

use std::collections::HashMap;
use std::sync::Arc;

use bevy_ecs::entity::Entity;
use nw_content::passive_abilities::{
    Condition, Effect, PassiveAbilities, PassiveAbility, Side, Trigger,
};
use nw_content::status_effects::RowKey;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::AbilityState;

use super::passives::{EventCause, NO_OTHER, PassiveReady, SentPairs, after_play};
use super::slayer::BODY_LAYER;
use super::{Player, SimWorld};

/// An ability under way.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    /// Its lowercase id.
    id: String,
    count: u8,
    /// When the time of its `AfterSequence` ends, server ms.
    after_play_ends_ms: u64,
}

/// The abilities under way of a player, and what its client has of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ActionList {
    entries: Vec<Entry>,
    /// The entries its client has.
    sent: SentPairs,
}

/// The fragments of `ability`'s `InSequence` with a time.
fn in_sequence(ability: &PassiveAbility) -> Option<&[u32]> {
    ability
        .conditions
        .iter()
        .find_map(|condition| match condition {
            Condition::PlaysFor { fragments, ms } if *ms > 0 => Some(fragments.as_slice()),
            _ => None,
        })
}

/// The fragments of `ability`'s `AfterSequence`.
fn after_sequence(ability: &PassiveAbility) -> Option<&[u32]> {
    ability
        .conditions
        .iter()
        .find_map(|condition| match condition {
            Condition::PlayEnded(fragments) => Some(fragments.as_slice()),
            _ => None,
        })
}

/// Whether `ability` takes status effects off its holder.
fn takes_effects_off(ability: &PassiveAbility) -> bool {
    ability.effects.iter().any(|effect| {
        matches!(
            effect,
            Effect::RemoveOwn(_)
                | Effect::Cleanse {
                    side: Side::Holder,
                    ..
                }
        )
    })
}

/// A count of a few characters or effects as the client's list has it.
fn small(count: u32) -> u8 {
    u8::try_from(count).unwrap_or(u8::MAX)
}

impl ActionList {
    /// The entry of the lowercase ability id `id`, a new one at the end when it has none.
    fn entry(&mut self, id: &str) -> &mut Entry {
        let place = self
            .entries
            .iter()
            .position(|entry| entry.id == id)
            .unwrap_or_else(|| {
                self.entries.push(Entry {
                    id: id.to_owned(),
                    count: 0,
                    after_play_ends_ms: 0,
                });
                self.entries.len() - 1
            });
        &mut self.entries[place]
    }

    /// The fragment `fragment` starts at `now_ms` for the holder of the abilities `held`.
    pub(super) fn play_starts(&mut self, held: &[&PassiveAbility], fragment: u32, now_ms: u64) {
        let lists = |fragments: Option<&[u32]>| {
            fragments.is_some_and(|fragments| fragments.contains(&fragment))
        };
        for ability in held {
            if lists(in_sequence(ability)) {
                self.entry(&ability.id.to_lowercase());
            }
            if lists(after_sequence(ability)) {
                self.entry(&ability.id.to_lowercase()).after_play_ends_ms =
                    now_ms + ability.duration_ms;
            }
        }
    }

    /// `ability` fired and took `taken` status effects off its holder.
    pub(super) fn fired(&mut self, ability: &PassiveAbility, taken: u32) {
        let takes_off = takes_effects_off(ability);
        if ability.cooldown_ms == 0 && !takes_off {
            return;
        }
        let entry = self.entry(&ability.id.to_lowercase());
        if takes_off {
            entry.count = small(taken);
        }
    }

    /// Whether an entry waits for the end of its `AfterSequence` time, by `book`.
    fn waits_after_play(&self, book: &PassiveAbilities) -> bool {
        self.entries.iter().any(|entry| {
            book.get(&entry.id)
                .is_some_and(|ability| after_sequence(ability).is_some())
        })
    }

    /// An attack starts at `now_ms` while the holder's layers play `playing`; the other conditions
    /// of the `AfterSequence` abilities `holding` (lowercase ids) hold. Gives back the
    /// `AfterSequence` abilities that go (CRC-32 of the lowercase id).
    fn attack_starts(
        &mut self,
        (book, ready): (&PassiveAbilities, &PassiveReady),
        playing: &[u32],
        holding: &[String],
        now_ms: u64,
    ) -> Vec<u32> {
        let mut after_play_over = Vec::new();
        self.entries.retain(|entry| {
            let Some(ability) = book.get(&entry.id) else {
                return false;
            };
            let plays = in_sequence(ability)
                .is_none_or(|list| list.iter().any(|fragment| playing.contains(fragment)));
            let after_play = after_sequence(ability).is_none()
                || (now_ms < entry.after_play_ends_ms && holding.contains(&entry.id));
            let cooled = ability.cooldown_ms > 0
                && ability.duration_ms == 0
                && ready.ready(&entry.id, now_ms);
            if !after_play {
                after_play_over.push(lowercase_crc32(&entry.id));
            }
            plays && after_play && !cooled
        });
        after_play_over
    }

    /// The holder holds the abilities `held` at `now_ms`; those of `healthy` (lowercase ids) add
    /// to its max health, and `crowds` are the characters in the crowd volumes of each.
    pub(super) fn holds(
        &mut self,
        held: &[&PassiveAbility],
        healthy: &[String],
        crowds: &HashMap<String, u32>,
        ready: &PassiveReady,
        now_ms: u64,
    ) {
        for id in healthy {
            self.entry(id);
        }
        let mut crowds: Vec<(&String, u32)> =
            crowds.iter().map(|(id, count)| (id, *count)).collect();
        crowds.sort_unstable();
        for (id, count) in crowds {
            if count > 0 || self.entries.iter().any(|entry| entry.id == *id) {
                self.entry(id).count = small(count);
            }
        }
        self.entries.retain(|entry| {
            held.iter()
                .any(|ability| ability.id.eq_ignore_ascii_case(&entry.id))
                || !ready.ready(&entry.id, now_ms)
        });
    }

    /// `state` with the action list when it changed since the client got it, or all of it with its
    /// `first` card.
    pub(super) fn with_change(
        &mut self,
        state: Option<AbilityState>,
        first: bool,
    ) -> Option<AbilityState> {
        let now: Vec<(u32, u8)> = self
            .entries
            .iter()
            .map(|entry| (lowercase_crc32(&entry.id), entry.count))
            .collect();
        let Some(versions) = self.sent.change(&now, first) else {
            return state;
        };
        Some(state.unwrap_or_default().with_actions(versions, &now))
    }
}

impl SimWorld {
    /// The layers of player `entity` play the fragments `playing` (CRC-32 of the lowercase name)
    /// from `now_ms` on, and those of `started` start, each on its layer. Observed (30 retail
    /// recordings): only a start on the body's layer ends a hit count.
    pub(super) fn plays_changed(
        &mut self,
        entity: Entity,
        (playing, started): (&[u32], &[(u8, u32)]),
        now_ms: u64,
    ) {
        let content = Arc::clone(&self.content);
        let held = if started.is_empty() {
            Vec::new()
        } else {
            self.usable_abilities(&content, entity, now_ms)
        };
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        player
            .plays
            .play(&content.passive_abilities, playing, now_ms);
        for (layer, fragment) in started {
            if usize::from(*layer) == BODY_LAYER {
                player.plays.play_starts(&held);
            }
            player.action_list.play_starts(&held, *fragment, now_ms);
        }
    }

    /// An attack of player `entity` with the damage row `damage_id` starts at `now_ms`, while its
    /// layers play `playing`. Observed (3 retail recordings): the hit count of an `AfterSequence`
    /// ability goes with its entry (`Rapier_Slash_Mod2` in 116 of 117).
    pub(super) fn action_attack_starts(
        &mut self,
        entity: Entity,
        (damage_id, playing): (&str, &[u32]),
        now_ms: u64,
    ) {
        let content = Arc::clone(&self.content);
        let book = &content.passive_abilities;
        let waits = self
            .world
            .get::<Player>(entity)
            .is_some_and(|player| player.action_list.waits_after_play(book));
        let row = self
            .combat
            .data
            .attack(damage_id)
            .map(|row| RowKey::of(&row.table, &row.damage_id));
        let holding = if waits {
            self.with_event(
                &content,
                (entity, NO_OTHER),
                (&[Trigger::AfterSequence], EventCause::default()),
                (row, false),
                now_ms,
                |held, ready, event, effects| {
                    after_play(book, held, ready, event, effects, now_ms)
                        .iter()
                        .map(|fired| fired.ability.id.to_lowercase())
                        .collect()
                },
            )
            .unwrap_or_default()
        } else {
            Vec::new()
        };
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            let player = &mut *player;
            for ability in player.action_list.attack_starts(
                (book, &player.passives),
                playing,
                &holding,
                now_ms,
            ) {
                player.plays.forget_hits(ability);
            }
            if let Some(row) = row {
                player.plays.attack_starts(book, row.row);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nw_content::generated::AbilityData;
    use nw_messages::PairVersions;
    use nw_messages::items::FIRST_VERSION;

    const CONSTITUTION: &str = "Con_Bonus_100_1";
    const EMPOWER: &str = "Ability_Perk_Weapon_EmpowerOnCrit";
    const SWAP: &str = "Ability_Perk_Ring_OnSwap_CritChanceTilNextHit";
    const SHARE: &str = "Upgrade_Lifestaff_OrbofProtection_ShareBuffs";
    const ORB: &str = "Ability_Life_Saff_OrbofProtection";
    const LIGHT: &str = "Magic_Staff_Cast_Primary_C1";
    const BEACON: &str = "Ability_Life_Staff_Beacon";
    const DODGE: &str = "Dodge_Roll_Fast";
    const REMOVES: &str = "Upgrade_Greatsword_Burst_1";
    const CROWD: &str = "Passive_Greataxe_Mauler_DmgWhenFoesNear";
    const AFTER_DODGE: &str = "Passive_Lifestaff_Protection_HealingOnDodge";

    fn book(rows: serde_json::Value) -> PassiveAbilities {
        let rows: Vec<AbilityData> = serde_json::from_value(rows).expect("rows");
        PassiveAbilities::build(&rows, [])
    }

    /// The rows of build 25810808 that the runs below need.
    fn retail_book() -> PassiveAbilities {
        book(serde_json::json!([
            { "ability_id": CONSTITUTION, "max_health": 0.03 },
            {
                "ability_id": EMPOWER,
                "on_crit": true,
                "self_apply_status_effect": "Status_ItemPerk_Weapon_OnCritEmpower",
                "activation_cooldown": 7.0
            },
            {
                "ability_id": SWAP,
                "on_weapon_swap": true,
                "self_apply_status_effect": "Status_ItemPerk_Ring_OnSwap_CritChance",
                "activation_cooldown": 3.0
            },
            {
                "ability_id": SHARE,
                "on_healed": true,
                "in_sequence": ORB,
                "in_sequence_time": 0.1,
                "self_apply_status_effect": "Status_Ability_Lifestaff_OrbofProtection"
            },
            {
                "ability_id": REMOVES,
                "ability_list": "Ability_Greatsword_Burst",
                "ability_trigger": "AfterPerform",
                "remove_status_effects": "AbilitySpecific",
                "status_effect_categories_list": "Debuff",
                "num_status_effects_to_remove": 2
            },
            {
                "ability_id": CROWD,
                "num_around_me": 2,
                "num_around_comparison_type": "GreaterThan",
                "self_apply_status_effect": "Status_Passive_Greataxe_Mauler_DmgWhenFoesNear"
            },
            {
                "ability_id": AFTER_DODGE,
                "after_sequence": DODGE,
                "duration": 2.0,
                "self_apply_status_effect": "Status_Passive_Lifestaff_Protection_HealingOnDodge"
            }
        ]))
    }

    /// A player with the abilities `held` of `book`.
    struct Holder<'a> {
        book: &'a PassiveAbilities,
        held: Vec<&'a PassiveAbility>,
        ready: PassiveReady,
        list: ActionList,
        playing: Vec<u32>,
    }

    impl<'a> Holder<'a> {
        fn of(book: &'a PassiveAbilities, held: &[&str]) -> Self {
            Self {
                book,
                held: held.iter().map(|id| book.get(id).expect("a row")).collect(),
                ready: PassiveReady::default(),
                list: ActionList::default(),
                playing: Vec::new(),
            }
        }

        fn fires(&mut self, id: &str, taken: u32, now_ms: u64) {
            let ability = self.book.get(id).expect("a row");
            self.ready.fired(ability, now_ms);
            self.list.fired(ability, taken);
        }

        fn plays(&mut self, fragment: &str, now_ms: u64) {
            self.playing = vec![lowercase_crc32(fragment)];
            self.list.play_starts(&self.held, self.playing[0], now_ms);
        }

        fn attacks(&mut self, holding: &[&str], now_ms: u64) {
            let holding: Vec<String> = holding.iter().map(|id| id.to_lowercase()).collect();
            self.list
                .attack_starts((self.book, &self.ready), &self.playing, &holding, now_ms);
        }

        fn stands(&mut self, healthy: &[&str], crowds: &[(&str, u32)], now_ms: u64) {
            let healthy: Vec<String> = healthy.iter().map(|id| id.to_lowercase()).collect();
            let crowds = crowds
                .iter()
                .map(|(id, count)| (id.to_lowercase(), *count))
                .collect();
            self.list
                .holds(&self.held, &healthy, &crowds, &self.ready, now_ms);
        }

        /// The list its client has after the state of now.
        fn sent(&mut self) -> Vec<(u32, u8)> {
            self.list.with_change(None, false);
            self.list.sent.pairs.clone()
        }
    }

    fn listed(ids: &[(&str, u8)]) -> Vec<(u32, u8)> {
        ids.iter()
            .map(|(id, count)| (lowercase_crc32(id), *count))
            .collect()
    }

    /// `Playthrough_Part_19` from 2,007.278 s: a player takes its life staff in hand, casts the
    /// orb, a light heal and the beacon. Each step has retail's list after it.
    #[test]
    fn the_list_of_a_healer_goes_as_in_retail() {
        const EMPOWERED_MS: u64 = 1_990_000;
        let book = retail_book();
        let mut healer = Holder::of(&book, &[CONSTITUTION, EMPOWER, SWAP, SHARE]);
        healer.stands(&[CONSTITUTION], &[], EMPOWERED_MS);
        healer.fires(EMPOWER, 0, EMPOWERED_MS);
        assert_eq!(healer.sent(), listed(&[(CONSTITUTION, 0), (EMPOWER, 0)]));
        healer.fires(SWAP, 0, 2_007_311);
        assert_eq!(
            healer.sent(),
            listed(&[(CONSTITUTION, 0), (EMPOWER, 0), (SWAP, 0)])
        );
        healer.plays(ORB, 2_008_345);
        assert_eq!(
            healer.sent(),
            listed(&[(CONSTITUTION, 0), (EMPOWER, 0), (SWAP, 0), (SHARE, 0)])
        );
        healer.attacks(&[], 2_008_481);
        assert_eq!(
            healer.sent(),
            listed(&[(CONSTITUTION, 0), (SWAP, 0), (SHARE, 0)])
        );
        healer.plays(LIGHT, 2_009_210);
        healer.attacks(&[], 2_009_342);
        assert_eq!(healer.sent(), listed(&[(CONSTITUTION, 0), (SWAP, 0)]));
        healer.plays(BEACON, 2_011_496);
        healer.attacks(&[], 2_011_644);
        assert_eq!(healer.sent(), listed(&[(CONSTITUTION, 0)]));
    }

    /// The client gets a new list only when an ability or a count changed, and only the counts when
    /// no ability did.
    #[test]
    fn a_changed_action_list_goes_to_the_client_once() {
        let book = retail_book();
        let mut player = Holder::of(&book, &[REMOVES]);
        assert_eq!(player.list.with_change(None, true), None);
        player.fires(REMOVES, 2, 0);
        let sent = |counts, ids, count| {
            let list = listed(&[(REMOVES, count)]);
            Some(AbilityState::default().with_actions(PairVersions { counts, ids }, &list))
        };
        assert_eq!(
            player.list.with_change(None, false),
            sent(FIRST_VERSION, Some(FIRST_VERSION), 2)
        );
        player.fires(REMOVES, 2, 0);
        assert_eq!(player.list.with_change(None, false), None);
        player.fires(REMOVES, 0, 0);
        assert_eq!(
            player.list.with_change(None, false),
            sent(FIRST_VERSION + 1, None, 0)
        );
        assert_eq!(player.sent(), listed(&[(REMOVES, 0)]));
        player.attacks(&[], 0);
        assert_eq!(player.sent(), listed(&[(REMOVES, 0)]), "it stays");
        player.held.clear();
        player.stands(&[], &[], 0);
        assert_eq!(player.sent(), []);
    }

    /// A crowd entry comes with the first character and stays at 0 when the last one left; an
    /// entry on its cooldown outlives its weapon.
    #[test]
    fn a_crowd_entry_stays_and_a_cooldown_outlives_its_weapon() {
        const AFTER_COOLDOWN_MS: u64 = 3_000;
        let book = retail_book();
        let mut player = Holder::of(&book, &[CROWD, SWAP]);
        player.stands(&[], &[(CROWD, 0)], 0);
        assert_eq!(player.sent(), []);
        player.stands(&[], &[(CROWD, 3)], 0);
        assert_eq!(player.sent(), listed(&[(CROWD, 3)]));
        player.stands(&[], &[(CROWD, 0)], 0);
        assert_eq!(player.sent(), listed(&[(CROWD, 0)]));
        player.fires(SWAP, 0, 0);
        player.held.clear();
        player.stands(&[], &[], AFTER_COOLDOWN_MS - 1);
        assert_eq!(player.sent(), listed(&[(SWAP, 0)]));
        player.stands(&[], &[], AFTER_COOLDOWN_MS);
        assert_eq!(player.sent(), []);
    }

    /// Retail kept the entry of this row at each of 37 attacks in the 2 s after a dodge, and
    /// `Passive_Greatsword_Off_8` (0.1 s) at none of 2,298.
    #[test]
    fn an_entry_after_a_dodge_stays_while_its_time_runs_and_its_conditions_hold() {
        let book = retail_book();
        let ends_ms = book.get(AFTER_DODGE).expect("the row").duration_ms;
        let mut player = Holder::of(&book, &[AFTER_DODGE]);
        player.plays(DODGE, 0);
        player.plays(LIGHT, 0);
        player.attacks(&[AFTER_DODGE], ends_ms - 1);
        assert_eq!(player.sent(), listed(&[(AFTER_DODGE, 0)]));
        player.attacks(&[AFTER_DODGE], ends_ms);
        assert_eq!(player.sent(), []);
        player.plays(DODGE, ends_ms);
        player.attacks(&[], ends_ms + 1);
        assert_eq!(player.sent(), []);
    }
}
