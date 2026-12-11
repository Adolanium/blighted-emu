// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tag sources of the player's action lists (`SetMannequinTagFromSource TagSource`,
//! `TagSourceOptions`, `FUN_142b91030`): what the paper doll slots, the gatherable and the
//! crafting station the player uses give its tag state ([`CageWorld::source_tags`]) and the
//! gatherable's fragment ([`CageWorld::source_fragment`]). One home for the sim's runner engine
//! and the bot's own state check, which runs the same lists on the client's side.
//!
//! [`CageWorld::source_tags`]: nw_formats::mannequin::CageWorld::source_tags
//! [`CageWorld::source_fragment`]: nw_formats::mannequin::CageWorld::source_fragment

use nw_content::combat::CombatData;
use nw_content::player_attacks::{hand_tags, stance_tags};
use nw_content::player_cage::{GATHERABLE_SOURCE, INTERACTION_SOURCE, PlayerCage, STATION_SOURCE};
use nw_messages::paperdoll::slot;

use crate::cage_runner::SHEATHED_HAND_TAG;

/// The tag source of the paper doll slots (`SetMannequinTagFromSource TagSource`).
pub const PAPERDOLL_SOURCE: &str = "PaperdollSlot";
/// The slot alias of the weapon in the hand.
pub const ACTIVE_MAIN_HAND: &str = "ACTIVE_MAIN_HAND_WEAPON";
/// The off-hand slot group: every off-hand slot alias (`ACTIVE_OFF_HAND_WEAPON`) names it
/// ([`slot_key`]).
pub const OFF_HAND: &str = "OFF_HAND";
/// The slot aliases of the main-hand options, with their paperdoll slots.
pub const MAIN_HAND_OPTIONS: [(&str, u32); 3] = [
    ("MAIN_HAND_OPTION_1", slot::MAIN_HAND_OPTION_1),
    ("MAIN_HAND_OPTION_2", slot::MAIN_HAND_OPTION_2),
    ("MAIN_HAND_OPTION_3", slot::MAIN_HAND_OPTION_3),
];

/// The key of slot alias `alias` for the tests of what it holds and of its sheathe: an
/// off-hand alias names the [`OFF_HAND`] group, any other alias is its own key.
pub fn slot_key(alias: &str) -> &str {
    if alias.contains(OFF_HAND) {
        OFF_HAND
    } else {
        alias
    }
}

/// The slot keys ([`slot_key`]) that hold an item, for the tests of what a slot holds
/// (`IfItemInSlot`, `IfHasWeaponPrerequisites`, `IfItemInSlotEquippable`): the weapon in the hand
/// when `hand`, the off-hand item worn with it ([`OFF_HAND`]) when `off_hand`, and each main-hand
/// option slot that holds an item by `worn` (its paper doll slot). Observed in the player ability
/// lists, the aliases `IfItemInSlot` tests: `MAIN_HAND_OPTION_1` and `_2` 762 times each,
/// `ACTIVE_MAIN_HAND_WEAPON` 39, `ACTIVE_OFF_HAND_WEAPON` 19.
pub fn filled_slots(hand: bool, off_hand: bool, worn: impl Fn(u32) -> bool) -> Vec<&'static str> {
    let mut filled = Vec::new();
    if hand {
        filled.push(ACTIVE_MAIN_HAND);
    }
    if off_hand {
        filled.push(OFF_HAND);
    }
    filled.extend(
        MAIN_HAND_OPTIONS
            .iter()
            .filter(|(_, slot_id)| worn(*slot_id))
            .map(|(alias, _)| *alias),
    );
    filled
}

/// Whether the slot of alias `slot` holds an item, by the slot keys `filled` that do
/// ([`filled_slots`]).
pub fn holds_item(filled: &[&str], slot: &str) -> bool {
    filled.contains(&slot_key(slot))
}

