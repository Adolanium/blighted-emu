// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a player does with its finds and its levels between fights: it wears what is better than
//! what it has on, puts its tools and its potions in their slots, and spends its weapon and
//! attribute points. The bot reads its own bag, worn items and points as the server sends them,
//! and what an item is from the player build table ([`PlayerBuilds::gear`]).
//!
//! A weapon goes for the mastery that the bot trains: a better one of the same mastery takes the
//! place of the worn one, and an empty weapon slot takes the best weapon of a mastery the bot
//! does not wear yet. Armor, tools and jewelry go by gear score alone.
//!
//! An item or a pool the server did not take is left alone for [`REFUSED_AGAIN_MS`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::player_builds::{
    ArmorSlot, Attribute, GearItem, GearSlot, PlayerBuilds, WeaponMastery,
};
use nw_messages::ItemRecord;
use nw_messages::paperdoll::slot;

use crate::body_state;
use crate::build::{Tree, attribute_shares};
use crate::dress::{EMPTY_ABILITY, Task};
use crate::fight::{Gun, Hands, Skill};
use crate::rng::Rng;
use crate::spread::Blast;
use crate::world::{WEAPON_SLOTS, World};

/// How often the bot looks through its bag and points, ms.
pub const LOOK_EVERY_MS: u64 = 5_000;
/// How long a task the server did not take is left alone, ms.
pub const REFUSED_AGAIN_MS: u64 = 600_000;
/// The bot drinks a potion below this share of its health (Inferred: a player drinks before the
/// next two hits can kill).
pub const HEAL_BELOW: f32 = 0.45;
/// Milliseconds in a second.
const MS_PER_S: u64 = 1_000;
/// The shortest wait between two drinks, ms: a press the server did not take is tried again.
pub const DRINK_AGAIN_MS: u64 = 5_000;
/// How long a bot that wants to drink holds its blows until its hands are free
/// ([`body_state::is_free`]), ms (our choice); then it fights
/// on and tries again after [`DRINK_AGAIN_MS`].
const HANDS_FREE_WAIT_MS: u64 = 1_500;
/// The paperdoll slots of the amulet, the earring and the ring, and of the tools: the client
/// enum `PaperdollSlotTypes` (`FUN_145cac380`, build 25810808).
const AMULET_SLOT: u32 = 5;
const EARRING_SLOT: u32 = 6;
const RING_SLOT: u32 = 7;
const LOGGING_AXE_SLOT: u32 = 33;
const SICKLE_SLOT: u32 = 34;
const SKINNING_KNIFE_SLOT: u32 = 35;
const PICK_AXE_SLOT: u32 = 36;
/// The heart rune (`HEART_GEM_SLOT` of the client enum `PaperdollSlotTypes`, `FUN_145d1af70`).
const HEART_RUNE_SLOT: u32 = 45;
/// The charge at which the rune is ready, percent (Observed: retail used it at 100).
const FULL_CHARGE: u8 = 100;
const FISHING_POLE_SLOT: u32 = 37;
pub(crate) const AZOTH_STAFF_SLOT: u32 = 38;
/// The character levels, as the client shows them, that open the ring and the earring slot
/// (`RewardMilestoneData` `RingSlot` and `EarringSlot`).
const RING_LEVEL: u32 = 20;
const EARRING_LEVEL: u32 = 40;
/// The mastery pools of the weapons that fly only with an ability: the table counts them as ranged,
/// but their attacks strike at hand (live 2026-12-25 19:28:39 UTC: a bot swung its hatchet for 2
/// minutes at an enemy 12 m away).
const THROWN_POOLS: [&str; 2] = ["HatchetAbilityTable", "SpearAbilityTable"];
/// The mastery pool of the blunderbuss, its azoth shrapnel blast and the two upgrades that change
/// the shot (`rangedattackdatabase.radb` 224, 225 and 226).
const BLUNDERBUSS_POOL: &str = "BlunderbussAbilityTable";
const BLAST: &str = "Ability_Blunderbuss_AzothShrapnelBlast";
const FAR_BLAST: &str = "Blunderbuss_AzothShrapnelBlast_Mod1";
const WIDE_BLAST: &str = "Blunderbuss_AzothShrapnelBlast_Mod2";
/// The quick slot the healing potion goes into: the slot of the quick slot key 1.
pub const POTION_SLOT: u32 = slot::QUICK_SLOT_1;

