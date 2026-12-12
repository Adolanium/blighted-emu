// SPDX-License-Identifier: AGPL-3.0-or-later
//! The emotes a player may play, from `javelindata_emotedefinitions` (`EmoteData`) and the emote
//! entitlements of `javelindata_entitlements`, by the emote id the client's input record carries
//! (`nw_messages::client_input::InputRecord::emote_id`: the CRC-32 of the emote's lowercase
//! `UniqueTagID`).
//!
//! An emote of `IsEntitlement` 0 is free; one of `IsEntitlement` 1 plays only for an account
//! that holds an enabled entitlement of `RewardType` `Emote` whose `Reward(s)` names the emote
//! (build 25810808: 160 enabled emote entitlements, one emote each). Observed (`NewWorld.exe`
//! build 25810808): `IsEmoteEnabled` (`FUN_142c5c4e0`) holds only when the emote controller
//! answers the record's emote id (`(controller + 0x98)` vtable slot 0x18); Inferred: that answer
//! is whether the emote is enabled and the account may play it.

use std::collections::HashMap;

use nw_formats::objectstream::lowercase_crc32;

use crate::generated::{EmoteData, EntitlementData, Tables};

/// The `RewardType` of an emote entitlement.
const EMOTE_REWARD: &str = "Emote";
/// The `IsEnabled` and `IsEntitlement` value that is on.
const FLAG_ON: i64 = 1;

/// One emote a player may play.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Emote {
    /// Its `FragmentName`: the fragment the `Emote` action plays.
    fragment: String,
    /// The entitlements (`UniqueTagID`, lowercase) that let an account play it; `None` for a
    /// free emote.
    entitlements: Option<Vec<String>>,
}

/// The enabled emotes by emote id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmoteTable {
    by_id: HashMap<u32, Emote>,
}

impl EmoteTable {
    /// The emotes of `tables`.
    pub fn from_tables(tables: &Tables) -> Self {
        let emotes: Vec<&EmoteData> = tables
            .emote_data
            .iter()
            .flat_map(|table| &table.rows)
            .collect();
        let entitlements: Vec<&EntitlementData> = tables
            .entitlement_data
            .iter()
            .flat_map(|table| &table.rows)
            .collect();
        Self::build(&emotes, &entitlements)
    }

    /// The enabled emotes of the rows `emotes`, with the enabled emote entitlements of
    /// `entitlements`.
    pub fn build(emotes: &[&EmoteData], entitlements: &[&EntitlementData]) -> Self {
        let granting = |emote: &str| -> Vec<String> {
            entitlements
                .iter()
                .filter(|row| {
                    row.is_enabled
                        && row
                            .reward_type
                            .as_deref()
                            .is_some_and(|kind| kind.eq_ignore_ascii_case(EMOTE_REWARD))
                        && row
                            .reward_s
                            .as_deref()
                            .is_some_and(|reward| reward.eq_ignore_ascii_case(emote))
                })
                .map(|row| row.unique_tag_id.to_lowercase())
                .collect()
        };
        Self {
            by_id: emotes
                .iter()
                .filter(|row| row.is_enabled == FLAG_ON && !row.fragment_name.is_empty())
                .map(|row| {
                    let emote = Emote {
                        fragment: row.fragment_name.clone(),
                        entitlements: (row.is_entitlement == FLAG_ON)
                            .then(|| granting(&row.unique_tag_id)),
                    };
                    (lowercase_crc32(&row.unique_tag_id), emote)
                })
                .collect(),
        }
    }

    /// The fragment of the emote of id `id` for an account that holds the entitlements for which
    /// `holds` is true (it gets a lowercase `UniqueTagID`); `None` for an id of no enabled emote
    /// and for an emote the account may not play.
    pub fn fragment_for(&self, id: u32, holds: impl Fn(&str) -> bool) -> Option<&str> {
        let emote = self.by_id.get(&id)?;
        let allowed = emote
            .entitlements
            .as_ref()
            .is_none_or(|needed| needed.iter().any(|entitlement| holds(entitlement)));
        allowed.then_some(emote.fragment.as_str())
    }

    /// The fragments of every enabled emote.
    pub fn fragments(&self) -> impl Iterator<Item = &str> {
        self.by_id.values().map(|emote| emote.fragment.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emote(unique: &str, fragment: &str, enabled: bool, entitlement: bool) -> EmoteData {
        EmoteData {
            attribution_id: None,
            chat_box_text: String::new(),
            display_description: String::new(),
            display_group: String::new(),
            display_name: String::new(),
            display_priority: 0,
            emote_duration: None,
            emote_store_camera_override: None,
            fragment_name: fragment.to_owned(),
            gatherable_tags: None,
            has_cooldown: 0,
            is_enabled: i64::from(enabled),
            is_entitlement: i64::from(entitlement),
            is_premium_emote: 0,
            secondary_slash_command: None,
            slash_command: None,
            status_effect_timer: None,
            ui_image: None,
            ui_image_hi_res: None,
            unique_tag_id: unique.to_owned(),
        }
    }

    fn entitlement(unique: &str, emote: &str, enabled: bool) -> EntitlementData {
        EntitlementData {
            achievement_id: None,
            description: None,
            display_name: None,
            entitlement_index: 0,
            entitlement_info: None,
            icon: None,
            is_consumable: None,
            is_enabled: enabled,
            notes: None,
            objective_id: None,
            required_entitlements: None,
            reward_s: Some(emote.to_owned()),
            reward_type: Some(EMOTE_REWARD.to_owned()),
            source_type: Some("Store".to_owned()),
            unique_tag_id: unique.to_owned(),
        }
    }

    /// Rows of build 25810808: `Emote_Wave` is free; `Emote_DanceSwing1` plays the fragment
    /// `Emote_SwingDance_1` (its id is that of its `UniqueTagID`: retail capture `Emotes`, row
    /// 15 `2999674720`) and needs its entitlement; `Emote_Flex1` is not enabled.
    #[test]
    fn an_emote_plays_by_its_id_when_it_is_free_or_held() {
        const DANCE_SWING_ID: u32 = 2_999_674_720;
        let emotes = [
            emote("Emote_Wave", "Emote_Wave", true, false),
            emote("Emote_DanceSwing1", "Emote_SwingDance_1", true, true),
            emote("Emote_Flex1", "Emote_Flex1", false, false),
        ];
        let entitlements = [
            entitlement("swingdance", "Emote_DanceSwing1", true),
            entitlement("old_swingdance", "Emote_DanceSwing1", false),
        ];
        let table = EmoteTable::build(
            &emotes.iter().collect::<Vec<_>>(),
            &entitlements.iter().collect::<Vec<_>>(),
        );
        let none = |_: &str| false;
        assert_eq!(
            table.fragment_for(lowercase_crc32("Emote_Wave"), none),
            Some("Emote_Wave")
        );
        assert_eq!(table.fragment_for(DANCE_SWING_ID, none), None);
        assert_eq!(
            table.fragment_for(DANCE_SWING_ID, |held| held == "swingdance"),
            Some("Emote_SwingDance_1")
        );
        assert_eq!(
            table.fragment_for(DANCE_SWING_ID, |held| held == "old_swingdance"),
            None,
            "a disabled entitlement grants nothing"
        );
        assert_eq!(
            table.fragment_for(lowercase_crc32("Emote_Flex1"), none),
            None
        );
        let mut fragments: Vec<&str> = table.fragments().collect();
        fragments.sort_unstable();
        assert_eq!(fragments, ["Emote_SwingDance_1", "Emote_Wave"]);
    }
}