/// The stance tags of weapon item `item` (`1H_Melee,Sword`); `None` for an item of no stance.
pub fn weapon_tags(data: &CombatData, item: &str) -> Option<Vec<String>> {
    data.weapon_of_item(item)
        .and_then(|weapon| data.stance(weapon.stance))
        .map(|stance| stance_tags(&stance.tags))
}

/// The Mannequin tags of off-hand item `item` (a shield): its stance tags (`MannequinTag`,
/// `Shield_OH`) and its `OffHandMannequinTag` tags, each once.
pub fn off_hand_tags(data: &CombatData, item: &str) -> Vec<String> {
    hand_tags(
        &weapon_tags(data, item).unwrap_or_default(),
        data.off_hand_tags_of_item(item),
    )
}

/// The Mannequin tags of the items in the paper doll slots: those of the weapon stance of the
/// weapon in the hand, of the off-hand item worn with it and of the weapon in each main-hand
/// option slot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlotTags {
    active: Vec<String>,
    /// The tags of the off-hand item worn with the weapon in the hand ([`off_hand_tags`]).
    off_hand: Vec<String>,
    /// The stance tags of the weapon in each main-hand option slot that holds one, by alias.
    options: Vec<(&'static str, Vec<String>)>,
}

impl SlotTags {
    /// The tags of a player whose hand holds weapon item `held` with off-hand item `off_hand`
    /// and whose paper doll slot `slot` holds the item `worn(slot)`.
    pub fn of<S: AsRef<str>>(
        data: &CombatData,
        (held, off_hand): (Option<&str>, Option<&str>),
        worn: impl Fn(u32) -> Option<S>,
    ) -> Self {
        Self {
            active: held
                .and_then(|item| weapon_tags(data, item))
                .unwrap_or_default(),
            off_hand: off_hand
                .map(|item| off_hand_tags(data, item))
                .unwrap_or_default(),
            options: MAIN_HAND_OPTIONS
                .iter()
                .filter_map(|(alias, slot_id)| {
                    Some((*alias, weapon_tags(data, worn(*slot_id)?.as_ref())?))
                })
                .collect(),
        }
    }

    /// The tags of the weapon in the hand.
    pub fn active(&self) -> &[String] {
        &self.active
    }

    /// The weapon class tags the hand gives a record's frame: the drawn weapon's, else the
    /// sheathed hand's [`SHEATHED_HAND_TAG`]. The server and the bot take the same tags. VM bot
    /// run 2026-12-08 (`moves-9`): the bot's frame had no tag with the weapon away, so the great
    /// sword tags of its draws stayed and it walked with the drawn sword's `Strafe` (`1064`)
    /// where the server's `Unarmed` put them out (`2421`).
    pub fn hand_tags(&self, drawn: bool) -> Vec<String> {
        if drawn {
            self.active.clone()
        } else {
            vec![SHEATHED_HAND_TAG.to_owned()]
        }
    }

    /// The tags of the item in the slot of alias `slot` (`ACTIVE_MAIN_HAND_WEAPON`,
    /// `ACTIVE_OFF_HAND_WEAPON`, `MAIN_HAND_OPTION_2`, ...); none for another slot. Observed
    /// (`player-cage.json`, build 25810808): 151 `SetMannequinTagFromSource` states read the
    /// off-hand alias; without its tags a sword and shield block played the sword-only
    /// `Block_UpperBody_1H_Melee` (`4449`) where the client plays `Block_UpperBody_Shield_OH`
    /// (`4993`; live 2026-12-10 15:05 UTC).
    pub fn in_slot(&self, slot: &str) -> Vec<&str> {
        let tags = if slot == ACTIVE_MAIN_HAND {
            Some(self.active.as_slice())
        } else if slot_key(slot) == OFF_HAND {
            Some(self.off_hand.as_slice())
        } else {
            self.options
                .iter()
                .find(|(alias, _)| *alias == slot)
                .map(|(_, tags)| tags.as_slice())
        };
        tags.unwrap_or_default()
            .iter()
            .map(String::as_str)
            .collect()
    }
}

