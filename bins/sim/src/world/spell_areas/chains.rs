// SPDX-License-Identifier: AGPL-3.0-or-later
//! The spells of mobs that go from target to target ([`SpellChain`]).
//!
//! Observed (retail, the arcs of a purple meatbag, 20 strikes): the first strike came 0.06 to 0.08 s
//! after the arc, then one player each 1.3 s, never one twice, 18 times the nearest to the last one.
//! An arc that found nobody waited for its `Duration`, and struck at 1.6 s as a player came near.
//!
//! Observed (retail): after its most targets a chain stood one step (`Lost_Siren_ChainLightning`: 5
//! steps of 0.3 s, a median 1.58 s; `AI_Upyr_Consume_Meatbag_Beam`: one of 0.6 s, 0.69 s), before
//! that two steps after its last strike (one strike of an arc: 2.7 s, 4 of 4; of the shaman: 0.7 s),
//! and never past its `Duration` (`AI_Gorilla_Boss_LightningOrb_Chain`: 1.0 s).
//!
//! Inferred: a chain without a `Duration` that finds nobody at all waits two steps too. Unknown:
//! `AI_Naga_AncientGuardian_Arc` went on for eight steps when three of them stood among five players.

use nw_content::combat::SpellChain;

use super::*;
use crate::mobs::spawn_index;

/// How many steps a chain waits for its next target.
const WAITS_STEPS: u64 = 2;

/// How far a chain went.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Links {
    rule: SpellChain,
    /// Whom it struck, by number, in order.
    struck: Vec<u64>,
    /// When it struck last.
    last_ms: Option<u64>,
    /// The end of its `Duration`.
    lasts_until_ms: Option<u64>,
    /// The target of the move that cast it.
    aimed: Option<u64>,
}

impl Links {
    fn has_more(&self) -> bool {
        self.struck.len() < self.rule.most
    }

    fn may_strike(&self, now_ms: u64) -> bool {
        let next_ms = self
            .last_ms
            .map(|last_ms| last_ms.saturating_add(self.rule.step_ms));
        self.has_more() && next_ms.is_none_or(|next_ms| now_ms >= next_ms)
    }

    /// When its area ends, by what it struck since `starts_ms`.
    fn ends_ms(&self, starts_ms: u64) -> u64 {
        let steps = if self.has_more() { WAITS_STEPS } else { 1 };
        let waited = |from_ms: u64| from_ms.saturating_add(steps * self.rule.step_ms);
        match (self.last_ms, self.lasts_until_ms) {
            (None, Some(until_ms)) => until_ms,
            (None, None) => waited(starts_ms),
            (Some(last_ms), until_ms) => waited(last_ms).min(until_ms.unwrap_or(u64::MAX)),
        }
    }
}

impl SpellArea {
    /// The area as the chain `rule`, when its spell is one.
    pub(super) fn with_links(self, rule: Option<SpellChain>) -> Self {
        let Some(rule) = rule else {
            return self;
        };
        let links = Links {
            rule,
            struck: Vec::new(),
            last_ms: None,
            lasts_until_ms: self.spell.lasting_ms().map(|_| self.ends_ms),
            aimed: None,
        };
        Self {
            ends_ms: links.ends_ms(self.starts_ms),
            links: Some(links),
            ..self
        }
    }

    /// The area as one of a move at `aimed`: its chain knows it.
    pub(super) fn with_aim(mut self, aimed: Option<u64>) -> Self {
        if let Some(links) = &mut self.links {
            links.aimed = aimed;
        }
        self
    }
}

