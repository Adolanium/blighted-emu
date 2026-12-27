// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the steps of the quest guide ([`crate::quest_guide`]) can be done with: a plain join of
//! the client tables and the level's records, with no server rule.
//!
//! - An interact tag: the gatherables with a variant that sets it (`VariationData.InteractTag`),
//!   else the level's tagged objects.
//! - An item: the placed gatherables whose loot table gives it, the remains of the mobs that give
//!   it when skinned, a recipe that makes it at a station of the level, a shop, the gatherables
//!   whose game event rewards it, and the mobs whose loot gives it. A table can hold an item its
//!   rolls almost never give, so a source counts only when [`SOURCE_ROLLS`] rolls give the item.
//! - A game event: the placed gatherables whose gather fires it, and the recipes whose craft does.
//!   The event of a built camp: the own camp.
//! - An achievement: the lore notes of the level that set it, and what else grants it.
//! - An enemy with no spawn in the level: the game modes whose levels spawn it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::player_builds::GearSlot;
use nw_formats::quest_guide::{
    GuideGatherable, GuideIngredient, GuideItem, GuideNpc, GuideObject, GuideRecipe, GuideSource,
    GuideTool, ServiceKind, station_type,
};

use crate::Tables;
use crate::crafting::{Recipe, Recipes};
use crate::gameplay_config::ITEM_CLASS_SEPARATOR;
use crate::gathering::{CyclicGatherables, GatherRules, Gatherable, Gatherables};
use crate::interact_tags::{damageable_quest_tags, gatherable_tags};
use crate::kill_types::{KillTypes, categories_of};
use crate::loot::{LootContext, LootTables, MobLoot};
use crate::lore;
use crate::quest_guide::{
    GatherPoint, LevelObject, LevelRecords, LevelSpawn, STORAGE_TAG, place_cell,
};
use crate::rewards::{EventGrants, Rewards};
use crate::shop::ShopCatalog;
use crate::starter::StarterKits;

/// How many rolls of a loot table show whether it gives an item.
const SOURCE_ROLLS: u32 = 64;
/// The fixed random sequence of those rolls (the SplitMix64 step and its first mix constant):
/// the guide of one content bundle is always the same.
const ROLL_SEED: u64 = 0x5155_4553_5447_5549;
const ROLL_STEP: u64 = 0x9e37_79b9_7f4a_7c15;
const ROLL_MIX: u64 = 0xbf58_476d_1ce4_e5b9;
const ROLL_SHIFT: u32 = 32;
/// The most gatherables, kinds of remains and mobs an item names each.
const MAX_SOURCES_OF_KIND: usize = 3;
/// The most items an ingredient lists.
const MAX_INGREDIENT_ITEMS: usize = 20;
/// A gatherable with more objects than this keeps [`CELL_OBJECTS`] of each square of
/// [`CELL_M`].
const MAX_ALL_OBJECTS: usize = 400;
const CELL_OBJECTS: usize = 2;
const CELL_M: f32 = 256.0;
/// The start of the `GatherableID` of each large chest of an elite area.
const ELITE_CHEST_ID_START: &str = "LootLargeT3ElitePOI";
/// A loot container serves a task within this distance of one of its places, m (the bot's own
/// look-around at a task place, Inferred).
const CHEST_REACH_M: f32 = 120.0;
/// The start of the lowercase interact tag of a town's station.
const SETTLEMENT_TAG: &str = "settlement";
/// `Tradeskill` of the remains of a mob.
const SKINNING: &str = "Skinning";
/// The game event of a camp that is built (Observed: retail `12a_msq_12_camptutorial`
/// 1790520035049 ms, when the resources are in).
const CAMP_EVENT: &str = "BindCamp";

/// What a task's cells say of its sources.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct DropCells<'a> {
    /// `ItemDropVC`: the enemies, objects or tags that drop the task's item.
    pub sources: Option<&'a str>,
    /// `InteractTag`, when `ItemDropProbability` is more than 0: the objects that drop it.
    pub tag: Option<&'a str>,
    /// Whether containers of the task's place drop it (`ChestDropProbability`).
    pub chest: bool,
}