/// The paperdoll slot of an item of `gear` at character level `level`; `None` for a weapon (it has
/// two, [`WEAPON_SLOTS`]) and for a slot that is not open yet.
const fn paperdoll_slot(gear: GearSlot, level: u32) -> Option<u32> {
    match gear {
        GearSlot::Weapon => None,
        GearSlot::Shield => Some(slot::OFF_HAND_OPTION_1),
        GearSlot::Armor(ArmorSlot::Head) => Some(slot::HEAD),
        GearSlot::Armor(ArmorSlot::Chest) => Some(slot::CHEST),
        GearSlot::Armor(ArmorSlot::Hands) => Some(slot::HANDS),
        GearSlot::Armor(ArmorSlot::Legs) => Some(slot::LEGS),
        GearSlot::Armor(ArmorSlot::Feet) => Some(slot::FEET),
        GearSlot::Amulet => Some(AMULET_SLOT),
        GearSlot::Ring if level >= RING_LEVEL => Some(RING_SLOT),
        GearSlot::Earring if level >= EARRING_LEVEL => Some(EARRING_SLOT),
        GearSlot::Ring | GearSlot::Earring => None,
        GearSlot::HeartRune => Some(HEART_RUNE_SLOT),
        GearSlot::LoggingAxe => Some(LOGGING_AXE_SLOT),
        GearSlot::Sickle => Some(SICKLE_SLOT),
        GearSlot::SkinningKnife => Some(SKINNING_KNIFE_SLOT),
        GearSlot::PickAxe => Some(PICK_AXE_SLOT),
        GearSlot::FishingPole => Some(FISHING_POLE_SLOT),
        GearSlot::AzothStaff => Some(AZOTH_STAFF_SLOT),
        GearSlot::Instrument(instrument) => Some(instrument.paperdoll_slot()),
    }
}

/// What a player wears one artifact of at a time (Inferred from the game's rule: a weapon or a
/// shield, a piece of armor, a piece of jewelry).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArtifactKind {
    Weapon,
    Armor,
    Jewelry,
}

impl ArtifactKind {
    const fn of(slot: GearSlot) -> Self {
        match slot {
            GearSlot::Armor(_) => Self::Armor,
            GearSlot::Amulet | GearSlot::Ring | GearSlot::Earring => Self::Jewelry,
            _ => Self::Weapon,
        }
    }
}

/// One bot's wardrobe.
#[derive(Debug, Clone)]
pub struct Wardrobe {
    table: Arc<PlayerBuilds>,
    rng: Rng,
    looked_ms: Option<u64>,
    /// When the bot drank its last potion, ms.
    drank_ms: Option<u64>,
    /// Since when the bot holds its blows to drink, ms.
    holds_ms: Option<u64>,
    /// The tasks the server did not take, by name, and until when each is left alone, ms.
    refused: BTreeMap<String, u64>,
}

/// What a bot does about its health now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drink {
    /// Nothing: it is well, no potion is ready, or its hands did not come free.
    No,
    /// It stands still until its hands are free.
    Hold,
    /// It presses the key of the potion.
    Now,
}

impl Wardrobe {
    /// The wardrobe that knows the items of `table`; its tree picks come from the seed `seed`.
    #[must_use]
    pub const fn new(table: Arc<PlayerBuilds>, seed: u64) -> Self {
        Self {
            table,
            rng: Rng::new(seed),
            looked_ms: None,
            drank_ms: None,
            holds_ms: None,
            refused: BTreeMap::new(),
        }
    }

    /// The server did not take `task` at `now_ms`.
    pub fn refuse(&mut self, task: String, now_ms: u64) {
        self.refused.insert(task, now_ms + REFUSED_AGAIN_MS);
    }

