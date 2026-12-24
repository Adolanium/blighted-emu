// SPDX-License-Identifier: AGPL-3.0-or-later
//! The build step of a bot, after its [`crate::setup::Setup`] and before its course: the bot does
//! with client messages what a player does on the inventory and weapon screens. It wears each
//! item of its build ([`Build::equips`]) from the bag (3895), buys the nodes of each weapon tree
//! and maps its abilities in one burst (1112, 2701, 2857, the retail order of
//! [`crate::build`]), and spends its attribute points by its shares (1502).
//!
//! One task at a time. A task waits for what it needs in the bot's own states (the item in the
//! bag, the weapon's points and ability table, the unspent attribute points), sends, then waits
//! for the proof in the same states: the item left the bag, the nodes hold a point and the slots
//! hold the abilities, the attribute points are spent. A task that does not get what it needs
//! or its proof in time is refused, and the bot plays no course.

use std::collections::VecDeque;

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::player_builds::{Attribute, TreeNode};
use nw_messages::facet::EQUIP_ITEM_TYPE_INDEX;
use nw_messages::points_client::{
    APPLY_ABILITY_POINTS_TYPE_INDEX, ASSIGN_POOL_POINTS_TYPE_INDEX,
    CHANGE_MAPPED_ABILITY_TYPE_INDEX, SPEND_ATTRIBUTE_POINTS_TYPE_INDEX,
};
use nw_messages::{ItemRecord, RAW_ID_LEN};

use crate::body::{Body, BodyError};
use crate::brain::{EQUIP_ITEM, SPEND_ATTRIBUTES, SPEND_WEAPON_POINTS, built_recipe};
use crate::build::{ABILITY_SLOTS, Build};
use crate::recipe::Recipe;
use crate::sends::{Fill, OwnSend, PreparedSends};
use crate::setup::Refusal;
use crate::world::World;

/// Time a task waits for what it needs, ms: the setup's items, ranks and level reach the
/// bot's states within it.
pub const NEED_TIMEOUT_MS: u64 = 10_000;
/// Time a task waits for its proof after it sent, ms.
pub const PROOF_TIMEOUT_MS: u64 = 10_000;

/// The ability of an empty slot.
pub(crate) const EMPTY_ABILITY: u32 = 0;

/// One task of the build step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Task {
    /// Wear `item` (client item index `index`, when the table has one) in paperdoll `slot`.
    Equip {
        item: String,
        index: Option<u32>,
        slot: u32,
    },
    /// Buy `nodes` of weapon `pool`, in order, and map its abilities.
    Points { pool: String, nodes: Vec<TreeNode> },
    /// Buy `nodes` of weapon `pool`, in order, for a player that owns `owned` nodes of it, and map
    /// the abilities among them into the slots that are free.
    Grow {
        pool: String,
        owned: usize,
        nodes: Vec<TreeNode>,
    },
    /// Spend the attribute points by `shares`.
    Attributes { shares: Vec<(Attribute, u32)> },
}

impl Task {
    /// The task's name for a refusal.
    pub(crate) fn name(&self) -> String {
        match self {
            Self::Equip { item, slot, .. } => format!("equip {item} in slot {slot}"),
            Self::Points { pool, .. } | Self::Grow { pool, .. } => {
                format!("spend the points of {pool}")
            }
            Self::Attributes { .. } => "spend the attribute points".to_owned(),
        }
    }
}

/// What a task does now.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Next {
    /// It waits for what it needs; the reason, if it never comes.
    Wait(&'static str),
    /// Nothing is left to do.
    Done,
    /// It plays the recipe of `action` with `sends` and waits for `proof`.
    Send {
        action: &'static str,
        sends: Vec<OwnSend>,
        proof: Proof,
    },
}

/// What the bot's states show once a task's messages were carried out.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Proof {
    /// The item instance is no longer in the bag.
    LeftBag([u8; RAW_ID_LEN]),
    /// The pool has at least `spent` points that hold a point, and its slots begin with
    /// `mapped`.
    Spent {
        pool: u32,
        spent: usize,
        mapped: Vec<u32>,
    },
    /// The unspent attribute points fell below `before`.
    AttributesSpent { before: u32 },
}

impl Proof {
    fn holds(&self, world: &World) -> bool {
        match self {
            Self::LeftBag(instance) => !world
                .bag()
                .iter()
                .any(|record| record.quantity > 0 && record.instance == *instance),
            Self::Spent {
                pool,
                spent,
                mapped,
            } => world.spent_points(*pool) >= *spent && world.mapped(*pool).starts_with(mapped),
            Self::AttributesSpent { before } => world
                .unspent_attributes()
                .is_some_and(|unspent| unspent < *before),
        }
    }
}

