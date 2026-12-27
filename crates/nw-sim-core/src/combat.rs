// SPDX-License-Identifier: AGPL-3.0-or-later
//! Combat rules (M6-A spec section 4): health, the hit formulas, crits and threat. The formulas
//! are Inferred from the datasheet field names; the client holds none of them. Every random roll
//! comes from [`Dice`], seeded by the caller, so a run repeats exactly.

use std::collections::HashMap;

use nw_content::combat::CardVitals;
use nw_messages::stat_multipliers::{PLAIN_STAT_MULTIPLIER, multiplied};
use nw_messages::{VitalsData, VitalsState};

/// The smallest hit of an attack that has damage.
pub const MIN_HIT: u32 = 1;

/// SplitMix64 increment.
const SPLITMIX_GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;
/// SplitMix64 mixing constants.
const SPLITMIX_MIX_1: u64 = 0xBF58_476D_1CE4_E5B9;
const SPLITMIX_MIX_2: u64 = 0x94D0_49BB_1331_11EB;
/// Bits of a roll that make a fraction from 0 to 1 (the mantissa of an `f64`).
const FRACTION_BITS: u32 = 53;

/// Seeded random rolls (SplitMix64).
#[derive(Debug, Clone)]
pub struct Dice {
    state: u64,
}

impl Dice {
    /// Dice that give the same rolls for the same `seed`.
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(SPLITMIX_GAMMA);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(SPLITMIX_MIX_1);
        value = (value ^ (value >> 27)).wrapping_mul(SPLITMIX_MIX_2);
        value ^ (value >> 31)
    }

    /// `true` with chance `p` (0 never, 1 always).
    pub fn chance(&mut self, p: f64) -> bool {
        self.fraction() < p
    }

    /// A fraction from 0 (included) to 1 (excluded).
    pub fn fraction(&mut self) -> f64 {
        (self.next() >> (u64::BITS - FRACTION_BITS)) as f64 / (1_u64 << FRACTION_BITS) as f64
    }

    /// A roll from 0 to `n - 1`; 0 when `n` is 0.
    pub fn below(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        // The remainder of a u64 by a u32 fits a u32.
        (self.next() % u64::from(n)) as u32
    }
}

/// One of `items`, picked by weight: `roll_below` gives a roll from 0 to the sum of the weights
/// that `weight_of` gives (excluded), and the item whose share holds the roll is the pick (an
/// alias asset's `Percent` entries). `None` when `items` is empty or every weight is 0.
pub fn weighted<T>(
    roll_below: impl FnOnce(u32) -> u32,
    items: &[T],
    weight_of: impl Fn(&T) -> u32,
) -> Option<&T> {
    let total: u32 = items.iter().map(&weight_of).sum();
    let mut roll = roll_below(total);
    items.iter().find(|item| {
        let weight = weight_of(item);
        let hit = roll < weight;
        roll = roll.saturating_sub(weight);
        hit
    })
}

/// What a hit did to a health.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Damage {
    /// Health is lower, above 0.
    Hurt,
    /// This hit took the last health.
    Killed,
    /// The health was already 0.
    AlreadyDead,
}

/// Health from 0 to its max; at 0 the entity is dead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Health {
    current: u32,
    /// The max without effects.
    plain: u32,
    /// The max with effects, in ten-thousandths of the plain one.
    multiplier: u32,
}

impl Health {
    /// Health at its `max`.
    pub const fn full(max: u32) -> Self {
        Self {
            current: max,
            plain: max,
            multiplier: PLAIN_STAT_MULTIPLIER,
        }
    }

    /// Health at `current`, at most `max` (a player that arrives from another sim).
    pub fn at(current: u32, max: u32) -> Self {
        Self {
            current: current.min(max),
            ..Self::full(max)
        }
    }

    /// Takes `amount` of health.
    pub fn take(&mut self, amount: u32) -> Damage {
        if self.current == 0 {
            return Damage::AlreadyDead;
        }
        self.current = self.current.saturating_sub(amount);
        if self.current == 0 {
            Damage::Killed
        } else {
            Damage::Hurt
        }
    }

    /// Whether the health is 0.
    pub const fn is_dead(&self) -> bool {
        self.current == 0
    }

    /// Back to the max.
    pub fn refill(&mut self) {
        self.current = self.max();
    }

    /// Adds `amount`, at most to the max; the health after it.
    pub fn heal(&mut self, amount: u32) -> u32 {
        self.current = self.current.saturating_add(amount).min(self.max());
        self.current
    }

    /// A new max: a rise adds to the health too, a fall takes it down to the max at most
    /// (Inferred: retail shows the player full after each level up of newchar 2026-09-18).
    pub fn set_max(&mut self, max: u32) {
        let before = self.max();
        if max > before && self.current > 0 {
            self.current = self.current.saturating_add(max - before);
        }
        *self = Self::at(self.current, max);
    }

    /// Effects make the max `multiplier` ten-thousandths of the plain one. The health keeps its
    /// share of the max, and the living stay alive (Observed on eaten bags: 5,646.8 became
    /// 7,058.5 and 9,778 of 9,778 became 12,222.5 of 12,222.5; at the end it was 9,778 again).
    pub fn set_multiplier(&mut self, multiplier: u32) {
        let before = *self;
        self.multiplier = multiplier;
        self.current = before.share_of(self.max());
    }