    /// What the bot fights with now: the abilities of the weapon in the hand and whether it wears
    /// a second one.
    pub fn hands(&self, world: &World) -> Hands {
        let in_hand = WEAPON_SLOTS.into_iter().find(|slot| world.in_hand(*slot));
        let mastery = in_hand.and_then(|slot| mastery_in(&self.table, world, slot));
        let mapped = mastery
            .map(|pool| world.mapped(lowercase_crc32(pool)))
            .unwrap_or_default();
        Hands {
            abilities: std::array::from_fn(|key| {
                let ability = *mapped.get(key)?;
                (ability != EMPTY_ABILITY).then(|| self.skill(ability))
            }),
            hurt: is_hurt(world),
            rune: world.worn(HEART_RUNE_SLOT).is_some() && world.rune_charge() >= FULL_CHARGE,
            ranged: mastery.is_some_and(|pool| self.shoots(pool)),
            second_weapon: WEAPON_SLOTS.iter().all(|slot| world.worn(*slot).is_some()),
            gun: mastery
                .filter(|pool| pool.eq_ignore_ascii_case(BLUNDERBUSS_POOL))
                .filter(|_| world.loaded_shots() > 0)
                .map(|pool| self.gun(world, lowercase_crc32(pool))),
        }
    }

    /// Whether the attacks of the weapons of the mastery pool `pool` fly.
    fn shoots(&self, pool: &str) -> bool {
        let is_pool = |other: &str| other.eq_ignore_ascii_case(pool);
        !THROWN_POOLS.into_iter().any(is_pool)
            && self
                .table
                .weapons
                .iter()
                .any(|mastery| mastery.ranged && is_pool(&mastery.pool))
    }

    /// The loaded blunderbuss of the mastery pool `pool`.
    fn gun(&self, world: &World, pool: u32) -> Gun {
        let owns = |point: &str| world.owns_point(pool, lowercase_crc32(point));
        let blast = if owns(WIDE_BLAST) {
            Blast::Wide
        } else if owns(FAR_BLAST) {
            Blast::Far
        } else {
            Blast::Plain
        };
        Gun {
            nine: self
                .table
                .blunderbuss_nine
                .is_some_and(|key| world.has_effect(key)),
            blast: (lowercase_crc32(BLAST), blast),
        }
    }

    /// The ability of CRC-32 `ability`, as the build table knows it.
    fn skill(&self, ability: u32) -> Skill {
        self.table
            .weapons
            .iter()
            .flat_map(|mastery| &mastery.nodes)
            .find(|node| lowercase_crc32(&node.id) == ability)
            .map_or(Skill::attack(ability), |node| Skill {
                ability,
                cooldown_ms: u64::from(node.cooldown_s) * MS_PER_S,
                heals: node.heals,
            })
    }

    /// What the bot does about its health at `now_ms`: it drinks the potion of its quick slot when
    /// its health is below [`HEAL_BELOW`] and the last one's wait is over, once its hands are free.
    /// Counts one drink.
    pub fn drink(&mut self, world: &World, now_ms: u64) -> Drink {
        let ready = is_hurt(world) && !self.waits_for_potion(world, now_ms);
        if !ready {
            self.holds_ms = None;
            return Drink::No;
        }
        if world.own_state().is_some_and(body_state::is_free) {
            self.holds_ms = None;
            self.drank_ms = Some(now_ms);
            return Drink::Now;
        }
        let since_ms = *self.holds_ms.get_or_insert(now_ms);
        let held_ms = now_ms.saturating_sub(since_ms);
        if held_ms >= HANDS_FREE_WAIT_MS + DRINK_AGAIN_MS {
            self.holds_ms = Some(now_ms);
        } else if held_ms >= HANDS_FREE_WAIT_MS {
            return Drink::No;
        }
        Drink::Hold
    }

    /// Whether no potion is in the quick slot, or the last one's wait is not over at `now_ms`.
    fn waits_for_potion(&self, world: &World, now_ms: u64) -> bool {
        let Some(potion) = world
            .worn(POTION_SLOT)
            .and_then(|potion| self.table.healing.get(&potion.item_index))
        else {
            return true;
        };
        let wait_ms = potion.cooldown_ms.max(DRINK_AGAIN_MS);
        self.drank_ms
            .is_some_and(|drank| now_ms.saturating_sub(drank) < wait_ms)
    }