/// A task that sent and waits for its proof.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Waiting {
    proof: Proof,
    sent_ms: u64,
}

/// One bot's build step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dress {
    tasks: VecDeque<Task>,
    task_ms: Option<u64>,
    waiting: Option<Waiting>,
    refusal: Option<Refusal>,
}

impl Dress {
    /// The build step of `build`: each item worn, then each weapon's tree, then the attributes.
    #[must_use]
    pub fn new(build: &Build) -> Self {
        let equips = build.equips().into_iter().map(|(item, slot)| Task::Equip {
            item: item.to_owned(),
            index: build.item_indexes.get(item).copied(),
            slot,
        });
        let points = build.weapons.iter().map(|weapon| Task::Points {
            pool: weapon.pool.clone(),
            nodes: weapon.nodes.clone(),
        });
        let attributes = Task::Attributes {
            shares: build.attributes.clone(),
        };
        Self {
            tasks: equips.chain(points).chain([attributes]).collect(),
            task_ms: None,
            waiting: None,
            refusal: None,
        }
    }

    /// The step of the one task `task`: something the bot does between fights
    /// ([`crate::wardrobe::Wardrobe`]).
    #[must_use]
    pub(crate) fn one(task: Task) -> Self {
        Self {
            tasks: VecDeque::from([task]),
            task_ms: None,
            waiting: None,
            refusal: None,
        }
    }

    /// Whether every task was carried out.
    #[must_use]
    pub fn done(&self) -> bool {
        self.tasks.is_empty() && self.refusal.is_none()
    }

    /// The task the bot could not carry out, and why.
    #[must_use]
    pub const fn refusal(&self) -> Option<&Refusal> {
        self.refusal.as_ref()
    }

    /// Goes on with the next task at `now_ms`, once `body` plays no recipe: checks the proof of
    /// the task that sent, or sends the next task with its recipe of `recipes`.
    ///
    /// # Errors
    ///
    /// Returns [`BodyError`] when the recipe does not play.
    pub fn step(
        &mut self,
        body: &mut Body,
        recipes: &[Recipe],
        sends: &PreparedSends,
        now_ms: u64,
    ) -> Result<(), BodyError> {
        if self.refusal.is_some() || !body.idle() {
            return Ok(());
        }
        if let Some(waiting) = &self.waiting {
            if waiting.proof.holds(body.world()) {
                self.finish_task();
            } else if now_ms.saturating_sub(waiting.sent_ms) >= PROOF_TIMEOUT_MS {
                self.refuse("the states show no proof");
            }
            return Ok(());
        }
        let Some(task) = self.tasks.front() else {
            return Ok(());
        };
        let task_ms = *self.task_ms.get_or_insert(now_ms);
        match next(task, body.world()) {
            Next::Wait(reason) => {
                if now_ms.saturating_sub(task_ms) >= NEED_TIMEOUT_MS {
                    self.refuse(reason);
                }
            }
            Next::Done => self.finish_task(),
            Next::Send {
                action,
                sends: own,
                proof,
            } => {
                let Some(recipe) = built_recipe(recipes, action, body.device()) else {
                    self.refuse("no built recipe of the task");
                    return Ok(());
                };
                body.play_own(recipe, sends, &own)?;
                self.waiting = Some(Waiting {
                    proof,
                    sent_ms: now_ms,
                });
            }
        }
        Ok(())
    }

    fn finish_task(&mut self) {
        self.tasks.pop_front();
        self.task_ms = None;
        self.waiting = None;
    }

    fn refuse(&mut self, reason: &str) {
        let line = self.tasks.front().map(Task::name).unwrap_or_default();
        self.refusal = Some(Refusal {
            line,
            answer: reason.to_owned(),
        });
    }
}