    /// The health that is the same share of `max` as this is of its own; at least 1 for the
    /// living.
    fn share_of(self, max: u32) -> u32 {
        let own = u64::from(self.max());
        if self.current == 0 || own == 0 {
            return self.current;
        }
        let share = (u64::from(self.current) * u64::from(max) + own / 2) / own;
        u32::try_from(share).unwrap_or(u32::MAX).max(1)
    }

    /// The health now, as a share of the max without effects.
    pub fn of_plain_max(self) -> u32 {
        self.share_of(self.plain)
    }

    /// The health now.
    pub const fn current(&self) -> u32 {
        self.current
    }

    /// The max, at least 1 for a thing that has health.
    pub fn max(&self) -> u32 {
        multiplied(self.plain, self.multiplier).max(self.plain.min(1))
    }

    /// The max without effects.
    pub const fn plain_max(&self) -> u32 {
        self.plain
    }

    /// The max in ten-thousandths of the plain one.
    pub const fn multiplier(&self) -> u32 {
        self.multiplier
    }
}

/// Health each zero-based level squared adds to a player's max (module notes of
/// [`player_max_health`]).
const PLAYER_HEALTH_PER_LEVEL_SQUARED: f64 = 1.75;

/// Max health of a player of zero-based `level`: its vitals' base health (`Player`
/// `HealthInitial`, 856), 1.75 x level squared, and the `Health` its Constitution gives, without
/// the fraction. Observed: the own `healthMax` of newchar-retail-2026-09-18 at levels 0 and 2 to 7
/// (856, 863, 871.75, 884, 899.75, 919, 941.75; 200 more after 5 points in Constitution, its
/// row 10) and of general-other-01 at level 64 with Constitution 200 (856 + 7168 + 6419 = 14443).
pub fn player_max_health(base: u32, level: u32, constitution_health: u32) -> u32 {
    let level = f64::from(level);
    let health = f64::from(base)
        + PLAYER_HEALTH_PER_LEVEL_SQUARED * level * level
        + f64::from(constitution_health);
    to_whole(health.floor())
}

/// Max health of a mob: the level's base health, its `HealthMod`, then its creature type's
/// `CategoryHealthMod`, each product without its fraction (the base too). Observed on all 14
/// kinds and levels of the retail cards of newchar-retail-2026-09-18, among them the tutorial
/// sailor (337.5, 1.05, 1.0: 353, where the plain product gives 354), the level-3 boar (412.5,
/// 1.75, 0.6: 432) and the named level-4 sailor (466.55, 1.3, 2.5: 605 x 2.5 = 1512).
pub fn mob_max_health(base_max_health: f64, health_mod: f64, category_mod: f64) -> u32 {
    mob_start_health(base_max_health, health_mod, category_mod, 1.0)
}

/// the health a mob comes out with: its max health with the share `start_share` of its row
/// (`HealthInitial`) taken before the creature type. Observed: the egg of the hive's broodmother,
/// 59,860 of 119,725 in 3 fights, and the web trap of the spiders, 94 of 947
pub fn mob_start_health(
    base_max_health: f64,
    health_mod: f64,
    category_mod: f64,
    start_share: f64,
) -> u32 {
    let typed = (base_max_health.floor() * health_mod).floor();
    to_whole(((typed * start_share).floor() * category_mod).floor())
}

/// The first vitals state `state` of a creature with its live block `data` and the cells `row`
/// of its vitals row.
pub fn first_vitals(state: VitalsState, data: VitalsData, row: CardVitals) -> VitalsState {
    let state = state
        .with_life(data)
        .with_health_tick_rate(row.health_tick_rate);
    match row.stamina {
        Some(stamina) => state.with_stamina(stamina.initial, stamina.max, stamina.tick_rate),
        None => state,
    }
}

/// The base hit of a mob, before its attack row and the target's armor: the level's base damage,
/// its `DamageMod`, then its creature type's `CategoryDamageMod`, each product without its
/// fraction (the base too), as [`mob_max_health`]. Observed (retail fight of 2026-11-30, the
/// `OnDamage` item amount over its armor scale): Valoth (`Damned_Cultist_Named_03`, level 5,
/// base 230.89, 0.65, `Solo+` 1.2) hit for 178 times the row (53.4, 44.5 and 124.6 for the rows
/// of 0.3, 0.25 and 0.7), where the plain product gives 180.09; his swarmer (0.2, `Solo-` 0.6)
/// for 27 times 0.35 (9.45, plain 27.71); the grenadier (0.5, 1.0) for 115 times 0.2 (23.0).
pub fn mob_base_hit(base_damage: f64, damage_mod: f64, category_mod: f64) -> f64 {
    let typed = (base_damage.floor() * damage_mod).floor();
    (typed * category_mod).floor()
}

/// A rounded, finite, non-negative value as a whole number.
fn to_whole(value: f64) -> u32 {
    if value.is_finite() && value > 0.0 {
        // Clamped to the u32 range first, so the cast only drops the fraction.
        value.round().min(f64::from(u32::MAX)) as u32
    } else {
        0
    }
}

/// One hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    /// Health it takes, at least [`MIN_HIT`] for an attack that has damage.
    pub amount: u32,
    /// Whether it was a crit.
    pub crit: bool,
}