    /// The next thing to do at `now_ms`, once every [`LOOK_EVERY_MS`]. `artifacts` gives the
    /// artifacts (client item index) whose quest is open.
    pub(crate) fn next(
        &mut self,
        world: &World,
        artifacts: impl FnOnce() -> BTreeSet<u32>,
        now_ms: u64,
    ) -> Option<Task> {
        if self
            .looked_ms
            .is_some_and(|looked| now_ms.saturating_sub(looked) < LOOK_EVERY_MS)
        {
            return None;
        }
        self.looked_ms = Some(now_ms);
        self.refused.retain(|_, until| now_ms < *until);
        let table = Arc::clone(&self.table);
        let level = world.level();
        let artifacts = artifacts();
        let mut tasks = self.artifacts(world, &artifacts, level);
        tasks.extend(better_gear(&table, world, &artifacts, level));
        tasks.extend(potion(&table, world, level));
        tasks.extend(self.weapon_points(&table, world));
        tasks.extend(attribute_points(&table, world));
        tasks
            .into_iter()
            .find(|task| !self.refused.contains_key(&task.name()))
    }

    /// The task that wears an item of client item index `index` from the bag, whatever is worn in
    /// its slot: a quest asks for it.
    pub(crate) fn wear(&self, world: &World, index: u32) -> Option<Task> {
        let gear = self.table.gear.get(&index)?;
        let slot = match gear.slot {
            GearSlot::Weapon => WEAPON_SLOTS
                .into_iter()
                .find(|slot| world.worn(*slot).is_none())
                .unwrap_or(slot::MAIN_HAND_OPTION_2),
            other => paperdoll_slot(other, world.level())?,
        };
        Some(equip(gear, index, slot))
    }

    /// The equips of the artifacts of the bag that are in `open`, whatever is worn in their slot:
    /// one of each kind, while the bot wears none of that kind of them.
    fn artifacts(&self, world: &World, open: &BTreeSet<u32>, level: u32) -> Vec<Task> {
        let kind_of = |index: &u32| Some(ArtifactKind::of(self.table.gear.get(index)?.slot));
        let mut kinds: Vec<ArtifactKind> = open
            .iter()
            .filter(|index| world.wears(**index))
            .filter_map(kind_of)
            .collect();
        world
            .bag()
            .iter()
            .filter(|record| record.quantity > 0 && open.contains(&record.item_index))
            .filter_map(|record| {
                let index = record.item_index;
                let gear = self.table.gear.get(&index)?;
                let kind = ArtifactKind::of(gear.slot);
                if gear.level > level || kinds.contains(&kind) {
                    return None;
                }
                let task = self.wear(world, index)?;
                kinds.push(kind);
                Some(task)
            })
            .collect()
    }

    /// The nodes that the unspent points of a worn weapon buy: the shortest way to an ability
    /// while fewer than three are owned, else an open node at random.
    fn weapon_points(&mut self, table: &PlayerBuilds, world: &World) -> Option<Task> {
        worn_masteries(table, world).find_map(|mastery| {
            let pool = lowercase_crc32(&mastery.pool);
            let points = usize::from(world.pool_points(pool)?);
            if points == 0 {
                return None;
            }
            let owned: Vec<_> = mastery
                .nodes
                .iter()
                .filter(|node| world.owns_point(pool, lowercase_crc32(&node.id)))
                .collect();
            let nodes = Tree::of(&mastery.nodes).grow(&owned, points, &mut self.rng);
            (!nodes.is_empty()).then(|| Task::Grow {
                pool: mastery.pool.clone(),
                owned: owned.len(),
                nodes: nodes.into_iter().cloned().collect(),
            })
        })
    }
}

/// The masteries of the worn weapons, the first weapon's first.
fn worn_masteries<'t>(
    table: &'t PlayerBuilds,
    world: &World,
) -> impl Iterator<Item = &'t WeaponMastery> {
    WEAPON_SLOTS
        .map(|slot| mastery_in(table, world, slot))
        .into_iter()
        .flatten()
        .filter_map(|pool| {
            table
                .weapons
                .iter()
                .find(|mastery| mastery.pool.eq_ignore_ascii_case(pool))
        })
}

/// The mastery that the weapon in paperdoll slot `slot` trains.
fn mastery_in<'t>(table: &'t PlayerBuilds, world: &World, slot: u32) -> Option<&'t str> {
    table
        .gear
        .get(&world.worn(slot)?.item_index)?
        .mastery
        .as_deref()
}

