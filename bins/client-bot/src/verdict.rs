// SPDX-License-Identifier: AGPL-3.0-or-later
//! The result of each action a bot plays: what the client shows after it, held against what the
//! action must bring ([`Expect`]). The expected results come from the retail captures of the
//! recipes and from the client's own data, never from a server rule. An action whose result no
//! capture shows is [`Verdict::Unknown`]: the report names it, it never counts as passed.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use nw_messages::RAW_ID_LEN;
use nw_messages::contracts::{ContractKind, reason};
use nw_messages::facet::ACCEPT_OBJECTIVE_TYPE_INDEX;

use crate::brain::{DISMOUNT, RESPAWN, SUMMON, USE_CONSUMABLE, distance};
use crate::errand::GATHER_TOOL_RECIPE;
use crate::loot::LOOT_RECIPE;
use crate::recipe::{MadeCall, NOT_FROM_RETAIL, Recipe, RecipeStatus};
use crate::rescue::REVIVE_RECIPE;
use crate::sends::Fill;
use crate::wardrobe::POTION_SLOT;
use crate::world::World;

/// How long the bot waits for the result of an action, ms (Inferred: the retail answers come
/// within a second; a craft of many items and a lost datagram take longer).
const RESULT_MS: u64 = 10_000;
/// How long it waits for the arrival of a fast travel, ms: the channel and the loading screen.
const ARRIVAL_MS: u64 = 60_000;
/// How near the landmark a fast travel ends, m.
const ARRIVAL_M: f32 = 150.0;
/// The name of a new login in the report.
const LOGIN_AGAIN: &str = "login_again";
/// The recipe of a purchase at a horse shop.
const HORSE_SHOP_RECIPE: &str = "horse_shop_buy";
const SECONDS_PER_MINUTE: u64 = 60;
const MINUTES_PER_HOUR: u64 = 60;
const HOURS_PER_DAY: u64 = 24;

/// What an action must bring, with what the bot had before it.
#[derive(Debug, Clone, PartialEq)]
enum Expect {
    /// This item instance is worn in this paperdoll slot.
    Worn { slot: u32, instance: Vec<u8> },
    /// The bag holds at most this many of this item.
    AtMost { item: u32, count: u32 },
    /// The bag holds more of some item than it did, or the bot has more coins.
    Gain {
        items: BTreeMap<u32, u32>,
        coins: u64,
    },
    /// The bot has exactly this many coins.
    Coins(u64),
    /// An objective of this template is in the journal.
    Quest(u32),
    /// No objective of this template is in the journal.
    NoQuest(u32),
    /// A mission of this id is in the journal.
    Mission(u32),
    /// The objective of this instance left the journal.
    InstanceGone(u64),
    /// The own faction.
    Faction(u8),
    /// Whether the bot rides.
    Mounted(bool),
    /// The bot stands near this place.
    Near([f32; 2]),
    /// The bot lives.
    Alive,
    /// The player of this facet entity, who was down, lives.
    Raised(u64),
    /// This point of this pool holds a point.
    Point { pool: u32, point: u32 },
    /// This many attribute points are left.
    AttributesLeft(u32),
    /// The worn stack in this paperdoll slot is smaller than this.
    WornFewer { slot: u32, count: u32 },
    /// The bag holds exactly these counts of items.
    Bag(BTreeMap<u32, u32>),
    /// The character level.
    Level(u32),
    /// The templates of the objectives in the journal.
    Journal(BTreeSet<u32>),
    /// The bag item of this instance has its full durability.
    Repaired(Vec<u8>),
    /// The worn items have their full durability.
    WornRepaired,
    /// The bag items lack less durability than this.
    BagDamageBelow(u32),
    /// The bot has fewer repair parts (rank and points) than this.
    PartsBelow((u16, u64)),
    /// The bot has fewer coins than this.
    CoinsBelow(u64),
    /// The bag holds fewer repair kits than this.
    KitsBelow(u32),
    /// The bot has more coins than this.
    CoinsAbove(u64),
    /// This item instance is not worn.
    NotWorn { slot: u32, instance: Vec<u8> },
    /// The bag holds fewer of some item than it did.
    Loss(BTreeMap<u32, u32>),
    /// The mount in use.
    Mount(u32),
    /// The title the bot shows.
    Title(u32),
    /// The camp skin in use.
    CampSkin(u32),
    /// A camp of the bot stands.
    Camped,
    /// The own contract of this id is not open any more.
    OrderGone([u8; RAW_ID_LEN]),
    /// The points of this ability pool are all given back.
    PoolEmpty(u32),
    /// The attribute points are all given back.
    AttributesFree,
    /// This square of the season card has its stamp.
    Stamped([u8; 2]),
    /// The bot drew more new season tasks than this.
    RerollsAbove(u8),
    /// The bot filled more season cards than this.
    CardsAbove(u16),
    /// The bot has this many houses.
    Houses(usize),
    /// Whether the bot is in a house plot.
    InPlot(bool),
    /// The bot picked up the furniture it placed.
    PickedUp,
    /// Whether the bot is in a company.
    InCompany(bool),
    /// Whether the bot is in a group.
    InGroup(bool),
}