/// The joins that give a step its sources.
pub(crate) struct SourceIndex<'a> {
    level: &'a LevelRecords,
    kill_types: &'a KillTypes,
    gatherables: Gatherables,
    rules: GatherRules,
    /// The display name of each gatherable, by the CRC-32 of its lowercase id.
    names: HashMap<u32, String>,
    /// The gatherables with a variant of each interact tag, by lowercase tag.
    tagged: HashMap<String, Vec<u32>>,
    /// The gatherables that weapon hits break, by lowercase id.
    struck: HashMap<String, Vec<String>>,
    cyclics: CyclicGatherables,
    /// How many gather points and objects of the level each gatherable has that has any.
    placed: HashMap<u32, usize>,
    /// The gatherables that the objects of the level are, by variant and by place.
    object_gatherables: HashMap<u32, Vec<&'a LevelObject>>,
    /// The objects of the level, by the cell of their place.
    objects_at: HashMap<[i64; 3], Vec<&'a LevelObject>>,
    /// The lore notes of the level, by the lowercase achievement they set.
    lore: HashMap<String, Vec<GuideSource>>,
    recipes: Recipes,
    loot: LootTables,
    mob_loot: MobLoot,
    rewards: Rewards,
    grants: EventGrants,
    shops: ShopCatalog,
    /// The NPCs of each shop, by the lowercase progression of the shop.
    sellers: HashMap<String, Vec<GuideNpc>>,
    kits: StarterKits,
    /// Where each item that is worn goes and its `Tier`, by lowercase id.
    worn: BTreeMap<String, (GearSlot, i64)>,
}