/// The equip of `gear` into paperdoll slot `slot`.
fn equip(gear: &GearItem, index: u32, slot: u32) -> Task {
    Task::Equip {
        item: gear.item.clone(),
        index: Some(index),
        slot,
    }
}

/// The equips that make the bot stronger: for each slot the bag item of the highest gear score
/// that beats the worn one. A worn artifact of `artifacts` stays on: its quest counts only then.
fn better_gear(
    table: &PlayerBuilds,
    world: &World,
    artifacts: &BTreeSet<u32>,
    level: u32,
) -> Vec<Task> {
    let mut best: BTreeMap<u32, (&ItemRecord, &GearItem)> = BTreeMap::new();
    let mut offer = |slot: u32, record, gear| {
        let beats_worn = world.worn(slot).is_none_or(|worn| {
            score(record) > score(worn) && !artifacts.contains(&worn.item_index)
        });
        if beats_worn
            && best
                .get(&slot)
                .is_none_or(|(held, _)| score(record) > score(held))
        {
            best.insert(slot, (record, gear));
        }
    };
    let masteries = WEAPON_SLOTS.map(|slot| mastery_in(table, world, slot));
    let takes_shield = worn_masteries(table, world).any(|mastery| mastery.takes_shield);
    let mut new_mastery: Option<&str> = None;
    for record in world.bag().iter().filter(|record| record.quantity > 0) {
        let Some(gear) = table
            .gear
            .get(&record.item_index)
            .filter(|gear| gear.level <= level)
        else {
            continue;
        };
        match gear.slot {
            GearSlot::Weapon => {
                let Some(mastery) = gear.mastery.as_deref() else {
                    continue;
                };
                if let Some(at) = masteries.iter().position(|worn| *worn == Some(mastery)) {
                    offer(WEAPON_SLOTS[at], record, gear);
                } else if let Some(at) = masteries.iter().position(Option::is_none)
                    && new_mastery.is_none_or(|taken| taken == mastery)
                {
                    new_mastery = Some(mastery);
                    offer(WEAPON_SLOTS[at], record, gear);
                }
            }
            GearSlot::Shield if !takes_shield => {}
            other => {
                if let Some(slot) = paperdoll_slot(other, level) {
                    offer(slot, record, gear);
                }
            }
        }
    }
    best.into_iter()
        .map(|(slot, (record, gear))| equip(gear, record.item_index, slot))
        .collect()
}

/// What an item is worth against another one of its slot.
const fn score(record: &ItemRecord) -> u32 {
    record.gear_score
}

/// The best healing potion of the bag into its quick slot, while a worse one or none is there.
fn potion(table: &PlayerBuilds, world: &World, level: u32) -> Option<Task> {
    let health_of = |record: &ItemRecord| {
        table
            .healing
            .get(&record.item_index)
            .filter(|item| item.level <= level)
            .map(|item| item.health)
    };
    let (health, record) = world
        .bag()
        .iter()
        .filter(|record| record.quantity > 0)
        .filter_map(|record| Some((health_of(record)?, record)))
        .max_by_key(|(health, _)| *health)?;
    let held = world.worn(POTION_SLOT).and_then(health_of);
    held.is_none_or(|held| health > held).then(|| Task::Equip {
        item: table.healing[&record.item_index].item.clone(),
        index: Some(record.item_index),
        slot: POTION_SLOT,
    })
}

/// The spend of the unspent attribute points by the worn weapons' attributes.
fn attribute_points(table: &PlayerBuilds, world: &World) -> Option<Task> {
    if world
        .unspent_attributes()
        .is_none_or(|unspent| unspent == 0)
    {
        return None;
    }
    let mut attributes = worn_masteries(table, world).map(|mastery| mastery.attribute);
    let first: Attribute = attributes.next()?;
    Some(Task::Attributes {
        shares: attribute_shares(first, attributes.next().unwrap_or(first)),
    })
}

/// Whether the health of the bot is below [`HEAL_BELOW`].
fn is_hurt(world: &World) -> bool {
    world.health_share().is_some_and(|share| share < HEAL_BELOW)
}

#[cfg(test)]
mod tests {
    use nw_formats::player_builds::HealingItem;