impl Expect {
    /// Whether `world` shows it.
    fn met(&self, world: &World) -> bool {
        match self {
            Self::Worn { slot, instance } => world
                .worn(*slot)
                .is_some_and(|item| item.instance.as_slice() == instance.as_slice()),
            Self::AtMost { item, count } => world.count_of(*item) <= *count,
            Self::Gain { items, coins } => {
                world.coins() > *coins
                    || held(world)
                        .iter()
                        .any(|(item, count)| *count > items.get(item).copied().unwrap_or_default())
            }
            Self::Coins(coins) => world.coins() == *coins,
            Self::Quest(id) => has_quest(world, *id),
            Self::NoQuest(id) => !has_quest(world, *id),
            Self::Mission(id) => world
                .own_objectives()
                .iter()
                .any(|record| record.mission == *id),
            Self::InstanceGone(instance) => world
                .own_objectives()
                .iter()
                .all(|record| record.instance != *instance),
            Self::Faction(faction) => world.faction() == *faction,
            Self::Mounted(mounted) => world.mounted() == *mounted,
            Self::Near(place) => world
                .own_place()
                .is_some_and(|here| distance([here.x, here.y], *place) <= ARRIVAL_M),
            Self::Alive => world.own_dead() == Some(false),
            Self::Raised(player) => world.lives(*player),
            Self::Point { pool, point } => world.owns_point(*pool, *point),
            Self::AttributesLeft(points) => world.unspent_attributes() == Some(*points),
            Self::WornFewer { slot, count } => {
                world.worn(*slot).map_or(0, |item| item.quantity) < *count
            }
            Self::Bag(items) => held(world) == *items,
            Self::Level(level) => world.level() == *level,
            Self::Journal(quests) => journal(world) == *quests,
            Self::Repaired(instance) => world.bag().iter().any(|item| {
                item.instance.as_slice() == instance.as_slice()
                    && item.durability == item.max_durability
            }),
            Self::WornRepaired => world.worn_damage() == 0,
            Self::BagDamageBelow(damage) => world.bag_damage() < *damage,
            Self::PartsBelow(parts) => world.repair_parts() < *parts,
            Self::CoinsBelow(coins) => world.coins() < *coins,
            Self::KitsBelow(kits) => kits_of(world) < *kits,
            Self::CoinsAbove(coins) => world.coins() > *coins,
            Self::NotWorn { slot, instance } => world
                .worn(*slot)
                .is_none_or(|item| item.instance.as_slice() != instance.as_slice()),
            Self::Loss(items) => {
                let now = held(world);
                items
                    .iter()
                    .any(|(item, count)| now.get(item).copied().unwrap_or_default() < *count)
            }
            Self::Mount(mount) => world.own_mount() == Some(*mount),
            Self::Title(title) => world.holdings().title() == Some(*title),
            Self::CampSkin(skin) => world.holdings().camp_skin() == Some(*skin),
            Self::Camped => world.holdings().camped(),
            Self::OrderGone(id) => world.holdings().orders().iter().all(|own| own.id != *id),
            Self::PoolEmpty(pool) => world.spent_points(*pool) == 0,
            Self::AttributesFree => !world.holdings().spent_attributes(),
            Self::Stamped(square) => world.holdings().season().is_stamped(*square),
            Self::RerollsAbove(rerolls) => world.holdings().season().rerolls() > *rerolls,
            Self::CardsAbove(cards) => world.holdings().season().cards_done() > *cards,
            Self::Houses(count) => world.holdings().houses().len() == *count,
            Self::InPlot(inside) => world.holdings().inside().is_some() == *inside,
            Self::PickedUp => world.holdings().furniture().is_none(),
            Self::InCompany(member) => world.holdings().in_company() == *member,
            Self::InGroup(member) => world.own_group().is_some() == *member,
        }
    }