/// What `task` does now, by the bot's states `world`.
fn next(task: &Task, world: &World) -> Next {
    match task {
        Task::Equip { index, slot, .. } => {
            let Some(index) = index else {
                return Next::Wait("the build table has no client item index");
            };
            if world.wears(*index) {
                return Next::Done;
            }
            match bag_place(world.bag(), *index) {
                Some((bag_slot, item)) => Next::Send {
                    action: EQUIP_ITEM,
                    sends: vec![OwnSend {
                        type_index: EQUIP_ITEM_TYPE_INDEX,
                        fill: Some(Fill::Equip {
                            bag_slot,
                            equip_slot: *slot,
                            quantity: item.quantity,
                            instance: item.instance,
                        }),
                    }],
                    proof: Proof::LeftBag(item.instance),
                },
                None => Next::Wait("the item is not in the bag"),
            }
        }
        Task::Points { pool, nodes } => {
            let pool = lowercase_crc32(pool);
            let (Some(points), Some(table)) = (world.pool_points(pool), world.ability_table(pool))
            else {
                return Next::Wait("the weapon has no points or no ability table");
            };
            // A bot of an earlier run with the same build owns its tree already: its abilities
            // are mapped and it spent every node its points buy (a player spends the points it
            // has, which can be fewer than the build's nodes).
            let (_, all_mapped) = tree_burst(pool, table, nodes, 0);
            let owned = Proof::Spent {
                pool,
                spent: nodes
                    .len()
                    .min(world.spent_points(pool) + usize::from(points)),
                mapped: all_mapped,
            };
            if owned.holds(world) {
                return Next::Done;
            }
            let bought = nodes.len().min(usize::from(points));
            if bought == 0 {
                return Next::Wait("the weapon has no unspent points");
            }
            let (sends, mapped) = tree_burst(pool, table, &nodes[..bought], 0);
            Next::Send {
                action: SPEND_WEAPON_POINTS,
                sends,
                proof: Proof::Spent {
                    pool,
                    spent: bought,
                    mapped,
                },
            }
        }
        Task::Grow { pool, owned, nodes } => {
            let pool = lowercase_crc32(pool);
            let Some(table) = world.ability_table(pool) else {
                return Next::Wait("the weapon has no ability table");
            };
            let mut held = world.mapped(pool);
            held.truncate(ABILITY_SLOTS);
            while held.last() == Some(&EMPTY_ABILITY) {
                held.pop();
            }
            let (sends, mapped) = tree_burst(pool, table, nodes, held.len());
            held.extend(mapped);
            Next::Send {
                action: SPEND_WEAPON_POINTS,
                sends,
                proof: Proof::Spent {
                    pool,
                    spent: owned + nodes.len(),
                    mapped: held,
                },
            }
        }
        Task::Attributes { shares } => match world.unspent_attributes() {
            None => Next::Wait("the attribute state did not come"),
            Some(0) => Next::Done,
            Some(unspent) => {
                let (attributes, points) = attribute_spend(shares, unspent);
                Next::Send {
                    action: SPEND_ATTRIBUTES,
                    sends: vec![OwnSend {
                        type_index: SPEND_ATTRIBUTE_POINTS_TYPE_INDEX,
                        fill: Some(Fill::Attributes { attributes, points }),
                    }],
                    proof: Proof::AttributesSpent { before: unspent },
                }
            }
        },
    }
}

/// The first stack of client item index `index` in `bag`, with its bag slot.
pub(crate) fn bag_place(bag: &[ItemRecord], index: u32) -> Option<(u32, &ItemRecord)> {
    bag.iter()
        .enumerate()
        .find(|(_, record)| record.quantity > 0 && record.item_index == index)
        .and_then(|(slot, record)| Some((u32::try_from(slot).ok()?, record)))
}

/// The retail burst of an accepted tree for `nodes` of pool `pool` (ability table `table`):
/// a 1112 for each node; after an ability's 1112 a 2701 into the next free slot, while one is
/// free; a 2857 after the last node of each row. The first `held` slots hold abilities already.
/// Also the abilities mapped, in slot order.
fn tree_burst(pool: u32, table: u16, nodes: &[TreeNode], held: usize) -> (Vec<OwnSend>, Vec<u32>) {
    let mut sends = Vec::new();
    let mut mapped = Vec::new();
    for (at, node) in nodes.iter().enumerate() {
        let point = lowercase_crc32(&node.id);
        sends.push(OwnSend {
            type_index: ASSIGN_POOL_POINTS_TYPE_INDEX,
            fill: Some(Fill::Point { pool, point }),
        });
        if node.active && held + mapped.len() < ABILITY_SLOTS {
            sends.push(OwnSend {
                type_index: CHANGE_MAPPED_ABILITY_TYPE_INDEX,
                fill: Some(Fill::Mapped {
                    table,
                    slot: u32::try_from(held + mapped.len()).unwrap_or_default(),
                    ability: point,
                }),
            });
            mapped.push(point);
        }
        let row_ends = nodes
            .get(at + 1)
            .is_none_or(|after| (after.tree, after.row) != (node.tree, node.row));
        if row_ends {
            sends.push(OwnSend {
                type_index: APPLY_ABILITY_POINTS_TYPE_INDEX,
                fill: None,
            });
        }
    }
    (sends, mapped)
}

/// The client's number of `attribute` (`CharacterAttributeType`, FUN_142797540, Observed).
const fn attribute_type(attribute: Attribute) -> u32 {
    match attribute {
        Attribute::Constitution => 0,
        Attribute::Focus => 1,
        Attribute::Strength => 2,
        Attribute::Dexterity => 3,
        Attribute::Intelligence => 4,
    }
}

