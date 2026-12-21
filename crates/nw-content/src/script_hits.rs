// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the hits, shots and casts of a player's script are: the script names a damage row, a
//! damage key and a spell by the CRC-32 of their ids and plays them in a sequence; here is the
//! path of the shape of a melee hit through that sequence's animation, the shot of a ranged step
//! and the row of a spell.

use std::collections::HashMap;

use nw_formats::objectstream::lowercase_crc32;

use crate::player_abilities::{AbilityList, SpellRow};
use crate::player_attacks::{AttackHit, BasicAttack, MeleeShape, PlayerAttacks, Stance};

/// The separators of the tags in a stance's `MannequinTag` cell.
const TAG_SEPARATORS: [char; 3] = [',', '+', ' '];
/// The damage row of a shot that names none: its weapon's own.
const WEAPON_ROW: u32 = 0;

/// The sequence a script plays: its fragment and its tags (lower case).
#[derive(Debug, Clone, Copy)]
pub struct PlayedSequence<'a> {
    /// The fragment's name, in any case.
    pub fragment: &'a str,
    /// The sequence's tags, lower case.
    pub tags: &'a [String],
}

/// An attack of a fragment and the tags its entry is for.
#[derive(Debug, Clone, PartialEq)]
struct TaggedAttack {
    tags: Vec<String>,
    attack: BasicAttack,
}

impl TaggedAttack {
    /// How well its tags fit `tags`: the shared ones, less those `tags` lacks.
    fn fit(&self, tags: &[String]) -> i64 {
        self.tags
            .iter()
            .map(|tag| if tags.contains(tag) { 1 } else { -1 })
            .sum()
    }
}

/// The hits, shots and spells a player's script names.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScriptHits {
    /// By the lower-case fragment name.
    attacks: HashMap<String, Vec<TaggedAttack>>,
    /// By the CRC-32 of the lower-case spell id.
    spells: HashMap<u32, SpellRow>,
}

impl ScriptHits {
    /// The hits of the basic attacks `attacks` and of the ability lists `lists`.
    #[must_use]
    pub fn of<'a>(
        attacks: &PlayerAttacks,
        lists: impl IntoIterator<Item = &'a AbilityList>,
    ) -> Self {
        let mut hits = Self::default();
        let mut stances: Vec<(u32, &Stance)> = attacks.stances().collect();
        stances.sort_unstable_by_key(|(key, _)| *key);
        for (_, stance) in stances {
            hits.add_stance(stance, &[]);
        }
        for list in lists {
            for fragment in &list.fragments {
                if let Some(attack) = &fragment.hit {
                    hits.add_attack(attack, lower(&fragment.tags));
                }
                for cast in &fragment.casts {
                    hits.add_spell(&cast.spell);
                }
            }
            for cast in list.actions.iter().flat_map(|action| &action.casts) {
                hits.add_spell(&cast.spell);
            }
        }
        hits
    }

    fn add_stance(&mut self, stance: &Stance, more: &[String]) {
        let mut tags: Vec<String> = stance
            .tags
            .split(TAG_SEPARATORS)
            .filter(|tag| !tag.is_empty())
            .map(str::to_lowercase)
            .collect();
        tags.extend_from_slice(more);
        let own = [
            &stance.light,
            &stance.heavy,
            &stance.charged,
            &stance.aimed,
            &stance.aimed_charged,
        ];
        let combo = stance
            .combo
            .iter()
            .flat_map(|step| [&step.light, &step.heavy, &step.charged]);
        for attack in own.into_iter().chain(combo).flatten() {
            self.add_attack(attack, tags.clone());
        }
        for variant in &stance.variants {
            self.add_stance(&variant.stance, &[variant.tag.to_lowercase()]);
        }
    }

    fn add_attack(&mut self, attack: &BasicAttack, tags: Vec<String>) {
        let cases = attack.hit_cases.iter().map(|case| &case.spell);
        for spell in std::iter::once(&attack.spell).chain(cases).flatten() {
            self.add_spell(spell);
        }
        self.attacks
            .entry(attack.fragment.to_lowercase())
            .or_default()
            .push(TaggedAttack {
                tags,
                attack: attack.clone(),
            });
    }

    fn add_spell(&mut self, spell: &SpellRow) {
        self.spells
            .entry(lowercase_crc32(&spell.id))
            .or_insert_with(|| spell.clone());
    }

    /// The attacks of the fragment of `played` that `wanted` takes, the best fit of the tags
    /// first.
    fn fitting<T>(
        &self,
        played: PlayedSequence<'_>,
        wanted: impl Fn(&BasicAttack) -> Option<T>,
    ) -> Option<T> {
        self.attacks
            .get(&played.fragment.to_lowercase())?
            .iter()
            .filter_map(|tagged| Some((tagged.fit(played.tags), wanted(&tagged.attack)?)))
            .reduce(|best, other| if other.0 > best.0 { other } else { best })
            .map(|(_, taken)| taken)
    }

    /// The shapes of the melee hit with damage row `row` and damage key `key` (CRC-32 of the
    /// lower-case ids) that are open in the span `span_ms` of the time of `played`; empty when
    /// no table has the hit.
    #[must_use]
    pub fn melee(
        &self,
        played: PlayedSequence<'_>,
        (row, key): (u32, u32),
        [from_ms, to_ms]: [u64; 2],
    ) -> Vec<MeleeShape> {
        self.fitting(played, |attack| {
            let AttackHit::Melee { shapes, .. } = &attack.hit else {
                return None;
            };
            let open: Vec<MeleeShape> = shapes
                .iter()
                .filter(|shape| {
                    let own = shape.damage_row.as_ref().unwrap_or(&attack.damage_row);
                    let [opens, closes] = shape.window_ms;
                    lowercase_crc32(own) == row
                        && lowercase_crc32(&shape.damage_key) == key
                        && opens <= to_ms
                        && from_ms <= closes
                })
                .cloned()
                .collect();
            (!open.is_empty()).then_some(open)
        })
        .unwrap_or_default()
    }

    /// The shot of `played` with damage row `row` ([`WEAPON_ROW`]: its weapon's own); `None`
    /// when no table has it.
    #[must_use]
    pub fn shot(&self, played: PlayedSequence<'_>, row: u32) -> Option<BasicAttack> {
        let of_row = |id: &str| row == WEAPON_ROW || lowercase_crc32(id) == row;
        self.fitting(played, |attack| {
            if matches!(attack.hit, AttackHit::Melee { .. }) {
                return None;
            }
            let mut shot = attack.clone();
            if let Some(case) = attack
                .hit_cases
                .iter()
                .find(|case| of_row(&case.damage_row))
            {
                shot.damage_row.clone_from(&case.damage_row);
                shot.hit = case.hit.clone();
                shot.ranged_attack = case.ranged_attack;
                shot.spell.clone_from(&case.spell);
            }
            of_row(&shot.damage_row).then_some(shot)
        })
    }

    /// The spell whose lower-case id has CRC-32 `id`.
    #[must_use]
    pub fn spell(&self, id: u32) -> Option<&SpellRow> {
        self.spells.get(&id)
    }
}