/// A player's attack with its weapon.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerAttack {
    /// The weapon's base damage at its gear score ([`weapon_damage_scale`]).
    pub base_damage: f64,
    /// The attack's damage coefficient (`DmgCoef`).
    pub coefficient: f64,
    /// `W`: the multiple of the damage from the player's level and attributes (1 for a new
    /// character).
    pub scaling: f64,
    /// Whether the attack can crit.
    pub can_crit: bool,
    /// The weapon's crit chance, 0 to 1.
    pub crit_chance: f64,
    /// The weapon's crit damage multiplier.
    pub crit_multiplier: f64,
}

impl PlayerAttack {
    /// Rolls whether the attack crits.
    pub fn rolls_crit(&self, dice: &mut Dice) -> bool {
        self.can_crit && dice.chance(self.crit_chance)
    }
}

/// A mob's attack.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MobAttack {
    /// The mob's base hit ([`mob_base_hit`]).
    pub base_damage: f64,
    /// A multiple of that hit: 1, or a mutation's damage factor.
    pub damage_mod: f64,
    /// The config factor for the attack row, which lives in the mob's action list.
    pub factor: f64,
}

/// `Armor Set Rating Exponent` of `playerbaseattributes.pbadb` (field `armor set rating
/// exponent`): a full armor set of gear score `gs` rates `gs ^ 1.2`. Observed: the
/// `VitalsLevelData` armor ratings are exactly their gear score to this power (level 1, gear score
/// 50: 109.3362; level 60, gear score 600: 2156.659).
pub const ARMOR_SET_RATING_EXPONENT: f64 = 1.2;
/// `Armor Mitigation Exponent` of `playerbaseattributes.pbadb`: the attacker's gear score enters
/// the mitigation at this power ([`armor_share`]).
pub const ARMOR_MITIGATION_EXPONENT: f64 = 1.2;
/// The scale of the attacker's gear score in the mitigation of a player's hit ([`armor_share`]).
/// Observed: the retail tutorial hits of gear score 60 and 75 weapons on level 1 mobs (armor 109.3362) kept
/// 0.70114803 and 0.7540894 of their damage (newchar-retail-2026-09-18, 2071 scale); both give
/// this value to 8 digits with the exponent 1.2. How it comes from the file's `Physical Armor
/// Scale Factor` 1850 is Unknown.
pub const ARMOR_MITIGATION_SCALE: f64 = 1.885_107_35;
/// `Min Possible Weapon Gear Score` of `playerbaseattributes.pbadb`: the gear score from which a
/// weapon's base damage compounds ([`weapon_damage_scale`]).
pub const MIN_WEAPON_GEAR_SCORE: u32 = 100;
/// `Base Damage Compound Increase` of `playerbaseattributes.pbadb`: the base damage grows by this
/// share per `Base Damage Gear Score Interval`.
pub const BASE_DAMAGE_COMPOUND_INCREASE: f64 = 0.0112;
/// `Base Damage Gear Score Interval` of `playerbaseattributes.pbadb`.
pub const BASE_DAMAGE_GEAR_SCORE_INTERVAL: u32 = 5;
/// `Diminishing Gear Score Threshold` of `playerbaseattributes.pbadb`: above it each interval adds
/// the increase times [`COMPOUND_DIMINISHING_MULTIPLIER`].
pub const DIMINISHING_GEAR_SCORE_THRESHOLD: u32 = 500;
/// `Compound Increase Diminishing Multiplier` of `playerbaseattributes.pbadb`.
pub const COMPOUND_DIMINISHING_MULTIPLIER: f64 = 0.6667;

/// The armor rating of a full set of gear score `gear_score` ([`ARMOR_SET_RATING_EXPONENT`]).
pub fn armor_rating(gear_score: u32) -> f64 {
    f64::from(gear_score).powf(ARMOR_SET_RATING_EXPONENT)
}

/// The share of a player's hit that `armor` (a rating) takes off an attacker of gear score
/// `gear_score`: `armor / (armor + scale × gear score ^ 1.2)` ([`ARMOR_MITIGATION_SCALE`],
/// [`ARMOR_MITIGATION_EXPONENT`]). The form is Inferred from the two retail points it fits; the
/// file's `Min Armor Mitigation` 0 and `Max Armor Mitigation` 2 are not applied (their use is
/// Unknown; 2 is no share). A mob's hit takes [`mob_hit_armor_share`].
pub fn armor_share(armor: f64, gear_score: u32) -> f64 {
    share_against(armor, ARMOR_MITIGATION_SCALE * rated(gear_score))
}

/// The share of a mob's hit that `armor` takes off, for a mob of gear score `gear_score`: that of
/// [`armor_share`] without its scale. Observed: the retail 3601 item scale of mob hits on players
/// (levels 1 to 64 fit to 3 places in hundreds of hits of 55 recordings,
/// `a_player_keeps_the_retail_share_of_a_mob_hit`) and the hits of six kinds of invasion mobs on
/// siege weapons (`a_fort_structure_takes_the_retail_hits_of_the_invasion_mobs`).
pub fn mob_hit_armor_share(armor: f64, gear_score: u32) -> f64 {
    share_against(armor, rated(gear_score))
}

