// SPDX-License-Identifier: AGPL-3.0-or-later
//! A bot's build: what a player picks in the client's menus. Two weapons, an armor weight and
//! one armor item of it for each slot, a shield when a weapon takes one, the weapon tree nodes in
//! the order the weapon's points buy them, the three abilities of each weapon's slots, and how
//! the attribute points are shared. Each bot picks its own from the player build table
//! ([`nw_formats::player_builds`]) by the client's own rules, so two bots with the same weapon
//! mostly end with other nodes and other abilities:
//!
//! - A node's row can be bought once the row above it, in the same tree, holds an owned node
//!   (Observed: `lyshineui/skills/masteryrow.luac`, `canPurchaseInNextRow` is owned plus selected
//!   nodes of the row at least 1; `masterytree.luac` gives row `n` the answer of row `n - 1`).
//! - The last row of a tree also needs [`FINAL_ROW_NODES`] owned nodes in the rows above it
//!   (Observed: `masterytree.luac` compares `ABILITIES_NEEDED_FOR_FINAL_ROW` with the owned
//!   nodes of the rows before; `masterynode.luac` sets it to 10; `masterytree.luac` reads it
//!   from the program's `GetAbilityTreeFinalRowPointRequirement`, whose value is Unknown).
//! - A node with a required node needs that node first (`RequiredProgressionPointId`).
//! - Each node costs one point; a weapon has its pool's `PointCap` at its top rank.
//! - A weapon has three ability slots (`nw_messages::abilities`: at most three mapped slots).
//!
//! A bot picks three abilities and the paths to them first, then other nodes that are no ability,
//! so that it owns exactly its three abilities. It sends them as the retail client sends an
//! accepted tree (Observed: two accepts of a retail capture, 2026-09-27, musket table, 18 and 19
//! nodes): one 1112 a node, the rows from the top, an apply (2857) after each row's nodes, and
//! after the 1112 of each ability a 2701 that maps it into the next free slot. The nodes of a row
//! go in the order they were picked; the order of the two trees in one accept is Unknown (the
//! captures accept one tree at a time), and a bot sends the first tree first.
//!
//! Before its measured part a bot gets the level, the weapon ranks and the items of its build
//! from game master lines ([`Build::setup_lines`], plan hard rule 5): what a player would have
//! from playing. Wearing them and spending the points is the bot's own client work
//! ([`crate::dress`]).

use std::collections::BTreeMap;

use nw_formats::player_builds::{
    ArmorSlot, ArmorWeight, Attribute, PlayerBuilds, TreeNode, WeaponMastery,
};
use nw_messages::paperdoll::slot;

use crate::rng::Rng;
use crate::setup::SetupLine;

/// The owned nodes the last row of a tree needs above it (`masterynode.luac`).
pub const FINAL_ROW_NODES: usize = 10;
/// The ability slots of a weapon.
pub const ABILITY_SLOTS: usize = 3;
/// The weapons of a build.
const WEAPONS: usize = 2;
/// The share weights of the attribute points: the first weapon's attribute, the second's, and
/// constitution. Each point goes to one of them at random by these weights.
const FIRST_WEAPON_WEIGHT: u64 = 3;
const SECOND_WEAPON_WEIGHT: u64 = 2;
const CONSTITUTION_WEIGHT: u64 = 1;
/// The attribute shares are counted over this many points.
pub const ATTRIBUTE_SHARE_POINTS: u32 = 100;

/// The paperdoll slots of the armor, head to feet: the order of [`ArmorSlot::ALL`] and of
/// [`Build::armor`].
const ARMOR_SLOTS: [u32; 5] = [slot::HEAD, slot::CHEST, slot::HANDS, slot::LEGS, slot::FEET];

/// The game master lines of the setup (the sim's chat commands `!level <level>`,
/// `!mastery <mastery id> <rank>` and `!give <item id> <quantity>`).
const LEVEL_COMMAND: &str = "!level";
const MASTERY_COMMAND: &str = "!mastery";
const GIVE_COMMAND: &str = "!give";
/// How many of each item the setup gives.
const GIVEN_QUANTITY: u32 = 1;