/// What the gatherable, the crafting station and the interaction animation the player uses give
/// its runner ([`GATHERABLE_SOURCE`], [`STATION_SOURCE`], [`INTERACTION_SOURCE`]): the
/// gatherable's and the station's Mannequin tags, the gatherable's fragment and the interaction
/// animation's start fragment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Interacting<'a> {
    gatherable: Option<&'a str>,
    gatherable_fragment: Option<&'a str>,
    station: Option<&'a str>,
    animation_fragment: Option<&'a str>,
}

impl<'a> Interacting<'a> {
    /// The sources of a player that gathers with gathering action `gather_action` and fragment
    /// `gather_fragment` (the gatherable's `GatheringAction` and `GatheringFragment`), uses
    /// the crafting station of entry `station` (`m_craftingStationEntry`), as the player grid
    /// `cage` names their tags ([`PlayerCage::gather_tag`], [`PlayerCage::station_tag`]), and
    /// asks for the interaction animation whose start fragment is `animation_fragment`.
    pub fn of(
        cage: &'a PlayerCage,
        (gather_action, gather_fragment): (Option<&str>, Option<&'a str>),
        station: Option<&str>,
        animation_fragment: Option<&'a str>,
    ) -> Self {
        Self {
            gatherable: gather_action.and_then(|action| cage.gather_tag(action)),
            gatherable_fragment: gather_fragment,
            station: station.and_then(|entry| cage.station_tag(entry)),
            animation_fragment,
        }
    }

    /// The tags of source `source` (any case): the gatherable's or the station's tag, none for
    /// another source.
    fn tags_of(&self, source: &str) -> Option<&'a str> {
        if source.eq_ignore_ascii_case(GATHERABLE_SOURCE) {
            self.gatherable
        } else if source.eq_ignore_ascii_case(STATION_SOURCE) {
            self.station
        } else {
            None
        }
    }

    /// The fragment of source `source` (any case): the gatherable's, the interaction
    /// animation's, none for another source.
    pub fn fragment_of(&self, source: &str) -> Option<&'a str> {
        if source.eq_ignore_ascii_case(GATHERABLE_SOURCE) {
            self.gatherable_fragment
        } else if source.eq_ignore_ascii_case(INTERACTION_SOURCE) {
            self.animation_fragment
        } else {
            None
        }
    }
}