fn lower(tags: &[String]) -> Vec<String> {
    tags.iter().map(|tag| tag.to_lowercase()).collect()
}

#[cfg(test)]
mod tests {
    use nw_formats::rigid::Rigid;

    use super::*;
    use crate::player_attacks::ShapeKind;

    const FRAGMENT: &str = "Attack_Primary";
    const ROW: &str = "Sword_Light";
    const KEY: &str = "Atk1";
    const WINDOW_MS: [u64; 2] = [100, 200];

    fn shape(radius_m: f32) -> MeleeShape {
        MeleeShape {
            window_ms: WINDOW_MS,
            shape: ShapeKind::Sphere { radius_m },
            step_ms: 0.0,
            poses: vec![Rigid::IDENTITY],
            damage_row: None,
            condition: None,
            damage_key: KEY.to_owned(),
        }
    }

    fn attack(hit: AttackHit) -> BasicAttack {
        BasicAttack {
            action: String::new(),
            fragment: FRAGMENT.to_owned(),
            damage_row: ROW.to_owned(),
            hit,
            length_ms: 0,
            links: Vec::new(),
            can_transition_ms: None,
            dodge_cancel_ms: None,
            block_disabled_ms: Vec::new(),
            force_walk_ms: Vec::new(),
            motion: None,
            grit: Vec::new(),
            hit_cases: Vec::new(),
            ranged_attack: None,
            spell: None,
        }
    }

    fn melee(radius_m: f32) -> BasicAttack {
        attack(AttackHit::Melee {
            window_ms: WINDOW_MS,
            homing: None,
            shapes: vec![shape(radius_m)],
        })
    }

    /// Two weapons share the fragment, the row and the key: the tags pick the shape, and only
    /// inside its window.
    #[test]
    fn the_tags_and_the_window_pick_the_shape() {
        const SWORD_M: f32 = 1.0;
        const AXE_M: f32 = 2.0;
        let mut hits = ScriptHits::default();
        hits.add_attack(&melee(SWORD_M), vec!["sword".to_owned()]);
        hits.add_attack(&melee(AXE_M), vec!["axe".to_owned()]);
        let tags = ["axe".to_owned(), "1h_melee".to_owned()];
        let played = PlayedSequence {
            fragment: "attack_primary",
            tags: &tags,
        };
        let id = (lowercase_crc32(ROW), lowercase_crc32(KEY));
        let [opens, closes] = WINDOW_MS;
        assert_eq!(hits.melee(played, id, [0, opens]), [shape(AXE_M)]);
        assert_eq!(hits.melee(played, id, [closes, closes + 1]), [shape(AXE_M)]);
        assert!(hits.melee(played, id, [0, opens - 1]).is_empty());
        assert!(hits.melee(played, (id.0, 0), WINDOW_MS).is_empty());
    }

    /// A shot with row 0 is its weapon's own; another row than the table's finds none.
    #[test]
    fn a_shot_without_a_row_is_its_weapons_own() {
        const RANGE_M: f32 = 40.0;
        let shot = attack(AttackHit::HitScan {
            fire_ms: 0,
            range_m: RANGE_M,
        });
        let mut hits = ScriptHits::default();
        hits.add_attack(&shot, Vec::new());
        let played = PlayedSequence {
            fragment: FRAGMENT,
            tags: &[],
        };
        assert_eq!(hits.shot(played, WEAPON_ROW), Some(shot.clone()));
        assert_eq!(hits.shot(played, lowercase_crc32(ROW)), Some(shot));
        assert_eq!(hits.shot(played, lowercase_crc32("other")), None);
    }
}