impl SimWorld {
    /// A pass of the chain `area` of a mob, which went as far as `links`, with the damage table and
    /// whether mobs are friends ([`SimWorld::mob_area_pass`]): it takes its next target when that is
    /// due. A target that leaves a spell with `ClearOnExit` loses its effects.
    pub(super) fn chain_pass(
        &mut self,
        area: &mut SpellArea,
        mut links: Links,
        (table, with_friends): (Option<&str>, bool),
        now_ms: u64,
    ) {
        let next = links
            .may_strike(now_ms)
            .then(|| self.next_link(area, &links, with_friends))
            .flatten();
        if let Some(target) = next {
            links.struck.push(target);
            links.last_ms = Some(now_ms);
            if now_ms < area.ends_ms {
                area.ends_ms = links.ends_ms(area.starts_ms);
                if let Some(number) = area.entity {
                    self.keep_spell_entity(number, area.ends_ms);
                }
            }
        }
        let holds = area.spell.clear_on_exit;
        let targets: Vec<u64> = if holds {
            let radius_m = area.spell.radius_m.unwrap_or(POINT_RADIUS_M);
            let inside = |target: &u64| {
                self.target_at(*target)
                    .is_some_and(|at| at.horizontal_distance(area.centre) <= radius_m)
            };
            links.struck.iter().copied().filter(inside).collect()
        } else {
            next.into_iter().collect()
        };
        area.links = Some(links);
        if targets.is_empty() && !holds {
            return;
        }
        let (mobs, players): (Vec<u64>, Vec<u64>) = targets
            .into_iter()
            .partition(|target| spawn_index(*target).is_some());
        let players: Vec<Entity> = players
            .into_iter()
            .filter_map(|player| self.player_by_number(player))
            .collect();
        self.mob_area_on_players(area, table, &players, now_ms);
        self.mob_area_on_mobs(area, &mobs);
    }

    /// The nearest target that the chain `area` did not strike yet: from the last one it struck, the
    /// first time from its middle. One for the target of its move ([`SpellChain::at_target`]) takes
    /// no other.
    fn next_link(&mut self, area: &SpellArea, links: &Links, with_friends: bool) -> Option<u64> {
        let last = links.struck.last();
        let from = last
            .and_then(|last| self.target_at(*last))
            .unwrap_or(area.centre);
        let radius_m = area.spell.radius_m.unwrap_or(POINT_RADIUS_M);
        let kind = area.spell.target_types.as_deref().unwrap_or_default();
        let mut near: Vec<u64> = Vec::new();
        if ENEMY_TARGETS.contains(&kind) {
            for player in self.players_within(from, radius_m) {
                near.extend(self.world.get::<Player>(player).map(|player| player.number));
            }
        }
        if with_friends && FRIEND_TARGETS.contains(&kind) {
            let mut mobs = self.living_mobs_within(from, radius_m);
            mobs.retain(|mob| !(links.rule.spares_caster && *mob == area.source));
            near.extend(mobs);
        }
        near.retain(|target| {
            let meant = !links.rule.at_target || links.aimed == Some(*target);
            meant && !links.struck.contains(target)
        });
        near.into_iter()
            .filter_map(|target| Some((target, self.target_at(target)?.horizontal_distance(from))))
            .min_by(|(_, one_m), (_, other_m)| one_m.total_cmp(other_m))
            .map(|(target, _)| target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULE: SpellChain = SpellChain {
        most: 3,
        step_ms: 300,
        spares_caster: true,
        at_target: false,
    };
    const START_MS: u64 = 1_000;

    fn struck(count: u64, last_ms: Option<u64>, lasts_until_ms: Option<u64>) -> Links {
        Links {
            rule: RULE,
            struck: (0..count).collect(),
            last_ms,
            lasts_until_ms,
            aimed: None,
        }
    }

    /// Retail: the shaman's lightning stood 0.7 s with one target, 1.0 s with two or three; an arc
    /// that struck nobody stood its 4 s.
    #[test]
    fn a_chain_ends_after_its_last_target() {
        let one = struck(1, Some(START_MS), None);
        assert_eq!(one.ends_ms(START_MS), START_MS + 600);
        assert!(!one.may_strike(START_MS + 299) && one.may_strike(START_MS + 300));
        let all = struck(3, Some(START_MS + 600), None);
        assert_eq!(all.ends_ms(START_MS), START_MS + 900);
        assert!(!all.may_strike(START_MS + 900));
        let timed = Some(START_MS + 4_000);
        assert_eq!(struck(0, None, timed).ends_ms(START_MS), START_MS + 4_000);
        assert_eq!(struck(0, None, None).ends_ms(START_MS), START_MS + 600);
        let late = struck(2, Some(START_MS + 3_800), timed);
        assert_eq!(late.ends_ms(START_MS), START_MS + 4_000);
    }
}
