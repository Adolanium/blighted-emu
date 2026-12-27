// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the hits, shots and casts of a player's script are: the script names a damage row, a
//! damage key and a spell by the CRC-32 of their ids and plays them in a sequence; here is the
//! path of the shape of a melee hit through that sequence's animation, the shot of a ranged step
//! and the row of a spell.

use std::collections::HashMap;

use nw_formats::objectstream::lowercase_crc32;

use crate::player_abilities::{PlayerAbilities, SpellRow};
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

/// The shot of a script's step ([`ScriptHits::shot`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptShot {
    /// the attack as this shot
    pub attack: BasicAttack,
    /// its row has two or more shots and none has the step's name: the first one
    pub guessed: bool,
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
    /// The hits of the basic attacks `attacks` and of the abilities `abilities`.
    #[must_use]
    pub fn of(attacks: &PlayerAttacks, abilities: &PlayerAbilities) -> Self {
        let mut hits = Self::default();
        let mut stances: Vec<(u32, &Stance)> = attacks.stances().collect();
        stances.sort_unstable_by_key(|(key, _)| *key);
        for (_, stance) in stances {
            hits.add_stance(stance, &[]);
        }
        for hit in &abilities.hits {
            hits.add_attack(&hit.attack, lower(&hit.tags));
        }
        for spell in &abilities.spells {
            hits.add_spell(spell);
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
        for attack in stance.own_attacks() {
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
            let AttackHit::Melee { shapes } = &attack.hit else {
                return None;
            };
            let open: Vec<MeleeShape> = shapes
                .iter()
                .filter(|shape| {
                    let own = shape.damage_row.as_ref().unwrap_or(&attack.damage_row);
                    let [opens, closes] = shape.window_ms;
                    opens <= to_ms
                        && from_ms <= closes
                        && lowercase_crc32(own) == row
                        && lowercase_crc32(&shape.damage_key) == key
                })
                .cloned()
                .collect();
            (!open.is_empty()).then_some(open)
        })
        .unwrap_or_default()
    }

    /// The shot of `played` with the name `name` (CRC-32 of the lower-case id) and damage row
    /// `row` ([`WEAPON_ROW`]: its weapon's own); `None` when no table has the row. A name that is
    /// not there gives the first shot of the row.
    // an upgrade's shot has the row of the plain one, only the names differ: the Shrapnel Blast
    #[must_use]
    pub fn shot(&self, played: PlayedSequence<'_>, name: u32, row: u32) -> Option<ScriptShot> {
        let of_row = |id: &str| row == WEAPON_ROW || lowercase_crc32(id) == row;
        self.fitting(played, |attack| {
            if matches!(attack.hit, AttackHit::Melee { .. }) {
                return None;
            }
            let cases = || {
                let cases = attack.hit_cases.iter();
                cases.filter(|case| of_row(&case.damage_row))
            };
            let named = cases().find(|case| lowercase_crc32(&case.shot_name) == name);
            let case = named.or_else(|| cases().next());
            if case.is_none() && !of_row(&attack.damage_row) {
                return None;
            }
            let first = case.map(|case| &case.shot_name);
            let many = cases().any(|case| Some(&case.shot_name) != first);
            let mut shot = attack.clone();
            if let Some(case) = case {
                shot.take_case(case.clone());
            }
            Some(ScriptShot {
                attack: shot,
                guessed: many && named.is_none(),
            })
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
    use nw_formats::mannequin::Condition;
    use nw_formats::rigid::Rigid;

    use super::*;
    use crate::player_attacks::{HitCase, ShapeKind};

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
            can_transition_ms: None,
            hit_cases: Vec::new(),
            ranged_attack: None,
            spell: None,
        }
    }

    fn melee(radius_m: f32) -> BasicAttack {
        attack(AttackHit::Melee {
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
        let only = Some(ScriptShot {
            attack: shot,
            guessed: false,
        });
        assert_eq!(hits.shot(played, 0, WEAPON_ROW), only);
        assert_eq!(hits.shot(played, 0, lowercase_crc32(ROW)), only);
        assert_eq!(hits.shot(played, 0, lowercase_crc32("other")), None);
    }

    /// The Azoth Shrapnel Blast (build 25810808): its three shots have one row, 12 m plain and
    /// 16 m with an upgrade; the retail script's three steps name them.
    #[test]
    fn a_shot_is_the_case_that_the_script_names() {
        const PLAIN: (u32, &str, f32) = (0x29a8_64ef, "BlunderbussASB_Spreadshot", 12.0);
        const UPGRADED: (u32, &str, f32) = (0x2b04_0134, "BlunderbussASB_Spreadshot_mod1", 16.0);
        let hit = |range_m| AttackHit::HitScan {
            fire_ms: 0,
            range_m,
        };
        let case = |(_, name, range_m): (u32, &str, f32)| HitCase {
            condition: Condition::True,
            damage_row: ROW.to_owned(),
            hit: hit(range_m),
            ranged_attack: None,
            shot_name: name.to_owned(),
            spell: None,
        };
        let blast = BasicAttack {
            hit_cases: vec![case(PLAIN), case(UPGRADED)],
            ..attack(hit(PLAIN.2))
        };
        let mut hits = ScriptHits::default();
        hits.add_attack(&blast, Vec::new());
        let played = PlayedSequence {
            fragment: FRAGMENT,
            tags: &[],
        };
        let fired = |name| {
            hits.shot(played, name, lowercase_crc32(ROW))
                .map(|shot| (shot.attack.hit, shot.guessed))
        };
        assert_eq!(fired(PLAIN.0), Some((hit(PLAIN.2), false)));
        assert_eq!(fired(UPGRADED.0), Some((hit(UPGRADED.2), false)));
        assert_eq!(
            fired(0),
            Some((hit(PLAIN.2), true)),
            "no such name: the first of the row, and it says so"
        );
    }
}