impl<'a> SourceIndex<'a> {
    pub(crate) fn new(
        tables: &Tables,
        level: &'a LevelRecords,
        kill_types: &'a KillTypes,
        sellers: HashMap<String, Vec<GuideNpc>>,
    ) -> Self {
        let mut tagged: HashMap<String, Vec<u32>> = HashMap::new();
        for (gatherable, variant) in gatherable_tags(tables) {
            let known = tagged.entry(variant.tag.to_lowercase()).or_default();
            if !known.contains(&gatherable) {
                known.push(gatherable);
            }
        }
        let cyclics = CyclicGatherables::from_tables(tables);
        let mut of_variant: HashMap<String, Vec<u32>> = HashMap::new();
        for row in tables.variation_data.iter().flat_map(|table| &table.rows) {
            let Some(variant) = row.variant_id.as_deref().filter(|id| !id.is_empty()) else {
                continue;
            };
            let own = [&row.gatherable_entry_id, &row.gatherable_entry_id_2]
                .into_iter()
                .filter_map(|cell| cell.as_deref().filter(|id| !id.is_empty()))
                .chain(cyclics.gatherables_of(variant).iter().map(String::as_str))
                .map(lowercase_crc32);
            of_variant
                .entry(variant.to_lowercase())
                .or_default()
                .extend(own);
        }
        let mut object_gatherables: HashMap<u32, Vec<&LevelObject>> = HashMap::new();
        for object in &level.objects {
            let variant = object.variant.as_deref().unwrap_or_default().to_lowercase();
            for gatherable in of_variant.get(&variant).into_iter().flatten() {
                object_gatherables
                    .entry(*gatherable)
                    .or_default()
                    .push(object);
            }
        }
        let mut placed: HashMap<u32, usize> = object_gatherables
            .iter()
            .map(|(gatherable, objects)| (*gatherable, objects.len()))
            .collect();
        for point in &level.gather_points {
            *placed.entry(point.gatherable).or_default() += 1;
        }
        let mut objects_at: HashMap<[i64; 3], Vec<&LevelObject>> = HashMap::new();
        for object in &level.objects {
            objects_at
                .entry(place_cell(object.place))
                .or_default()
                .push(object);
        }
        let mut lore: HashMap<String, Vec<GuideSource>> = HashMap::new();
        for note in lore::notes(tables) {
            let placed = level.lore.iter().filter(|(id, _)| *id == note.id);
            let sources = placed.map(|(_, place)| GuideSource::Lore {
                name: note.name.clone(),
                object: object_of_point(&objects_at, *place),
            });
            lore.entry(note.achievement.to_lowercase())
                .or_default()
                .extend(sources);
        }
        let names = tables
            .gatherable_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                let name = row.display_name.clone().filter(|name| !name.is_empty())?;
                Some((lowercase_crc32(&row.gatherable_id), name))
            })
            .collect();
        let worn = tables
            .master_item_definitions
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                let slot = row
                    .item_class
                    .as_deref()?
                    .split(ITEM_CLASS_SEPARATOR)
                    .find_map(GearSlot::of_class)?;
                let tier = row.tier.unwrap_or(i64::MAX);
                Some((row.item_id.to_lowercase(), (slot, tier)))
            })
            .collect();
        Self {
            level,
            kill_types,
            gatherables: Gatherables::from_tables(tables),
            rules: GatherRules::from_tables(tables),
            names,
            tagged,
            struck: damageable_quest_tags(tables),
            cyclics,
            placed,
            object_gatherables,
            objects_at,
            lore,
            recipes: Recipes::from_tables(tables),
            loot: LootTables::from_tables(tables),
            mob_loot: MobLoot::from_tables(tables),
            rewards: Rewards::from_tables(tables),
            grants: EventGrants::from_tables(tables),
            shops: ShopCatalog::from_tables(tables),
            sellers,
            kits: StarterKits::from_tables(tables),
            worn,
        }
    }

    /// The placed gatherable of CRC-32 `crc`.
    fn placed(&self, crc: u32) -> Option<&Gatherable> {
        self.placed
            .contains_key(&crc)
            .then(|| self.gatherables.get(crc))
            .flatten()
    }

    /// The skinning of the enemies whose remains are `gatherable`, when it is one of skinning and
    /// the level spawns them.
    fn skin_of(&self, gatherable: &Gatherable) -> Option<GuideSource> {
        (gatherable.tradeskill.as_deref() == Some(SKINNING) && self.spawns(&gatherable.id)).then(
            || GuideSource::Skin {
                enemy: gatherable.id.clone(),
                gatherable: gatherable.id.clone(),
            },
        )
    }

    /// The spawns of the enemies of kill type `enemy`.
    fn spawns_of(&self, enemy: &str) -> impl Iterator<Item = &LevelSpawn> {
        self.level.spawns.iter().filter(move |spawn| {
            self.kill_types
                .spawn_counts(enemy, spawn.vitals, spawn.category)
        })
    }

    /// Whether the level spawns an enemy of kill type `enemy`.
    pub(crate) fn spawns(&self, enemy: &str) -> bool {
        self.spawns_of(enemy).next().is_some()
    }

    /// Where the enemies of each of the kill types `enemies` spawn, each place once, by the
    /// lowercase type.
    pub(crate) fn spawn_places<'e>(
        &self,
        enemies: impl Iterator<Item = &'e str>,
    ) -> BTreeMap<String, Vec<[f32; 2]>> {
        let enemies: BTreeSet<String> = enemies.map(str::to_lowercase).collect();
        enemies
            .into_iter()
            .filter_map(|enemy| {
                let mut places: Vec<[f32; 2]> = self
                    .spawns_of(&enemy)
                    .map(|spawn| [spawn.place[0], spawn.place[1]])
                    .collect();
                places.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
                places.dedup();
                (!places.is_empty()).then_some((enemy, places))
            })
            .collect()
    }

    /// The game modes whose levels spawn an enemy of kill type `enemy`, by id.
    pub(crate) fn modes_with(&self, enemy: &str) -> Vec<GuideSource> {
        let modes: BTreeSet<&str> = self
            .level
            .mode_spawns
            .iter()
            .filter(|spawn| {
                self.kill_types
                    .spawn_counts(enemy, spawn.vitals, spawn.category)
            })
            .map(|spawn| spawn.mode.as_str())
            .collect();
        modes
            .into_iter()
            .map(|mode| GuideSource::Play {
                mode: mode.to_owned(),
            })
            .collect()
    }

    /// The kill of `enemy`, when the level spawns one.
    fn kill_of(&self, enemy: &str) -> Option<GuideSource> {
        self.spawns(enemy).then(|| GuideSource::Kill {
            enemy: enemy.to_owned(),
        })
    }

    /// The objects that carry interact tag `tag`: gathers of the placed gatherables with a
    /// variant that sets it, else the uses of the level's objects with the tag.
    pub(crate) fn of_tag(&self, tag: &str) -> Vec<GuideSource> {
        let gathers: Vec<GuideSource> = self
            .tagged
            .get(&tag.to_lowercase())
            .into_iter()
            .flatten()
            .filter_map(|crc| self.placed(*crc))
            .map(|gatherable| GuideSource::Gather {
                gatherable: gatherable.id.clone(),
                tag: Some(tag.to_owned()),
            })
            .collect();
        if !gathers.is_empty() {
            return gathers;
        }
        if tag.eq_ignore_ascii_case(STORAGE_TAG) {
            return vec![GuideSource::Service {
                kind: ServiceKind::Storage,
            }];
        }
        if let Some(station) = self.station_of_tag(tag) {
            return vec![GuideSource::Station { station }];
        }
        self.level
            .objects
            .iter()
            .filter(|object| {
                object
                    .tags
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(tag))
            })
            .map(|object| GuideSource::Use {
                object: guide_object(object),
            })
            .collect()
    }

    /// The station type (lowercase, without its tier) that the tag `tag` of a town's station
    /// names (`SettlementAlchemy`), when the level has a station of it.
    fn station_of_tag(&self, tag: &str) -> Option<String> {
        let tag = tag.to_lowercase();
        let station = tag.strip_prefix(SETTLEMENT_TAG)?;
        self.level
            .stations
            .iter()
            .flat_map(|known| &known.kinds)
            .any(|kind| station_type(kind) == station)
            .then(|| station.to_owned())
    }

    /// What drops the item of a task with the cells `cells`.
    pub(crate) fn of_drop(&self, cells: DropCells<'_>) -> Vec<GuideSource> {
        let named = categories_of(cells.sources.unwrap_or_default());
        let mut sources: Vec<GuideSource> = Vec::new();
        for name in &named {
            let remains = self.gatherables.get(lowercase_crc32(name));
            sources.extend(remains.and_then(|remains| self.skin_of(remains)));
            if let Some(kill) = self.kill_of(name) {
                sources.push(kill);
            }
            if let Some(gatherable) = self.placed(lowercase_crc32(name)) {
                sources.push(GuideSource::Gather {
                    gatherable: gatherable.id.clone(),
                    tag: None,
                });
            }
            sources.extend(self.of_tag(name));
        }
        if named.is_empty()
            && let Some(tag) = cells.tag
        {
            sources.extend(self.of_tag(tag));
        }
        if sources.is_empty() {
            sources.extend(named.iter().flat_map(|name| self.modes_with(name)));
        }
        if cells.chest {
            sources.push(GuideSource::Chest);
        }
        sources
    }

    /// What fires game event `event`.
    pub(crate) fn of_event(&self, event: &str) -> Vec<GuideSource> {
        if event.eq_ignore_ascii_case(CAMP_EVENT) {
            return vec![GuideSource::Camp];
        }
        let mut gathers: Vec<&Gatherable> = self
            .placed
            .keys()
            .filter_map(|crc| self.gatherables.get(*crc))
            .filter(|gatherable| {
                gatherable
                    .game_event
                    .as_deref()
                    .is_some_and(|fired| fired.eq_ignore_ascii_case(event))
            })
            .collect();
        gathers.sort_by(|a, b| a.id.cmp(&b.id));
        let mut crafts: Vec<&Recipe> = self
            .recipes
            .iter()
            .filter(|recipe| {
                self.recipes
                    .details(lowercase_crc32(&recipe.id))
                    .game_event
                    .is_some_and(|fired| fired.eq_ignore_ascii_case(event))
                    && self.makeable(recipe)
            })
            .collect();
        crafts.sort_by_key(|recipe| self.craft_order(recipe));
        gathers
            .into_iter()
            .map(|gatherable| GuideSource::Gather {
                gatherable: gatherable.id.clone(),
                tag: None,
            })
            .chain(
                crafts
                    .into_iter()
                    .take(MAX_SOURCES_OF_KIND)
                    .map(|recipe| GuideSource::Craft {
                        recipe: recipe.id.clone(),
                    }),
            )
            .collect()
    }

    /// What sets an achievement that `expression` names without a `!`: a lore note, a recipe's
    /// craft, or a game event that grants it.
    pub(crate) fn of_achievement(&self, expression: &str) -> Vec<GuideSource> {
        achievement_names(expression)
            .into_iter()
            .flat_map(|name| {
                let craft = self.recipes.setting(name).map(|recipe| GuideSource::Craft {
                    recipe: recipe.id.clone(),
                });
                let mut gathers: Vec<GuideSource> = Vec::new();
                for crc in self.placed.keys() {
                    let granting = self.gatherables.get(*crc).filter(|gatherable| {
                        gatherable
                            .game_event
                            .as_deref()
                            .and_then(|event| self.grants.get(event))
                            .and_then(|grant| grant.achievement.as_deref())
                            .is_some_and(|granted| granted.eq_ignore_ascii_case(name))
                    });
                    if let Some(gatherable) = granting {
                        gathers.push(GuideSource::Gather {
                            gatherable: gatherable.id.clone(),
                            tag: None,
                        });
                    }
                }
                let notes = self.lore.get(&name.to_lowercase()).into_iter().flatten();
                notes.cloned().chain(gathers).chain(craft)
            })
            .collect()
    }

    /// The objects a gather of cyclic `cyclic` turns: the gatherables its states show, else the
    /// placed gatherable of that id.
    pub(crate) fn of_cyclic(&self, cyclic: &str) -> Vec<GuideSource> {
        let own = [cyclic.to_owned()];
        let shown = self.cyclics.gatherables_of(cyclic);
        let ids = if shown.is_empty() { &own[..] } else { shown };
        ids.iter()
            .filter_map(|id| self.placed(lowercase_crc32(id)))
            .map(|gatherable| GuideSource::Gather {
                gatherable: gatherable.id.clone(),
                tag: None,
            })
            .collect()
    }

    /// In how many of [`SOURCE_ROLLS`] rolls loot table `table` gives `item`, in a fixed random
    /// sequence, with no level known.
    fn hits(&self, table: &str, item: &str) -> u32 {
        if !self.loot.table_drops(table, item) {
            return 0;
        }
        let mut seed = ROLL_SEED;
        let mut below = |bound: u32| {
            seed = seed.wrapping_add(ROLL_STEP);
            let mixed = (seed ^ (seed >> ROLL_SHIFT)).wrapping_mul(ROLL_MIX) >> ROLL_SHIFT;
            u32::try_from(mixed % u64::from(bound.max(1))).unwrap_or_default()
        };
        let context = LootContext {
            enemy: None,
            content: None,
            player: None,
            poi: None,
            pvp_rank: None,
            tags: &[],
            reached_limits: &[],
        };
        let gives = |below: &mut _| {
            self.loot
                .roll(table, context, below)
                .items
                .iter()
                .any(|(dropped, _)| dropped.eq_ignore_ascii_case(item))
        };
        (0..SOURCE_ROLLS)
            .map(|_| u32::from(gives(&mut below)))
            .sum()
    }

    /// Whether a new character can craft `recipe`: it needs no achievement and a station of the
    /// level makes it.
    fn makeable(&self, recipe: &Recipe) -> bool {
        self.recipes
            .details(lowercase_crc32(&recipe.id))
            .required_achievement
            .is_none()
            && self
                .level
                .stations
                .iter()
                .flat_map(|station| &station.kinds)
                .any(|kind| recipe.made_at(kind))
    }

    /// The order in which a player would pick a recipe: the lowest rank, then the fewest
    /// ingredients, then the id.
    fn craft_order(&self, recipe: &Recipe) -> (u32, u32, String) {
        (
            self.recipes
                .details(lowercase_crc32(&recipe.id))
                .recipe_level,
            recipe
                .ingredients
                .iter()
                .map(|ingredient| ingredient.quantity)
                .sum(),
            recipe.id.to_lowercase(),
        )
    }

    /// What gives item `item` anywhere in the level.
    fn of_item(&self, item: &str) -> Vec<GuideSource> {
        let mut gathers: Vec<(bool, u32, usize, &Gatherable)> = Vec::new();
        let mut remains: Vec<(u32, &Gatherable)> = Vec::new();
        for gatherable in self.gatherables.iter() {
            let crc = lowercase_crc32(&gatherable.id);
            let skinned = gatherable.tradeskill.as_deref() == Some(SKINNING);
            let places = self.placed.get(&crc).copied().unwrap_or_default();
            if !skinned && places == 0 {
                continue;
            }
            let rewarded = gatherable
                .game_event
                .as_deref()
                .and_then(|event| self.rewards.item_of(event))
                .is_some_and(|given| given.eq_ignore_ascii_case(item));
            let hits = if rewarded {
                SOURCE_ROLLS
            } else {
                gatherable
                    .loot_table
                    .as_deref()
                    .map_or(0, |table| self.hits(table, item))
            };
            if hits == 0 {
                continue;
            }
            if skinned {
                remains.push((hits, gatherable));
            } else {
                let rule = self.rules.of(crc);
                let free = rule.required_rank == 0 && rule.required_item.is_none();
                gathers.push((free, hits, places, gatherable));
            }
        }
        gathers.sort_by(|a, b| (b.0, b.1, b.2, &a.3.id).cmp(&(a.0, a.1, a.2, &b.3.id)));
        remains.sort_by(|a, b| (b.0, &a.1.id).cmp(&(a.0, &b.1.id)));
        let mut sources: Vec<GuideSource> = gathers
            .into_iter()
            .take(MAX_SOURCES_OF_KIND)
            .map(|(_, _, _, gatherable)| GuideSource::Gather {
                gatherable: gatherable.id.clone(),
                tag: None,
            })
            .collect();
        sources.extend(
            remains
                .into_iter()
                .filter_map(|(_, gatherable)| self.skin_of(gatherable))
                .take(MAX_SOURCES_OF_KIND),
        );
        let recipe = self
            .recipes
            .iter()
            .filter(|recipe| recipe.item.eq_ignore_ascii_case(item) && self.makeable(recipe))
            .min_by_key(|recipe| self.craft_order(recipe));
        sources.extend(recipe.map(|recipe| GuideSource::Craft {
            recipe: recipe.id.clone(),
        }));
        sources.extend(self.offer_of(item));
        sources.extend(self.mobs_giving(item));
        sources
    }

    /// The cheapest purchase of `item` for coins alone from an NPC of the level.
    fn offer_of(&self, item: &str) -> Option<GuideSource> {
        self.shops
            .offers()
            .filter(|offer| {
                offer.item_cost.is_none()
                    && offer.progression_costs.is_empty()
                    && offer.required_rank.is_none()
                    && !offer.needs_entitlement
            })
            .filter_map(|offer| {
                let (sold, quantity) = offer.item.as_ref()?;
                let shop = offer.progression.as_ref()?.to_lowercase();
                sold.eq_ignore_ascii_case(item).then_some((
                    offer,
                    *quantity,
                    self.sellers.get(&shop)?,
                ))
            })
            .min_by(|(a, ..), (b, ..)| {
                (a.coins, &a.conversion_id).cmp(&(b.coins, &b.conversion_id))
            })
            .map(|(offer, quantity, sellers)| GuideSource::Buy {
                offer: offer.conversion_id.clone(),
                coins: offer.coins,
                quantity,
                sellers: sellers.clone(),
            })
    }

    /// The kills of the mob types of the level whose loot gives `item` most often.
    fn mobs_giving(&self, item: &str) -> Vec<GuideSource> {
        let kinds: BTreeSet<u32> = self.level.spawns.iter().map(|spawn| spawn.vitals).collect();
        let mut hits_of: HashMap<&str, u32> = HashMap::new();
        let mut mobs: Vec<(f64, &str)> = Vec::new();
        for vitals in kinds {
            let Some(drop) = self.mob_loot.of(vitals) else {
                continue;
            };
            let hits = *hits_of
                .entry(&drop.table)
                .or_insert_with(|| self.hits(&drop.table, item));
            if hits > 0
                && let Some((id, _)) = self.kill_types.of(vitals)
            {
                let every_kill = 1.0;
                mobs.push((f64::from(hits) * drop.chance.unwrap_or(every_kill), id));
            }
        }
        mobs.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        mobs.into_iter()
            .take(MAX_SOURCES_OF_KIND)
            .filter_map(|(_, id)| self.kill_of(id))
            .collect()
    }

    /// The guide entry of recipe `id`.
    fn recipe(&self, id: &str) -> Option<GuideRecipe> {
        let crc = lowercase_crc32(id);
        let recipe = self.recipes.get(crc)?;
        let details = self.recipes.details(crc);
        Some(GuideRecipe {
            id: recipe.id.clone(),
            item: recipe.item.clone(),
            quantity: recipe.quantity,
            ingredients: recipe
                .ingredients
                .iter()
                .map(|ingredient| {
                    let mut items = self.recipes.items_for(ingredient);
                    items.truncate(MAX_INGREDIENT_ITEMS);
                    GuideIngredient {
                        items,
                        quantity: ingredient.quantity,
                    }
                })
                .collect(),
            stations: recipe.stations.clone(),
            tradeskill: details.tradeskill,
            level: details.recipe_level,
            fee: details.fee,
            gear_score: self
                .worn
                .contains_key(&recipe.item.to_lowercase())
                .then(|| {
                    details
                        .base_gear_score
                        .or_else(|| Some(self.kits.item(&recipe.item)?.gear_score))
                })
                .flatten()
                .and_then(|score| u16::try_from(score).ok())
                .unwrap_or_default(),
        })
    }

    /// The tool of each tradeskill that gathers with one.
    pub(crate) fn tools(&self) -> Vec<GuideTool> {
        self.tools_of(GearSlot::tradeskill)
    }

    /// The instruments, by item class.
    pub(crate) fn instruments(&self) -> Vec<GuideTool> {
        self.tools_of(|slot| match slot {
            GearSlot::Instrument(instrument) => Some(instrument.class()),
            _ => None,
        })
    }

    /// The tool of each use that `use_of` names for a slot: the item a player would craft first
    /// (the one of the lowest tier when none is crafted), and the client item index of every tool
    /// of the use.
    fn tools_of(&self, use_of: impl Fn(GearSlot) -> Option<&'static str>) -> Vec<GuideTool> {
        let mut of_skill: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (item, (slot, _)) in &self.worn {
            if let Some(tradeskill) = use_of(*slot) {
                of_skill.entry(tradeskill).or_default().push(item);
            }
        }
        of_skill
            .into_iter()
            .filter_map(|(tradeskill, items)| {
                let known: HashSet<&str> = items.iter().copied().collect();
                let first = self
                    .recipes
                    .iter()
                    .filter(|recipe| known.contains(recipe.item.to_lowercase().as_str()))
                    .filter(|recipe| self.makeable(recipe))
                    .min_by_key(|recipe| self.craft_order(recipe))
                    .map(|recipe| recipe.item.as_str());
                let lowest = || {
                    items
                        .iter()
                        .copied()
                        .min_by_key(|item| self.worn.get(*item).map(|(_, tier)| *tier))
                };
                Some(GuideTool {
                    tradeskill: tradeskill.to_owned(),
                    item: first.or_else(lowest)?.to_owned(),
                    indexes: items
                        .iter()
                        .filter_map(|item| Some(self.kits.item(item)?.item_index))
                        .collect(),
                })
            })
            .collect()
    }

    /// The recipe a player would pick to make `item`.
    pub(crate) fn recipe_for(&self, item: &str) -> Option<String> {
        self.recipes
            .iter()
            .filter(|recipe| recipe.item.eq_ignore_ascii_case(item))
            .min_by_key(|recipe| (!self.makeable(recipe), self.craft_order(recipe)))
            .map(|recipe| recipe.id.clone())
    }

    /// The guide entry of gatherable `id`, with its objects.
    fn gatherable(
        &self,
        id: &str,
        points: &HashMap<u32, Vec<GatherPoint>>,
    ) -> Option<GuideGatherable> {
        let crc = lowercase_crc32(id);
        let gatherable = self.gatherables.get(crc)?;
        let mut seen = HashSet::new();
        let mut objects: Vec<GuideObject> = Vec::new();
        for object in self.object_gatherables.get(&crc).into_iter().flatten() {
            if seen.insert(place_cell(object.place)) {
                objects.push(guide_object(object));
            }
        }
        for point in points.get(&crc).into_iter().flatten() {
            if !seen.insert(place_cell(point.place)) {
                continue;
            }
            let own = object_of_point(&self.objects_at, point.place);
            objects.push(GuideObject {
                id: point.plant.or(own.id),
                ..own
            });
        }
        let rule = self.rules.of(crc);
        Some(GuideGatherable {
            id: gatherable.id.clone(),
            name: self.names.get(&crc).cloned(),
            tradeskill: gatherable.tradeskill.clone(),
            required_rank: rule.required_rank,
            tool: gatherable.tool_tradeskill().map(str::to_owned),
            gather_ms: gatherable.gather_ms,
            needs: rule.required_item,
            strike: self.struck.contains_key(&gatherable.id.to_lowercase()),
            objects,
        })
    }

    /// The items, recipes and gatherables that the sources in `named` and the items in `wanted`
    /// lead to, each list by id.
    pub(crate) fn closure<'s>(
        &self,
        named: impl IntoIterator<Item = &'s GuideSource>,
        wanted: impl IntoIterator<Item = &'s str>,
    ) -> (Vec<GuideItem>, Vec<GuideRecipe>, Vec<GuideGatherable>) {
        let mut open: Vec<String> = wanted.into_iter().map(str::to_owned).collect();
        let mut items: BTreeMap<String, GuideItem> = BTreeMap::new();
        let mut recipes: BTreeMap<String, GuideRecipe> = BTreeMap::new();
        let mut gatherables: BTreeSet<String> = BTreeSet::new();
        for source in named {
            self.follow(source, &mut recipes, &mut gatherables, &mut open);
        }
        while let Some(item) = open.pop() {
            let key = item.to_lowercase();
            if items.contains_key(&key) {
                continue;
            }
            let sources = self.of_item(&item);
            for source in &sources {
                self.follow(source, &mut recipes, &mut gatherables, &mut open);
            }
            let index = self.kits.item(&item).map(|kit| kit.item_index);
            items.insert(
                key,
                GuideItem {
                    id: item,
                    index,
                    sources,
                },
            );
        }
        let gatherables = self.with_objects(gatherables.iter().map(String::as_str), spread);
        (
            items.into_values().collect(),
            recipes.into_values().collect(),
            gatherables,
        )
    }

    /// The loot containers of the level within [`CHEST_REACH_M`] of one of `places`.
    pub(crate) fn containers_near(&self, places: &[[f32; 2]]) -> Vec<GuideGatherable> {
        let mut near: HashMap<[i64; 2], Vec<[f32; 2]>> = HashMap::new();
        for place in places {
            near.entry(square_of(*place, CHEST_REACH_M))
                .or_default()
                .push(*place);
        }
        let in_reach = |at: [f32; 2]| {
            let [east, north] = square_of(at, CHEST_REACH_M);
            (east - 1..=east + 1)
                .flat_map(|east| (north - 1..=north + 1).map(move |north| [east, north]))
                .filter_map(|square| near.get(&square))
                .flatten()
                .any(|place| (place[0] - at[0]).hypot(place[1] - at[1]) <= CHEST_REACH_M)
        };
        self.containers(
            |_| true,
            |object| in_reach([object.place[0], object.place[1]]),
        )
    }

    /// The large chests of the elite areas of the level.
    pub(crate) fn elite_chests(&self) -> Vec<GuideGatherable> {
        let elite = |id: &str| {
            id.get(..ELITE_CHEST_ID_START.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(ELITE_CHEST_ID_START))
        };
        self.containers(elite, |_| true)
    }

    /// The loot containers of the level whose id `wanted` takes, each with those of its objects
    /// that `keep` takes, sorted by id.
    fn containers(
        &self,
        wanted: impl Fn(&str) -> bool,
        keep: impl Fn(&GuideObject) -> bool,
    ) -> Vec<GuideGatherable> {
        let ids: Vec<&str> = self
            .placed
            .keys()
            .filter_map(|crc| self.gatherables.get(*crc))
            .filter(|gatherable| gatherable.loot_container)
            .map(|gatherable| gatherable.id.as_str())
            .filter(|id| wanted(id))
            .collect();
        let mut containers = self.with_objects(ids, |objects| {
            objects.into_iter().filter(|object| keep(object)).collect()
        });
        containers.retain(|container| !container.objects.is_empty());
        containers.sort_by(|left, right| left.id.cmp(&right.id));
        containers
    }

    /// The guide entries of the gatherables `ids`, each with those of its objects that `keep`
    /// leaves.
    fn with_objects<'s>(
        &self,
        ids: impl IntoIterator<Item = &'s str>,
        keep: impl Fn(Vec<GuideObject>) -> Vec<GuideObject>,
    ) -> Vec<GuideGatherable> {
        let ids: Vec<&str> = ids.into_iter().collect();
        let wanted: HashSet<u32> = ids.iter().map(|id| lowercase_crc32(id)).collect();
        let mut points: HashMap<u32, Vec<GatherPoint>> = HashMap::new();
        for point in &self.level.gather_points {
            if wanted.contains(&point.gatherable) {
                points.entry(point.gatherable).or_default().push(*point);
            }
        }
        ids.into_iter()
            .filter_map(|id| self.gatherable(id, &points))
            .map(|entry| GuideGatherable {
                objects: keep(entry.objects),
                ..entry
            })
            .collect()
    }

    /// Notes what `source` names: its recipe with the first item of each ingredient, or its
    /// gatherable with the item a gather of it asks for.
    fn follow(
        &self,
        source: &GuideSource,
        recipes: &mut BTreeMap<String, GuideRecipe>,
        gatherables: &mut BTreeSet<String>,
        open: &mut Vec<String>,
    ) {
        match source {
            GuideSource::Gather { gatherable, .. } | GuideSource::Skin { gatherable, .. } => {
                if gatherables.insert(gatherable.clone()) {
                    let needed = self.rules.of(lowercase_crc32(gatherable)).required_item;
                    open.extend(needed.map(|(item, _)| item));
                }
            }
            GuideSource::Craft { recipe } => {
                let key = recipe.to_lowercase();
                if !recipes.contains_key(&key)
                    && let Some(entry) = self.recipe(recipe)
                {
                    open.extend(
                        entry
                            .ingredients
                            .iter()
                            .filter_map(|ingredient| ingredient.items.first().cloned()),
                    );
                    recipes.insert(key, entry);
                }
            }
            GuideSource::Kill { .. }
            | GuideSource::Use { .. }
            | GuideSource::Service { .. }
            | GuideSource::Station { .. }
            | GuideSource::Buy { .. }
            | GuideSource::Chest
            | GuideSource::Play { .. }
            | GuideSource::Lore { .. }
            | GuideSource::Camp => {}
        }
    }
}

