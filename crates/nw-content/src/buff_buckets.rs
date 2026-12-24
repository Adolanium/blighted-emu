// SPDX-License-Identifier: AGPL-3.0-or-later
//! The buff buckets (`BuffBucketData`): the status effects a mutation or a spawn puts on a mob.
//!
//! Row `T` holds up to six entries, each a status effect or another bucket with a potency, and
//! row `T_Probs` the `MaxRoll` and one threshold per entry. An `OR` bucket takes the last entry
//! whose threshold the roll reaches. An `AND` bucket takes each entry; with a `MaxRoll` only
//! those whose threshold the roll reaches (`AICorruptionPoolBuff`: threshold 90 of 100).
//!
//! A mob rolls the `BuffBuckets` of its vitals row and the buckets of its point spawner's
//! `BuffBucketsProviderComponent`; with `m_overrideDefaultBuckets` the spawner's alone count
//! (Observed: the buffs of 802 of 821 retail kinds are one such roll). A `BuffBucket` entry that
//! names no bucket gives nothing (`CultistDarkness00Buffs`).

use std::collections::HashMap;

use nw_formats::objectstream::lowercase_crc32;
use serde::{Deserialize, Serialize};

use crate::Tables;
use crate::generated::BuffBucketData;

/// A bucket entry that is a status effect.
const ENTRY_STATUS_EFFECT: &str = "statuseffect";
/// A bucket entry that is another bucket.
const ENTRY_BUFF_BUCKET: &str = "buffbucket";
/// The `TableType` of a bucket that takes one of its entries.
const TABLE_OR: &str = "or";
/// The suffix of the row that holds a bucket's roll thresholds.
const PROBS_SUFFIX: &str = "_probs";
/// Deepest chain of buckets followed (the data nests 3 deep).
const MAX_BUCKET_DEPTH: usize = 8;
/// The separator of the `BuffBuckets` cell of a vitals row.
const LIST_SEPARATOR: char = ',';
/// The potency of an entry without one, and of a spawn's buckets.
pub(crate) const DEFAULT_POTENCY: f64 = 1.0;
/// A maximum health that no buff changes.
const UNCHANGED: f64 = 1.0;

/// A status effect a bucket puts on a mob or a player.
#[derive(Debug, Clone, PartialEq)]
pub struct AppliedEffect {
    /// `StatusID`.
    pub status_id: String,
    /// The potency.
    pub potency: f64,
}

/// The buckets a point spawner gives its mob (`BuffBucketsProviderComponent`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnerBuckets {
    /// Its `m_buffBucketId` list.
    pub ids: Vec<String>,
    /// `m_overrideDefaultBuckets`: the buckets of the vitals row do not count.
    pub replaces_own: bool,
}

/// What the buckets of a spawn give its mob.
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnBuffs {
    /// Its status effects.
    pub effects: Vec<AppliedEffect>,
    /// Its maximum health times this (the effects' `MaxHealthMod`).
    pub health_factor: f64,
}

/// What an entry of a bucket names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    Effect,
    Bucket,
}

/// One entry of a bucket.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    kind: EntryKind,
    id: String,
    potency: f64,
    /// The roll it needs; none without a `MaxRoll`.
    threshold: Option<u32>,
}

/// One bucket.
#[derive(Debug, Clone, PartialEq)]
struct Bucket {
    /// `TableType` `OR`: one entry, else every entry.
    one_of: bool,
    entries: Vec<Entry>,
    /// The `MaxRoll` of its `_Probs` row; none when it is 0.
    max_roll: Option<u32>,
}

/// Every buff bucket.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BuffBuckets {
    /// By lowercase id.
    buckets: HashMap<String, Bucket>,
    /// The `StatusID` of each status effect, by its lowercase text.
    effects: HashMap<String, String>,
    /// The `MaxHealthMod` of each status effect that has one, by lowercase id.
    health_mods: HashMap<String, f64>,
    /// The bucket ids of each vitals row that has some, by vitals id.
    own: HashMap<u32, Vec<String>>,
}