    /// How long the result may take, ms.
    const fn wait_ms(&self) -> u64 {
        match self {
            Self::Near(_) => ARRIVAL_MS,
            _ => RESULT_MS,
        }
    }
}

impl fmt::Display for Expect {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Worn { slot, .. } => write!(out, "the item is worn in slot {slot}"),
            Self::AtMost { item, count } => {
                write!(out, "the bag holds at most {count} of item {item}")
            }
            Self::Gain { .. } => write!(out, "the bag or the coins grow"),
            Self::Coins(coins) => write!(out, "the bot has {coins} coins (hundredths)"),
            Self::Quest(id) => write!(out, "objective {id} is in the journal"),
            Self::NoQuest(id) => write!(out, "objective {id} left the journal"),
            Self::Mission(id) => write!(out, "mission {id} is in the journal"),
            Self::InstanceGone(instance) => {
                write!(out, "objective instance {instance} left the journal")
            }
            Self::Faction(faction) => write!(out, "the faction is {faction}"),
            Self::Mounted(true) => write!(out, "the bot rides"),
            Self::Mounted(false) => write!(out, "the bot walks"),
            Self::Near([x, y]) => write!(out, "the bot stands near {x:.0}, {y:.0}"),
            Self::Alive => write!(out, "the bot lives"),
            Self::Raised(player) => write!(out, "player {player:016x} lives again"),
            Self::Point { pool, point } => write!(out, "pool {pool} holds point {point}"),
            Self::AttributesLeft(points) => write!(out, "{points} attribute points are left"),
            Self::WornFewer { slot, count } => {
                write!(out, "slot {slot} holds fewer than {count}")
            }
            Self::Bag(items) => {
                write!(out, "the bag holds the same {} kinds of items", items.len())
            }
            Self::Level(level) => write!(out, "the level is {level}"),
            Self::Journal(quests) => {
                write!(
                    out,
                    "the journal holds the same {} objectives",
                    quests.len()
                )
            }
            Self::Repaired(_) => write!(out, "the item has its full durability"),
            Self::WornRepaired => write!(out, "the worn items have their full durability"),
            Self::BagDamageBelow(damage) => {
                write!(out, "the bag items lack less than {damage} durability")
            }
            Self::PartsBelow((rank, points)) => {
                write!(out, "fewer repair parts than rank {rank} with {points}")
            }
            Self::CoinsBelow(coins) => write!(
                out,
                "fewer than {coins} coins (hundredths; a tier 1 item costs none)"
            ),
            Self::KitsBelow(kits) => write!(out, "the bag holds fewer than {kits} repair kits"),
            Self::CoinsAbove(coins) => write!(out, "more than {coins} coins (hundredths)"),
            Self::NotWorn { slot, .. } => write!(out, "the item left slot {slot}"),
            Self::Loss(_) => write!(out, "the bag holds less of some item"),
            Self::Mount(mount) => write!(out, "the mount is {mount:08x}"),
            Self::Title(title) => write!(out, "the title is {title:08x}"),
            Self::CampSkin(skin) => write!(out, "the camp skin is {skin:08x}"),
            Self::Camped => write!(out, "the camp stands"),
            Self::OrderGone(_) => write!(out, "the order is not open any more"),
            Self::PoolEmpty(pool) => write!(out, "pool {pool} holds no spent point"),
            Self::AttributesFree => write!(out, "no attribute point is spent"),
            Self::Stamped([row, column]) => write!(out, "square {row}, {column} has its stamp"),
            Self::RerollsAbove(rerolls) => write!(out, "more than {rerolls} season rerolls"),
            Self::CardsAbove(cards) => write!(out, "more than {cards} filled season cards"),
            Self::Houses(count) => write!(out, "the bot has {count} houses"),
            Self::InPlot(inside) => write!(out, "in a house plot: {inside}"),
            Self::PickedUp => write!(out, "the furniture is out of the house"),
            Self::InCompany(member) => write!(out, "in a company: {member}"),
            Self::InGroup(member) => write!(out, "in a group: {member}"),
        }
    }
}