/// an attacker's gear score as the armor meets it
fn rated(gear_score: u32) -> f64 {
    f64::from(gear_score).powf(ARMOR_MITIGATION_EXPONENT)
}

fn share_against(armor: f64, against: f64) -> f64 {
    if armor <= 0.0 || against <= 0.0 {
        return 0.0;
    }
    armor / (armor + against)
}

/// The multiple of a weapon's `BaseDamage` at gear score `gear_score`: 1 at and below
/// [`MIN_WEAPON_GEAR_SCORE`], then compounding by [`BASE_DAMAGE_COMPOUND_INCREASE`] per whole
/// [`BASE_DAMAGE_GEAR_SCORE_INTERVAL`], by the diminished increase above
/// [`DIMINISHING_GEAR_SCORE_THRESHOLD`]. Observed for gear scores 60 to 300 (damage study
/// 2026-11-11: the retail hits fit to 5 digits; a gear score of 133 fits only with whole
/// intervals, 6 of them). Inferred above 500 (two gear scores of one character fit, with other
/// modifiers on them).
pub fn weapon_damage_scale(gear_score: u32) -> f64 {
    let full = gear_score
        .clamp(MIN_WEAPON_GEAR_SCORE, DIMINISHING_GEAR_SCORE_THRESHOLD)
        .saturating_sub(MIN_WEAPON_GEAR_SCORE)
        / BASE_DAMAGE_GEAR_SCORE_INTERVAL;
    let diminished = gear_score.saturating_sub(DIMINISHING_GEAR_SCORE_THRESHOLD)
        / BASE_DAMAGE_GEAR_SCORE_INTERVAL;
    (1.0 + BASE_DAMAGE_COMPOUND_INCREASE).powf(f64::from(full))
        * (1.0 + BASE_DAMAGE_COMPOUND_INCREASE * COMPOUND_DIMINISHING_MULTIPLIER)
            .powf(f64::from(diminished))
}

/// A player's hit on a target with `armor_share` of the damage taken off: the base damage
/// times the coefficient and the scaling, times `1 + modifier`, with a crit's
/// `CritDamageMultiplier - 1` added to the modifier. Observed (damage study 2026-11-11): the
/// retail crit adds into the same sum as the other modifiers (the equip load, perks, attribute
/// thresholds), it does not multiply the hit; `crit` is the roll ([`PlayerAttack::rolls_crit`]).
/// A sum below -1 leaves the least hit. A row of coefficient 0 takes no health (Observed: 303
/// retail hits of a mortar shell or a grenade, `Blunderbuss_ZeroDamage_*`, all 0; no hit of
/// 232,399 is 1).
pub fn player_hit(attack: &PlayerAttack, crit: bool, modifier: f64, armor_share: f64) -> Hit {
    let crit_share = if crit {
        attack.crit_multiplier - 1.0
    } else {
        0.0
    };
    let raw = attack.base_damage
        * attack.coefficient
        * attack.scaling
        * (1.0 + modifier + crit_share).max(0.0)
        * (1.0 - armor_share);
    let least = if attack.coefficient > 0.0 { MIN_HIT } else { 0 };
    Hit {
        amount: to_whole(raw).max(least),
        crit,
    }
}

/// A mob's hit on a target with `armor_share` of the damage taken off. Mob attacks do not crit.
pub fn mob_hit(attack: &MobAttack, armor_share: f64) -> Hit {
    let raw = attack.base_damage * attack.damage_mod * attack.factor * (1.0 - armor_share);
    Hit {
        amount: to_whole(raw).max(MIN_HIT),
        crit: false,
    }
}

/// Threat of each attacker on one target.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Threat {
    by_attacker: HashMap<u64, u64>,
    /// The attacker whose taunt holds, and when it ends.
    taunt: Option<(u64, u64)>,
}

impl Threat {
    /// Adds `amount` to `attacker`'s threat.
    pub fn add(&mut self, attacker: u64, amount: u64) {
        let threat = self.by_attacker.entry(attacker).or_default();
        *threat = threat.saturating_add(amount);
    }

    /// `attacker`'s threat.
    pub fn of(&self, attacker: u64) -> u64 {
        self.by_attacker.get(&attacker).copied().unwrap_or_default()
    }

    /// Removes `attacker`.
    pub fn forget(&mut self, attacker: u64) {
        self.by_attacker.remove(&attacker);
        self.taunt = self.taunt.filter(|(taunter, _)| *taunter != attacker);
    }

