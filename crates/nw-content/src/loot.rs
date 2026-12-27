// SPDX-License-Identifier: AGPL-3.0-or-later
//! Loot tables and their rolls (gather note 2026-09-18, admin studio spec section 6.2, loot note
//! 2026-09-18), for gathering, mob kills and the studio's drop simulator.
//!
//! A loot table `T` is three rows: `T` (the entries, `AND` or `OR`, the conditions), `T_Qty`
//! (each entry's quantity, `a` or `a-b`) and `T_Probs` (each entry's threshold, with `MaxRoll`).
//! An `AND` table rolls each entry and drops it when the roll reaches its threshold; an `OR`
//! table rolls once and drops the entry with the highest threshold the roll reaches. An entry
//! `[LTID]X` rolls table `X` quantity times; an entry `[LBID]X` drops quantity items of loot
//! bucket `X`, each picked with equal chance among the bucket items whose tags hold (the bucket
//! odds columns are not read: Unknown).
//!
//! `Conditions` is a comma list. A level name makes the table roll that level instead of a
//! random number: `EnemyLevel` the killed mob's, `MinContLevel` the content level, `Level` the
//! player's, `PvP_XP` the player's PvP rank (Inferred: the 14 tables of the PvP reward track that
//! name it have thresholds 0 to 200, the ranks of `PvPRankData`, where a rank alone takes
//! thousands of points; 12 of them end in `_Rank`), `MinPOIContLevel` the point of interest's (nwdb.info shows them as "Enemy Level",
//! `{!clvl}`, `{!plvl}` and "POI Level", one above the data: `MinContLevel:0-18` is
//! `{!clvl}1-19`, `Level:64` is `{!plvl}65+`, the threshold 0 of an `EnemyLevel` table is
//! "Enemy Level 1+"; so levels are compared 0-based, see [`loot_level`]). `GlobalMod` is held
//! by every roll; a roll of a lucky player adds its luck by the table's `RollBonusSetting`
//! ([`LootTables::roll_with_luck`]). `[LIM]X` names loot limit `X`: the table rolls only while the
//! player's count of `X` is below its limit, and a table with `TriggerLimitOnVisit` counts a
//! visit on `X` each time it rolls (Inferred, see [`crate::loot_limits`]; 38 tables of build
//! 25810808). Any other name is a tag the roll must hold (Inferred: the
//! creature tables `CreatureLootCommon` and `CreatureLootElite` have `Common` and `Elite`, mob
//! `LootTags`). A roll holds a tag when the mob has it or a table on the roll path has that id
//! (7,517 bucket tags of build 25810808 name a loot table).
//!
//! A bucket item's `Tags` are a comma list of plain tags and level ranges `Key:a-b` (from `a` to
//! `b`) or `Key:a` (`a` and up, nwdb `{!plvl}65+` for `Level:64`); a key that is not a level
//! name never holds (Unknown: `HWMLoot*`, `DawnLevel`). An item without tags always drops; with
//! `MatchOne` one tag that holds is enough, else every tag must hold (nwdb.info `bmo`).
//!
//! A salvage ([`LootTables::roll_salvage`]) rolls the item's `RepairRecipe` table with the
//! salvaged item's values as its levels: `SalvageItemTier` the item's `Tier`,
//! `SalvageItemRarity` its rarity and `SalvageItemGearScore` its gear score
//! (`javelindata_loottables_salvage`: `MasterSalvageArmorLarge` picks its tier table, which picks
//! its rarity table; nwdb.info shows them as `{!sit}`, `{!sir}` and `{!sigs}`). Their thresholds
//! are the values themselves (tiers 1 to 5, rarities 0 to 4, gear scores 500 and 600).

use std::collections::{BTreeMap, HashMap};

use nw_formats::objectstream::lowercase_crc32;

use crate::Tables;

/// The suffixes of a table's quantity and threshold rows.
const QUANTITY_SUFFIX: &str = "_Qty";
const THRESHOLD_SUFFIX: &str = "_Probs";

/// The key of a loot table or bucket id: ids match in any case (Observed, retail datasheets of
/// build 25810808: the cattail gatherables name `CatTailSmall`, their loot table is
/// `CattailSmall`, and retail cattails drop bulrush).
fn id_key(id: &str) -> String {
    id.to_ascii_lowercase()
}
/// An entry that rolls another loot table (and an item reward of a game event that rolls one).
pub const TABLE_PREFIX: &str = "[LTID]";
/// An entry that drops items of a loot bucket.
const BUCKET_PREFIX: &str = "[LBID]";
/// The quantity and level range separator (`1-2`).
const RANGE_SEPARATOR: char = '-';
/// Separates a level tag's key from its range (`MinContLevel:0-18`).
const KEY_SEPARATOR: char = ':';
/// Separates the names of a `Conditions`, `Tags` or `LootTags` cell.
const LIST_SEPARATOR: char = ',';
/// The `AndOr` value of a table that drops every entry its roll reaches.
const AND: &str = "AND";
/// The condition of a table whose roll gets a global loot bonus (Inferred from its name; the
/// creature master table has it). Every roll holds it; the luck comes by the table's
/// `RollBonusSetting` ([`LootTables::roll_with_luck`]).
const GLOBAL_MOD: &str = "GlobalMod";
/// The prefix of a condition that names a loot limit.
const LIMIT_PREFIX: &str = "[LIM]";
/// The `TriggerLimitOnVisit` values that count a visit (the build has `TRUE` and `1`).
const TRIGGER_VALUES: [&str; 2] = ["TRUE", "1"];
/// The level names of conditions and bucket tags.
const ENEMY_LEVEL: &str = "EnemyLevel";
const CONTENT_LEVEL: &str = "MinContLevel";
const PLAYER_LEVEL: &str = "Level";
const POI_LEVEL: &str = "MinPOIContLevel";
const PVP_RANK_LEVEL: &str = "PvP_XP";
/// The salvaged item's values of a salvage roll.
const SALVAGE_TIER: &str = "SalvageItemTier";
const SALVAGE_RARITY: &str = "SalvageItemRarity";
const SALVAGE_GEAR_SCORE: &str = "SalvageItemGearScore";
/// The luck of a roll that takes none.
const NO_LUCK: u32 = 0;
/// How deep `[LTID]` entries may nest (retail tables nest 3 deep).
const MAX_DEPTH: u8 = 8;
/// Most table rolls and bucket picks of one roll: a design table that rolls itself with a large
/// quantity would otherwise run for ever (quantity to the power of [`MAX_DEPTH`]).
pub const MAX_ROLL_STEPS: u32 = 10_000;
/// The `RowPlaceholders` value of the bucket sheet row that names each column's bucket (and holds
/// its first item).
const BUCKET_NAMES_ROW: &str = "FIRSTROW";

/// The item cell that rolls table `table`.
fn table_cell(table: &str) -> String {
    format!("{TABLE_PREFIX}{table}")
}

/// The loot value of a shown level (a mob's `Level`, 1 and up): the data compares levels from 0
/// (module notes).
pub const fn loot_level(level: u32) -> u32 {
    level.saturating_sub(1)
}

/// What a loot roll reads: the loot values of the levels (0-based, see [`loot_level`]; `None`
/// for a level not known here, whose conditions never hold) and the loot tags of the mob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LootContext<'a> {
    /// The killed or skinned mob's level (`EnemyLevel`).
    pub enemy: Option<u32>,
    /// The content level (`MinContLevel`).
    pub content: Option<u32>,
    /// The player's level (`Level`): its `ExperienceData.LootTagValue`.
    pub player: Option<u32>,
    /// The point of interest's level (`MinPOIContLevel`).
    pub poi: Option<u32>,
    /// The player's PvP rank (`PvP_XP`).
    pub pvp_rank: Option<u32>,
    /// The mob's loot tags (`LootTags`); none for a gather.
    pub tags: &'a [String],
    /// The lowercase ids of the player's loot limits at their limit: their `[LIM]` tables do
    /// not roll.
    pub reached_limits: &'a [String],
}

/// The salvaged item's values that a salvage roll reads as its levels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SalvageLevels {
    /// Its `Tier` (`SalvageItemTier`).
    pub tier: u32,
    /// Its rarity (`SalvageItemRarity`): 0 common to 4 legendary.
    pub rarity: u32,
    /// Its gear score (`SalvageItemGearScore`).
    pub gear_score: u32,
}

/// What a dropped item's gear score and perks roll from (run-15 items2 study): the
/// `GearScoreRange{n}` and `PerkOverrides{n}` of the entry that dropped it (or of the entry of
/// an outer table or bucket on its path), and the `GSBonus` and `UseLevelGS` of its table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DropGearScore {
    /// The entry's gear score range (`a-b` or `a`).
    pub range: Option<(u32, u32)>,
    /// `GSBonus`: added to the rolled gear score (retail cells -15 to 10).
    pub bonus: i32,
    /// `UseLevelGS`: the range is the player level's `GSLimitT{tier}`.
    pub use_level: bool,
    /// `PerkOverrides{n}`: the perks the item gets (a comma list).
    pub perks: Vec<String>,
}

/// What one roll drops, and the loot limits its tables count a visit on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LootRoll {
    /// The items, merged by item.
    pub items: Vec<(String, u32)>,
    /// What each dropped item's gear score and perks roll from, by item id (the first entry
    /// that dropped it).
    pub gear_scores: BTreeMap<String, DropGearScore>,
    /// The ids of the limits of the `TriggerLimitOnVisit` tables it rolled, once per roll of
    /// each such table.
    pub limit_visits: Vec<String>,
}

/// Which level a condition or a bucket tag reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LevelKind {
    Enemy,
    Content,
    Player,
    Poi,
    PvpRank,
    SalvageTier,
    SalvageRarity,
    SalvageGearScore,
}

impl LevelKind {
    /// The level that `name` names, in any case.
    fn of(name: &str) -> Option<Self> {
        [
            (ENEMY_LEVEL, Self::Enemy),
            (CONTENT_LEVEL, Self::Content),
            (PLAYER_LEVEL, Self::Player),
            (POI_LEVEL, Self::Poi),
            (PVP_RANK_LEVEL, Self::PvpRank),
            (SALVAGE_TIER, Self::SalvageTier),
            (SALVAGE_RARITY, Self::SalvageRarity),
            (SALVAGE_GEAR_SCORE, Self::SalvageGearScore),
        ]
        .into_iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(name))
        .map(|(_, kind)| kind)
    }
}