/// The guide entry of level object `object`.
fn guide_object(object: &LevelObject) -> GuideObject {
    GuideObject {
        place: object.place,
        id: object.id,
        tags: object.tags.clone(),
    }
}

/// The object at the point `place` of the level's metadata, one of `objects_at`. Two objects on
/// one place: which of them the point means is Unknown, and the entry has the place alone.
fn object_of_point(
    objects_at: &HashMap<[i64; 3], Vec<&LevelObject>>,
    place: [f32; 3],
) -> GuideObject {
    let own = match objects_at.get(&place_cell(place)).map(Vec::as_slice) {
        Some([only]) => guide_object(only),
        _ => GuideObject::default(),
    };
    GuideObject { place, ..own }
}

/// `objects`, or [`CELL_OBJECTS`] of each square of [`CELL_M`] when there are more than
/// [`MAX_ALL_OBJECTS`].
fn spread(objects: Vec<GuideObject>) -> Vec<GuideObject> {
    if objects.len() <= MAX_ALL_OBJECTS {
        return objects;
    }
    let mut taken: HashMap<[i64; 2], usize> = HashMap::new();
    objects
        .into_iter()
        .filter(|object| {
            let square = square_of([object.place[0], object.place[1]], CELL_M);
            let count = taken.entry(square).or_default();
            *count += 1;
            *count <= CELL_OBJECTS
        })
        .collect()
}

/// The square of side `side_m` that holds `place`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "world coordinates in squares"
)]
fn square_of(place: [f32; 2], side_m: f32) -> [i64; 2] {
    place.map(|metres| (metres / side_m).floor() as i64)
}

/// The achievement ids of a condition (`A && !(B || C)`), without those behind a `!`.
fn achievement_names(expression: &str) -> Vec<&str> {
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    expression
        .split(|c: char| !(is_name(c) || c == '!'))
        .filter(|name| !name.is_empty() && !name.starts_with('!'))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_expression_gives_its_plain_names() {
        assert_eq!(
            achievement_names("Quest_A && !Quest_B || (Quest_C)"),
            ["Quest_A", "Quest_C"]
        );
        assert!(achievement_names("").is_empty());
    }

    #[test]
    fn many_objects_are_spread_and_few_are_kept() {
        let row = |count: u16| -> Vec<GuideObject> {
            (0..count)
                .map(|step| GuideObject {
                    place: [f32::from(step), 0.0, 0.0],
                    ..GuideObject::default()
                })
                .collect()
        };
        assert_eq!(spread(row(300)).len(), 300);
        // 512 m of one object each metre: two squares.
        assert_eq!(spread(row(512)).len(), 2 * CELL_OBJECTS);
    }
}
