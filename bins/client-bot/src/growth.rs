// SPDX-License-Identifier: AGPL-3.0-or-later
//! What play itself must bring a character, with no button for it: experience, the progress of
//! its weapon masteries and trade skills, status effects that come and end, and achievements (a
//! charted area is one). The report names what grew in a run; what did not grow is no fail, for
//! the run may have had no reason for it.

use std::collections::{BTreeMap, BTreeSet};

use nw_formats::objectstream::lowercase_crc32;
use nw_messages::keyed_list::KeyedList;
use nw_messages::{MemberState, SlotUpdate};

/// The trade skills (`CategoricalProgressionId`).
const TRADESKILLS: [&str; 19] = [
    "Logging",
    "Mining",
    "Harvesting",
    "Skinning",
    "Fishing",
    "Smelting",
    "Woodworking",
    "Leatherworking",
    "Weaving",
    "Stonecutting",
    "Weaponsmithing",
    "Armoring",
    "Engineering",
    "Jewelcrafting",
    "Arcana",
    "Cooking",
    "Furnishing",
    "Camping",
    "Musician",
];

/// The rank and the points inside it of one progression.
pub type Progress = (u16, u64);

/// The growth of one bot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Growth {
    ids: Vec<u32>,
    ranks: Vec<u16>,
    points: Vec<u64>,
    /// The progress of each progression when the bot first saw it.
    first: BTreeMap<u32, Progress>,
    first_experience: Option<u32>,
    experience: Option<u32>,
    /// The effects on the bot now, and how many came and ended.
    effects: BTreeSet<u16>,
    came: u32,
    ended: u32,
    /// The achievements the bot had first and has now.
    achieved: Option<(u32, u32)>,
}

impl Growth {
    /// Reads what `update`, of the own character, tells of it.
    pub fn read(&mut self, update: &SlotUpdate) {
        for member in &update.members {
            match &member.state {
                MemberState::Progression(state) => {
                    self.experience = state.experience.or(self.experience);
                    self.first_experience = self.first_experience.or(self.experience);
                }
                MemberState::CategoricalProgression(state) => {
                    if let Some(ids) = &state.progression_ids {
                        ids.apply_to(&mut self.ids);
                    }
                    if let Some(ranks) = &state.ranks {
                        ranks.apply_to(&mut self.ranks);
                    }
                    if let Some(points) = &state.points {
                        points.apply_to(&mut self.points);
                    }
                    if self.first.is_empty() {
                        self.first = self.progress().collect();
                    }
                }
                MemberState::StatusEffects(state) => {
                    if let Some(effects) = &state.local {
                        self.read_effects(effects);
                    }
                }
                _ => {}
            }
        }
    }

    /// Takes the count of the achievements the character holds now.
    pub fn note_achievements(&mut self, held: u32) {
        let (first, _) = self.achieved.unwrap_or((held, held));
        self.achieved = Some((first, held));
    }

    /// Whether the status effect `key` (its place among the client's sorted effect ids) is on the
    /// character.
    pub fn has_effect(&self, key: u16) -> bool {
        self.effects.contains(&key)
    }

    fn read_effects<V>(&mut self, effects: &KeyedList<u16, V>) {
        let mut now = self.effects.clone();
        match effects {
            KeyedList::Full(full) => now = full.elements.iter().map(|(key, _)| *key).collect(),
            KeyedList::Changes(changes) => {
                for change in changes {
                    match change.value {
                        Some(_) => now.insert(change.key),
                        None => now.remove(&change.key),
                    };
                }
            }
        }
        self.came += count(now.difference(&self.effects).count());
        self.ended += count(self.effects.difference(&now).count());
        self.effects = now;
    }

    fn progress(&self) -> impl Iterator<Item = (u32, Progress)> + '_ {
        self.ids
            .iter()
            .zip(self.ranks.iter().zip(&self.points))
            .map(|(id, (rank, points))| (*id, (*rank, *points)))
    }

    /// The points of the progression `id` (a CRC-32 of its lowercase id), such as the tokens of
    /// a war.
    pub fn points_of(&self, id: u32) -> u64 {
        self.progress()
            .find(|(of, _)| *of == id)
            .map_or(0, |(_, (_, points))| points)
    }

    /// The own progress in the trade skill `skill`: rank 0 with no state of it.
    pub fn skill(&self, skill: &str) -> Progress {
        let id = lowercase_crc32(skill);
        self.progress()
            .find(|(of, _)| *of == id)
            .map_or_else(Progress::default, |(_, progress)| progress)
    }

    /// The progress of each trade skill the character has.
    pub fn skills(&self) -> BTreeMap<u32, Progress> {
        let skills = TRADESKILLS.map(lowercase_crc32);
        self.progress()
            .filter(|(id, _)| skills.contains(id))
            .collect()
    }

    /// The report lines; `masteries` are the ids of the weapon masteries.
    pub fn lines(&self, masteries: &[&str]) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some((first, now)) = self.first_experience.zip(self.experience)
            && now > first
        {
            lines.push(format!("experience {first} -> {now}"));
        }
        for (id, (rank, points)) in self.progress() {
            let (first_rank, first_points) = self.first.get(&id).copied().unwrap_or_default();
            if (rank, points) > (first_rank, first_points) {
                let name = masteries
                    .iter()
                    .chain(&TRADESKILLS)
                    .find(|name| lowercase_crc32(name) == id)
                    .map_or_else(|| format!("progression {id}"), |name| (*name).to_owned());
                lines.push(format!(
                    "{name} rank {first_rank} ({first_points}) -> {rank} ({points})"
                ));
            }
        }
        if self.came > 0 {
            lines.push(format!(
                "{} status effects came, {} ended",
                self.came, self.ended
            ));
        }
        if let Some((first, now)) = self.achieved
            && now > first
        {
            lines.push(format!("achievements {first} -> {now}"));
        }
        lines
    }
}

fn count(items: usize) -> u32 {
    u32::try_from(items).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use nw_messages::categorical::{CategoricalProgressionState, MasteryEntry};

    use super::*;
    use crate::world::tests::own_update;

    #[test]
    fn a_skill_that_grew_is_named_with_its_first_and_last_rank() {
        let state = |rank, points| {
            let entry = MasteryEntry {
                progression_id: lowercase_crc32("Mining"),
                rank,
                points,
            };
            MemberState::CategoricalProgression(CategoricalProgressionState::full(1, &[entry]))
        };
        let mut growth = Growth::default();
        growth.read(&own_update(vec![state(0, 10)]));
        assert!(growth.lines(&[]).is_empty());
        growth.read(&own_update(vec![state(1, 5)]));
        assert_eq!(growth.lines(&[]), ["Mining rank 0 (10) -> 1 (5)"]);
        assert_eq!(
            (growth.skill("Mining"), growth.skill("Logging")),
            ((1, 5), (0, 0))
        );
        assert_eq!(
            growth.skills(),
            [(lowercase_crc32("Mining"), (1, 5))].into()
        );
    }

    #[test]
    fn effects_are_counted_as_they_come_and_end() {
        let mut growth = Growth::default();
        growth.read_effects(&KeyedList::full(1, vec![(3, ()), (4, ())]));
        growth.read_effects(&KeyedList::full(2, vec![(4, ())]));
        assert_eq!(growth.lines(&[]), ["2 status effects came, 1 ended"]);
    }
}