/// Why no build can be picked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BuildError {
    /// The table has fewer than two weapon masteries.
    #[error("the build table has fewer than {WEAPONS} weapon masteries")]
    TooFewWeapons,
    /// The table has no item of a weight for a slot.
    #[error("the build table has no {weight:?} armor for the {slot:?} slot")]
    NoArmor {
        /// The weight class.
        weight: ArmorWeight,
        /// The slot.
        slot: ArmorSlot,
    },
    /// A weapon takes a shield and the table has none.
    #[error("weapon {pool} takes a shield and the build table has none")]
    NoShield {
        /// The weapon mastery.
        pool: String,
    },
}

/// One weapon of a build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeaponBuild {
    /// The weapon mastery (its point pool).
    pub pool: String,
    /// The weapon's rank, as the client shows it: the mastery's top rank.
    pub rank: u16,
    /// The weapon item.
    pub item: String,
    /// The tree nodes in the order the client sends them: by tree, then by row from the top.
    pub nodes: Vec<TreeNode>,
    /// The abilities of the slots, in slot order (the order of [`Self::nodes`]); fewer than
    /// three when the points own fewer.
    pub slots: Vec<String>,
}

/// A bot's build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Build {
    /// The character level, as the client shows it: the top level.
    pub level: u32,
    /// The main weapon and the second weapon.
    pub weapons: [WeaponBuild; WEAPONS],
    /// The armor weight class.
    pub weight: ArmorWeight,
    /// The armor items, one for each slot, head to feet.
    pub armor: Vec<String>,
    /// The shield, when a weapon takes one.
    pub shield: Option<String>,
    /// How the attribute points are shared: each attribute's points of
    /// [`ATTRIBUTE_SHARE_POINTS`].
    pub attributes: Vec<(Attribute, u32)>,
    /// The client item index of each item of the build that the table indexes.
    pub item_indexes: BTreeMap<String, u32>,
}

