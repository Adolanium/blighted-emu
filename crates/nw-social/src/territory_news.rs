// SPDX-License-Identifier: AGPL-3.0-or-later
//! The territory lines of the system chat (1886 `ReceiveLocalizedSystemChatMessage`): a war
//! declared, an influence race window that started and one that ended.
//!
//! Observed (retail captures, `local-data/capture-index.tsv` text lines): each is a system line
//! ([`ChatMessage::system`]) whose body is a localization key, with its parameters.
//! - `@ui_war_declared_chat_notification` on the War channel, with the parameters `guild1`,
//!   `territoryName` (the territory's name key) and `guild2` in that order (the decoded retail
//!   line of `nw_messages::social::chat`). Inferred: `guild1` is the attacker and `guild2` the
//!   defender (the text "{guild1} has declared war on {guild2}"); it comes when the lottery is
//!   drawn, and every online player hears it.
//! - `@ui_influence_race_started` and `@ui_influence_race_ended_faction<N>` on the System channel
//!   with `territoryName`, N the owner's faction. Inferred: the start line comes at the start of
//!   the race window ([`RACE_WINDOW_MS`] before the conflict slot), the end line at the slot, and
//!   the players in that territory hear them. Unknown: the end line of a race without an owner
//!   (no capture holds `ui_influence_race_ended_nowinner`); our choice sends none.

use std::collections::BTreeMap;

use nw_db::{RACE_WINDOW_MS, TerritoryConflict, in_race_window};
use nw_messages::social::SocialPush;
use nw_messages::social::chat::{ChatChannel, ChatMessage, ChatPush};
use uuid::Uuid;

use crate::effects::Effect;
use crate::world::SocialWorld;

/// The CRC-32 of the parameter name `guild1`.
const GUILD1: u32 = 0xc2ad_d5aa;
/// The CRC-32 of the parameter name `territoryName`.
const TERRITORY_NAME: u32 = 0xf951_eee8;
/// The CRC-32 of the parameter name `guild2`.
const GUILD2: u32 = 0x5ba4_8410;
/// The key of a declared war.
const WAR_DECLARED: &str = "@ui_war_declared_chat_notification";
/// The key of a started race window.
const RACE_STARTED: &str = "@ui_influence_race_started";
/// The key of an ended race, before the owner's faction.
const RACE_ENDED: &str = "@ui_influence_race_ended_faction";
/// A race line this late is dropped: the service was down when it was due (our choice).
const LINE_LATE_MS: u64 = 60_000;

/// A race line due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RaceLine {
    /// The race window of the territory started.
    Started(u16),
    /// The race of the territory ended at its slot; the owner's faction.
    Ended(u16, u8),
}

/// The race windows the service saw start, to tell when they start and end.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RaceNews {
    /// The slot of each running window, by territory.
    windows: BTreeMap<u16, u64>,
}

impl RaceNews {
    /// The race lines due at Unix ms `now_ms` from `conflicts` and the owners' factions
    /// `owners` (territory, faction): a window that started, a window whose slot came.
    pub fn step(
        &mut self,
        conflicts: &[TerritoryConflict],
        owners: &[(u16, u8)],
        now_ms: u64,
    ) -> Vec<RaceLine> {
        let mut lines = Vec::new();
        for conflict in conflicts {
            let slot = conflict.next_slot_ms;
            if !in_race_window(slot, now_ms) {
                continue;
            }
            let start = slot - RACE_WINDOW_MS;
            if self.windows.insert(conflict.territory, slot) != Some(slot)
                && now_ms.saturating_sub(start) < LINE_LATE_MS
            {
                lines.push(RaceLine::Started(conflict.territory));
            }
        }
        let ended: Vec<(u16, u64)> = self
            .windows
            .iter()
            .filter(|(_, slot)| now_ms >= **slot)
            .map(|(territory, slot)| (*territory, *slot))
            .collect();
        for (territory, slot) in ended {
            self.windows.remove(&territory);
            let owner = owners.iter().find(|(id, _)| *id == territory);
            if let Some((_, faction)) = owner
                && now_ms - slot < LINE_LATE_MS
            {
                lines.push(RaceLine::Ended(territory, *faction));
            }
        }
        lines
    }
}

/// The system line `key` on `channel` with `parameters`.
fn system_line(channel: ChatChannel, key: String, parameters: Vec<(u32, String)>) -> SocialPush {
    SocialPush::Chat(ChatPush::LocalizedSystem {
        message: ChatMessage::system(channel, key),
        parameters,
    })
}

impl SocialWorld {
    /// The name key of `territory` (the content table `territory-names`).
    fn territory_key(&self, territory: u16) -> Option<String> {
        self.rules.territory_names.get(&territory).cloned()
    }

    /// Tells every online player that `attacker` declared war on `defender` for `territory`.
    pub(crate) fn tell_war_declared(&mut self, territory: u16, attacker: Uuid, defender: Uuid) {
        let name = |company: Uuid| {
            self.companies
                .get(&company)
                .map(|state| state.record.name.clone())
        };
        let (Some(key), Some(attacker), Some(defender)) = (
            self.territory_key(territory),
            name(attacker),
            name(defender),
        ) else {
            tracing::warn!(territory, "war line not sent: a name is not known");
            return;
        };
        let everyone: Vec<Uuid> = self
            .people
            .iter()
            .filter(|(_, person)| person.online.is_some())
            .map(|(character, _)| *character)
            .collect();
        let line = system_line(
            ChatChannel::War,
            WAR_DECLARED.to_owned(),
            vec![
                (GUILD1, attacker),
                (TERRITORY_NAME, key),
                (GUILD2, defender),
            ],
        );
        self.push(&everyone, line);
    }