impl LootContext<'_> {
    /// The level `kind` of this context and of the salvaged item's values `salvage` (`None`
    /// outside a salvage).
    fn level(&self, kind: LevelKind, salvage: Option<SalvageLevels>) -> Option<u32> {
        match kind {
            LevelKind::Enemy => self.enemy,
            LevelKind::Content => self.content,
            LevelKind::Player => self.player,
            LevelKind::Poi => self.poi,
            LevelKind::PvpRank => self.pvp_rank,
            LevelKind::SalvageTier => salvage.map(|item| item.tier),
            LevelKind::SalvageRarity => salvage.map(|item| item.rarity),
            LevelKind::SalvageGearScore => salvage.map(|item| item.gear_score),
        }
    }
}

/// One entry of a loot table: its item, table or bucket, quantity and threshold.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LootEntry {
    item: String,
    quantity: (u32, u32),
    threshold: u32,
    /// Its `GearScoreRange{n}`.
    gear_score: Option<(u32, u32)>,
    /// Its `PerkOverrides{n}`.
    perks: Vec<String>,
}

/// What a table rolls on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Roll {
    /// A random roll below this.
    Random(u32),
    /// A level.
    Level(LevelKind),
}

/// One loot table.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LootTable {
    and: bool,
    roll: Roll,
    /// The tags the roll must hold, lowercase.
    required: Vec<String>,
    /// The loot limit of its `[LIM]` condition, lowercase.
    limit: Option<String>,
    /// Whether each roll of it counts a visit on its limit (`TriggerLimitOnVisit`).
    counts_visit: bool,
    entries: Vec<LootEntry>,
    /// Its `RollBonusSetting`: how a roll bonus that one of its conditions names changes its
    /// random roll ([`LootTables::roll_with_bonuses`]); `None` takes no bonus.
    bonus_setting: Option<RollBonusSetting>,
    /// `GSBonus`.
    gs_bonus: i32,
    /// `UseLevelGS`.
    use_level_gs: bool,
}

/// A `RollBonusSetting` cell (`javelindata_loottables_fishing`: every fishing table has one): how
/// a roll bonus is applied to a table's random roll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RollBonusSetting {
    /// `AddToRoll`: the bonus is added; the sum may pass `MaxRoll` (`FishingLoot`'s diverted entry
    /// has threshold 100001 over `MaxRoll` 100000: only a bonus reaches it).
    AddToRoll,
    /// `ClampMax`: the bonus is added and the sum is held at `MaxRoll`.
    ClampMax,
}

impl RollBonusSetting {
    /// The setting a cell names (any case); `None` for another text.
    pub fn of(cell: &str) -> Option<Self> {
        [(ADD_TO_ROLL, Self::AddToRoll), (CLAMP_MAX, Self::ClampMax)]
            .into_iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(cell.trim()))
            .map(|(_, setting)| setting)
    }

    /// The roll `rolled` of a table of `MaxRoll` `max` with `bonus` added.
    pub const fn apply(self, rolled: u32, bonus: u32, max: u32) -> u32 {
        let sum = rolled.saturating_add(bonus);
        match self {
            Self::AddToRoll => sum,
            Self::ClampMax => {
                if sum > max {
                    max
                } else {
                    sum
                }
            }
        }
    }
}

/// The `RollBonusSetting` names.
const ADD_TO_ROLL: &str = "AddToRoll";
const CLAMP_MAX: &str = "ClampMax";

/// One roll bonus of a roll: the condition that names it (`FishRarity`, `FishSize`,
/// `LootTableDiverted`) and its value on the tables' `MaxRoll` scale. A table whose conditions
/// name it takes it; the name is held as a tag of the roll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RollBonus<'a> {
    /// The condition name.
    pub name: &'a str,
    /// The bonus.
    pub value: u32,
}

/// One row of `javelindata_loottables`: a table, or its quantity or threshold row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LootRow {
    /// `LootTableID`.
    pub id: String,
    /// `AND-OR`.
    pub and_or: Option<String>,
    /// `Conditions`.
    pub conditions: Option<String>,
    /// `MaxRoll`.
    pub max_roll: Option<i64>,
    /// `TriggerLimitOnVisit` is `TRUE` or `1`.
    pub trigger_limit_on_visit: bool,
    /// The `Item` cells by column number.
    pub cells: BTreeMap<u32, String>,
    /// The `GearScoreRange` cells by column number.
    pub gear_score_ranges: BTreeMap<u32, String>,
    /// The `PerkOverrides` cells by column number.
    pub perk_overrides: BTreeMap<u32, String>,
    /// `GSBonus`.
    pub gs_bonus: Option<i64>,
    /// `UseLevelGS` is `TRUE` or `1`.
    pub use_level_gs: bool,
}

/// One item of a loot bucket.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BucketItem {
    /// The bucket name (`LootBucketN` of the sheet's first row).
    pub bucket: String,
    /// `ItemN`.
    pub item: String,
    /// `QuantityN`: `a` or `a-b`.
    pub quantity: Option<String>,
    /// `TagsN`.
    pub tags: Option<String>,
    /// `MatchOneN`.
    pub match_one: bool,
}

/// What [`LootTables`] are built from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LootSource {
    /// The loot table rows.
    pub rows: Vec<LootRow>,
    /// The bucket items.
    pub bucket_items: Vec<BucketItem>,
}

impl LootSource {
    /// The loot rows and bucket items of `tables`.
    pub fn from_tables(tables: &Tables) -> Self {
        let rows = tables
            .loot_tables_data
            .iter()
            .flat_map(|table| &table.rows)
            .map(|row| LootRow {
                id: row.loot_table_id.clone(),
                and_or: row.and_or.clone(),
                conditions: row.conditions.clone(),
                max_roll: row.max_roll,
                trigger_limit_on_visit: counts_visits(row.trigger_limit_on_visit.as_deref()),
                cells: row.item.clone(),
                gear_score_ranges: row.gear_score_range.clone(),
                perk_overrides: row.perk_overrides.clone(),
                gs_bonus: row.gs_bonus,
                use_level_gs: counts_visits(row.use_level_gs.as_deref()),
            })
            .collect();
        // Each bucket sheet names its columns' buckets in its own first row, which also holds
        // each bucket's first item (retail `javelindata_lootbuckets`: 501 of its 524 buckets have
        // an item in that row; `NonFishCommon` has only that one).
        let mut bucket_items = Vec::new();
        for table in &tables.loot_bucket_data {
            let names: BTreeMap<u32, &str> = table
                .rows
                .iter()
                .filter(|row| row.row_placeholders == BUCKET_NAMES_ROW)
                .flat_map(|row| &row.loot_bucket)
                .map(|(column, name)| (*column, name.as_str()))
                .collect();
            for row in &table.rows {
                for (column, item) in &row.item {
                    if let Some(bucket) = names.get(column) {
                        bucket_items.push(BucketItem {
                            bucket: (*bucket).to_owned(),
                            item: item.clone(),
                            quantity: row.quantity.get(column).cloned(),
                            tags: row.tags.get(column).cloned(),
                            match_one: row.match_one.get(column).copied().unwrap_or_default(),
                        });
                    }
                }
            }
        }
        Self { rows, bucket_items }
    }
}

/// A quantity `a` or `a-b`; `None` for another text.
fn quantity(text: &str) -> Option<(u32, u32)> {
    match text.split_once(RANGE_SEPARATOR) {
        Some((low, high)) => Some((low.trim().parse().ok()?, high.trim().parse().ok()?)),
        None => text.trim().parse().ok().map(|count| (count, count)),
    }
}

/// Whether a `TriggerLimitOnVisit` cell counts visits.
fn counts_visits(cell: Option<&str>) -> bool {
    cell.is_some_and(|value| {
        TRIGGER_VALUES
            .iter()
            .any(|truth| truth.eq_ignore_ascii_case(value.trim()))
    })
}

/// The names of a comma list cell, trimmed, without empty ones.
fn names(cell: Option<&str>) -> impl Iterator<Item = &str> {
    cell.unwrap_or_default()
        .split(LIST_SEPARATOR)
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

/// One tag of a bucket item.
#[derive(Debug, Clone, PartialEq, Eq)]
enum BucketTag {
    /// A level from the first to the second (no end: and up).
    Level(LevelKind, u32, Option<u32>),
    /// A tag the roll must hold, lowercase.
    Plain(String),
    /// A key this server does not know, or a range it cannot read: it never holds.
    Never,
}

impl BucketTag {
    fn of(text: &str) -> Self {
        let Some((key, range)) = text.split_once(KEY_SEPARATOR) else {
            return Self::Plain(text.to_lowercase());
        };
        let Some(kind) = LevelKind::of(key.trim()) else {
            return Self::Never;
        };
        let bounds = match range.split_once(RANGE_SEPARATOR) {
            Some((low, high)) => low
                .trim()
                .parse()
                .ok()
                .zip(high.trim().parse().ok())
                .map(|(low, high)| (low, Some(high))),
            None => range.trim().parse().ok().map(|low| (low, None)),
        };
        bounds.map_or(Self::Never, |(low, high)| Self::Level(kind, low, high))
    }
}

/// One item of a bucket: its quantity range and its tags.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BucketEntry {
    item: String,
    quantity: (u32, u32),
    tags: Vec<BucketTag>,
    match_one: bool,
}

/// What a roll holds while it walks: the context and the ids of the tables on its path.
struct Holds<'a, 'b> {
    context: LootContext<'a>,
    salvage: Option<SalvageLevels>,
    /// The roll bonuses: their names are held tags.
    bonuses: &'b [RollBonus<'b>],
    path: &'b [String],
}

impl Holds<'_, '_> {
    /// Whether the roll holds `tag` (lowercase).
    fn tag(&self, tag: &str) -> bool {
        self.context
            .tags
            .iter()
            .any(|own| own.eq_ignore_ascii_case(tag))
            || self.path.iter().any(|table| table == tag)
            || self
                .bonuses
                .iter()
                .any(|bonus| bonus.name.eq_ignore_ascii_case(tag))
    }

    fn bucket_tag(&self, tag: &BucketTag) -> bool {
        match tag {
            BucketTag::Level(kind, low, high) => self
                .context
                .level(*kind, self.salvage)
                .is_some_and(|level| level >= *low && high.is_none_or(|high| level <= high)),
            BucketTag::Plain(tag) => self.tag(tag),
            BucketTag::Never => false,
        }
    }

    /// Whether bucket item `entry` may drop.
    fn bucket_entry(&self, entry: &BucketEntry) -> bool {
        if entry.tags.is_empty() {
            true
        } else if entry.match_one {
            entry.tags.iter().any(|tag| self.bucket_tag(tag))
        } else {
            entry.tags.iter().all(|tag| self.bucket_tag(tag))
        }
    }
}

/// Every loot table and bucket, by id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LootTables {
    tables: HashMap<String, LootTable>,
    buckets: HashMap<String, Vec<BucketEntry>>,
}