impl Build {
    /// The build of the bot with the seed `seed`, from `table`.
    ///
    /// # Errors
    ///
    /// Returns [`BuildError`] when the table cannot dress a bot: fewer than two weapons, no armor
    /// of the picked weight for a slot, or no shield for a weapon that takes one.
    pub fn pick(table: &PlayerBuilds, seed: u64) -> Result<Self, BuildError> {
        let mut rng = Rng::new(seed);
        if table.weapons.len() < WEAPONS {
            return Err(BuildError::TooFewWeapons);
        }
        let mut masteries: Vec<&WeaponMastery> = table.weapons.iter().collect();
        rng.shuffle(&mut masteries);
        let (first, second) = (masteries[0], masteries[1]);
        let weight = ArmorWeight::ALL[rng.below(ArmorWeight::ALL.len())];
        let armor = ArmorSlot::ALL
            .into_iter()
            .map(|slot| {
                let items: Vec<&str> = table
                    .armor
                    .iter()
                    .filter(|item| item.slot == slot && item.weight == weight)
                    .map(|item| item.item.as_str())
                    .collect();
                rng.pick(&items)
                    .map(|item| (*item).to_owned())
                    .ok_or(BuildError::NoArmor { weight, slot })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let shield = match [first, second]
            .into_iter()
            .find(|mastery| mastery.takes_shield)
        {
            Some(mastery) => {
                Some(
                    rng.pick(&table.shields)
                        .cloned()
                        .ok_or_else(|| BuildError::NoShield {
                            pool: mastery.pool.clone(),
                        })?,
                )
            }
            None => None,
        };
        let weapons = [weapon(first, &mut rng), weapon(second, &mut rng)];
        let attributes = attributes(first.attribute, second.attribute, &mut rng);
        let mut build = Self {
            level: table.max_level,
            weapons,
            weight,
            armor,
            shield,
            attributes,
            item_indexes: BTreeMap::new(),
        };
        build.item_indexes = build
            .equips()
            .into_iter()
            .filter_map(|(item, _)| Some((item.to_owned(), *table.item_indexes.get(item)?)))
            .collect();
        Ok(build)
    }

    /// The game master lines that give the bot its level, its weapon ranks and its items: the
    /// weapons, the shield and the armor, in that order.
    #[must_use]
    pub fn setup_lines(&self) -> Vec<SetupLine> {
        let no_item = |text| SetupLine { text, item: None };
        let level = no_item(format!("{LEVEL_COMMAND} {}", self.level));
        let ranks = self
            .weapons
            .iter()
            .map(|weapon| no_item(format!("{MASTERY_COMMAND} {} {}", weapon.pool, weapon.rank)));
        let items = self.equips().into_iter().map(|(item, _)| SetupLine {
            text: format!("{GIVE_COMMAND} {item} {GIVEN_QUANTITY}"),
            item: self.item_indexes.get(item).copied(),
        });
        std::iter::once(level).chain(ranks).chain(items).collect()
    }

    /// Each item of the build with the paperdoll slot it is worn in: the main weapon in the first
    /// main-hand option, the second weapon in the second, the shield in the off hand, then the
    /// armor head to feet.
    #[must_use]
    pub fn equips(&self) -> Vec<(&str, u32)> {
        let [first, second] = &self.weapons;
        [
            (first.item.as_str(), slot::MAIN_HAND_OPTION_1),
            (second.item.as_str(), slot::MAIN_HAND_OPTION_2),
        ]
        .into_iter()
        .chain(
            self.shield
                .as_deref()
                .map(|shield| (shield, slot::OFF_HAND_OPTION_1)),
        )
        .chain(self.armor.iter().map(String::as_str).zip(ARMOR_SLOTS))
        .collect()
    }

    /// One line for a report: each weapon with its abilities, then the armor weight.
    #[must_use]
    pub fn summary(&self) -> String {
        let weapons: Vec<String> = self
            .weapons
            .iter()
            .map(|weapon| format!("{} ({})", weapon.pool, weapon.slots.join(", ")))
            .collect();
        let shield = if self.shield.is_some() {
            " and shield"
        } else {
            ""
        };
        format!("{}, {:?} armor{shield}", weapons.join(" + "), self.weight)
    }
}

/// The build of one weapon of `mastery`: an item, the order of its tree nodes and its slots.
fn weapon(mastery: &WeaponMastery, rng: &mut Rng) -> WeaponBuild {
    let tree = Tree::of(&mastery.nodes);
    let budget = usize::try_from(mastery.point_cap).unwrap_or(usize::MAX);
    let mut owned: Vec<&TreeNode> = Vec::new();
    let mut wanted: Vec<&TreeNode> = mastery.nodes.iter().filter(|node| node.active).collect();
    rng.shuffle(&mut wanted);
    let mut abilities = 0;
    for ability in wanted {
        if abilities == ABILITY_SLOTS {
            break;
        }
        if let Some(path) = tree.path_to(ability, &owned, rng)
            && owned.len() + path.len() <= budget
        {
            owned.extend(path);
            abilities += 1;
        }
    }
    while owned.len() < budget {
        let open: Vec<&TreeNode> = mastery
            .nodes
            .iter()
            .filter(|node| !node.active && tree.can_buy(node, &owned))
            .collect();
        let Some(node) = rng.pick(&open) else {
            break;
        };
        owned.push(node);
    }
    // A stable sort: the nodes of a row keep their picked order.
    owned.sort_by_key(|node| (node.tree, node.row));
    let slots = owned
        .iter()
        .filter(|node| node.active)
        .map(|node| node.id.clone())
        .collect();
    WeaponBuild {
        pool: mastery.pool.clone(),
        rank: mastery.max_rank,
        item: rng.pick(&mastery.items).cloned().unwrap_or_default(),
        nodes: owned.into_iter().cloned().collect(),
        slots,
    }
}

/// The attribute shares: each of [`ATTRIBUTE_SHARE_POINTS`] points goes to the first weapon's
/// attribute, the second's or constitution by their weights; the shares are by attribute, in
/// the order the attributes were first met.
fn attributes(first: Attribute, second: Attribute, rng: &mut Rng) -> Vec<(Attribute, u32)> {
    let weighted = [
        (first, FIRST_WEAPON_WEIGHT),
        (second, SECOND_WEAPON_WEIGHT),
        (Attribute::Constitution, CONSTITUTION_WEIGHT),
    ];
    let mut shares: Vec<(Attribute, u32)> = Vec::new();
    for _ in 0..ATTRIBUTE_SHARE_POINTS {
        let attribute = rng.weighted(&weighted).unwrap_or(Attribute::Constitution);
        match shares.iter_mut().find(|(known, _)| *known == attribute) {
            Some((_, points)) => *points += 1,
            None => shares.push((attribute, 1)),
        }
    }
    shares
}

/// The attribute shares of a player that levels up with weapons of `first` and `second`: their
/// weights and constitution's.
pub(crate) fn attribute_shares(first: Attribute, second: Attribute) -> Vec<(Attribute, u32)> {
    let weight = |weight: u64| u32::try_from(weight).unwrap_or_default();
    let mut shares = vec![(first, weight(FIRST_WEAPON_WEIGHT))];
    if second == first {
        shares[0].1 += weight(SECOND_WEAPON_WEIGHT);
    } else {
        shares.push((second, weight(SECOND_WEAPON_WEIGHT)));
    }
    shares.push((Attribute::Constitution, weight(CONSTITUTION_WEIGHT)));
    shares
}

/// The rows of one weapon's trees.
pub(crate) struct Tree<'a> {
    nodes: &'a [TreeNode],
}

impl<'a> Tree<'a> {
    pub(crate) fn of(nodes: &'a [TreeNode]) -> Self {
        Self { nodes }
    }