/// The Mannequin tags tag source `source` (any case) gives for paper doll slot alias `slot`: the
/// tags `in_slot(slot)` of the item in the slot for [`PAPERDOLL_SOURCE`], else those of
/// `interacting`.
pub fn source_tags<'s>(
    (source, slot): (&str, &str),
    in_slot: impl FnOnce(&str) -> Vec<&'s str>,
    interacting: &Interacting<'_>,
) -> Vec<String> {
    if source.eq_ignore_ascii_case(PAPERDOLL_SOURCE) {
        in_slot(slot).into_iter().map(str::to_owned).collect()
    } else {
        interacting
            .tags_of(source)
            .into_iter()
            .map(str::to_owned)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn cage() -> PlayerCage {
        PlayerCage {
            gather_tags: BTreeMap::from([("Mining".to_owned(), "Mining".to_owned())]),
            station_tags: BTreeMap::from([("Smelting3".to_owned(), "Smelting_Craft".to_owned())]),
            ..PlayerCage::default()
        }
    }

    /// The lists' off-hand alias and the runner's own key name one slot group; a main-hand
    /// alias stays its own key (`Sword_ShieldBash`: `ItemInSlot ACTIVE_OFF_HAND_WEAPON`).
    #[test]
    fn every_off_hand_alias_has_the_off_hand_key() {
        const LIST_ALIAS: &str = "ACTIVE_OFF_HAND_WEAPON";
        assert_eq!(slot_key(LIST_ALIAS), OFF_HAND);
        assert_eq!(slot_key(OFF_HAND), OFF_HAND);
        assert_eq!(slot_key(ACTIVE_MAIN_HAND), ACTIVE_MAIN_HAND);
        assert_eq!(slot_key(MAIN_HAND_OPTIONS[1].0), MAIN_HAND_OPTIONS[1].0);
    }

    #[test]
    fn the_gatherable_and_the_station_give_their_tags_and_the_gatherable_its_fragment() {
        let cage = cage();
        let using = Interacting::of(
            &cage,
            (Some("mining"), Some("Emote_Pondering")),
            Some("SMELTING3"),
            None,
        );
        let none = |_: &str| Vec::new();
        assert_eq!(
            source_tags(("interactinggatherable", ""), none, &using),
            ["Mining"]
        );
        assert_eq!(
            source_tags((STATION_SOURCE, ""), none, &using),
            ["Smelting_Craft"]
        );
        assert_eq!(
            using.fragment_of(GATHERABLE_SOURCE),
            Some("Emote_Pondering")
        );
        assert_eq!(using.fragment_of(STATION_SOURCE), None);
        let idle = Interacting::default();
        assert!(source_tags((GATHERABLE_SOURCE, ""), none, &idle).is_empty());
        assert_eq!(idle.fragment_of(GATHERABLE_SOURCE), None);
        assert_eq!(using.fragment_of(INTERACTION_SOURCE), None);
    }

    /// The inn bed of live play 2026-12-09 (17:11:14 UTC, kind 64): its slice names
    /// `HousingItemLieOnBedMirror`, whose start fragment is `Interact_Bed_Mirror`; the source
    /// gives no tag (the client function that answers its tags is Unknown).
    #[test]
    fn the_interaction_source_gives_the_animation_start_fragment_and_no_tag() {
        const BED_MIRROR_FRAGMENT: &str = "Interact_Bed_Mirror";
        let cage = cage();
        let lying = Interacting::of(&cage, (None, None), None, Some(BED_MIRROR_FRAGMENT));
        assert_eq!(lying.fragment_of("interaction"), Some(BED_MIRROR_FRAGMENT));
        assert_eq!(lying.fragment_of(GATHERABLE_SOURCE), None);
        let none = |_: &str| Vec::new();
        assert!(source_tags((INTERACTION_SOURCE, ""), none, &lying).is_empty());
    }

    #[test]
    fn the_paperdoll_source_gives_the_tags_of_the_item_in_the_slot() {
        let in_slot = |slot: &str| {
            if slot == "MAIN_HAND_OPTION_1" {
                vec!["1H_Melee", "Sword"]
            } else {
                Vec::new()
            }
        };
        let idle = Interacting::default();
        assert_eq!(
            source_tags((PAPERDOLL_SOURCE, "MAIN_HAND_OPTION_1"), in_slot, &idle),
            ["1H_Melee", "Sword"]
        );
        assert!(source_tags((PAPERDOLL_SOURCE, "OFF_HAND"), in_slot, &idle).is_empty());
    }

    /// The lists set the shield's tags from the off-hand alias (`SetMannequinTagFromSource`
    /// `ACTIVE_OFF_HAND_WEAPON`, 151 states of build 25810808): a sword and shield player's
    /// off-hand slot gives `Shield_OH` (and a tower shield's `TowerShield`), the hand its sword.
    #[test]
    fn the_off_hand_alias_gives_the_tags_of_the_off_hand_item() {
        let tags = |list: &[&str]| list.iter().map(|tag| (*tag).to_owned()).collect();
        let slots = SlotTags {
            active: tags(&["1H_Melee", "Sword"]),
            off_hand: tags(&["Shield_OH", "TowerShield"]),
            options: Vec::new(),
        };
        assert_eq!(
            slots.in_slot("ACTIVE_OFF_HAND_WEAPON"),
            ["Shield_OH", "TowerShield"]
        );
        assert_eq!(slots.in_slot(ACTIVE_MAIN_HAND), ["1H_Melee", "Sword"]);
        assert!(
            SlotTags::default()
                .in_slot("ACTIVE_OFF_HAND_WEAPON")
                .is_empty()
        );
    }
}