    use super::*;

    const SWORD: &str = "SwordAbilityTable";
    const BOW: &str = "BowAbilityTable";
    const OLD_SWORD: u32 = 1;
    const NEW_SWORD: u32 = 2;
    const NEW_BOW: u32 = 3;
    const HIGH_BOW: u32 = 4;
    const HELMET: u32 = 5;
    const POTION: u32 = 6;

    fn gear(slot: GearSlot, level: u32, mastery: Option<&str>) -> GearItem {
        GearItem {
            item: format!("{slot:?}_{level}"),
            slot,
            level,
            tier: 1,
            weight: None,
            mastery: mastery.map(str::to_owned),
        }
    }

    fn table() -> Arc<PlayerBuilds> {
        Arc::new(PlayerBuilds {
            gear: [
                (OLD_SWORD, gear(GearSlot::Weapon, 0, Some(SWORD))),
                (NEW_SWORD, gear(GearSlot::Weapon, 1, Some(SWORD))),
                (NEW_BOW, gear(GearSlot::Weapon, 1, Some(BOW))),
                (HIGH_BOW, gear(GearSlot::Weapon, 60, Some(BOW))),
                (HELMET, gear(GearSlot::Armor(ArmorSlot::Head), 0, None)),
            ]
            .into(),
            healing: [(
                POTION,
                HealingItem {
                    item: "Potion".to_owned(),
                    level: 0,
                    health: 400,
                    cooldown_ms: 0,
                },
            )]
            .into(),
            ..PlayerBuilds::default()
        })
    }

    fn record(index: u32, gear_score: u32) -> ItemRecord {
        ItemRecord {
            quantity: 1,
            item_index: index,
            gear_score,
            ..ItemRecord::EMPTY_SLOT
        }
    }

    /// A hurt bot with a potion in its quick slot, in the body state `state`.
    fn hurt(state: u64) -> World {
        World::with_items([(POTION_SLOT, record(POTION, 0))], Vec::new())
            .in_health(HEAL_BELOW / 2.0)
            .in_body_state(state)
    }

    #[test]
    fn a_hurt_bot_drinks_once_its_hands_are_free() {
        const SWING: u64 = 10;
        let mut wardrobe = Wardrobe::new(table(), 1);
        assert_eq!(wardrobe.drink(&hurt(SWING), 0), Drink::Hold);
        assert_eq!(wardrobe.drink(&hurt(body_state::IDLE), 100), Drink::Now);
        assert_eq!(
            wardrobe.drink(&hurt(body_state::IDLE), 100 + DRINK_AGAIN_MS - 1),
            Drink::No,
            "one drink per wait"
        );
        assert_eq!(
            wardrobe.drink(&hurt(body_state::RUN), 100 + DRINK_AGAIN_MS),
            Drink::Now
        );
        let well = hurt(body_state::IDLE).in_health(1.0);
        assert_eq!(wardrobe.drink(&well, 3 * DRINK_AGAIN_MS), Drink::No);
    }

    #[test]
    fn a_bot_whose_hands_stay_busy_fights_on_between_its_tries() {
        const SWING: u64 = 10;
        let mut wardrobe = Wardrobe::new(table(), 1);
        let world = hurt(SWING);
        assert_eq!(wardrobe.drink(&world, 0), Drink::Hold);
        assert_eq!(wardrobe.drink(&world, HANDS_FREE_WAIT_MS - 1), Drink::Hold);
        assert_eq!(wardrobe.drink(&world, HANDS_FREE_WAIT_MS), Drink::No);
        assert_eq!(
            wardrobe.drink(&world, HANDS_FREE_WAIT_MS + DRINK_AGAIN_MS),
            Drink::Hold
        );
    }