    /// The next `points` nodes to buy, in order, with `owned` owned: the shortest way to an
    /// ability while fewer than [`ABILITY_SLOTS`] are owned, then open nodes at random. Fewer
    /// when no node is open.
    pub(crate) fn grow(
        &self,
        owned: &[&'a TreeNode],
        points: usize,
        rng: &mut Rng,
    ) -> Vec<&'a TreeNode> {
        let mut held = owned.to_vec();
        while held.len() < owned.len() + points {
            let abilities = held.iter().filter(|node| node.active).count();
            let mut way: Vec<&'a TreeNode> = Vec::new();
            if abilities < ABILITY_SLOTS {
                way = self
                    .nodes
                    .iter()
                    .filter(|node| node.active && !held.iter().any(|known| known.id == node.id))
                    .filter_map(|node| self.path_to(node, &held, rng))
                    .min_by_key(Vec::len)
                    .unwrap_or_default();
            }
            if way.is_empty() {
                let open: Vec<&'a TreeNode> = self
                    .nodes
                    .iter()
                    .filter(|node| self.can_buy(node, &held))
                    .collect();
                way.extend(rng.pick(&open).copied());
            }
            if way.is_empty() {
                break;
            }
            way.truncate(owned.len() + points - held.len());
            held.extend(way);
        }
        held.split_off(owned.len())
    }

    /// The last row of tree `tree`.
    fn last_row(&self, tree: u8) -> u8 {
        self.nodes
            .iter()
            .filter(|node| node.tree == tree)
            .map(|node| node.row)
            .max()
            .unwrap_or_default()
    }

    /// Whether `owned` holds a node of tree `tree` in row `row`.
    fn row_owned(tree: u8, row: u8, owned: &[&TreeNode]) -> bool {
        owned
            .iter()
            .any(|node| node.tree == tree && node.row == row)
    }

    /// The owned nodes of tree `tree` above row `row`.
    fn owned_above(tree: u8, row: u8, owned: &[&TreeNode]) -> usize {
        owned
            .iter()
            .filter(|node| node.tree == tree && node.row < row)
            .count()
    }

    /// Whether `node` can be bought with `owned` owned: not owned yet, its required node owned,
    /// the row above it owned, and the last row's node count reached.
    fn can_buy(&self, node: &TreeNode, owned: &[&TreeNode]) -> bool {
        let is_owned = |id: &str| owned.iter().any(|known| known.id == id);
        !is_owned(&node.id)
            && node.requires.as_deref().is_none_or(is_owned)
            && (node.row == 0 || Self::row_owned(node.tree, node.row - 1, owned))
            && (node.row < self.last_row(node.tree)
                || Self::owned_above(node.tree, node.row, owned) >= FINAL_ROW_NODES)
    }