/// Whether an objective of the template `id` is in the own journal.
fn has_quest(world: &World, id: u32) -> bool {
    world
        .own_objectives()
        .iter()
        .any(|record| record.objective == id)
}

/// The templates of the objectives in the own journal.
fn journal(world: &World) -> BTreeSet<u32> {
    world
        .own_objectives()
        .iter()
        .map(|record| record.objective)
        .collect()
}

/// How many of each item the own bag holds.
fn held(world: &World) -> BTreeMap<u32, u32> {
    let mut items = BTreeMap::new();
    for record in world.bag().iter().filter(|record| record.quantity > 0) {
        *items.entry(record.item_index).or_default() += record.quantity;
    }
    items
}

/// How many repair kits the own bag holds, of every tier.
fn kits_of(world: &World) -> u32 {
    world.repair_kits().map(|(_, count)| count).sum()
}

/// What `fill` must bring in `world`.
fn of_fill(fill: &Fill, world: &World) -> Vec<Expect> {
    let fewer = |bag_slot: u32, by: u32| {
        usize::try_from(bag_slot)
            .ok()
            .and_then(|slot| world.bag().get(slot))
            .map(|item| Expect::AtMost {
                item: item.item_index,
                count: world.count_of(item.item_index).saturating_sub(by),
            })
    };
    match fill {
        Fill::Equip {
            equip_slot,
            instance,
            ..
        } => vec![Expect::Worn {
            slot: *equip_slot,
            instance: instance.to_vec(),
        }],
        Fill::Point { pool, point } => vec![Expect::Point {
            pool: *pool,
            point: *point,
        }],
        Fill::Attributes { points, .. } => world
            .unspent_attributes()
            .map(|left| Expect::AttributesLeft(left.saturating_sub(points.iter().sum())))
            .into_iter()
            .collect(),
        Fill::UseItem { bag_slot } => fewer(*bag_slot, 1).into_iter().collect(),
        Fill::Salvage {
            bag_slot, quantity, ..
        } => fewer(*bag_slot, *quantity)
            .into_iter()
            .chain([gain(world)])
            .collect(),
        Fill::Craft { fee, .. } => {
            let mut expects = vec![gain(world)];
            if *fee > 0 {
                expects.push(Expect::Coins(world.coins().saturating_sub(u64::from(*fee))));
            }
            expects
        }
        Fill::ShopBuy { .. } => vec![gain(world)],
        // `arvaysa_equip_unequip_sickle` 1783458270636 ms: the worn items 49 ms later.
        Fill::Unequip { slot, .. } => world
            .worn(*slot)
            .map(|item| Expect::NotWorn {
                slot: *slot,
                instance: item.instance.to_vec(),
            })
            .into_iter()
            .collect(),
        // `Playthrough_Part_11` 1793288253648 ms, 41 ms: each item in the slot of the other.
        Fill::Swap { slots, instances } => {
            let [first, second] = *slots;
            let [of_first, of_second] = instances;
            vec![
                Expect::Worn {
                    slot: first,
                    instance: of_second.to_vec(),
                },
                Expect::Worn {
                    slot: second,
                    instance: of_first.to_vec(),
                },
            ]
        }
        // `Hive_mounts` 1782812300734 ms, 32 ms.
        Fill::Mount(mount) => vec![Expect::Mount(*mount)],
        // `Playthrough_Part_04` 1792778799311 ms, 36 ms.
        Fill::Title(title) => vec![Expect::Title(*title)],
        // `Hive_camping` 1782809426561 ms, 63 ms.
        Fill::CampSkin(skin) => vec![Expect::CampSkin(*skin)],
        // `02-monarchs-bluffs` 1790520028299 ms, 250 ms.
        Fill::Camp { .. } => vec![Expect::Camped],
        // `buy_house_in_corinth_diff_character` 1781392403130 ms, 67 ms.
        Fill::StandingPoint { standing, point } => vec![Expect::Point {
            pool: *standing,
            point: *point,
        }],
        // `20261003-212544-492` 1791055566720 ms, 50 ms: the pool of the table.
        Fill::AbilityTable(table) => world
            .spent_ability_table()
            .filter(|(_, spent)| spent == table)
            .map(|(pool, _)| Expect::PoolEmpty(pool))
            .into_iter()
            .collect(),
        // `Hive_Seasons_Rewards` 1782814206336 ms, 49 ms: the bit of row 1, column 0.
        Fill::CardSquare {
            square: [_, row, column, _],
            ..
        } => vec![Expect::Stamped([*row, *column])],
        // CAP-0032 1793489292898 ms, 102 ms: a buy order takes its coins.
        Fill::Order { order, .. } if order.kind == ContractKind::Buy.value() => {
            vec![Expect::CoinsBelow(world.coins())]
        }
        // `tradepost_post_sell_cancel_buyorder_sellorder` 87.406 s: a cancel ends the order.
        Fill::Deal {
            contract, reason, ..
        } if *reason == reason::CANCELED => vec![Expect::OrderGone(*contract)],
        // `pvp_track_unlocked` 1781926409151 ms, 48 ms.
        Fill::TrackReward { .. } => vec![gain(world)],
        // `20261008-145727-200` 1791465016210 ms, 34 ms; `20261002-184508-050` 1790964298641
        // ms, 50 ms.
        Fill::SalvageSlots(_) | Fill::SalvageClass { .. } => vec![Expect::Loss(held(world))],
        Fill::RepairItem(item) => vec![Expect::Repaired(item.instance.to_vec())],
        Fill::MissionInstance(instance) => vec![Expect::InstanceGone(*instance)],
        Fill::Mission(place) => world
            .board_offers()
            .get(usize::from(*place))
            .map(|offer| Expect::Mission(offer.mission))
            .into_iter()
            .collect(),
        Fill::PvpMission(mission) | Fill::TownProject { mission, .. } => {
            vec![Expect::Mission(*mission)]
        }
        Fill::Faction(faction) => vec![Expect::Faction(*faction)],
        Fill::Landmark(landmark) => {
            let [x, y, _] = landmark.position;
            vec![Expect::Near([x, y])]
        }
        _ => Vec::new(),
    }
}