impl LootTables {
    /// The loot tables and buckets of `tables`.
    pub fn from_tables(tables: &Tables) -> Self {
        Self::build(LootSource::from_tables(tables)).with_roll_bonus_settings(
            tables
                .loot_tables_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| {
                    let setting = RollBonusSetting::of(row.roll_bonus_setting.as_deref()?)?;
                    Some((row.loot_table_id.clone(), setting))
                }),
        )
    }

    /// These tables with the `RollBonusSetting` of each table of `settings` (table id,
    /// setting); an id that is no table here is left out.
    #[must_use]
    pub fn with_roll_bonus_settings(
        mut self,
        settings: impl IntoIterator<Item = (String, RollBonusSetting)>,
    ) -> Self {
        for (id, setting) in settings {
            if let Some(table) = self.tables.get_mut(&id_key(&id)) {
                table.bonus_setting = Some(setting);
            }
        }
        self
    }

    /// The loot tables and buckets of `source`.
    pub fn build(source: LootSource) -> Self {
        let rows: HashMap<String, &LootRow> = source
            .rows
            .iter()
            .map(|row| (id_key(&row.id), row))
            .collect();
        let quantity_suffix = id_key(QUANTITY_SUFFIX);
        let threshold_suffix = id_key(THRESHOLD_SUFFIX);
        let tables = rows
            .iter()
            .filter(|(id, _)| !id.ends_with(&quantity_suffix) && !id.ends_with(&threshold_suffix))
            .map(|(id, row)| {
                let quantities = rows.get(&format!("{id}{quantity_suffix}"));
                let thresholds = rows.get(&format!("{id}{threshold_suffix}"));
                let cell = |row: Option<&&LootRow>, index: &u32| row?.cells.get(index).cloned();
                let entries = row
                    .cells
                    .iter()
                    .map(|(index, item)| LootEntry {
                        item: item.clone(),
                        quantity: cell(quantities, index)
                            .and_then(|text| quantity(&text))
                            .unwrap_or((1, 1)),
                        threshold: cell(thresholds, index)
                            .and_then(|text| text.trim().parse().ok())
                            .unwrap_or(0),
                        gear_score: row
                            .gear_score_ranges
                            .get(index)
                            .and_then(|text| quantity(text)),
                        perks: names(row.perk_overrides.get(index).map(String::as_str))
                            .map(str::to_owned)
                            .collect(),
                    })
                    .collect();
                let max_roll = thresholds
                    .and_then(|row| row.max_roll)
                    .and_then(|roll| u32::try_from(roll).ok())
                    .unwrap_or(1);
                let mut roll = Roll::Random(max_roll);
                let mut required = Vec::new();
                let mut limit = None;
                for name in names(row.conditions.as_deref()) {
                    if let Some(id) = name.strip_prefix(LIMIT_PREFIX) {
                        // No retail table names two limits.
                        limit = Some(id.trim().to_lowercase());
                        continue;
                    }
                    match LevelKind::of(name) {
                        // The first level name gives the roll (no retail table has two).
                        Some(kind) if roll == Roll::Random(max_roll) => roll = Roll::Level(kind),
                        Some(_) => {}
                        None if name.eq_ignore_ascii_case(GLOBAL_MOD) => {}
                        None => required.push(name.to_lowercase()),
                    }
                }
                (
                    id.clone(),
                    LootTable {
                        and: row.and_or.as_deref() == Some(AND),
                        roll,
                        required,
                        counts_visit: row.trigger_limit_on_visit && limit.is_some(),
                        limit,
                        entries,
                        bonus_setting: None,
                        gs_bonus: row
                            .gs_bonus
                            .and_then(|bonus| i32::try_from(bonus).ok())
                            .unwrap_or_default(),
                        use_level_gs: row.use_level_gs,
                    },
                )
            })
            .collect();
        let mut buckets: HashMap<String, Vec<BucketEntry>> = HashMap::new();
        for item in source.bucket_items {
            let entry = BucketEntry {
                quantity: item
                    .quantity
                    .as_deref()
                    .and_then(quantity)
                    .unwrap_or((1, 1)),
                tags: names(item.tags.as_deref()).map(BucketTag::of).collect(),
                match_one: item.match_one,
                item: item.item,
            };
            buckets.entry(id_key(&item.bucket)).or_default().push(entry);
        }
        Self { tables, buckets }
    }

    /// Whether table `id` exists.
    pub fn contains(&self, id: &str) -> bool {
        self.tables.contains_key(&id_key(id))
    }

    /// Whether a table or a bucket names item `item` (any case) as a drop.
    pub fn drops_item(&self, item: &str) -> bool {
        self.tables
            .values()
            .flat_map(|table| &table.entries)
            .map(|entry| entry.item.as_str())
            .chain(
                self.buckets
                    .values()
                    .flatten()
                    .map(|entry| entry.item.as_str()),
            )
            .any(|dropped| dropped.eq_ignore_ascii_case(item))
    }

    /// Whether table `table` can drop item `item` (any case): one of its entries, or of a
    /// table or bucket it names, is the item.
    pub fn table_drops(&self, table: &str, item: &str) -> bool {
        self.drops_within(table, item, 0)
    }

    fn drops_within(&self, table: &str, item: &str, depth: u8) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        let Some(rows) = self.tables.get(&id_key(table)) else {
            return false;
        };
        rows.entries.iter().any(|entry| {
            if let Some(inner) = entry.item.strip_prefix(TABLE_PREFIX) {
                self.drops_within(inner, item, depth + 1)
            } else if let Some(bucket) = entry.item.strip_prefix(BUCKET_PREFIX) {
                self.buckets.get(&id_key(bucket)).is_some_and(|entries| {
                    entries
                        .iter()
                        .any(|entry| entry.item.eq_ignore_ascii_case(item))
                })
            } else {
                entry.item.eq_ignore_ascii_case(item)
            }
        })
    }

    /// What loot table `table` drops in `context` and the limit visits it counts, with
    /// `below(n)` a random number below `n`.
    pub fn roll(
        &self,
        table: &str,
        context: LootContext<'_>,
        below: &mut impl FnMut(u32) -> u32,
    ) -> LootRoll {
        self.walk(&table_cell(table), context, None, &[], NO_LUCK, below)
    }

    /// What loot table `table` drops in `context` for a player of luck `luck` (on the tables'
    /// `MaxRoll` scale), with `below(n)` a random number below `n`: every table with a
    /// `RollBonusSetting` adds the luck to its random roll by that setting, unless one of its
    /// conditions names a roll bonus (Inferred, status effect bonuses study 2026-11-11: the
    /// gather tables have no condition and a setting, `TreeTiny`'s `LoggingResources` threshold
    /// 101000 is above its `MaxRoll` 100000, so only a bonus reaches it; `IgnoreBonus` tables and
    /// tables without a setting take none). The `ROL_*` and `GlobalRollMod` status effect columns
    /// give the luck ([`crate::status_effects::RewardMods`]).
    pub fn roll_with_luck(
        &self,
        table: &str,
        context: LootContext<'_>,
        luck: u32,
        below: &mut impl FnMut(u32) -> u32,
    ) -> LootRoll {
        self.walk(&table_cell(table), context, None, &[], luck, below)
    }

    /// What loot table `table` drops in `context` with the roll bonuses `bonuses` (a fishing
    /// catch: `FishRarity`, `FishSize`, `LootTableDiverted`), with `below(n)` a random number
    /// below `n`. A table whose conditions name a bonus takes it by its `RollBonusSetting`, and a
    /// bonus's name is a tag the roll holds.
    pub fn roll_with_bonuses(
        &self,
        table: &str,
        context: LootContext<'_>,
        bonuses: &[RollBonus<'_>],
        below: &mut impl FnMut(u32) -> u32,
    ) -> LootRoll {
        self.walk(&table_cell(table), context, None, bonuses, NO_LUCK, below)
    }

    /// What the salvage of an item with the values `salvage` drops from loot table `table` in
    /// `context`, with `below(n)` a random number below `n`.
    pub fn roll_salvage(
        &self,
        table: &str,
        context: LootContext<'_>,
        salvage: SalvageLevels,
        below: &mut impl FnMut(u32) -> u32,
    ) -> LootRoll {
        self.walk(
            &table_cell(table),
            context,
            Some(salvage),
            &[],
            NO_LUCK,
            below,
        )
    }

    /// What the item cell `cell` drops once in `context`: a roll of its `[LTID]` table, a pick
    /// of its `[LBID]` bucket, or else the item itself.
    pub fn roll_cell(
        &self,
        cell: &str,
        context: LootContext<'_>,
        below: &mut impl FnMut(u32) -> u32,
    ) -> LootRoll {
        self.walk(cell, context, None, &[], NO_LUCK, below)
    }

    fn walk(
        &self,
        cell: &str,
        context: LootContext<'_>,
        salvage: Option<SalvageLevels>,
        bonuses: &[RollBonus<'_>],
        luck: u32,
        below: &mut impl FnMut(u32) -> u32,
    ) -> LootRoll {
        let mut drops: BTreeMap<String, u32> = BTreeMap::new();
        let mut gear_scores = BTreeMap::new();
        let mut walk = Walk {
            hint: DropGearScore::default(),
            gear_scores: &mut gear_scores,
            context,
            salvage,
            bonuses,
            luck,
            below,
            steps: 0,
            path: Vec::new(),
            drops: &mut drops,
            limit_visits: Vec::new(),
        };
        walk.cell(self, cell, 1);
        let limit_visits = walk.limit_visits;
        LootRoll {
            items: drops.into_iter().collect(),
            gear_scores,
            limit_visits,
        }
    }
}

/// One roll as it walks the tables.
struct Walk<'a, 'b, F> {
    context: LootContext<'a>,
    salvage: Option<SalvageLevels>,
    bonuses: &'b [RollBonus<'b>],
    /// The luck every table with a `RollBonusSetting` adds when no condition names a bonus.
    luck: u32,
    below: &'b mut F,
    steps: u32,
    /// The lowercase ids of the tables on the path, outermost first.
    path: Vec<String>,
    drops: &'b mut BTreeMap<String, u32>,
    limit_visits: Vec<String>,
    /// What the items dropped now roll their gear score from: the hint of the entries on the
    /// path.
    hint: DropGearScore,
    gear_scores: &'b mut BTreeMap<String, DropGearScore>,
}