    /// The nodes to buy, in order, so that `target` is owned after `owned`: for each row above
    /// it with no owned node, a node of that row that is no ability, at random, then its required
    /// nodes, then itself. `None` when no such order exists.
    fn path_to(
        &self,
        target: &'a TreeNode,
        owned: &[&'a TreeNode],
        rng: &mut Rng,
    ) -> Option<Vec<&'a TreeNode>> {
        let mut bought: Vec<&'a TreeNode> = owned.to_vec();
        let mut path = Vec::new();
        let mut chain = vec![target];
        while let Some(required) = chain
            .last()
            .and_then(|node| node.requires.as_deref())
            .filter(|id| !bought.iter().any(|node| node.id == *id))
        {
            chain.push(self.nodes.iter().find(|node| node.id == required)?);
        }
        for step in chain.into_iter().rev() {
            for row in 0..step.row {
                if Self::row_owned(step.tree, row, &bought) {
                    continue;
                }
                let open: Vec<&'a TreeNode> = self
                    .nodes
                    .iter()
                    .filter(|node| node.tree == step.tree && node.row == row && !node.active)
                    .filter(|node| self.can_buy(node, &bought))
                    .collect();
                let node = *rng.pick(&open)?;
                bought.push(node);
                path.push(node);
            }
            if !self.can_buy(step, &bought) {
                return None;
            }
            bought.push(step);
            path.push(step);
        }
        Some(path)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use nw_formats::player_builds::ArmorItem;

    const POINT_CAP: u32 = 20;
    const MAX_RANK: u16 = 20;
    const MAX_LEVEL: u32 = 65;
    const SEEDS: u64 = 64;
    const GREAT_SWORD: &str = "GreatSwordAbilityTable";
    const SWORD: &str = "SwordAbilityTable";
    const BOW: &str = "BowAbilityTable";
    /// The rows of a test tree: six, the last one the ultimate row.
    const ROWS: u8 = 6;
    /// The columns of a test tree row.
    const COLUMNS: u8 = 3;

    fn node(id: String, tree: u8, row: u8, active: bool, requires: Option<String>) -> TreeNode {
        TreeNode {
            id,
            tree,
            row,
            active,
            heals: false,
            cooldown_s: 0,
            requires,
        }
    }

    /// Two trees as the client's: each row has an ability in its first column with an upgrade
    /// under it, and passives in the other columns; the last row holds one ultimate.
    fn nodes(weapon: &str) -> Vec<TreeNode> {
        let mut nodes = Vec::new();
        for tree in 0..2 {
            for row in 0..ROWS - 1 {
                for column in 0..COLUMNS {
                    let id = format!("{weapon}_{tree}_{row}_{column}");
                    let active = column == 0 && row % 2 == 0;
                    let requires = (column == 1 && row % 2 == 1)
                        .then(|| format!("{weapon}_{tree}_{}_0", row - 1));
                    nodes.push(node(id, tree, row, active, requires));
                }
            }
            nodes.push(node(
                format!("{weapon}_{tree}_ultimate"),
                tree,
                ROWS - 1,
                false,
                None,
            ));
        }
        nodes
    }

    fn mastery(pool: &str, takes_shield: bool, attribute: Attribute) -> WeaponMastery {
        WeaponMastery {
            pool: pool.to_owned(),
            max_rank: MAX_RANK,
            point_cap: POINT_CAP,
            items: vec![format!("{pool}_A"), format!("{pool}_B")],
            takes_shield,
            ranged: false,
            attribute,
            nodes: nodes(pool),
        }
    }

    fn table() -> PlayerBuilds {
        let armor = ArmorWeight::ALL
            .into_iter()
            .flat_map(|weight| {
                ArmorSlot::ALL.into_iter().map(move |slot| ArmorItem {
                    item: format!("{weight:?}{slot:?}"),
                    slot,
                    weight,
                })
            })
            .collect();
        PlayerBuilds {
            item_indexes: BTreeMap::new(),
            max_level: MAX_LEVEL,
            weapons: vec![
                mastery(GREAT_SWORD, false, Attribute::Strength),
                mastery(SWORD, true, Attribute::Dexterity),
                mastery(BOW, false, Attribute::Dexterity),
            ],
            shields: vec!["Shield_A".to_owned()],
            armor,
            gear: BTreeMap::new(),
            healing: BTreeMap::new(),
        }
    }

    /// Whether the slotted abilities of two weapon builds differ.
    fn slots_differ(left: &WeaponBuild, right: &WeaponBuild) -> bool {
        let left: HashSet<&String> = left.slots.iter().collect();
        let right: HashSet<&String> = right.slots.iter().collect();
        left != right
    }

    fn rules_hold(mastery: &WeaponMastery, weapon: &WeaponBuild) {
        let tree = Tree::of(&mastery.nodes);
        let mut owned: Vec<&TreeNode> = Vec::new();
        for bought in &weapon.nodes {
            let node = mastery
                .nodes
                .iter()
                .find(|node| node.id == bought.id)
                .expect("node");
            assert_eq!(node, bought);
            assert!(
                tree.can_buy(node, &owned),
                "{} bought against the rules",
                node.id
            );
            owned.push(node);
        }
        assert!(weapon.nodes.len() <= mastery.point_cap as usize);
        assert!(
            weapon
                .nodes
                .windows(2)
                .all(|pair| (pair[0].tree, pair[0].row) <= (pair[1].tree, pair[1].row)),
            "the nodes go by tree, then row"
        );
        let abilities: Vec<&String> = weapon
            .nodes
            .iter()
            .filter(|node| node.active)
            .map(|node| &node.id)
            .collect();
        assert_eq!(abilities, weapon.slots.iter().collect::<Vec<_>>());
    }

    #[test]
    fn every_build_follows_the_tree_rules_and_slots_three_abilities() {
        let table = table();
        for seed in 0..SEEDS {
            let build = Build::pick(&table, seed).expect("build");
            assert_ne!(build.weapons[0].pool, build.weapons[1].pool);
            for weapon in &build.weapons {
                let mastery = table
                    .weapons
                    .iter()
                    .find(|mastery| mastery.pool == weapon.pool)
                    .expect("mastery");
                rules_hold(mastery, weapon);
                assert_eq!(weapon.slots.len(), ABILITY_SLOTS);
                assert_eq!(weapon.nodes.len(), POINT_CAP as usize);
                assert!(mastery.items.contains(&weapon.item));
            }
        }
    }

    #[test]
    fn the_armor_is_one_weight_and_a_shield_comes_with_a_weapon_that_takes_one() {
        let table = table();
        for seed in 0..SEEDS {
            let build = Build::pick(&table, seed).expect("build");
            let expected: Vec<String> = ArmorSlot::ALL
                .into_iter()
                .map(|slot| format!("{:?}{slot:?}", build.weight))
                .collect();
            assert_eq!(build.armor, expected);
            let takes_shield = build.weapons.iter().any(|weapon| weapon.pool == SWORD);
            assert_eq!(build.shield.is_some(), takes_shield);
            let shares: u32 = build.attributes.iter().map(|(_, points)| points).sum();
            assert_eq!(shares, ATTRIBUTE_SHARE_POINTS);
        }
    }

    #[test]
    fn the_same_seed_gives_the_same_build_and_bots_differ() {
        let table = table();
        assert_eq!(Build::pick(&table, 7), Build::pick(&table, 7));
        let builds: Vec<Build> = (0..SEEDS)
            .map(|seed| Build::pick(&table, seed).expect("build"))
            .collect();
        let great_swords: Vec<&WeaponBuild> = builds
            .iter()
            .flat_map(|build| &build.weapons)
            .filter(|weapon| weapon.pool == GREAT_SWORD)
            .collect();
        assert!(
            great_swords
                .windows(2)
                .any(|pair| slots_differ(pair[0], pair[1])),
            "every great sword bot slotted the same abilities"
        );
        let weights: HashSet<ArmorWeight> = builds.iter().map(|build| build.weight).collect();
        assert_eq!(weights.len(), ArmorWeight::ALL.len());
    }

    #[test]
    fn the_last_row_waits_for_ten_owned_nodes_above_it_and_the_row_above() {
        let nodes = nodes(GREAT_SWORD);
        let tree = Tree::of(&nodes);
        let ultimate = nodes
            .iter()
            .find(|node| node.id.ends_with("_0_ultimate"))
            .expect("ultimate");
        let mut above: Vec<&TreeNode> = nodes
            .iter()
            .filter(|node| node.tree == 0 && node.row < ROWS - 1 && node.requires.is_none())
            .collect();
        // the row just above the last row first, so that every prefix owns it
        above.sort_by_key(|node| std::cmp::Reverse(node.row));
        assert!(!tree.can_buy(ultimate, &above[..FINAL_ROW_NODES - 1]));
        assert!(tree.can_buy(ultimate, &above[..FINAL_ROW_NODES]));
        let without_row_above: Vec<&TreeNode> = above
            .iter()
            .copied()
            .filter(|node| node.row < ROWS - 2)
            .collect();
        assert!(without_row_above.len() >= FINAL_ROW_NODES);
        assert!(!tree.can_buy(ultimate, &without_row_above));
    }

    #[test]
    fn a_row_waits_for_the_row_above_it_and_a_node_for_its_required_node() {
        let nodes = nodes(GREAT_SWORD);
        let tree = Tree::of(&nodes);
        let find = |id: &str| nodes.iter().find(|node| node.id == id).expect("node");
        assert!(tree.can_buy(find("GreatSwordAbilityTable_0_0_2"), &[]));
        assert!(!tree.can_buy(find("GreatSwordAbilityTable_0_1_2"), &[]));
        let row_above = [find("GreatSwordAbilityTable_0_0_2")];
        assert!(tree.can_buy(find("GreatSwordAbilityTable_0_1_2"), &row_above));
        assert!(!tree.can_buy(find("GreatSwordAbilityTable_0_1_1"), &row_above));
        let with_required = [find("GreatSwordAbilityTable_0_0_0")];
        assert!(tree.can_buy(find("GreatSwordAbilityTable_0_1_1"), &with_required));
    }

    /// The player build table of the main checkout's content folder (pinned build).
    #[cfg(feature = "local-data")]
    const REAL_TABLE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../local-data/content/25810808/combat/player-builds.json"
    );