    fn slots(tasks: &[Task]) -> Vec<(u32, u32)> {
        tasks
            .iter()
            .filter_map(|task| match task {
                Task::Equip { index, slot, .. } => Some(((*index)?, *slot)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_bow_shoots_and_a_hatchet_strikes_at_hand() {
        let table = PlayerBuilds {
            weapons: ["BowAbilityTable", "HatchetAbilityTable"]
                .map(|pool| WeaponMastery {
                    pool: pool.to_owned(),
                    max_rank: 1,
                    point_cap: 1,
                    items: Vec::new(),
                    takes_shield: false,
                    ranged: true,
                    attribute: Attribute::Dexterity,
                    nodes: Vec::new(),
                })
                .into(),
            ..PlayerBuilds::default()
        };
        let wardrobe = Wardrobe::new(Arc::new(table), 1);
        assert!(wardrobe.shoots("bowabilitytable"));
        assert!(!wardrobe.shoots("HatchetAbilityTable"));
        assert!(!wardrobe.shoots("SwordAbilityTable"));
    }

    #[test]
    fn a_better_weapon_of_the_same_mastery_and_a_first_of_another_are_worn() {
        let world = World::with_items(
            [(slot::MAIN_HAND_OPTION_1, record(OLD_SWORD, 100))],
            vec![
                record(NEW_SWORD, 120),
                record(NEW_BOW, 90),
                record(HIGH_BOW, 500),
                record(HELMET, 100),
            ],
        );
        assert_eq!(
            slots(&better_gear(&table(), &world, &BTreeSet::new(), 1)),
            [
                (HELMET, slot::HEAD),
                (NEW_SWORD, slot::MAIN_HAND_OPTION_1),
                (NEW_BOW, slot::MAIN_HAND_OPTION_2),
            ],
            "the level 60 bow stays in the bag of a level 1 character"
        );
    }

    #[test]
    fn a_worse_item_stays_in_the_bag() {
        let world = World::with_items(
            [
                (slot::MAIN_HAND_OPTION_1, record(NEW_SWORD, 120)),
                (slot::HEAD, record(HELMET, 100)),
            ],
            vec![record(OLD_SWORD, 100), record(HELMET, 100)],
        );
        assert!(better_gear(&table(), &world, &BTreeSet::new(), 1).is_empty());
    }

    #[test]
    fn an_artifact_goes_on_and_stays_on_while_its_quest_is_open() {
        let open = BTreeSet::from([OLD_SWORD]);
        let bag = World::with_items(
            [(slot::MAIN_HAND_OPTION_1, record(NEW_SWORD, 700))],
            vec![record(OLD_SWORD, 600)],
        );
        let mut wardrobe = Wardrobe::new(table(), 1);
        assert_eq!(
            slots(&wardrobe.artifacts(&bag, &open, 1)),
            [(OLD_SWORD, slot::MAIN_HAND_OPTION_2)]
        );
        assert!(wardrobe.artifacts(&bag, &BTreeSet::new(), 1).is_empty());
        let worn = World::with_items(
            [(slot::MAIN_HAND_OPTION_1, record(OLD_SWORD, 600))],
            vec![record(NEW_SWORD, 700)],
        );
        assert_eq!(wardrobe.next(&worn, || open, 0), None);
        assert_eq!(
            slots(&better_gear(&table(), &worn, &BTreeSet::new(), 1)),
            [(NEW_SWORD, slot::MAIN_HAND_OPTION_1)],
            "its quest is over"
        );
    }

    #[test]
    fn a_potion_goes_into_the_quick_slot_once() {
        let bag = vec![record(POTION, 0)];
        let empty = World::with_items([], bag.clone());
        assert_eq!(
            potion(&table(), &empty, 1).map(|task| slots(&[task])),
            Some(vec![(POTION, POTION_SLOT)])
        );
        let filled = World::with_items([(POTION_SLOT, record(POTION, 0))], bag);
        assert_eq!(potion(&table(), &filled, 1), None);
    }

    #[test]
    fn a_task_the_server_refused_is_left_alone_for_a_while() {
        let world = World::with_items([], vec![record(HELMET, 100)]);
        let mut wardrobe = Wardrobe::new(table(), 1);
        let next = |wardrobe: &mut Wardrobe, now_ms| wardrobe.next(&world, BTreeSet::new, now_ms);
        let task = next(&mut wardrobe, 0).expect("the helmet");
        assert_eq!(next(&mut wardrobe, 1), None, "it looks now and then");
        wardrobe.refuse(task.name(), 1);
        assert_eq!(next(&mut wardrobe, LOOK_EVERY_MS), None);
        assert_eq!(next(&mut wardrobe, 1 + REFUSED_AGAIN_MS), Some(task));
    }
}