impl<F: FnMut(u32) -> u32> Walk<'_, '_, F> {
    fn table(&mut self, tables: &LootTables, id: &str) {
        let key = id_key(id);
        let Some(table) = tables
            .tables
            .get(&key)
            .filter(|_| self.path.len() < usize::from(MAX_DEPTH) && self.steps < MAX_ROLL_STEPS)
        else {
            return;
        };
        self.steps += 1;
        self.path.push(key);
        let holds = Holds {
            context: self.context,
            salvage: self.salvage,
            bonuses: self.bonuses,
            path: &self.path,
        };
        let below_limit = table
            .limit
            .as_ref()
            .is_none_or(|limit| !self.context.reached_limits.contains(limit));
        if below_limit && table.required.iter().all(|tag| holds.tag(tag)) {
            if let Some(limit) = table.limit.as_ref().filter(|_| table.counts_visit) {
                self.limit_visits.push(limit.clone());
            }
            self.entries(tables, table);
        }
        self.path.pop();
    }

    /// The roll of `table`: `None` when its level is not known.
    fn draw(&mut self, table: &LootTable) -> Option<u32> {
        match table.roll {
            Roll::Random(max) => {
                let rolled = (self.below)(max.max(1));
                let named = table.required.iter().find_map(|tag| {
                    self.bonuses
                        .iter()
                        .find(|bonus| bonus.name.eq_ignore_ascii_case(tag))
                        .map(|bonus| bonus.value)
                });
                let luck = (self.luck > NO_LUCK).then_some(self.luck);
                let bonus = table.bonus_setting.zip(named.or(luck));
                Some(bonus.map_or(rolled, |(setting, bonus)| setting.apply(rolled, bonus, max)))
            }
            Roll::Level(kind) => self.context.level(kind, self.salvage),
        }
    }

    fn entries(&mut self, tables: &LootTables, table: &LootTable) {
        let dropped: Vec<&LootEntry> = if table.and {
            table
                .entries
                .iter()
                .filter(|entry| self.draw(table).is_some_and(|roll| roll >= entry.threshold))
                .collect()
        } else {
            let Some(roll) = self.draw(table) else {
                return;
            };
            let reached = table
                .entries
                .iter()
                .filter(|entry| entry.threshold <= roll)
                .map(|entry| entry.threshold)
                .max();
            let best: Vec<&LootEntry> = table
                .entries
                .iter()
                .filter(|entry| Some(entry.threshold) == reached)
                .collect();
            // Entries with the same threshold share the chance.
            pick(&best, self.below).copied().into_iter().collect()
        };
        for entry in dropped {
            let count = count_of(entry.quantity, self.below);
            let outer = self.hint.clone();
            self.hint = DropGearScore {
                range: entry.gear_score.or(outer.range),
                bonus: if table.gs_bonus == 0 {
                    outer.bonus
                } else {
                    table.gs_bonus
                },
                use_level: table.use_level_gs || outer.use_level,
                perks: if entry.perks.is_empty() {
                    outer.perks.clone()
                } else {
                    entry.perks.clone()
                },
            };
            self.cell(tables, &entry.item, count);
            self.hint = outer;
        }
    }

    /// `count` drops of the item cell `cell`: its item, the rolls of its table or the picks of
    /// its bucket.
    fn cell(&mut self, tables: &LootTables, cell: &str, count: u32) {
        if let Some(inner) = cell.strip_prefix(TABLE_PREFIX) {
            for _ in 0..count {
                if self.steps >= MAX_ROLL_STEPS {
                    break;
                }
                self.table(tables, inner);
            }
        } else if let Some(bucket) = cell.strip_prefix(BUCKET_PREFIX) {
            self.bucket(tables, bucket, count);
        } else {
            self.drop(cell, count);
        }
    }

    /// `count` picks of bucket `bucket` among its items that may drop.
    fn bucket(&mut self, tables: &LootTables, bucket: &str, count: u32) {
        let holds = Holds {
            context: self.context,
            salvage: self.salvage,
            bonuses: self.bonuses,
            path: &self.path,
        };
        let items: Vec<&BucketEntry> = tables
            .buckets
            .get(&id_key(bucket))
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter(|entry| holds.bucket_entry(entry))
            .collect();
        for _ in 0..count {
            if self.steps >= MAX_ROLL_STEPS {
                break;
            }
            self.steps += 1;
            if let Some(entry) = pick(&items, self.below) {
                let amount = count_of(entry.quantity, self.below);
                self.drop(&entry.item, amount);
            }
        }
    }

    fn drop(&mut self, item: &str, count: u32) {
        if count > 0 {
            let total = self.drops.entry(item.to_owned()).or_default();
            *total = total.saturating_add(count);
            self.gear_scores
                .entry(item.to_owned())
                .or_insert_with(|| self.hint.clone());
        }
    }
}

/// The loot value of the player's level for its experience (`ExperienceData`): the
/// `LootTagValue` of the highest level whose `XPToLevel` (the total experience it takes, nwdb.info
/// `xp_total`) the experience reaches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerLootLevels {
    /// (`XPToLevel`, `LootTagValue`), by experience.
    levels: Vec<(u64, u32)>,
}

impl PlayerLootLevels {
    /// The levels of `tables`.
    pub fn from_tables(tables: &Tables) -> Self {
        Self::build(
            tables
                .experience_data
                .iter()
                .flat_map(|table| &table.rows)
                .filter_map(|row| {
                    Some((
                        u64::try_from(row.xp_to_level).ok()?,
                        u32::try_from(row.loot_tag_value).ok()?,
                    ))
                }),
        )
    }

    /// The levels of (`XPToLevel`, `LootTagValue`) pairs.
    pub fn build(levels: impl IntoIterator<Item = (u64, u32)>) -> Self {
        let mut levels: Vec<(u64, u32)> = levels.into_iter().collect();
        levels.sort_unstable();
        Self { levels }
    }

    /// The loot value of the level of a player with `experience` points; `None` without levels.
    pub fn of(&self, experience: u64) -> Option<u32> {
        self.levels
            .iter()
            .take_while(|(total, _)| *total <= experience)
            .last()
            .map(|(_, value)| *value)
    }
}

/// What a killed mob type rolls.
#[derive(Debug, Clone, PartialEq)]
pub struct MobDrop {
    /// `LootTableId`.
    pub table: String,
    /// `LootTags`: the conditions of the tables this mob's loot rolls.
    pub tags: Vec<String>,
    /// `LootDropChance`: the share of kills whose table rolls (0 to 1); `None`: every kill.
    pub chance: Option<f64>,
}

/// One mob type's loot cells.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MobLootRow {
    /// `VitalsID`.
    pub vitals_id: String,
    /// `LootTableId`.
    pub table: Option<String>,
    /// `LootTags`.
    pub tags: Option<String>,
    /// `LootDropChance`.
    pub chance: Option<f64>,
}

/// The drop of every mob type by the CRC-32 of its lowercase `VitalsID`.
///
/// Retail leaves a loot bag at most kills (loot note 2026-09-18, 695 ledgers: own kills of mob
/// types with `CreatureLootMaster` left one for 1,211 of 1,712 at `LootDropChance` 0.1), but the
/// bag holds rolled loot only at the type's `LootDropChance` (Observed, 300 retail ledgers: the
/// loot tracker listed a rolled creature bag for 335 of 3,020 own kills, 11.1 %, where most
/// types have 0.1; the new character's start beach, boars at 0.05 and sailors at 0.1, gave 1 in
/// 25 kills). A type without a chance rolls at every kill. What `CanDropLoot` does is Unknown;
/// it is not read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MobLoot {
    by_crc: HashMap<u32, MobDrop>,
}

impl MobLoot {
    /// The mob drops of `tables`: the mob types of `VitalsBaseData`, then the few of
    /// `VitalsData`.
    pub fn from_tables(tables: &Tables) -> Self {
        let base = tables
            .vitals_base_data
            .iter()
            .flat_map(|table| &table.rows)
            .map(|row| MobLootRow {
                vitals_id: row.vitals_id.clone(),
                table: row.loot_table_id.clone(),
                tags: row.loot_tags.clone(),
                chance: row
                    .loot_drop_chance
                    .as_deref()
                    .and_then(|cell| cell.trim().parse().ok()),
            });
        let other = tables
            .vitals_data
            .iter()
            .flat_map(|table| &table.rows)
            .map(|row| MobLootRow {
                vitals_id: row.vitals_id.clone(),
                table: row.loot_table_id.clone(),
                tags: None,
                // A whole number in this sheet: 1 every kill, 0 none.
                #[allow(clippy::cast_precision_loss, reason = "0 or 1")]
                chance: row.loot_drop_chance.map(|chance| chance as f64),
            });
        Self::build(base.chain(other)).with_variants(
            tables
                .vitals_level_variant_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| (row.vitals_id.as_str(), row.base_vitals_id.as_str())),
        )
    }

    /// These drops with the level variants `variants` (variant vitals id, base vitals id): a
    /// variant drops its base type's loot; a variant id that has a drop of its own keeps it, and
    /// a variant of a base without a drop drops nothing. Observed (data, build 25810808): 7,304
    /// open-world spawns name a variant id only (`Legion_Sagittarii_61` of `Legion_Sagittarii_60`,
    /// `CreatureLootMaster` at 0.1); the sim's kill types take a variant the same way.
    pub fn with_variants<'a>(
        mut self,
        variants: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Self {
        let found: Vec<_> = variants
            .into_iter()
            .filter_map(|(variant, base)| {
                let key = lowercase_crc32(variant);
                if self.by_crc.contains_key(&key) {
                    return None;
                }
                Some((key, self.by_crc.get(&lowercase_crc32(base))?.clone()))
            })
            .collect();
        self.by_crc.extend(found);
        self
    }

    /// The drops of `rows`; a row without a table drops nothing, and the first row of a vitals
    /// id wins.
    pub fn build(rows: impl IntoIterator<Item = MobLootRow>) -> Self {
        let mut by_crc = HashMap::new();
        for row in rows {
            let Some(table) = row.table.filter(|table| !table.trim().is_empty()) else {
                continue;
            };
            let tags = names(row.tags.as_deref()).map(str::to_owned).collect();
            by_crc
                .entry(lowercase_crc32(&row.vitals_id))
                .or_insert(MobDrop {
                    table,
                    tags,
                    chance: row.chance,
                });
        }
        Self { by_crc }
    }

    /// The drop of the mob type whose lowercase id has the CRC-32 `vitals_crc`.
    pub fn of(&self, vitals_crc: u32) -> Option<&MobDrop> {
        self.by_crc.get(&vitals_crc)
    }
}

/// A number from `low` to `high` of `(low, high)`.
fn count_of((low, high): (u32, u32), below: &mut impl FnMut(u32) -> u32) -> u32 {
    low + below(high.saturating_sub(low).saturating_add(1))
}