    #[cfg(feature = "local-data")]
    #[test]
    fn every_build_of_the_real_table_follows_the_tree_rules() {
        let bytes = std::fs::read(REAL_TABLE).expect("content-tool player-builds wrote the table");
        let table: PlayerBuilds = serde_json::from_slice(&bytes).expect("a build table");
        let mut pools = HashSet::new();
        for seed in 0..SEEDS {
            let build = Build::pick(&table, seed).expect("build");
            for weapon in &build.weapons {
                let mastery = table
                    .weapons
                    .iter()
                    .find(|mastery| mastery.pool == weapon.pool)
                    .expect("mastery");
                rules_hold(mastery, weapon);
                assert_eq!(weapon.slots.len(), ABILITY_SLOTS, "{}", weapon.pool);
                assert_eq!(weapon.nodes.len(), mastery.point_cap as usize);
                pools.insert(weapon.pool.clone());
            }
        }
        assert!(pools.len() > table.weapons.len() / 2);
    }

    #[test]
    fn the_setup_gives_the_top_level_both_weapon_ranks_and_every_item_of_the_build() {
        let table = table();
        let build = (0..SEEDS)
            .map(|seed| Build::pick(&table, seed).expect("build"))
            .find(|build| build.shield.is_some())
            .expect("a build with a shield");
        let [first, second] = &build.weapons;
        let mut expected = vec![
            format!("!level {MAX_LEVEL}"),
            format!("!mastery {} {MAX_RANK}", first.pool),
            format!("!mastery {} {MAX_RANK}", second.pool),
            format!("!give {} 1", first.item),
            format!("!give {} 1", second.item),
            format!("!give {} 1", build.shield.as_deref().expect("shield")),
        ];
        expected.extend(build.armor.iter().map(|item| format!("!give {item} 1")));
        let lines = build.setup_lines();
        let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, expected);
        let give_items: Vec<Option<u32>> = build
            .equips()
            .into_iter()
            .map(|(item, _)| build.item_indexes.get(item).copied())
            .collect();
        let line_items: Vec<Option<u32>> = lines.iter().map(|line| line.item).collect();
        assert_eq!(line_items[..3], [None; 3], "level and ranks give no item");
        assert_eq!(line_items[3..], give_items, "each give names its item");
    }

    #[test]
    fn a_table_that_cannot_dress_a_bot_is_refused() {
        let mut table = table();
        table.armor.retain(|item| item.slot != ArmorSlot::Feet);
        assert!(matches!(
            Build::pick(&table, 1),
            Err(BuildError::NoArmor {
                slot: ArmorSlot::Feet,
                ..
            })
        ));
        table.weapons.truncate(1);
        assert_eq!(Build::pick(&table, 1), Err(BuildError::TooFewWeapons));
    }
}