/// The attributes and points of one spend of `unspent` points by `shares`: each attribute its
/// share, rounded down; what the rounding leaves goes to the first attribute. An attribute with
/// no point is left out.
fn attribute_spend(shares: &[(Attribute, u32)], unspent: u32) -> (Vec<u32>, Vec<u32>) {
    let total: u64 = shares.iter().map(|(_, share)| u64::from(*share)).sum();
    if total == 0 {
        return (Vec::new(), Vec::new());
    }
    let mut points: Vec<u32> = shares
        .iter()
        .map(|(_, share)| {
            u32::try_from(u64::from(unspent) * u64::from(*share) / total).unwrap_or_default()
        })
        .collect();
    let given: u32 = points.iter().sum();
    if let Some(first) = points.first_mut() {
        *first += unspent - given;
    }
    shares
        .iter()
        .zip(points)
        .filter(|(_, points)| *points > 0)
        .map(|((attribute, _), points)| (attribute_type(*attribute), points))
        .unzip()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, tree: u8, row: u8, active: bool) -> TreeNode {
        TreeNode {
            id: id.to_owned(),
            tree,
            row,
            active,
            heals: false,
            cooldown_s: 0,
            requires: None,
        }
    }

    fn type_order(sends: &[OwnSend]) -> Vec<u64> {
        sends.iter().map(|send| send.type_index).collect()
    }

    #[test]
    fn a_tree_goes_out_as_the_retail_burst() {
        const POOL: u32 = 477_741_255;
        const TABLE: u16 = 18;
        let nodes = [
            node("a", 0, 0, true),
            node("b", 0, 1, false),
            node("c", 0, 1, true),
            node("d", 0, 2, true),
            node("e", 1, 0, true),
            node("f", 1, 1, true),
        ];
        let (sends, mapped) = tree_burst(POOL, TABLE, &nodes, 0);
        assert_eq!(
            type_order(&sends),
            [
                ASSIGN_POOL_POINTS_TYPE_INDEX,
                CHANGE_MAPPED_ABILITY_TYPE_INDEX,
                APPLY_ABILITY_POINTS_TYPE_INDEX,
                ASSIGN_POOL_POINTS_TYPE_INDEX,
                ASSIGN_POOL_POINTS_TYPE_INDEX,
                CHANGE_MAPPED_ABILITY_TYPE_INDEX,
                APPLY_ABILITY_POINTS_TYPE_INDEX,
                ASSIGN_POOL_POINTS_TYPE_INDEX,
                CHANGE_MAPPED_ABILITY_TYPE_INDEX,
                APPLY_ABILITY_POINTS_TYPE_INDEX,
                ASSIGN_POOL_POINTS_TYPE_INDEX,
                APPLY_ABILITY_POINTS_TYPE_INDEX,
                ASSIGN_POOL_POINTS_TYPE_INDEX,
                APPLY_ABILITY_POINTS_TYPE_INDEX,
            ]
        );
        let crc = |id: &str| lowercase_crc32(id);
        assert_eq!(mapped, [crc("a"), crc("c"), crc("d")], "three slots only");
        assert_eq!(
            sends[5].fill,
            Some(Fill::Mapped {
                table: TABLE,
                slot: 1,
                ability: crc("c"),
            })
        );
        assert_eq!(
            sends[3].fill,
            Some(Fill::Point {
                pool: POOL,
                point: crc("b"),
            })
        );
    }

    #[test]
    fn the_attribute_points_follow_the_shares_and_the_rest_goes_to_the_first() {
        let shares = [
            (Attribute::Strength, 50),
            (Attribute::Dexterity, 30),
            (Attribute::Constitution, 20),
        ];
        assert_eq!(
            attribute_spend(&shares, 191),
            (vec![2, 3, 0], vec![96, 57, 38])
        );
        assert_eq!(
            attribute_spend(&[(Attribute::Focus, 1), (Attribute::Intelligence, 99)], 10),
            (vec![1, 4], vec![1, 9]),
        );
        assert_eq!(attribute_spend(&[], 10), (vec![], vec![]));
    }

    #[test]
    fn the_bag_place_is_the_first_stack_of_the_index() {
        const INDEX: u32 = 4_242;
        let record = |item_index, quantity, mark| ItemRecord {
            item_index,
            quantity,
            instance: [mark; RAW_ID_LEN],
            ..ItemRecord::default()
        };
        let bag = [
            record(1, 1, 1),
            record(INDEX, 0, 2),
            record(INDEX, 1, 3),
            record(INDEX, 1, 4),
        ];
        let place = bag_place(&bag, INDEX).map(|(slot, item)| (slot, item.instance));
        assert_eq!(place, Some((2, [3; RAW_ID_LEN])));
        assert_eq!(bag_place(&bag, INDEX + 1), None);
    }
}