/// One of `choices` with equal chance; `None` for none.
fn pick<'a, T>(choices: &'a [T], below: &mut impl FnMut(u32) -> u32) -> Option<&'a T> {
    let count = u32::try_from(choices.len()).unwrap_or(u32::MAX);
    if count == 0 {
        return None;
    }
    usize::try_from(below(count))
        .ok()
        .and_then(|index| choices.get(index))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A linear congruential generator for the real-data rolls (Numerical Recipes' constants).
    const LCG_MUL: u32 = 1_664_525;
    const LCG_ADD: u32 = 1_013_904_223;
    const LCG_SHIFT: u32 = 8;

    fn loot(
        id: &str,
        cells: &[(u32, &str)],
        and_or: Option<&str>,
        conditions: Option<&str>,
    ) -> LootRow {
        LootRow {
            id: id.to_owned(),
            and_or: and_or.map(str::to_owned),
            conditions: conditions.map(str::to_owned),
            max_roll: None,
            trigger_limit_on_visit: false,
            cells: cells
                .iter()
                .map(|(index, text)| (*index, (*text).to_owned()))
                .collect(),
            ..LootRow::default()
        }
    }

    fn probs(id: &str, cells: &[(u32, &str)], max_roll: i64) -> LootRow {
        LootRow {
            max_roll: Some(max_roll),
            ..loot(id, cells, None, None)
        }
    }

    /// A table `id` of one always-dropping entry `item` with `conditions`.
    fn single(id: &str, item: &str, and_or: &str, conditions: Option<&str>) -> Vec<LootRow> {
        vec![
            loot(id, &[(1, item)], Some(and_or), conditions),
            loot(&format!("{id}_Qty"), &[(1, "1")], None, None),
            probs(&format!("{id}_Probs"), &[(1, "0")], 100),
        ]
    }

    /// The retail rows of flint and of a boar's skin (javelindata_loottables, build 25810808),
    /// with the bait table left out.
    fn retail_rows() -> Vec<LootRow> {
        vec![
            loot(
                "SingleStone",
                &[(1, "FlintT1"), (2, "[LTID]BaitDayNight")],
                Some("AND"),
                None,
            ),
            loot("SingleStone_Qty", &[(1, "1"), (2, "1")], None, None),
            probs("SingleStone_Probs", &[(1, "0"), (2, "87500")], 100_000),
            loot(
                "BoarSkinning",
                &[(1, "[LTID]SkinningSmall"), (2, "[LTID]BoarMeats")],
                Some("AND"),
                None,
            ),
            loot("BoarSkinning_Qty", &[(1, "7"), (2, "1")], None, None),
            probs("BoarSkinning_Probs", &[(1, "0"), (2, "0")], 100_000),
            loot(
                "SkinningSmall",
                &[(1, "RawhideT1"), (2, "RawhideT1"), (3, "RawhideT4")],
                Some("OR"),
                Some("EnemyLevel"),
            ),
            loot(
                "SkinningSmall_Qty",
                &[(1, "1-2"), (2, "1-2"), (3, "1-2")],
                None,
                None,
            ),
            probs("SkinningSmall_Probs", &[(1, "0"), (2, "2"), (3, "32")], 1),
            loot("BoarMeats", &[(1, "PorkT1")], Some("AND"), None),
            loot("BoarMeats_Qty", &[(1, "1-2")], None, None),
            probs("BoarMeats_Probs", &[(1, "0")], 100_000),
        ]
    }

    fn tables(mut rows: Vec<LootRow>, bucket_items: Vec<BucketItem>) -> LootTables {
        rows.extend(retail_rows());
        LootTables::build(LootSource { rows, bucket_items })
    }

    /// A level-3 mob (loot value 2), a level-1 player, no content or POI level, no tags.
    const LEVELS: LootContext<'static> = LootContext {
        enemy: Some(loot_level(3)),
        content: None,
        player: Some(0),
        poi: None,
        pvp_rank: None,
        tags: &[],
        reached_limits: &[],
    };

    fn bucket_item(bucket: &str, item: &str, tags: &str, match_one: bool) -> BucketItem {
        BucketItem {
            bucket: bucket.to_owned(),
            item: item.to_owned(),
            quantity: Some("1".to_owned()),
            tags: Some(tags.to_owned()).filter(|tags| !tags.is_empty()),
            match_one,
        }
    }

    /// The gear score hints of `items` dropped by entries without gear score columns.
    fn plain_hints(items: &[&str]) -> BTreeMap<String, DropGearScore> {
        items
            .iter()
            .map(|item| ((*item).to_owned(), DropGearScore::default()))
            .collect()
    }

    /// The retail shape of a PvP reward roll: a table that rolls on the PvP rank and a bucket
    /// whose items hold the `equipped` tag.
    #[test]
    fn a_pvp_rank_table_rolls_the_rank_and_a_cell_rolls_its_bucket() {
        const RANK: u32 = 20;
        let tables = tables(
            single("PvPRank", "[LBID]PvP_Weapons", "OR", Some("PvP_XP")),
            vec![bucket_item("PvP_Weapons", "Sword", "equipped", false)],
        );
        let tags = [String::from("equipped")];
        let ranked = LootContext {
            pvp_rank: Some(RANK),
            tags: &tags,
            ..LEVELS
        };
        let mut first = |_: u32| 0;
        let sword = [("Sword".to_owned(), 1)];
        for cell in ["[LTID]PvPRank", "[LBID]PvP_Weapons"] {
            assert_eq!(tables.roll_cell(cell, ranked, &mut first).items, sword);
        }
        assert_eq!(
            tables.roll_cell("PorkT1", LEVELS, &mut first).items,
            [("PorkT1".to_owned(), 1)]
        );
        let unranked = LootContext {
            pvp_rank: None,
            ..ranked
        };
        assert!(
            tables
                .roll("PvPRank", unranked, &mut first)
                .items
                .is_empty()
        );
    }

    #[test]
    fn a_table_drops_the_items_of_the_tables_and_buckets_it_names() {
        let mut rows = single("Outer", "[LTID]Inner", "AND", None);
        rows.extend(single("Inner", "[LBID]Gems", "AND", None));
        rows.extend(single("Other", "IronOreT1", "AND", None));
        let tables = LootTables::build(LootSource {
            rows,
            bucket_items: vec![bucket_item("Gems", "AmberT1", "", false)],
        });
        assert!(
            tables.table_drops("Outer", "ambert1"),
            "through a table and a bucket"
        );
        assert!(
            !tables.table_drops("Outer", "IronOreT1"),
            "another table's item"
        );
        assert!(!tables.table_drops("Missing", "AmberT1"));
        assert!(tables.drops_item("IRONORET1"));
        assert!(tables.drops_item("AmberT1"), "a bucket's item");
        assert!(!tables.drops_item("GoldOreT1"));
    }

    #[test]
    fn a_dropped_item_keeps_its_entrys_gear_score_hint() {
        // An outer table with `GSBonus` -10 and `UseLevelGS` names an inner table whose entry
        // gives a range and two perk overrides; a second item has no hint of its own.
        let mut rows = single("Outer", "[LTID]Inner", "AND", None);
        rows[0].gs_bonus = Some(-10);
        rows[0].use_level_gs = true;
        rows[0].cells.insert(2, "PlainT1".to_owned());
        rows[1].cells.insert(2, "1".to_owned());
        rows[2].cells.insert(2, "0".to_owned());
        let mut inner = single("Inner", "1hSwordT5", "AND", None);
        inner[0].gear_score_ranges.insert(1, "650-700".to_owned());
        inner[0]
            .perk_overrides
            .insert(1, "PerkID_A, PerkID_B".to_owned());
        rows.extend(inner);
        let tables = LootTables::build(LootSource {
            rows,
            bucket_items: Vec::new(),
        });
        let rolled = tables.roll("Outer", LEVELS, &mut |_: u32| 0);
        assert_eq!(
            rolled.gear_scores.get("1hSwordT5"),
            Some(&DropGearScore {
                range: Some((650, 700)),
                bonus: -10,
                use_level: true,
                perks: vec!["PerkID_A".to_owned(), "PerkID_B".to_owned()],
            })
        );
        assert_eq!(
            rolled.gear_scores.get("PlainT1"),
            Some(&DropGearScore {
                bonus: -10,
                use_level: true,
                ..DropGearScore::default()
            })
        );
    }

    #[test]
    fn flint_always_gives_one_flint() {
        let tables = tables(Vec::new(), Vec::new());
        for seed in 0..100_u32 {
            let mut below = |n: u32| seed.wrapping_mul(7_919) % n;
            assert_eq!(
                tables.roll("SingleStone", LEVELS, &mut below).items,
                [("FlintT1".to_owned(), 1)],
                "the bait table is not loaded: it drops nothing"
            );
        }
    }

    #[test]
    fn a_boar_gives_seven_level_rolls_of_rawhide_and_pork() {
        let tables = tables(Vec::new(), Vec::new());
        let mut lowest = |_: u32| 0;
        assert_eq!(
            tables.roll("BoarSkinning", LEVELS, &mut lowest).items,
            [("PorkT1".to_owned(), 1), ("RawhideT1".to_owned(), 7)]
        );
        let mut highest = |n: u32| n - 1;
        let drops = tables.roll("BoarSkinning", LEVELS, &mut highest).items;
        assert_eq!(
            drops,
            [("PorkT1".to_owned(), 2), ("RawhideT1".to_owned(), 14)],
            "level 3 (value 2) reaches the threshold-2 row, never the threshold-32 RawhideT4"
        );
        let unknown_level = LootContext {
            enemy: None,
            ..LEVELS
        };
        assert_eq!(
            tables
                .roll("BoarSkinning", unknown_level, &mut lowest)
                .items,
            [("PorkT1".to_owned(), 1)],
            "a level table rolls nothing without its level"
        );
    }

    /// The retail salvage chain of a small armour piece (`javelindata_loottables_salvage`,
    /// build 25810808), cut to tiers 1 and 2 and to rarities 0 and 4: the master table picks
    /// the tier table by `SalvageItemTier`, the tier table the rarity table by
    /// `SalvageItemRarity`.
    fn salvage_rows() -> Vec<LootRow> {
        vec![
            loot(
                "MasterSalvageArmorSmall",
                &[
                    (1, "[LTID]SalvageArmorTier1Small"),
                    (2, "[LTID]SalvageArmorTier2Small"),
                ],
                Some("OR"),
                Some("SalvageItemTier"),
            ),
            loot(
                "MasterSalvageArmorSmall_Qty",
                &[(1, "1"), (2, "1")],
                None,
                None,
            ),
            probs("MasterSalvageArmorSmall_Probs", &[(1, "1"), (2, "2")], 0),
            loot(
                "SalvageArmorTier2Small",
                &[
                    (1, "[LTID]SalvageArmorTier2Rareity0Small"),
                    (2, "[LTID]SalvageArmorTier2Rareity4Small"),
                ],
                Some("OR"),
                Some("SalvageItemRarity"),
            ),
            loot(
                "SalvageArmorTier2Small_Qty",
                &[(1, "1"), (2, "1")],
                None,
                None,
            ),
            probs("SalvageArmorTier2Small_Probs", &[(1, "0"), (2, "4")], 0),
            loot(
                "SalvageArmorTier2Rareity0Small",
                &[(1, "PerfectSalvageArmorT2")],
                Some("AND"),
                None,
            ),
            loot(
                "SalvageArmorTier2Rareity0Small_Qty",
                &[(1, "1")],
                None,
                None,
            ),
            probs("SalvageArmorTier2Rareity0Small_Probs", &[(1, "0")], 0),
            loot(
                "SalvageArmorTier2Rareity4Small",
                &[(1, "PerfectSalvageArmorT2"), (2, "DarkMatter")],
                Some("AND"),
                None,
            ),
            loot(
                "SalvageArmorTier2Rareity4Small_Qty",
                &[(1, "1"), (2, "1")],
                None,
                None,
            ),
            probs(
                "SalvageArmorTier2Rareity4Small_Probs",
                &[(1, "0"), (2, "0")],
                0,
            ),
        ]
    }

    #[test]
    fn a_salvage_rolls_on_the_items_tier_and_rarity() {
        let tables = LootTables::build(LootSource {
            rows: salvage_rows(),
            bucket_items: Vec::new(),
        });
        let mut first = |_: u32| 0;
        let common = SalvageLevels {
            tier: 2,
            rarity: 0,
            gear_score: 150,
        };
        assert_eq!(
            tables
                .roll_salvage("MasterSalvageArmorSmall", LEVELS, common, &mut first)
                .items,
            [("PerfectSalvageArmorT2".to_owned(), 1)]
        );
        let legendary = SalvageLevels {
            rarity: 4,
            ..common
        };
        assert_eq!(
            tables
                .roll_salvage("MasterSalvageArmorSmall", LEVELS, legendary, &mut first)
                .items,
            [
                ("DarkMatter".to_owned(), 1),
                ("PerfectSalvageArmorT2".to_owned(), 1)
            ]
        );
        assert_eq!(
            tables
                .roll("MasterSalvageArmorSmall", LEVELS, &mut first)
                .items,
            Vec::<(String, u32)>::new(),
            "outside a salvage the item's values are not known"
        );
        let tier_one = SalvageLevels { tier: 1, ..common };
        assert_eq!(
            tables
                .roll_salvage("MasterSalvageArmorSmall", LEVELS, tier_one, &mut first)
                .items,
            Vec::<(String, u32)>::new(),
            "the cut tier-1 table is not loaded"
        );
    }

    #[test]
    fn levels_are_compared_from_zero() {
        assert_eq!(loot_level(1), 0);
        assert_eq!(loot_level(65), 64);
        assert_eq!(loot_level(0), 0);
    }

    #[test]
    fn a_bucket_entry_drops_one_of_its_items_per_count() {
        let rows = vec![
            loot(
                "Chest",
                &[(1, "[LBID]Gems"), (2, "[LBID]Empty")],
                Some("AND"),
                None,
            ),
            loot("Chest_Qty", &[(1, "2"), (2, "1")], None, None),
            probs("Chest_Probs", &[(1, "0"), (2, "0")], 100),
        ];
        let gem = |item: &str, quantity: &str| BucketItem {
            quantity: Some(quantity.to_owned()),
            ..bucket_item("Gems", item, "", false)
        };
        let tables = tables(rows, vec![gem("RubyT1", "1"), gem("OpalT1", "3")]);
        let mut first = |_: u32| 0;
        assert_eq!(
            tables.roll("Chest", LEVELS, &mut first).items,
            [("RubyT1".to_owned(), 2)]
        );
        let mut last = |n: u32| n - 1;
        assert_eq!(
            tables.roll("Chest", LEVELS, &mut last).items,
            [("OpalT1".to_owned(), 6)]
        );
    }

    #[test]
    fn conditions_split_on_commas_into_a_level_roll_and_tags() {
        // Retail `EnemyLevel,Elite` (4 tables) and `GlobalMod` (25).
        let mut rows = single("EliteGear", "Sword", "OR", Some("EnemyLevel, Elite"));
        rows.extend(single("Master", "Bone", "AND", Some("GlobalMod")));
        rows.extend(single("Odd", "Bone", "AND", Some("SomethingElse")));
        let tables = tables(rows, Vec::new());
        let mut first = |_: u32| 0;
        assert_eq!(
            tables.roll("Master", LEVELS, &mut first).items,
            [("Bone".to_owned(), 1)]
        );
        assert!(tables.roll("Odd", LEVELS, &mut first).items.is_empty());
        assert!(
            tables
                .roll("EliteGear", LEVELS, &mut first)
                .items
                .is_empty(),
            "a common mob does not hold Elite"
        );
        let elite = [String::from("Corrupted"), String::from("elite")];
        let mob = LootContext {
            tags: &elite,
            ..LEVELS
        };
        assert_eq!(
            tables.roll("EliteGear", mob, &mut first).items,
            [("Sword".to_owned(), 1)]
        );
        let unknown_level = LootContext { enemy: None, ..mob };
        assert!(
            tables
                .roll("EliteGear", unknown_level, &mut first)
                .items
                .is_empty()
        );
    }

    #[test]
    fn each_level_name_rolls_its_own_level() {
        // A threshold-5 entry over a threshold-0 entry: a level of 5 or more reaches the first.
        let level_rows = |id: &str, condition: &str| {
            vec![
                loot(id, &[(1, "Low"), (2, "High")], Some("OR"), Some(condition)),
                loot(&format!("{id}_Qty"), &[(1, "1"), (2, "1")], None, None),
                probs(&format!("{id}_Probs"), &[(1, "0"), (2, "5")], 0),
            ]
        };
        let mut rows = level_rows("ByEnemy", "EnemyLevel");
        rows.extend(level_rows("ByContent", "MinContLevel"));
        rows.extend(level_rows("ByPlayer", "Level"));
        rows.extend(level_rows("ByPoi", "MinPOIContLevel"));
        let tables = tables(rows, Vec::new());
        let context = LootContext {
            enemy: Some(5),
            content: Some(4),
            player: Some(9),
            poi: Some(0),
            pvp_rank: None,
            tags: &[],
            reached_limits: &[],
        };
        let mut first = |_: u32| 0;
        let roll = |table: &str, below: &mut dyn FnMut(u32) -> u32| {
            tables.roll(table, context, &mut |n| below(n)).items
        };
        assert_eq!(roll("ByEnemy", &mut first), [("High".to_owned(), 1)]);
        assert_eq!(roll("ByContent", &mut first), [("Low".to_owned(), 1)]);
        assert_eq!(roll("ByPlayer", &mut first), [("High".to_owned(), 1)]);
        assert_eq!(roll("ByPoi", &mut first), [("Low".to_owned(), 1)]);
    }

    /// Retail `javelindata_lootbuckets_fishing` (build 25810808): the row that names the
    /// buckets holds their first items too; `NonFishCommon` has only that one.
    #[test]
    fn the_bucket_names_row_holds_the_first_items() {
        use crate::generated::LootBucketData;
        let row = |placeholder: &str, item: &str, quantity: &str| -> LootBucketData {
            let named = placeholder == BUCKET_NAMES_ROW;
            serde_json::from_value(serde_json::json!({
                "row_placeholders": placeholder,
                "loot_bucket": if named {
                    serde_json::json!({"1": "NonFishCommon", "2": "FishCommonSmallFresh"})
                } else {
                    serde_json::json!({})
                },
                "item": {"2": item},
                "quantity": {"2": quantity},
                "match_one": {"2": true},
                "tags": {},
                "filter_looted_items": {},
            }))
            .map(|mut row: LootBucketData| {
                if named {
                    row.item.insert(1, "FishingSeaweedT1".to_owned());
                }
                row
            })
            .expect("bucket row")
        };
        let source = LootSource::from_tables(&Tables {
            loot_bucket_data: vec![crate::table::Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows: vec![
                    row(BUCKET_NAMES_ROW, "FishingSalmonSmallT1", "1"),
                    row("DATA1", "FishingPikeSmallT1", "1"),
                ],
            }],
            ..Tables::default()
        });
        let items: Vec<(&str, &str)> = source
            .bucket_items
            .iter()
            .map(|item| (item.bucket.as_str(), item.item.as_str()))
            .collect();
        assert_eq!(
            items,
            [
                ("NonFishCommon", "FishingSeaweedT1"),
                ("FishCommonSmallFresh", "FishingSalmonSmallT1"),
                ("FishCommonSmallFresh", "FishingPikeSmallT1"),
            ]
        );
    }

    #[test]
    fn bucket_tags_read_level_ranges_plain_tags_and_match_one() {
        let rows = single("Weapons", "[LBID]ProcWeapons", "AND", None);
        // Retail ProcWeapons and FamilyWeapons cells.
        let items = vec![
            bucket_item("ProcWeapons", "SwordT2", "MinContLevel:0-18", false),
            bucket_item("ProcWeapons", "SwordT3", "MinContLevel:19-38", false),
            bucket_item("ProcWeapons", "SwordT5", "Level:64", false),
            bucket_item(
                "ProcWeapons",
                "BeastSword",
                "Beast,MinContLevel:0-18",
                false,
            ),
            bucket_item("ProcWeapons", "Either", "Beast,Elite", true),
            bucket_item("ProcWeapons", "HighWater", "HWMLootSword:600-600", false),
            bucket_item("ProcWeapons", "BadRange", "MinContLevel:x-y", false),
            bucket_item("ProcWeapons", "PathTagged", "weapons", false),
        ];
        /// The draw of a roll that picks the bucket item.
        const PICK_DRAW: u32 = 3;
        let tables = tables(rows, items);
        let eligible = |context: LootContext<'_>| -> Vec<String> {
            // Each pick index in turn lists the eligible items in bucket order; an index past
            // the eligible items picks none. The third draw of a roll is the pick (the table's
            // roll, the entry's count, the pick, the item's quantity).
            (0..8_u32)
                .map_while(|index| {
                    let mut draws = 0;
                    let mut below = |n: u32| {
                        draws += 1;
                        if draws == PICK_DRAW { index.min(n) } else { 0 }
                    };
                    tables
                        .roll("Weapons", context, &mut below)
                        .items
                        .into_iter()
                        .next()
                        .map(|(item, _)| item)
                })
                .collect()
        };
        let low = LootContext {
            content: Some(18),
            ..LEVELS
        };
        assert_eq!(eligible(low), ["SwordT2", "PathTagged"]);
        let beast = [String::from("Beast")];
        let beast_low = LootContext {
            tags: &beast,
            ..low
        };
        assert_eq!(
            eligible(beast_low),
            ["SwordT2", "BeastSword", "Either", "PathTagged"]
        );
        let capped = LootContext {
            content: Some(19),
            player: Some(64),
            ..LEVELS
        };
        assert_eq!(eligible(capped), ["SwordT3", "SwordT5", "PathTagged"]);
        let no_content = LootContext {
            content: None,
            ..LEVELS
        };
        assert_eq!(eligible(no_content), ["PathTagged"]);
    }

    #[test]
    fn a_table_that_rolls_itself_many_times_stops_at_the_step_limit() {
        let rows = vec![
            loot(
                "Bomb",
                &[(1, "[LTID]Bomb"), (2, "Stick")],
                Some("AND"),
                None,
            ),
            loot("Bomb_Qty", &[(1, "1000"), (2, "4294967295")], None, None),
            probs("Bomb_Probs", &[(1, "0"), (2, "0")], 100),
        ];
        let tables = tables(rows, Vec::new());
        let mut first = |_: u32| 0;
        let drops = tables.roll("Bomb", LEVELS, &mut first).items;
        assert_eq!(drops, [("Stick".to_owned(), u32::MAX)], "the sum saturates");
    }

    #[test]
    fn a_table_that_rolls_itself_stops() {
        let rows = vec![
            loot(
                "Loop",
                &[(1, "[LTID]Loop"), (2, "Stick")],
                Some("AND"),
                None,
            ),
            loot("Loop_Qty", &[(1, "1"), (2, "1")], None, None),
            probs("Loop_Probs", &[(1, "0"), (2, "0")], 100),
        ];
        let tables = tables(rows, Vec::new());
        let mut first = |_: u32| 0;
        assert_eq!(
            tables.roll("Loop", LEVELS, &mut first).items,
            [("Stick".to_owned(), u32::from(MAX_DEPTH))]
        );
    }

    #[test]
    fn a_mob_type_drops_its_table() {
        let row = |id: &str, table: Option<&str>| MobLootRow {
            vitals_id: id.to_owned(),
            table: table.map(str::to_owned),
            ..MobLootRow::default()
        };
        let loot = MobLoot::build([
            MobLootRow {
                tags: Some("Common, Wolf,".to_owned()),
                chance: Some(0.1),
                ..row("Wolf_Alpha", Some("WolfLoot"))
            },
            row("Boar", Some("BoarLoot")),
            row("Ghost", None),
            row("Blank", Some(" ")),
            row("Boar", Some("SecondBoarLoot")),
        ]);
        let of = |id: &str| loot.of(lowercase_crc32(id)).cloned();
        assert_eq!(
            of("wolf_alpha"),
            Some(MobDrop {
                table: "WolfLoot".to_owned(),
                tags: vec!["Common".to_owned(), "Wolf".to_owned()],
                chance: Some(0.1),
            })
        );
        assert_eq!(
            of("Boar").map(|drop| drop.table),
            Some("BoarLoot".to_owned())
        );
        assert_eq!(of("Ghost"), None, "no table: no loot");
        assert_eq!(of("Blank"), None);
    }

    #[test]
    fn a_level_variant_drops_its_base_types_loot() {
        // Client rows: `Legion_Sagittarii_61` is a level variant of `Legion_Sagittarii_60`
        // (`CreatureLootMaster`); `Barbary_Lion_62` is a variant of itself.
        let row = |id: &str, table: &str| MobLootRow {
            vitals_id: id.to_owned(),
            table: Some(table.to_owned()),
            chance: Some(0.1),
            ..MobLootRow::default()
        };
        let loot = MobLoot::build([
            row("Legion_Sagittarii_60", "CreatureLootMaster"),
            row("Barbary_Lion_62", "LionLoot"),
        ])
        .with_variants([
            ("Legion_Sagittarii_61", "Legion_Sagittarii_60"),
            ("Barbary_Lion_62", "Barbary_Lion_62"),
            ("Ghost_60", "Ghost"),
        ]);
        let of = |id: &str| loot.of(lowercase_crc32(id)).map(|drop| drop.table.clone());
        assert_eq!(
            of("legion_sagittarii_61"),
            Some("CreatureLootMaster".to_owned())
        );
        assert_eq!(of("barbary_lion_62"), Some("LionLoot".to_owned()));
        assert_eq!(of("ghost_60"), None, "a base without a drop");
    }

    /// Valoth, Tempest High Priest, drops his boots (retail fight of 2026-11-30: his loot bag
    /// held `Tempest Priest's Boots`, video 82 s): his table reaches the bucket item
    /// `CRX_MB_Boots_TempestPriest`, whose tags `FTUE_TempestPriest` and `Monarchs` a roll must
    /// both hold. His own loot tags hold the first only; the territory of Monarch's Bluffs gives
    /// the second.
    #[test]
    fn valoth_drops_the_tempest_priest_s_boots_with_his_territory_s_tag() {
        const VALOTH: &str = "Damned_Cultist_Named_03";
        const BOOTS: &str = "CRX_MB_Boots_TempestPriest";
        const TERRITORY_TAG: &str = "Monarchs";
        const LEVEL: u32 = 5;
        const ROLLS: u32 = 100;
        let bundle = crate::ContentBundle::load(&crate::layout::repo_layout()).expect("bundle");
        let drop = MobLoot::from_tables(&bundle.tables)
            .of(lowercase_crc32(VALOTH))
            .cloned()
            .expect("Valoth's loot");
        let tables = LootTables::from_tables(&bundle.tables);
        let boots_in = |tags: &[String]| {
            let context = LootContext {
                enemy: Some(LEVEL),
                content: Some(LEVEL),
                player: Some(LEVEL),
                poi: None,
                pvp_rank: None,
                tags,
                reached_limits: &[],
            };
            let mut state = 0_u32;
            let mut below = |n: u32| {
                state = state.wrapping_mul(LCG_MUL).wrapping_add(LCG_ADD);
                (state >> LCG_SHIFT) % n.max(1)
            };
            (0..ROLLS)
                .filter(|_| {
                    tables
                        .roll(&drop.table, context, &mut below)
                        .items
                        .iter()
                        .any(|(item, _)| item.eq_ignore_ascii_case(BOOTS))
                })
                .count()
        };
        assert_eq!(boots_in(&drop.tags), 0, "{drop:?}");
        let mut with_territory = drop.tags.clone();
        with_territory.push(TERRITORY_TAG.to_owned());
        assert_eq!(boots_in(&with_territory), ROLLS as usize, "{drop:?}");
    }

    #[test]
    fn the_content_level_variants_drop_their_base_loot() {
        let bundle = crate::ContentBundle::load(&crate::layout::repo_layout()).expect("bundle");
        let loot = MobLoot::from_tables(&bundle.tables);
        for (variant, base) in [
            ("Legion_Sagittarii_61", "Legion_Sagittarii_60"),
            ("Ghost_Charred_60_07SM05b", "Ghost_Charred_07SM05b"),
        ] {
            assert_eq!(
                loot.of(lowercase_crc32(variant)),
                loot.of(lowercase_crc32(base)),
                "{variant}"
            );
            assert!(loot.of(lowercase_crc32(variant)).is_some(), "{variant}");
        }
    }

    #[test]
    fn every_gatherable_finds_its_loot_table_in_any_case() {
        // Observed (retail datasheets, build 25810808): the cattails name `CatTailSmall`,
        // `CatTailMedium` and `CatTailLarge`; their loot tables are `CattailSmall`,
        // `CattailMedium` and `CattailLarge`. Retail cattails drop bulrush.
        const CATTAIL: &str = "CatTailSmall";
        const BULRUSH: &str = "BulrushCobT1";
        let bundle = crate::ContentBundle::load(&crate::layout::repo_layout()).expect("bundle");
        let tables = LootTables::from_tables(&bundle.tables);
        let known: std::collections::HashSet<String> = LootSource::from_tables(&bundle.tables)
            .rows
            .iter()
            .map(|row| row.id.to_lowercase())
            .collect();
        let missing: Vec<&str> = bundle
            .tables
            .gatherable_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| row.final_loot_table.as_deref())
            .filter(|table| known.contains(&table.to_lowercase()) && !tables.contains(table))
            .collect();
        assert!(
            missing.is_empty(),
            "gatherable loot tables not found: {missing:?}"
        );
        assert!(tables.table_drops(CATTAIL, BULRUSH));
        let mut lowest = |_: u32| 0;
        let items = tables.roll(CATTAIL, LEVELS, &mut lowest).items;
        assert!(
            items.iter().any(|(item, _)| item == BULRUSH),
            "a cattail gives no bulrush: {items:?}"
        );
    }

    #[test]
    fn every_content_loot_table_keeps_its_first_item_and_flint_drops_it() {
        const FIRST_COLUMN: u32 = 1;
        // Observed (retail `javelindata_loottables.datasheet`, build 25810808): these rows have
        // no `Item1` cell in the game's own data; their entries start at `Item2` or `Item3`.
        const RETAIL_WITHOUT_FIRST: [&str; 5] = [
            "BeetleResources",
            "CorruptedResources",
            "ElkCorruptedResources",
            "LostResources",
            "WolfCorruptedResources",
        ];
        const ROLLS: u32 = 100;
        const PRIME: u32 = 7_919;
        let bundle = crate::ContentBundle::load(&crate::layout::repo_layout()).expect("bundle");
        let source = LootSource::from_tables(&bundle.tables);
        let item_rows: Vec<&LootRow> = source
            .rows
            .iter()
            .filter(|row| {
                !row.id.ends_with(QUANTITY_SUFFIX)
                    && !row.id.ends_with(THRESHOLD_SUFFIX)
                    && !row.cells.is_empty()
            })
            .collect();
        assert!(!item_rows.is_empty(), "no loot table was read");
        let mut without_first: Vec<&str> = item_rows
            .iter()
            .filter(|row| !row.cells.contains_key(&FIRST_COLUMN))
            .map(|row| row.id.as_str())
            .collect();
        without_first.sort_unstable();
        assert_eq!(
            without_first,
            RETAIL_WITHOUT_FIRST,
            "of {} tables, only the retail rows with no `Item1` lack a first item",
            item_rows.len()
        );
        let tables = LootTables::from_tables(&bundle.tables);
        for seed in 0..ROLLS {
            let mut below = |n: u32| seed.wrapping_mul(PRIME) % n;
            let items = tables.roll("SingleStone", LEVELS, &mut below).items;
            assert!(
                items.contains(&("FlintT1".to_owned(), 1)),
                "seed {seed}: {items:?}"
            );
        }
    }

    #[test]
    fn a_players_loot_level_is_the_highest_level_its_experience_reaches() {
        // Retail XPLevels rows 0 to 3: (XPToLevel, LootTagValue).
        let levels = PlayerLootLevels::build([(480, 2), (0, 0), (150, 1), (1080, 3)]);
        assert_eq!(levels.of(0), Some(0));
        assert_eq!(levels.of(149), Some(0));
        assert_eq!(levels.of(150), Some(1));
        assert_eq!(levels.of(1_079), Some(2));
        assert_eq!(levels.of(u64::MAX), Some(3));
        assert_eq!(PlayerLootLevels::default().of(0), None);
    }

    #[test]
    fn quantities_read_a_count_or_a_range() {
        assert_eq!(quantity("1"), Some((1, 1)));
        assert_eq!(quantity("2-3"), Some((2, 3)));
        assert_eq!(quantity("x"), None);
    }

    #[test]
    fn the_trigger_cell_counts_visits_for_true_and_one() {
        assert!(counts_visits(Some("TRUE")));
        assert!(counts_visits(Some("1")));
        assert!(counts_visits(Some("true ")));
        assert!(!counts_visits(Some("FALSE")));
        assert!(!counts_visits(Some("0")));
        assert!(!counts_visits(None));
    }

    #[test]
    fn a_limit_condition_rolls_below_the_limit_and_counts_its_visits() {
        // The retail rows of `PvPGM725RewardLimit` (`[LIM]PvPGM725Gear_Limit`, trigger
        // `TRUE`) and of `LNY_Tribute_Reward` (`[LIM]LNY_GiftLimit_B`, trigger `1`), the
        // second rolled from a master table; a third without the trigger.
        let triggered = |id: &str, item: &str, limit: &str, trigger: bool| {
            let mut rows = single(id, item, "AND", Some(&format!("[LIM]{limit}")));
            rows[0].trigger_limit_on_visit = trigger;
            rows
        };
        let mut rows = triggered(
            "PvPGM725RewardLimit",
            "PvPGM725RewardContainer",
            "PvPGM725Gear_Limit",
            true,
        );
        rows.extend(triggered(
            "LNY_Tribute_Reward",
            "LNY_GiftSack_Bundle",
            "LNY_GiftLimit_B",
            true,
        ));
        rows.extend(triggered("Quiet", "Pebble", "Quiet_Limit", false));
        rows.extend(single("Master", "[LTID]LNY_Tribute_Reward", "AND", None));
        let tables = tables(rows, Vec::new());
        let mut first = |_: u32| 0;
        assert_eq!(
            tables.roll("PvPGM725RewardLimit", LEVELS, &mut first),
            LootRoll {
                items: vec![("PvPGM725RewardContainer".to_owned(), 1)],
                gear_scores: plain_hints(&["PvPGM725RewardContainer"]),
                limit_visits: vec!["pvpgm725gear_limit".to_owned()],
            },
            "below the limit: the table rolls and counts a visit"
        );
        assert_eq!(
            tables.roll("Master", LEVELS, &mut first),
            LootRoll {
                items: vec![("LNY_GiftSack_Bundle".to_owned(), 1)],
                gear_scores: plain_hints(&["LNY_GiftSack_Bundle"]),
                limit_visits: vec!["lny_giftlimit_b".to_owned()],
            },
            "an inner table counts its visit too"
        );
        assert_eq!(
            tables.roll("Quiet", LEVELS, &mut first),
            LootRoll {
                items: vec![("Pebble".to_owned(), 1)],
                gear_scores: plain_hints(&["Pebble"]),
                limit_visits: Vec::new(),
            },
            "without the trigger a roll counts nothing"
        );
        let reached = [
            "pvpgm725gear_limit".to_owned(),
            "lny_giftlimit_b".to_owned(),
        ];
        let at_limit = LootContext {
            reached_limits: &reached,
            ..LEVELS
        };
        assert_eq!(
            tables.roll("PvPGM725RewardLimit", at_limit, &mut first),
            LootRoll::default(),
            "at the limit the table does not roll"
        );
        assert_eq!(
            tables.roll("Master", at_limit, &mut first),
            LootRoll::default()
        );
        let source = LootSource {
            rows: vec![LootRow {
                trigger_limit_on_visit: true,
                ..loot("NoLimit", &[(1, "Stone")], Some("AND"), None)
            }],
            bucket_items: Vec::new(),
        };
        assert_eq!(
            LootTables::build(source)
                .roll("NoLimit", LEVELS, &mut first)
                .limit_visits,
            Vec::<String>::new(),
            "a trigger without a [LIM] condition names no limit"
        );
    }

    /// The retail fishing chain (`javelindata_loottables_fishing`, build 25810808), cut to two
    /// entries per table: `FishingLoot` adds the diversion bonus to its roll, the rarity table
    /// of the water clamps its rarity bonus at `MaxRoll`.
    fn fishing_rows() -> Vec<LootRow> {
        vec![
            loot(
                "FishingLoot",
                &[(1, "[LTID]FishingLootRegular"), (2, "Diverted")],
                Some("OR"),
                Some("LootTableDiverted"),
            ),
            loot("FishingLoot_Qty", &[(1, "1"), (2, "1")], None, None),
            probs("FishingLoot_Probs", &[(1, "0"), (2, "100001")], 100_000),
            loot(
                "FishingLootRegular",
                &[(1, "Common"), (2, "Uncommon")],
                Some("OR"),
                Some("Fresh,FishRarity"),
            ),
            loot("FishingLootRegular_Qty", &[(1, "1"), (2, "1")], None, None),
            probs(
                "FishingLootRegular_Probs",
                &[(1, "0"), (2, "84900")],
                100_000,
            ),
        ]
    }

    #[test]
    fn roll_bonuses_add_to_the_roll_or_clamp_it_by_the_tables_setting() {
        let tables = LootTables::build(LootSource {
            rows: fishing_rows(),
            bucket_items: Vec::new(),
        })
        .with_roll_bonus_settings([
            ("FishingLoot".to_owned(), RollBonusSetting::AddToRoll),
            ("FishingLootRegular".to_owned(), RollBonusSetting::ClampMax),
            ("NoSuchTable".to_owned(), RollBonusSetting::ClampMax),
        ]);
        let fresh = ["Fresh".to_owned()];
        let context = LootContext {
            tags: &fresh,
            ..LEVELS
        };
        // A number below `n`: 50_000 on the 100_000 fishing roll, 0 when the range is one.
        let mut middle = |n: u32| 50_000.min(n.saturating_sub(1));
        let bonuses = |rarity, diverted| {
            [
                RollBonus {
                    name: "FishRarity",
                    value: rarity,
                },
                RollBonus {
                    name: "LootTableDiverted",
                    value: diverted,
                },
            ]
        };
        let items = |roll: LootRoll| roll.items;
        assert_eq!(
            items(tables.roll_with_bonuses("FishingLoot", context, &bonuses(0, 0), &mut middle)),
            [("Common".to_owned(), 1)]
        );
        assert_eq!(
            items(tables.roll_with_bonuses(
                "FishingLoot",
                context,
                &bonuses(40_000, 0),
                &mut middle
            )),
            [("Uncommon".to_owned(), 1)],
            "50000 + 40000 reaches 84900"
        );
        assert_eq!(
            items(tables.roll_with_bonuses(
                "FishingLoot",
                context,
                &bonuses(900_000, 0),
                &mut middle
            )),
            [("Uncommon".to_owned(), 1)],
            "a clamped roll stays at MaxRoll"
        );
        assert_eq!(
            items(tables.roll_with_bonuses(
                "FishingLoot",
                context,
                &bonuses(0, 50_001),
                &mut middle
            )),
            [("Diverted".to_owned(), 1)],
            "an added roll passes MaxRoll"
        );
        assert_eq!(
            items(tables.roll_with_bonuses("FishingLoot", LEVELS, &bonuses(0, 0), &mut middle)),
            Vec::<(String, u32)>::new(),
            "salt water holds no Fresh tag"
        );
        assert_eq!(
            items(tables.roll("FishingLoot", context, &mut middle)),
            Vec::<(String, u32)>::new(),
            "without bonuses their conditions are tags the roll does not hold"
        );
        assert_eq!(
            RollBonusSetting::of(" clampmax "),
            Some(RollBonusSetting::ClampMax)
        );
        assert_eq!(RollBonusSetting::of("Other"), None);
        assert_eq!(RollBonusSetting::AddToRoll.apply(u32::MAX, 1, 0), u32::MAX);
    }

    #[test]
    fn luck_adds_to_every_table_with_a_setting_and_only_luck_passes_max_roll() {
        // Build 25810808 `TreeTiny`, cut: wood always, `LoggingResources` at 101000 over
        // `MaxRoll` 100000 (only a bonus reaches it); both `AddToRoll`.
        let rows = vec![
            loot(
                "TreeTiny",
                &[(1, "WoodT1"), (2, "[LTID]LoggingResources")],
                Some("AND"),
                None,
            ),
            loot("TreeTiny_Qty", &[(1, "1"), (2, "1")], None, None),
            probs("TreeTiny_Probs", &[(1, "0"), (2, "101000")], 100_000),
            loot("LoggingResources", &[(1, "Sap")], Some("OR"), None),
            loot("LoggingResources_Qty", &[(1, "1")], None, None),
            probs("LoggingResources_Probs", &[(1, "0")], 100_000),
        ];
        let source = || LootSource {
            rows: rows.clone(),
            bucket_items: Vec::new(),
        };
        let with_setting = LootTables::build(source()).with_roll_bonus_settings([
            ("TreeTiny".to_owned(), RollBonusSetting::AddToRoll),
            ("LoggingResources".to_owned(), RollBonusSetting::AddToRoll),
        ]);
        // The highest roll below 100000.
        let mut top = |n: u32| n.saturating_sub(1);
        let items = |roll: LootRoll| roll.items;
        let wood = ("WoodT1".to_owned(), 1);
        assert_eq!(
            items(with_setting.roll_with_luck("TreeTiny", LEVELS, NO_LUCK, &mut top)),
            std::slice::from_ref(&wood)
        );
        // `PvP_Flag_Bonus` `ROL_Logging` 3000: 99999 + 3000 passes 101000.
        const PVP_FLAG_LUCK: u32 = 3_000;
        assert_eq!(
            items(with_setting.roll_with_luck("TreeTiny", LEVELS, PVP_FLAG_LUCK, &mut top)),
            [("Sap".to_owned(), 1), wood.clone()]
        );
        let no_setting = LootTables::build(source());
        assert_eq!(
            items(no_setting.roll_with_luck("TreeTiny", LEVELS, PVP_FLAG_LUCK, &mut top)),
            [wood],
            "a table without a setting (or IgnoreBonus) takes no luck"
        );
    }
}