/// A potency cell as a factor; a negative cell is none.
#[allow(
    clippy::cast_precision_loss,
    reason = "potencies of a few hundred are exact in f64"
)]
pub(crate) fn potency(value: i64) -> f64 {
    value.max(0) as f64
}

fn bucket(row: &BuffBucketData, probs: Option<&BuffBucketData>) -> Bucket {
    let max_roll = probs
        .and_then(|probs| u32::try_from(probs.max_roll?).ok())
        .filter(|max| *max > 0);
    let buffs = [
        (&row.buff1, &row.buff_type1, row.buff_potency1),
        (&row.buff2, &row.buff_type2, row.buff_potency2),
        (&row.buff3, &row.buff_type3, row.buff_potency3),
        (&row.buff4, &row.buff_type4, row.buff_potency4),
        (&row.buff5, &row.buff_type5, row.buff_potency5),
        (&row.buff6, &row.buff_type6, row.buff_potency6),
    ];
    let thresholds = probs.map_or([None; 6], |probs| {
        [
            &probs.buff1,
            &probs.buff2,
            &probs.buff3,
            &probs.buff4,
            &probs.buff5,
            &probs.buff6,
        ]
        .map(|cell| cell.as_deref()?.trim().parse::<u32>().ok())
    });
    let entries = buffs
        .into_iter()
        .zip(thresholds)
        .filter_map(|((id, kind, value), threshold)| {
            let id = id.as_deref().map(str::trim).filter(|id| !id.is_empty())?;
            let kind = match kind.as_deref()?.trim().to_lowercase().as_str() {
                ENTRY_STATUS_EFFECT => EntryKind::Effect,
                ENTRY_BUFF_BUCKET => EntryKind::Bucket,
                _ => return None,
            };
            Some(Entry {
                kind,
                id: id.to_owned(),
                potency: value.map_or(DEFAULT_POTENCY, potency),
                threshold,
            })
        })
        .collect();
    Bucket {
        one_of: row
            .table_type
            .as_deref()
            .is_some_and(|kind| kind.eq_ignore_ascii_case(TABLE_OR)),
        entries,
        max_roll,
    }
}

impl Bucket {
    /// The entries it gives; `below` rolls. An `OR` bucket without a `MaxRoll` takes any entry
    /// (best guess: those of the retail tables are all in mutation buckets).
    fn taken(&self, below: &mut impl FnMut(u32) -> u32) -> Vec<&Entry> {
        let roll = self.max_roll.map(|max| below(max.saturating_add(1)));
        let reached = |entry: &&Entry| {
            roll.is_none_or(|roll| entry.threshold.is_some_and(|needed| roll >= needed))
        };
        if !self.one_of {
            return self.entries.iter().filter(reached).collect();
        }
        if roll.is_some() {
            return self.entries.iter().rfind(reached).into_iter().collect();
        }
        u32::try_from(self.entries.len())
            .ok()
            .filter(|count| *count > 0)
            .and_then(|count| self.entries.get(usize::try_from(below(count)).ok()?))
            .into_iter()
            .collect()
    }
}

impl BuffBuckets {
    /// The buckets of `tables`.
    pub fn from_tables(tables: &Tables) -> Self {
        let rows: HashMap<String, &BuffBucketData> = tables
            .buff_bucket_data
            .iter()
            .flat_map(|table| &table.rows)
            .map(|row| (row.buff_bucket_id.to_lowercase(), row))
            .collect();
        let status_rows = || {
            tables
                .status_effect_data
                .iter()
                .flat_map(|table| &table.rows)
        };
        Self {
            buckets: rows
                .iter()
                .filter(|(id, _)| !id.ends_with(PROBS_SUFFIX))
                .map(|(id, row)| {
                    let probs = rows.get(&format!("{id}{PROBS_SUFFIX}")).copied();
                    (id.clone(), bucket(row, probs))
                })
                .collect(),
            effects: status_rows()
                .map(|row| (row.status_id.to_lowercase(), row.status_id.clone()))
                .collect(),
            health_mods: status_rows()
                .filter_map(|row| Some((row.status_id.to_lowercase(), row.max_health_mod?)))
                .collect(),
            own: own_buckets(tables),
        }
    }