    /// `attacker` taunts the target until `until_ms`: its threat is at least `least` and a share
    /// `boost` above the highest of the others.
    pub fn taunt(&mut self, attacker: u64, (least, boost): (u64, f64), until_ms: u64) {
        let highest = self
            .by_attacker
            .iter()
            .filter(|(other, _)| **other != attacker)
            .map(|(_, threat)| *threat)
            .max()
            .unwrap_or_default();
        // Threat of some thousand points.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_precision_loss,
            clippy::cast_sign_loss
        )]
        let above = (highest as f64 * (1.0 + boost)).ceil() as u64;
        let threat = self.by_attacker.entry(attacker).or_default();
        *threat = (*threat).max(least).max(above);
        self.taunt = Some((attacker, until_ms));
    }

    /// The attacker whose taunt holds at `now_ms`, else the one with the most threat; a tie goes
    /// to the lower entity number.
    pub fn top(&self, now_ms: u64) -> Option<u64> {
        self.taunt
            .filter(|(_, until_ms)| now_ms < *until_ms)
            .map(|(taunter, _)| taunter)
            .or_else(|| {
                self.by_attacker
                    .iter()
                    .max_by(|(one, a), (two, b)| a.cmp(b).then(two.cmp(one)))
                    .map(|(attacker, _)| *attacker)
            })
    }

    /// Removes every attacker.
    pub fn clear(&mut self) {
        self.by_attacker.clear();
        self.taunt = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_weighted_pick_takes_the_item_whose_share_holds_the_roll() {
        let items = [("a", 1), ("b", 3), ("c", 0)];
        let pick = |roll| weighted(|_| roll, &items, |(_, weight)| *weight).map(|(name, _)| *name);
        assert_eq!(pick(0), Some("a"));
        assert_eq!(pick(1), Some("b"));
        assert_eq!(pick(3), Some("b"));
        assert_eq!(pick(4), None, "a roll past the sum picks nothing");
        let total = std::cell::Cell::new(0);
        weighted(
            |sum| {
                total.set(sum);
                0
            },
            &items,
            |(_, weight)| *weight,
        );
        assert_eq!(total.get(), 4, "the roll is below the sum of the weights");
        assert_eq!(
            weighted(|_| 0, &[] as &[(&str, u32)], |(_, weight)| *weight),
            None
        );
    }

    const SEED: u64 = 7;
    const LEVEL_20_HEALTH: f64 = 1872.2;
    const HALF: f64 = 0.5;
    const SWORD_BASE: f64 = 64.0;
    const HEAVY_COEFFICIENT: f64 = 1.2;
    const ARMOR_SHARE: f64 = 0.35;
    const CRIT_MULTIPLIER: f64 = 1.3;
    const ROLLS: usize = 1000;

    fn sword(can_crit: bool, crit_chance: f64) -> PlayerAttack {
        PlayerAttack {
            base_damage: SWORD_BASE,
            coefficient: HEAVY_COEFFICIENT,
            scaling: 1.0,
            can_crit,
            crit_chance,
            crit_multiplier: CRIT_MULTIPLIER,
        }
    }

    /// The armor rules give the retail tutorial shares: gear score 60 and 75 weapons on a level 1
    /// mob (armor 50 ^ 1.2) keep 0.70114803 and 0.7540894 (newchar-retail-2026-09-18).
    #[test]
    fn armor_takes_the_retail_tutorial_shares() {
        const MOB_GEAR_SCORE: u32 = 50;
        const MOB_ARMOR: f64 = 109.336_207;
        assert!((armor_rating(MOB_GEAR_SCORE) - MOB_ARMOR).abs() < 1e-3);
        for (gear_score, kept) in [(60, 0.701_148_03), (75, 0.754_089_4)] {
            let share = armor_share(armor_rating(MOB_GEAR_SCORE), gear_score);
            assert!((1.0 - share - kept).abs() < 1e-6, "{gear_score}: {share}");
        }
        assert_eq!(armor_share(0.0, 60), 0.0, "no armor");
    }

    /// retail: the share a player kept of mob hits (3601 item scale), by the armor rating of its
    /// worn pieces and the mob's level gear score: four heavy (newchar-retail-2026-09-18) and four
    /// medium (newchar-linux-2026-09-12) starter pieces of gear score 75 against a level 1 mob,
    /// and two level 62 hits on tier 5 sets
    #[test]
    fn a_player_keeps_the_retail_share_of_a_mob_hit() {
        // chest, hands, legs and feet of a set, times the set's physical scale
        const HEAVY_STARTER: f64 = 0.85 * 0.874_996_5;
        const MEDIUM_STARTER: f64 = 0.85 * 0.481_483_5;
        const STARTER_GEAR_SCORE: u32 = 75;
        const NEAR: f64 = 0.000_5;
        let hits = [
            (
                HEAVY_STARTER * armor_rating(STARTER_GEAR_SCORE),
                50,
                0.452_7,
            ),
            (
                MEDIUM_STARTER * armor_rating(STARTER_GEAR_SCORE),
                50,
                0.600_6,
            ),
            (911.059_77, 620, 0.711_18),
            (917.842_38, 620, 0.709_65),
        ];
        for (armor, gear_score, kept) in hits {
            let ours = 1.0 - mob_hit_armor_share(armor, gear_score);
            assert!((ours - kept).abs() < NEAR, "{armor}: {ours} for {kept}");
        }
    }

    /// retail: the health a siege weapon (armor 1162) lost to one hit in five recorded invasions;
    /// the base damage of the mob's level, its own and its rank's damage and its row are the
    /// game's data. The hit on the bomber's line is its blast, 1.8 to 2.1 s after the clip began
    #[test]
    fn a_fort_structure_takes_the_retail_hits_of_the_invasion_mobs() {
        const ARMOR: f64 = 1_162.0;
        const LEVEL_60: (f64, u32) = (4_045.443_75, 600);
        const LEVEL_63: (f64, u32) = (5_648.977_784, 630);
        const LEVEL_68: (f64, u32) = (6_948.331_918, 680);
        const NEAR: f64 = 0.000_5;
        let hits = [
            ("bomber", LEVEL_60, 13.89 * 0.6, 1.0, 21_907.4),
            ("grunt", LEVEL_60, 1.2, 1.0, 3_154.4),
            ("brute", LEVEL_63, 2.1, 0.2, 1_572.8),
            ("commander", LEVEL_68, 2.1, 1.05, 10_466.6),
            ("spriggan", LEVEL_68, 1.2 * 2.1, 1.0, 11_961.2),
        ];
        for (mob, (base_damage, gear_score), damage_mod, factor, retail) in hits {
            let attack = MobAttack {
                base_damage,
                damage_mod,
                factor,
            };
            let hit = mob_hit(&attack, mob_hit_armor_share(ARMOR, gear_score));
            let off = f64::from(hit.amount) / retail - 1.0;
            assert!(off.abs() < NEAR, "{mob}: {} for {retail}", hit.amount);
        }
    }

    #[test]
    fn a_weapon_compounds_its_damage_from_gear_score_100() {
        assert_eq!(weapon_damage_scale(60), 1.0, "below the minimum");
        assert_eq!(weapon_damage_scale(MIN_WEAPON_GEAR_SCORE), 1.0);
        let at_500 = 1.0112_f64.powi(80);
        assert!((weapon_damage_scale(500) - at_500).abs() < 1e-9);
        let at_600 = at_500 * (1.0 + 0.0112 * 0.6667_f64).powi(20);
        assert!((weapon_damage_scale(600) - at_600).abs() < 1e-9);
        // Retail: a gear score of 133 fits only with its 6 whole intervals.
        assert!((weapon_damage_scale(133) - 1.0112_f64.powi(6)).abs() < 1e-9);
    }

    #[test]
    fn a_heal_stops_at_the_max() {
        let mut health = Health::at(500, 856);
        assert_eq!(health.heal(300), 800);
        assert_eq!(health.heal(486), 856);
    }

    #[test]
    fn player_health_fits_the_retail_levels_and_constitution() {
        /// `Player` `HealthInitial`.
        const BASE: u32 = 856;
        /// Constitution `Health` of rows 10 and 200.
        const CONSTITUTION_10: u32 = 200;
        const CONSTITUTION_200: u32 = 6_419;
        let retail = [
            (0, 856),
            (2, 863),
            (3, 871),
            (4, 884),
            (5, 899),
            (6, 919),
            (7, 941),
        ];
        for (level, health) in retail {
            assert_eq!(player_max_health(BASE, level, 0), health, "level {level}");
        }
        assert_eq!(player_max_health(BASE, 5, CONSTITUTION_10), 1_099);
        assert_eq!(player_max_health(BASE, 64, CONSTITUTION_200), 14_443);
    }

    #[test]
    fn effects_move_the_max_and_the_health_keeps_its_share() {
        const QUARTER_MORE: u32 = 12_500;
        let mut hurt = Health::at(5_647, 9_778);
        hurt.set_multiplier(QUARTER_MORE);
        assert_eq!((hurt.current(), hurt.max()), (7_059, 12_223));
        assert_eq!((hurt.plain_max(), hurt.multiplier()), (9_778, QUARTER_MORE));
        hurt.set_multiplier(QUARTER_MORE);
        assert_eq!(hurt.current(), 7_059, "the same effects change nothing");
        assert_eq!(hurt.of_plain_max(), 5_647);
        hurt.refill();
        assert_eq!(hurt.current(), 12_223);
        hurt.set_multiplier(PLAIN_STAT_MULTIPLIER);
        assert_eq!((hurt.current(), hurt.max()), (9_778, 9_778));
        let mut last = Health::at(1, 9_778);
        last.set_multiplier(QUARTER_MORE / 10);
        assert_eq!(last.current(), 1, "the end of an effect kills nobody");
        let mut dead = Health::at(0, 9_778);
        dead.set_multiplier(QUARTER_MORE);
        assert!(dead.is_dead());
        let mut least = Health::full(3);
        least.set_multiplier(0);
        assert_eq!((least.current(), least.max()), (1, 1));
    }

    #[test]
    fn a_new_max_moves_the_health_with_a_rise_and_caps_it_on_a_fall() {
        let mut health = Health::full(856);
        health.set_max(863);
        assert_eq!((health.current(), health.max()), (863, 863));
        let mut hurt = Health::at(500, 856);
        hurt.set_max(1_056);
        assert_eq!(hurt.current(), 700);
        hurt.set_max(600);
        assert_eq!((hurt.current(), hurt.max()), (600, 600));
        let mut dead = Health::at(0, 856);
        dead.set_max(900);
        assert!(dead.is_dead(), "a rise does not raise the dead");
    }

    #[test]
    fn mob_health_is_the_whole_base_times_mod_without_the_fraction() {
        /// A product just below 371.
        const NEAR_371: f64 = 370.9;
        assert_eq!(mob_max_health(LEVEL_20_HEALTH, HALF, 1.0), 936);
        assert_eq!(mob_max_health(LEVEL_20_HEALTH, 1.0, 1.0), 1872);
        assert_eq!(mob_max_health(NEAR_371, 1.0, 1.0), 370);
    }

    /// The retail cards of newchar-retail-2026-09-18 (vitals `maxHealth`; `VitalsLevelData`
    /// `BaseMaxHealth`, `HealthMod`, `CategoryHealthMod` of the creature type).
    #[test]
    fn mob_health_matches_the_retail_cards() {
        const LEVEL_1: f64 = 337.5;
        const LEVEL_2: f64 = 375.0;
        const LEVEL_3: f64 = 412.5;
        const LEVEL_4: f64 = 466.55;
        // Corrupted_Sailor_1H_Club_FTUE (card 0x0161), Legion_Legionnaire_FTUE.
        assert_eq!(mob_max_health(LEVEL_1, 1.05, 1.0), 353);
        assert_eq!(mob_max_health(LEVEL_1, 1.1, 1.0), 370);
        // Boar_StarterBeach, Solo-_StarterBeach.
        assert_eq!(mob_max_health(LEVEL_2, 1.75, 0.6), 393);
        assert_eq!(mob_max_health(LEVEL_3, 1.75, 0.6), 432);
        // Corrupted_Sailor_1H_Club, _1H_Sword, _2H_Axe, Solo_StarterBeach.
        assert_eq!(mob_max_health(LEVEL_2, 0.6, 1.0), 225);
        assert_eq!(mob_max_health(LEVEL_3, 0.6, 1.0), 247);
        assert_eq!(mob_max_health(LEVEL_3, 0.7, 1.0), 288);
        assert_eq!(mob_max_health(LEVEL_4, 0.6, 1.0), 279);
        assert_eq!(mob_max_health(LEVEL_4, 0.7, 1.0), 326);
        // Named_00 sailors, Solo+_StarterBeach; the named beach captain, Named_Solo+.
        assert_eq!(mob_max_health(LEVEL_2, 0.75, 2.0), 562);
        assert_eq!(mob_max_health(LEVEL_3, 0.75, 2.0), 618);
        assert_eq!(mob_max_health(LEVEL_4, 1.3, 2.5), 1512);
    }

    /// retail: the egg (1018 at 1782934675727, level 75, `Raid10-`), the web trap (1012 at
    /// 1782065857010, level 65, `Solo-`)
    #[test]
    fn some_mobs_come_out_below_their_max() {
        const LEVEL_65: f64 = 15_798.946_3;
        const LEVEL_75: f64 = 21_737.351_6;
        assert_eq!(mob_max_health(LEVEL_75, 1.53, 3.6), 119_725);
        assert_eq!(mob_start_health(LEVEL_75, 1.53, 3.6, 0.5), 59_860);
        assert_eq!(mob_max_health(LEVEL_65, 0.1, 0.6), 947);
        assert_eq!(mob_start_health(LEVEL_65, 0.1, 0.6, 0.1), 94);
    }

    /// The retail fight of 2026-11-30 (level 5 `BaseDamage` 230.888…; `DamageMod` and
    /// `CategoryDamageMod` of each row): Valoth 178, his swarmer 27, the grenadier 115.
    #[test]
    fn mob_base_hit_matches_the_retail_hits() {
        const LEVEL_5: f64 = 2078.0 / 9.0;
        assert_eq!(mob_base_hit(LEVEL_5, 0.65, 1.2), 178.0);
        assert_eq!(mob_base_hit(LEVEL_5, 0.2, 0.6), 27.0);
        assert_eq!(mob_base_hit(LEVEL_5, 0.5, 1.0), 115.0);
    }

    #[test]
    fn a_player_hit_uses_weapon_coefficient_and_armor() {
        let hit = player_hit(&sword(false, 0.0), false, 0.0, ARMOR_SHARE);
        assert_eq!(
            hit,
            Hit {
                amount: 50,
                crit: false
            }
        );
    }

    #[test]
    fn a_hit_is_at_least_one() {
        let weak = PlayerAttack {
            base_damage: 0.1,
            ..sword(false, 0.0)
        };
        assert_eq!(player_hit(&weak, false, 0.0, ARMOR_SHARE).amount, MIN_HIT);
        assert_eq!(
            player_hit(&sword(false, 0.0), false, -2.0, ARMOR_SHARE).amount,
            MIN_HIT,
            "a sum below -1"
        );
        let mob = MobAttack {
            base_damage: 0.0,
            damage_mod: 1.0,
            factor: 1.0,
        };
        assert_eq!(mob_hit(&mob, 0.0).amount, MIN_HIT);
        let shell = PlayerAttack {
            coefficient: 0.0,
            ..sword(false, 0.0)
        };
        assert_eq!(player_hit(&shell, true, 0.0, 0.0).amount, 0, "a zero row");
    }

    #[test]
    fn an_attack_rolls_a_crit_only_when_it_can_crit() {
        assert!(sword(true, 1.0).rolls_crit(&mut Dice::new(SEED)));
        assert!(!sword(false, 1.0).rolls_crit(&mut Dice::new(SEED)));
        let mut dice = Dice::new(SEED);
        let crits = (0..ROLLS)
            .filter(|_| sword(true, HALF).rolls_crit(&mut dice))
            .count();
        assert!((400..600).contains(&crits), "{crits} of {ROLLS}");
    }

    /// The retail hits of the damage study (2026-11-11), before the target's share.
    #[test]
    fn a_crit_adds_to_the_sum_of_the_modifiers_as_retail() {
        const CLOSE: f64 = 5e-4;
        let raw = |attack: &PlayerAttack, crit: bool, modifier: f64| {
            attack.base_damage
                * attack.coefficient
                * attack.scaling
                * (1.0
                    + modifier
                    + if crit {
                        attack.crit_multiplier - 1.0
                    } else {
                        0.0
                    })
        };
        // The tutorial sword at level 1 with a slow equip load: 80 x (1 - 0.15) = 68.000.
        let tutorial = PlayerAttack {
            base_damage: 80.0,
            coefficient: 1.0,
            scaling: 1.0,
            can_crit: true,
            crit_chance: 0.0,
            crit_multiplier: 1.3,
        };
        assert!((raw(&tutorial, false, -0.15) - 68.0).abs() < CLOSE);
        assert_eq!(player_hit(&tutorial, false, -0.15, 0.0).amount, 68);
        // A hatchet crit at level 8 with Strength 40: 67 x 1.503125 x (1 - 0.11 + 0.4).
        let hatchet = PlayerAttack {
            base_damage: 67.0,
            scaling: 1.503_125,
            crit_multiplier: 1.4,
            ..tutorial
        };
        assert!((raw(&hatchet, true, -0.11) - 129.915).abs() < CLOSE);
        assert_eq!(player_hit(&hatchet, true, -0.11, 0.0).amount, 130);
        assert!(player_hit(&hatchet, true, -0.11, 0.0).crit);
        // The crit of the first tests' sword: 64 x 1.2 x (1 + 0.3) x (1 - 0.35).
        assert_eq!(
            player_hit(&sword(true, 1.0), true, 0.0, ARMOR_SHARE).amount,
            65
        );
    }

    #[test]
    fn a_mob_hit_uses_level_damage_mod_and_factor() {
        let attack = MobAttack {
            base_damage: 686.1,
            damage_mod: HALF,
            factor: 2.0,
        };
        assert_eq!(
            mob_hit(&attack, 0.0),
            Hit {
                amount: 686,
                crit: false
            }
        );
        assert_eq!(mob_hit(&attack, HALF).amount, 343);
    }

    #[test]
    fn health_takes_hits_and_dies_once() {
        let mut health = Health::full(100);
        assert_eq!(health.take(30), Damage::Hurt);
        assert_eq!(health.current(), 70);
        assert_eq!(health.take(500), Damage::Killed);
        assert!(health.is_dead());
        assert_eq!(health.current(), 0);
        assert_eq!(health.take(1), Damage::AlreadyDead);
        health.refill();
        assert_eq!(health.current(), health.max());
    }

    #[test]
    fn a_health_can_start_below_its_max() {
        let health = Health::at(30, 100);
        assert_eq!((health.current(), health.max()), (30, 100));
        assert_eq!(Health::at(500, 100).current(), 100, "never above the max");
        assert!(Health::at(0, 100).is_dead());
    }

    #[test]
    fn threat_tops_the_largest_and_forgets() {
        const NOW_MS: u64 = 1_000;
        let mut threat = Threat::default();
        assert_eq!(threat.top(NOW_MS), None);
        threat.add(1, 10);
        threat.add(2, 15);
        threat.add(1, 10);
        assert_eq!(threat.top(NOW_MS), Some(1));
        threat.forget(1);
        assert_eq!(threat.top(NOW_MS), Some(2));
        threat.add(3, 15);
        assert_eq!(
            threat.top(NOW_MS),
            Some(2),
            "a tie goes to the lower number"
        );
        threat.clear();
        assert_eq!(threat.top(NOW_MS), None);
    }

    /// Build 25810808 `DamageData` `1H_Sword_Attack_Light2` (`TauntDuration` 0.5,
    /// `TauntMinimumThreatValue` 2000, `TauntThreatBoostPercentage` 0.2).
    #[test]
    fn a_taunt_holds_the_target_and_leaves_the_highest_threat() {
        const TAUNT: (u64, f64) = (2_000, 0.2);
        const UNTIL_MS: u64 = 500;
        let mut threat = Threat::default();
        threat.add(1, 10_000);
        threat.taunt(2, TAUNT, UNTIL_MS);
        assert_eq!(threat.top(0), Some(2));
        threat.add(1, 1_999);
        assert_eq!(threat.top(UNTIL_MS), Some(2), "a fifth above the other");
        threat.add(1, 2);
        assert_eq!(threat.top(UNTIL_MS - 1), Some(2), "the taunt holds");
        assert_eq!(threat.top(UNTIL_MS), Some(1), "it ended");
        threat.taunt(2, TAUNT, UNTIL_MS);
        threat.forget(2);
        assert_eq!(threat.top(0), Some(1), "a taunter that left");
    }

    #[test]
    fn the_same_seed_gives_the_same_dice() {
        let mut one = Dice::new(SEED);
        let mut two = Dice::new(SEED);
        let first: Vec<u32> = (0..10).map(|_| one.below(1000)).collect();
        let second: Vec<u32> = (0..10).map(|_| two.below(1000)).collect();
        assert_eq!(first, second);
        assert!(first.iter().all(|&roll| roll < 1000));
        assert_ne!(
            first,
            (0..10)
                .map(|_| Dice::new(SEED + 1).below(1000))
                .collect::<Vec<_>>()
        );
    }
}