/// The bag or the coins of `world` grow.
fn gain(world: &World) -> Expect {
    Expect::Gain {
        items: held(world),
        coins: world.coins(),
    }
}

/// What the repair `call` must take in `world`: a kit, or parts and coins (the client's check
/// `FUN_142eb1190`; `nw_messages::item_repair`).
fn cost_of(call: MadeCall, world: &World) -> Vec<Expect> {
    match call {
        MadeCall::RepairWithKit => vec![Expect::KitsBelow(kits_of(world))],
        MadeCall::RepairItem | MadeCall::RepairAll | MadeCall::RepairClass => vec![
            Expect::PartsBelow(world.repair_parts()),
            Expect::CoinsBelow(world.coins()),
        ],
    }
}

/// What `recipe` must bring in `world`, whatever value of its own the bot sends.
fn of_recipe(recipe: &Recipe, world: &World) -> Vec<Expect> {
    if [LOOT_RECIPE, GATHER_TOOL_RECIPE].contains(&recipe.name.as_str()) {
        return vec![gain(world)];
    }
    if let Some((_, call)) = recipe.made().next() {
        let mut expects = cost_of(call, world);
        match call {
            MadeCall::RepairAll => expects.push(Expect::WornRepaired),
            MadeCall::RepairClass => expects.push(Expect::BagDamageBelow(world.bag_damage())),
            // The item is in the call ([`Fill::RepairItem`]).
            MadeCall::RepairItem | MadeCall::RepairWithKit => {}
        }
        return expects;
    }
    let held_things = world.holdings();
    match recipe.name.as_str() {
        // CAP-0033 1793676372519 ms, 50 ms; `storagecapture` 1786898190267 ms, 52 ms.
        "storage_put" | "storage_put_class" => return vec![Expect::Loss(held(world))],
        // `drop_equipped_item` 1783362638251 ms, 138 ms; `20261008-121226-868` 1791455586805
        // ms, 84 ms.
        "storage_take" | "storage_take_class" => return vec![gain(world)],
        // `20261010-120640-945` 16.57 s, 37 ms.
        "respec_attributes" => return vec![Expect::AttributesFree],
        // `Hive_Seasons_Rewards` 1782814222884 ms, 50 ms.
        "season_reroll" => return vec![Expect::RerollsAbove(held_things.season().rerolls())],
        // `20261010-110909-222` 1791623745481 ms, 47 ms.
        "season_new_card" => return vec![Expect::CardsAbove(held_things.season().cards_done())],
        // `multiple_captures` 1781382040893 ms, 102 ms.
        "house_buy" => {
            return vec![
                Expect::Houses(held_things.houses().len() + 1),
                Expect::CoinsBelow(world.coins()),
            ];
        }
        // `Hive_house_plot` 1782815139291 ms, 68 ms.
        "house_abandon" => {
            return vec![Expect::Houses(held_things.houses().len().saturating_sub(1))];
        }
        // `entering_disabled_house` 1783297310243 ms, 102 ms.
        "house_pay_taxes" => return vec![Expect::CoinsBelow(world.coins())],
        // `Hive_house_plot` 1782815047040 ms; CAP-0142 1793851512201 ms, 300 ms.
        "house_enter" => return vec![Expect::InPlot(true)],
        "house_leave" => return vec![Expect::InPlot(false)],
        // 4 of 4 retail companies made, 1986 to 2468 ms (CAP-0049 1793929729158 ms).
        "company_create" => return vec![Expect::InCompany(true)],
        // 4 of 4 retail leaves, 318 to 902 ms (`creating_a_company` 1781656421573 ms).
        "company_leave" => return vec![Expect::InCompany(false)],
        // `company_actions` 1782860763754 ms, 50 ms.
        "company_deposit" => return vec![Expect::CoinsBelow(world.coins())],
        // `leaving_a_company` 1781655276481 ms, 152 ms.
        "company_withdraw" => return vec![Expect::CoinsAbove(world.coins())],
        // `3v3_arena_group_2` 1781893204743 ms, 101 ms, and 1781893531005 ms, 100 ms.
        "group_accept" => return vec![Expect::InGroup(true)],
        "group_leave" => return vec![Expect::InGroup(false)],
        // `furniture` 1782304232379 ms, 21 ms: the result 3046.
        "house_item_remove" => return vec![Expect::PickedUp],
        // `Mount-quest` 1789833485568 ms, 44 ms: a mount is no bag item.
        HORSE_SHOP_RECIPE => return vec![Expect::CoinsBelow(world.coins())],
        _ => {}
    }
    match recipe.action.as_str() {
        SUMMON => vec![Expect::Mounted(true)],
        DISMOUNT => vec![Expect::Mounted(false)],
        RESPAWN => vec![Expect::Alive],
        USE_CONSUMABLE => world
            .worn(POTION_SLOT)
            .map(|potion| Expect::WornFewer {
                slot: POTION_SLOT,
                count: potion.quantity,
            })
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

/// An action the bot played, with what it must bring.
#[derive(Debug, Clone, PartialEq)]
pub struct Played {
    recipe: String,
    expects: Vec<Expect>,
    /// Whether the shape of its message is not from a retail capture: a missing result is then
    /// Unknown, not a failure.
    catalog: bool,
}

impl Played {
    /// A new login of the character of `world`: it must have what it had.
    pub fn login_again(world: &World) -> Self {
        Self {
            recipe: LOGIN_AGAIN.to_owned(),
            expects: vec![
                Expect::Bag(held(world)),
                Expect::Coins(world.coins()),
                Expect::Level(world.level()),
                Expect::Faction(world.faction()),
                Expect::Journal(journal(world)),
            ],
            catalog: false,
        }
    }

    /// The play of `recipe` with the bot's own values `fills` (of the message types sent) in
    /// `world`; `None` for one that sends no message and has no expected result (a step, a
    /// swing).
    pub fn of<'a>(
        recipe: &Recipe,
        fills: impl IntoIterator<Item = (u64, &'a Fill)>,
        world: &World,
    ) -> Option<Self> {
        let mut expects = of_recipe(recipe, world);
        for (type_index, fill) in fills {
            expects.extend(match fill {
                Fill::Objective(objective) if type_index == ACCEPT_OBJECTIVE_TYPE_INDEX => {
                    vec![Expect::Quest(*objective)]
                }
                Fill::Objective(objective) => vec![Expect::NoQuest(*objective)],
                Fill::InteractionEnd { target_entity, .. } if recipe.name == REVIVE_RECIPE => {
                    vec![Expect::Raised(*target_entity)]
                }
                Fill::ShopBuy { .. } if recipe.name == HORSE_SHOP_RECIPE => Vec::new(),
                _ => of_fill(fill, world),
            });
        }
        (!expects.is_empty() || !recipe.sends().is_empty()).then(|| Self {
            recipe: recipe.name.clone(),
            expects,
            catalog: recipe.status == RecipeStatus::Catalog,
        })
    }
}

/// How an action ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    /// Every expected result came.
    Pass,
    /// An expected result did not come in time.
    Fail,
    /// No expected result is known, the run ended before it could come, or it did not come for a
    /// message whose shape is not from a retail capture.
    Unknown,
}

/// The counts of the verdicts of one recipe.
pub type Counts = BTreeMap<Verdict, u32>;

#[derive(Debug)]
struct Open {
    played: Played,
    from_ms: u64,
    at: SystemTime,
}

/// The results of the actions of one bot.
#[derive(Debug, Default)]
pub struct Judge {
    open: VecDeque<Open>,
    counts: BTreeMap<String, Counts>,
    failures: Vec<String>,
}

impl Judge {
    /// Takes the actions `played` since the last look and holds the open ones against `world` at
    /// `now_ms`.
    pub fn look(&mut self, played: impl IntoIterator<Item = Played>, world: &World, now_ms: u64) {
        for played in played {
            if played.expects.is_empty() {
                self.count(&played.recipe, Verdict::Unknown);
            } else {
                self.open.push_back(Open {
                    played,
                    from_ms: now_ms,
                    at: SystemTime::now(),
                });
            }
        }
        for mut open in std::mem::take(&mut self.open) {
            // Each expected result counts once it was seen: a later action may undo it.
            open.played.expects.retain(|expect| !expect.met(world));
            let waited_ms = now_ms.saturating_sub(open.from_ms);
            let late = open
                .played
                .expects
                .iter()
                .find(|expect| waited_ms >= expect.wait_ms());
            if let Some(late) = late {
                let (verdict, side) = if open.played.catalog {
                    (Verdict::Unknown, format!(" ({NOT_FROM_RETAIL})"))
                } else {
                    (Verdict::Fail, String::new())
                };
                self.failures.push(format!(
                    "{} UTC {}: not seen: {late}{side}",
                    clock(open.at),
                    open.played.recipe
                ));
                self.count(&open.played.recipe, verdict);
            } else if open.played.expects.is_empty() {
                self.count(&open.played.recipe, Verdict::Pass);
            } else {
                self.open.push_back(open);
            }
        }
    }

    /// The connection ended: the results still open cannot be seen any more.
    pub fn cut(&mut self) {
        for open in std::mem::take(&mut self.open) {
            self.count(&open.played.recipe, Verdict::Unknown);
        }
    }

    fn count(&mut self, recipe: &str, verdict: Verdict) {
        *self
            .counts
            .entry(recipe.to_owned())
            .or_default()
            .entry(verdict)
            .or_default() += 1;
    }

    /// One line for each recipe with its counts, then one for each failure with its time.
    pub fn lines(&self) -> Vec<String> {
        let mut counts = self.counts.clone();
        for open in &self.open {
            *counts
                .entry(open.played.recipe.clone())
                .or_default()
                .entry(Verdict::Unknown)
                .or_default() += 1;
        }
        counts
            .iter()
            .map(|(recipe, counts)| {
                let of = |verdict| counts.get(&verdict).copied().unwrap_or_default();
                format!(
                    "{recipe}: pass {} fail {} unknown {}",
                    of(Verdict::Pass),
                    of(Verdict::Fail),
                    of(Verdict::Unknown)
                )
            })
            .chain(self.failures.iter().cloned())
            .collect()
    }
}

/// The UTC time of day of `at`, as the server logs write it.
fn clock(at: SystemTime) -> String {
    let seconds = at
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let minutes = seconds / SECONDS_PER_MINUTE;
    let hours = minutes / MINUTES_PER_HOUR;
    format!(
        "{:02}:{:02}:{:02}",
        hours % HOURS_PER_DAY,
        minutes % MINUTES_PER_HOUR,
        seconds % SECONDS_PER_MINUTE
    )
}

#[cfg(test)]
mod tests {
    use nw_messages::objectives::ObjectiveRecord;

    use super::*;

    const QUEST: u32 = 11;
    const INSTANCE: u64 = 5;

    fn accept() -> Played {
        Played {
            recipe: "talk".to_owned(),
            expects: vec![Expect::Quest(QUEST)],
            catalog: false,
        }
    }

    #[test]
    fn an_action_passes_when_its_result_comes_and_fails_when_it_does_not() {
        let without = World::default();
        let with = World::with_objectives(
            vec![ObjectiveRecord::available(QUEST, INSTANCE)],
            Vec::new(),
        );
        let mut judge = Judge::default();
        judge.look([accept()], &without, 0);
        judge.look([], &with, RESULT_MS - 1);
        assert_eq!(judge.lines(), ["talk: pass 1 fail 0 unknown 0"]);
        judge.look([accept()], &without, RESULT_MS);
        judge.look([], &without, 2 * RESULT_MS);
        let lines = judge.lines();
        assert_eq!(lines[0], "talk: pass 1 fail 1 unknown 0");
        assert!(lines[1].ends_with("talk: not seen: objective 11 is in the journal"));
    }

    #[test]
    fn an_action_with_no_known_result_or_a_cut_one_is_unknown() {
        let world = World::default();
        let mut judge = Judge::default();
        let silent = Played {
            recipe: "open_screen".to_owned(),
            expects: Vec::new(),
            catalog: false,
        };
        judge.look([silent, accept()], &world, 0);
        judge.cut();
        assert_eq!(
            judge.lines(),
            [
                "open_screen: pass 0 fail 0 unknown 1",
                "talk: pass 0 fail 0 unknown 1"
            ]
        );
    }

    #[test]
    fn a_missing_result_of_a_catalog_recipe_is_unknown_and_no_fault() {
        let world = World::default();
        let mut judge = Judge::default();
        let repair = Played {
            recipe: "repair_kit".to_owned(),
            expects: vec![Expect::KitsBelow(1), Expect::Repaired(vec![7])],
            catalog: true,
        };
        judge.look([repair], &world, 0);
        judge.look([], &world, RESULT_MS);
        let lines = judge.lines();
        assert_eq!(lines[0], "repair_kit: pass 0 fail 0 unknown 1");
        assert!(lines[1].contains(NOT_FROM_RETAIL), "{}", lines[1]);
    }

    #[test]
    fn an_unequip_expects_a_free_slot_only_for_a_worn_item() {
        let unequip = Fill::Unequip {
            slot: 1,
            bag_slot: u32::MAX,
            quantity: 1,
        };
        assert!(of_fill(&unequip, &World::default()).is_empty());
    }

    #[test]
    fn a_swap_expects_each_item_in_the_slot_of_the_other() {
        let swap = Fill::Swap {
            slots: [24, 25],
            instances: [[1; RAW_ID_LEN], [2; RAW_ID_LEN]],
        };
        assert_eq!(
            of_fill(&swap, &World::default()),
            [
                Expect::Worn {
                    slot: 24,
                    instance: vec![2; RAW_ID_LEN],
                },
                Expect::Worn {
                    slot: 25,
                    instance: vec![1; RAW_ID_LEN],
                },
            ]
        );
    }

    #[test]
    fn a_result_that_did_not_come_is_not_met() {
        let world = World::default();
        for missing in [
            Expect::CoinsAbove(0),
            Expect::Mount(1),
            Expect::Title(1),
            Expect::CampSkin(1),
            Expect::Camped,
            Expect::Stamped([1, 0]),
            Expect::RerollsAbove(0),
            Expect::CardsAbove(0),
            Expect::Houses(1),
            Expect::InPlot(true),
            Expect::InCompany(true),
            Expect::InGroup(true),
            Expect::Loss(BTreeMap::from([(1, 0)])),
        ] {
            assert!(!missing.met(&world), "{missing}");
        }
    }

    #[test]
    fn a_new_login_must_bring_back_the_quests_the_character_had() {
        let had = World::with_objectives(
            vec![ObjectiveRecord::available(QUEST, INSTANCE)],
            Vec::new(),
        );
        let mut judge = Judge::default();
        judge.look([Played::login_again(&had)], &had, 0);
        judge.look([Played::login_again(&had)], &World::default(), 0);
        judge.look([], &World::default(), RESULT_MS);
        let lines = judge.lines();
        assert_eq!(lines[0], "login_again: pass 1 fail 1 unknown 0");
        assert!(lines[1].ends_with("the journal holds the same 1 objectives"));
    }

    #[test]
    fn the_time_of_a_failure_is_the_utc_time_of_day() {
        const AT_S: u64 = 86_400 + 3 * 3_600 + 4 * 60 + 5;
        let at = UNIX_EPOCH + std::time::Duration::from_secs(AT_S);
        assert_eq!(clock(at), "03:04:05");
    }
}