    /// The `StatusID` of status effect `id` (any case).
    pub fn effect(&self, id: &str) -> Option<&str> {
        self.effects.get(&id.to_lowercase()).map(String::as_str)
    }

    /// The status effects of bucket or status effect `id` at `potency`; `below` rolls. An id
    /// that is neither gives none.
    pub fn resolve(
        &self,
        id: &str,
        potency: f64,
        below: &mut impl FnMut(u32) -> u32,
    ) -> Vec<AppliedEffect> {
        let mut out = Vec::new();
        let kind = if self.effect(id).is_some() {
            EntryKind::Effect
        } else {
            EntryKind::Bucket
        };
        self.resolve_entry(kind, id, potency, 0, below, &mut out);
        out
    }

    fn resolve_entry(
        &self,
        kind: EntryKind,
        id: &str,
        potency: f64,
        depth: usize,
        below: &mut impl FnMut(u32) -> u32,
        out: &mut Vec<AppliedEffect>,
    ) {
        if kind == EntryKind::Effect {
            out.extend(self.effect(id).map(|status_id| AppliedEffect {
                status_id: status_id.to_owned(),
                potency,
            }));
            return;
        }
        let Some(bucket) = self
            .buckets
            .get(&id.to_lowercase())
            .filter(|_| depth <= MAX_BUCKET_DEPTH)
        else {
            return;
        };
        for entry in bucket.taken(below) {
            let at = potency * entry.potency;
            self.resolve_entry(entry.kind, &entry.id, at, depth + 1, below, out);
        }
    }

    /// The buffs of a new mob of vitals id `vitals_id` whose spawner gives `spawner`; `below`
    /// rolls. `None` for a mob without a bucket.
    pub fn of_spawn(
        &self,
        vitals_id: u32,
        spawner: Option<&SpawnerBuckets>,
        below: &mut impl FnMut(u32) -> u32,
    ) -> Option<SpawnBuffs> {
        let own = self
            .own
            .get(&vitals_id)
            .filter(|_| spawner.is_none_or(|spawner| !spawner.replaces_own));
        let effects: Vec<AppliedEffect> = own
            .into_iter()
            .flatten()
            .chain(spawner.into_iter().flat_map(|spawner| &spawner.ids))
            .flat_map(|id| self.resolve(id, DEFAULT_POTENCY, below))
            .collect();
        (!effects.is_empty()).then(|| SpawnBuffs {
            health_factor: effects.iter().fold(UNCHANGED, |factor, effect| {
                let health = self.health_mods.get(&effect.status_id.to_lowercase());
                factor + health.copied().unwrap_or_default() * effect.potency
            }),
            effects,
        })
    }
}