    /// Tells the players in each line's territory the race lines `lines`.
    pub fn race_lines(&mut self, lines: Vec<RaceLine>) -> Vec<Effect> {
        for line in lines {
            let (territory, key) = match line {
                RaceLine::Started(territory) => (territory, RACE_STARTED.to_owned()),
                RaceLine::Ended(territory, faction) => {
                    (territory, format!("{RACE_ENDED}{faction}"))
                }
            };
            let Some(name) = self.territory_key(territory) else {
                tracing::warn!(
                    territory,
                    "race line not sent: the territory name is not known"
                );
                continue;
            };
            let here: Vec<Uuid> = self
                .people
                .iter()
                .filter(|(_, person)| {
                    person
                        .online
                        .as_ref()
                        .is_some_and(|online| online.territories.contains(&territory))
                })
                .map(|(character, _)| *character)
                .collect();
            let push = system_line(ChatChannel::System, key, vec![(TERRITORY_NAME, name)]);
            self.push(&here, push);
        }
        std::mem::take(&mut self.out)
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::social::chat::RECEIVE_LOCALIZED_SYSTEM_MESSAGE_TYPE_INDEX;

    use super::*;
    use crate::world::tests::{NOW_MS, character, join, player, pushes, sim, world};

    /// A made-up conflict slot.
    const SLOT_MS: u64 = 1_781_973_903_663;
    const DAY_MS: u64 = 86_400_000;
    const TERRITORY: u16 = 10;
    const TERRITORY_KEY: &str = "@CutlassKeys";

    fn race(next_slot_ms: u64) -> TerritoryConflict {
        TerritoryConflict {
            territory: TERRITORY,
            influence: [0; 3],
            race_start_ms: SLOT_MS - 49_500_000,
            conflict_faction: 0,
            conflict_start_ms: 0,
            lottery_end_ms: 0,
            war_dec_faction: 0,
            next_slot_ms,
        }
    }

    #[test]
    fn the_race_lines_come_at_the_window_start_and_at_the_slot() {
        let mut news = RaceNews::default();
        let owners = [(TERRITORY, 2)];
        let start = SLOT_MS - RACE_WINDOW_MS;
        assert!(news.step(&[race(SLOT_MS)], &owners, start - 1).is_empty());
        assert_eq!(
            news.step(&[race(SLOT_MS)], &owners, start + 4),
            [RaceLine::Started(TERRITORY)]
        );
        assert!(
            news.step(&[race(SLOT_MS)], &owners, start + 5_000)
                .is_empty()
        );
        // At the slot the next slot is the next day's, with or without a conflict.
        let next = SLOT_MS + DAY_MS;
        assert_eq!(
            news.step(&[race(next)], &owners, SLOT_MS + 4),
            [RaceLine::Ended(TERRITORY, 2)]
        );
        assert!(
            news.step(&[race(next)], &owners, SLOT_MS + 5_000)
                .is_empty()
        );
    }

    #[test]
    fn a_late_window_start_has_no_line_but_its_end_has() {
        let mut news = RaceNews::default();
        let owners = [(TERRITORY, 3)];
        assert!(
            news.step(&[race(SLOT_MS)], &owners, SLOT_MS - 600_000)
                .is_empty()
        );
        assert_eq!(
            news.step(&[race(SLOT_MS + DAY_MS)], &owners, SLOT_MS + 1),
            [RaceLine::Ended(TERRITORY, 3)]
        );
    }

    #[test]
    fn a_race_without_an_owner_ends_with_no_line() {
        let mut news = RaceNews::default();
        let start = SLOT_MS - RACE_WINDOW_MS;
        assert_eq!(
            news.step(&[race(SLOT_MS)], &[], start + 1),
            [RaceLine::Started(TERRITORY)]
        );
        assert!(
            news.step(&[race(SLOT_MS + DAY_MS)], &[], SLOT_MS + 1)
                .is_empty()
        );
    }

    #[test]
    fn the_players_in_the_territory_hear_the_race_lines() {
        let mut world = world();
        world
            .rules
            .territory_names
            .insert(TERRITORY, TERRITORY_KEY.to_owned());
        join(&mut world, 1, "Ann", "sim-a");
        let mut here = player(2, "Bob", "sim-a");
        here.territories = vec![TERRITORY];
        world.input(&sim("sim-a"), nw_bus::SocialInput::Joined(here), NOW_MS);
        let effects = world.race_lines(vec![RaceLine::Ended(TERRITORY, 2)]);
        let heard = pushes(&effects, RECEIVE_LOCALIZED_SYSTEM_MESSAGE_TYPE_INDEX);
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].0, [character(2)]);
        let SocialPush::Chat(ChatPush::LocalizedSystem {
            message,
            parameters,
        }) = &heard[0].1
        else {
            panic!("a system line");
        };
        assert_eq!(message.channel, ChatChannel::System.wire());
        assert_eq!(message.body, "@ui_influence_race_ended_faction2");
        assert_eq!(parameters, &[(TERRITORY_NAME, TERRITORY_KEY.to_owned())]);
    }

    #[test]
    fn a_territory_without_a_name_key_gets_no_line() {
        let mut world = world();
        let mut here = player(2, "Bob", "sim-a");
        here.territories = vec![TERRITORY];
        world.input(&sim("sim-a"), nw_bus::SocialInput::Joined(here), NOW_MS);
        let effects = world.race_lines(vec![RaceLine::Started(TERRITORY)]);
        assert!(pushes(&effects, RECEIVE_LOCALIZED_SYSTEM_MESSAGE_TYPE_INDEX).is_empty());
    }
}