/// The `BuffBuckets` of each vitals row of `tables` that has some, by vitals id: a base row's
/// own, and each level row's base row's.
fn own_buckets(tables: &Tables) -> HashMap<u32, Vec<String>> {
    let base: HashMap<String, Vec<String>> = tables
        .vitals_base_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let ids: Vec<String> = row
                .buff_buckets
                .as_deref()?
                .split(LIST_SEPARATOR)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect();
            (!ids.is_empty()).then(|| (row.vitals_id.to_lowercase(), ids))
        })
        .collect();
    let of_level_rows = tables
        .vitals_level_variant_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let ids = base.get(&row.base_vitals_id.to_lowercase())?;
            Some((lowercase_crc32(&row.vitals_id), ids.clone()))
        });
    base.iter()
        .map(|(id, ids)| (lowercase_crc32(id), ids.clone()))
        .chain(of_level_rows)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::Table;

    const ELITE: &str = "Wolf_Elite";
    const ELITE_AT_60: &str = "Wolf_Elite_60";
    const HEALTH: &str = "Health_Buff";
    const ARMOR: &str = "Armor_Buff";
    const POOL: &str = "Pool_Buff";

    fn table<T: serde::de::DeserializeOwned>(rows: serde_json::Value) -> Vec<Table<T>> {
        vec![Table {
            source_path: String::new(),
            unique_id: String::new(),
            rows: serde_json::from_value(rows).expect("rows"),
        }]
    }

    fn effect(id: &str) -> serde_json::Value {
        let max_health = (id == HEALTH).then_some(0.25);
        serde_json::json!({ "status_id": id, "max_health_mod": max_health })
    }

    fn buckets() -> BuffBuckets {
        let one = |id: &str, table: &str, buffs: [(&str, &str); 2]| {
            serde_json::json!({
                "buff_bucket_id": id, "table_type": table,
                "buff1": buffs[0].0, "buff_type1": buffs[0].1, "buff_potency1": 1,
                "buff2": buffs[1].0, "buff_type2": buffs[1].1, "buff_potency2": 1,
            })
        };
        let probs = |id: &str, thresholds: [&str; 2]| {
            serde_json::json!({
                "buff_bucket_id": id, "max_roll": 100,
                "buff1": thresholds[0], "buff2": thresholds[1],
            })
        };
        let defence = [(HEALTH, "StatusEffect"), (ARMOR, "StatusEffect")];
        let pool = [(POOL, "StatusEffect"), ("NoSuch", "BuffBucket")];
        let tables = Tables {
            buff_bucket_data: table(serde_json::json!([
                one("Defence", "OR", defence),
                probs("Defence_Probs", ["0", "20"]),
                one("Pool", "AND", pool),
                probs("Pool_Probs", ["90", "0"]),
            ])),
            status_effect_data: table(serde_json::json!([HEALTH, ARMOR, POOL].map(effect))),
            vitals_base_data: table(serde_json::json!([{
                "vitals_id": ELITE, "buff_buckets": "Defence, Pool",
                "can_drop_loot": true, "health_initial": "1", "health_min": 0,
            }])),
            vitals_level_variant_data: table(serde_json::json!([{
                "vitals_id": ELITE_AT_60, "base_vitals_id": ELITE,
            }])),
            ..Tables::default()
        };
        BuffBuckets::from_tables(&tables)
    }

    /// The effects of the mob at 60 whose rolls are `rolls`, and its health factor.
    fn rolled(spawner: Option<&SpawnerBuckets>, rolls: &[u32]) -> Option<(Vec<String>, f64)> {
        let mut rolls = rolls.iter().copied();
        let buffs = buckets().of_spawn(lowercase_crc32(ELITE_AT_60), spawner, &mut |below| {
            let roll = rolls.next().expect("a roll");
            assert!(roll < below);
            roll
        })?;
        let ids = buffs.effects.into_iter().map(|effect| effect.status_id);
        Some((ids.collect(), buffs.health_factor))
    }

    #[test]
    fn a_level_row_rolls_the_buckets_of_its_base_row() {
        assert_eq!(
            rolled(None, &[19, 0]),
            Some((vec![HEALTH.to_owned()], 1.25))
        );
        assert_eq!(
            rolled(None, &[20, 90]),
            Some((vec![ARMOR.to_owned(), POOL.to_owned()], 1.0))
        );
    }

    #[test]
    fn a_spawner_adds_its_buckets_or_replaces_the_own_ones() {
        let mut spawner = SpawnerBuckets {
            ids: vec!["Pool".to_owned()],
            replaces_own: false,
        };
        let (added, _) = rolled(Some(&spawner), &[0, 89, 100]).expect("buffs");
        assert_eq!(added, [HEALTH, POOL]);
        spawner.replaces_own = true;
        assert_eq!(rolled(Some(&spawner), &[89]), None);
        assert_eq!(
            buckets().of_spawn(lowercase_crc32("Boar"), None, &mut |_| unreachable!()),
            None
        );
    }
}
