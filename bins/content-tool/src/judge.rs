// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool judge`: compares the tables of the content folder with the same tables of
//! another folder (a study's own recordings) and counts, per table and field, the values that
//! are equal, that differ and that only one side has. It writes nothing. It is a help for a
//! maker's author and no test: where the two differ, the game's own data is right until a proof
//! says otherwise, and the faults of the recordings that a proof names are listed apart
//! ([`TableRule::faults`]).
//!
//! Rows are matched by their key fields; of several rows with one key the nearest one counts. A
//! list of member states (hex of one bundle member each, or `component`, `class`, `body`) is
//! compared by component and class, and its counts are per class.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use nw_content::layout::{
    BREACH_TIERS, BuildFile, ContentLayout, DUNGEON_ENTRANCES, ENCOUNTER_OBJECTS, ENCOUNTER_ROOTS,
    INVASION_FORTS, MOB_PREFABS, OUTPOST_STRUCTURES, SHOT_ENTITIES, SPELL_SLICES, TOWN_PROPS,
    TOWN_STATIONS, WAR_FORTS,
};
use nw_content::service_table;
use nw_messages::BundleMember;
use serde_json::Value;

use crate::error::ToolError;

/// How far two numbers may be apart and count as equal (our choice: a centimetre, and more than
/// the rounding of a quantized height).
const NUMBER_TOLERANCE: f64 = 0.02;
/// The examples kept per field.
const EXAMPLES: usize = 3;

/// How the rows of one list of a table are matched.
#[derive(Debug, Clone, Copy)]
pub struct RowRule {
    /// The list's field; empty when the table is the list.
    pub list: &'static str,
    /// The fields that name a row (`a.b` for a field of an object).
    pub keys: &'static [&'static str],
}

/// A field where the recordings are known to be wrong or later than the first state.
#[derive(Debug, Clone, Copy)]
pub struct KnownFault {
    /// The start of the field's name.
    pub field: &'static str,
    /// Why.
    pub why: &'static str,
}

/// How one table is compared.
#[derive(Debug, Clone, Copy)]
pub struct TableRule {
    /// The table.
    pub file: BuildFile,
    /// Its lists.
    pub rows: &'static [RowRule],
    /// The known faults of its recordings.
    pub faults: &'static [KnownFault],
}

const fn rows(list: &'static str, keys: &'static [&'static str]) -> RowRule {
    RowRule { list, keys }
}

/// The delayed events of a recording that was made after the entity's delays ran.
const LATER_DELAY: KnownFault = KnownFault {
    field: "members[3139]",
    why: "recorded after the delay ran: the first state is the running delay",
};
/// The timelines of a recording that shows the state before the first play.
const TIMELINE_START: KnownFault = KnownFault {
    field: "members[1647]",
    why: "one slice is recorded stopped and playing: it plays right after its spawn",
};

/// The tables the judge knows.
pub const TABLE_RULES: &[TableRule] = &[
    TableRule {
        file: SPELL_SLICES,
        rows: &[rows("spells", &["spell"])],
        faults: &[LATER_DELAY, TIMELINE_START],
    },
    TableRule {
        file: SHOT_ENTITIES,
        rows: &[rows("shots", &["damage_row", "ranged_attack", "asset"])],
        faults: &[],
    },
    TableRule {
        file: TOWN_STATIONS,
        rows: &[
            rows("slots", &["territory", "upgrade"]),
            rows("slices", &["asset"]),
        ],
        faults: &[LATER_DELAY],
    },
    TableRule {
        file: TOWN_PROPS,
        rows: &[rows("props", &["asset", "members"])],
        faults: &[],
    },
    TableRule {
        file: BREACH_TIERS,
        rows: &[rows("", &["x", "y"])],
        faults: &[KnownFault {
            field: "difficulty",
            why: "the number is live: it follows the territory's level",
        }],
    },
    TableRule {
        file: DUNGEON_ENTRANCES,
        rows: &[rows("entrances", &["slice"])],
        faults: &[],
    },
    TableRule {
        file: ENCOUNTER_ROOTS,
        rows: &[rows("props", &["asset"])],
        faults: &[LATER_DELAY, TIMELINE_START],
    },
    TableRule {
        file: ENCOUNTER_OBJECTS,
        rows: &[rows("props", &["asset"])],
        faults: &[LATER_DELAY, TIMELINE_START],
    },
    TableRule {
        file: WAR_FORTS,
        rows: &[
            rows("forts", &["territory"]),
            rows("structure_kinds", &["asset"]),
            rows("level_droppers", &["capital"]),
            rows("encounter_turrets", &["asset"]),
        ],
        faults: &[],
    },
    TableRule {
        file: INVASION_FORTS,
        rows: &[rows("forts", &["territory"])],
        faults: &[KnownFault {
            field: "mob_level",
            why: "one level for all: each mob has the level of its own row",
        }],
    },
    TableRule {
        file: OUTPOST_STRUCTURES,
        rows: &[rows("kinds", &["blueprint"]), rows("maps", &["folder"])],
        faults: &[],
    },
    TableRule {
        file: MOB_PREFABS,
        rows: &[rows("", &["vitals_id", "asset"])],
        faults: &[LATER_DELAY, TIMELINE_START],
    },
];

/// The counts of one field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FieldCount {
    /// Rows where both sides hold the same value.
    pub equal: usize,
    /// Rows where they differ.
    pub differ: usize,
    /// Rows where only the content folder holds it.
    pub only_install: usize,
    /// Rows where only the recordings hold it.
    pub only_recorded: usize,
    /// Some of the rows that are not equal: the key, the content folder's value, the recorded
    /// one.
    pub examples: Vec<String>,
}

/// The comparison of one list of a table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListReport {
    /// The list's field.
    pub list: String,
    /// Rows on both sides.
    pub both: usize,
    /// The keys only the content folder has.
    pub only_install: usize,
    /// The keys only the recordings have.
    pub only_recorded: Vec<String>,
    /// The counts per field.
    pub fields: BTreeMap<String, FieldCount>,
}

/// The values of `value` by field path; the field name of a path without its row's own numbers
/// is its count's name.
fn leaves(value: &Value, path: &str, name: &str, into: &mut BTreeMap<String, (String, Value)>) {
    match value {
        Value::Object(fields) => {
            for (field, value) in fields {
                let joined = |start: &str| {
                    if start.is_empty() {
                        field.clone()
                    } else {
                        format!("{start}.{field}")
                    }
                };
                leaves(value, &joined(path), &joined(name), into);
            }
        }
        Value::Array(items) if items.iter().any(|item| !item.is_number()) => {
            for (index, item) in items.iter().enumerate() {
                match member_of(item) {
                    Some((component, class, body)) => {
                        into.insert(
                            format!("{path}[{component}:{class}]"),
                            (format!("{name}[{class}]"), Value::String(body)),
                        );
                    }
                    None => leaves(
                        item,
                        &format!("{path}[{index}]"),
                        &format!("{name}[]"),
                        into,
                    ),
                }
            }
        }
        _ => {
            into.insert(path.to_owned(), (name.to_owned(), value.clone()));
        }
    }
}

/// The component, class and body (hex) of the member state `item`; `None` when it is none.
fn member_of(item: &Value) -> Option<(u64, u64, String)> {
    if let Some(text) = item.as_str() {
        let bytes = hex::decode(text).ok()?;
        let (member, read) = BundleMember::read_from(&bytes).ok()?;
        let body = member.state.body().ok()?;
        return (read == bytes.len()).then(|| {
            (
                member.component,
                member.state.type_index(),
                hex::encode(body),
            )
        });
    }
    Some((
        item.get("component")?.as_u64()?,
        item.get("class")?.as_u64()?,
        item.get("body")?.as_str()?.to_owned(),
    ))
}

/// Whether two values are the same, numbers within [`NUMBER_TOLERANCE`].
fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => match (left.as_f64(), right.as_f64()) {
            (Some(left), Some(right)) => (left - right).abs() <= NUMBER_TOLERANCE,
            _ => left == right,
        },
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| same(left, right))
        }
        _ => left == right,
    }
}

/// The text of the field `path` of `row` in a key: a number to the metre.
fn key_part(row: &Value, path: &str) -> String {
    let value = path
        .split('.')
        .try_fold(row, |value, field| value.get(field));
    match value {
        Some(Value::Number(number)) => number
            .as_u64()
            .map(|number| number.to_string())
            .or_else(|| number.as_f64().map(|number| format!("{number:.0}")))
            .unwrap_or_default(),
        Some(Value::String(text)) => text.clone(),
        Some(value) => value.to_string(),
        None => String::new(),
    }
}

fn by_key<'a>(table: &'a Value, rule: &RowRule) -> BTreeMap<String, Vec<&'a Value>> {
    let list = if rule.list.is_empty() {
        Some(table)
    } else {
        table.get(rule.list)
    };
    let mut rows: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    for row in list.and_then(Value::as_array).into_iter().flatten() {
        let key = rule
            .keys
            .iter()
            .map(|path| key_part(row, path))
            .collect::<Vec<_>>()
            .join(" ");
        rows.entry(key).or_default().push(row);
    }
    rows
}

type Leaves = BTreeMap<String, (String, Value)>;

fn leaves_of(row: &Value) -> Leaves {
    let mut found = Leaves::new();
    leaves(row, "", "", &mut found);
    found
}

/// How many values of the two rows are not the same.
fn distance(install: &Leaves, recorded: &Leaves) -> usize {
    recorded
        .iter()
        .filter(|(path, (_, value))| {
            !install
                .get(*path)
                .is_some_and(|(_, other)| same(other, value))
        })
        .count()
}

/// Compares the list `rule` of two tables.
pub fn compare(rule: &RowRule, install: &Value, recorded: &Value) -> ListReport {
    let install = by_key(install, rule);
    let recorded = by_key(recorded, rule);
    let mut report = ListReport {
        list: rule.list.to_owned(),
        only_install: install
            .keys()
            .filter(|key| !recorded.contains_key(*key))
            .count(),
        ..ListReport::default()
    };
    for (key, rows) in &recorded {
        let Some(candidates) = install.get(key) else {
            report.only_recorded.push(key.clone());
            continue;
        };
        let candidates: Vec<Leaves> = candidates.iter().map(|row| leaves_of(row)).collect();
        for row in rows {
            let theirs = leaves_of(row);
            let Some(ours) = candidates.iter().min_by_key(|ours| distance(ours, &theirs)) else {
                continue;
            };
            report.both += 1;
            let paths: BTreeSet<&String> = ours.keys().chain(theirs.keys()).collect();
            for path in paths {
                let (left, right) = (ours.get(path), theirs.get(path));
                let Some((name, _)) = left.or(right) else {
                    continue;
                };
                let count = report.fields.entry(name.clone()).or_default();
                match (left, right) {
                    (Some((_, left)), Some((_, right))) if same(left, right) => {
                        count.equal += 1;
                        continue;
                    }
                    (Some(_), Some(_)) => count.differ += 1,
                    (Some(_), None) => count.only_install += 1,
                    _ => count.only_recorded += 1,
                }
                if count.examples.len() < EXAMPLES {
                    let text = |side: Option<&(String, Value)>| {
                        side.map_or_else(|| "-".to_owned(), |(_, value)| value.to_string())
                    };
                    count
                        .examples
                        .push(format!("{key}: {path}: {} | {}", text(left), text(right)));
                }
            }
        }
    }
    report
}

/// The comparison of one table.
#[derive(Debug, Clone)]
pub struct TableReport {
    /// The table's name.
    pub name: &'static str,
    /// Why there is no comparison.
    pub missing: Option<String>,
    /// Its lists.
    pub lists: Vec<ListReport>,
    /// The known faults of its recordings.
    pub faults: &'static [KnownFault],
}

impl fmt::Display for TableReport {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(out, "{}", self.name)?;
        if let Some(missing) = &self.missing {
            return writeln!(out, "  not compared: {missing}");
        }
        for list in &self.lists {
            writeln!(
                out,
                "  {}: {} rows on both sides, {} only install, {} only recorded {:?}",
                if list.list.is_empty() {
                    "rows"
                } else {
                    &list.list
                },
                list.both,
                list.only_install,
                list.only_recorded.len(),
                list.only_recorded.iter().take(EXAMPLES).collect::<Vec<_>>()
            )?;
            for (field, count) in &list.fields {
                let fault = self
                    .faults
                    .iter()
                    .find(|fault| field.starts_with(fault.field))
                    .map(|fault| format!(" (known: {})", fault.why))
                    .unwrap_or_default();
                writeln!(
                    out,
                    "    {field}: equal {}, differ {}, only install {}, only recorded {}{fault}",
                    count.equal, count.differ, count.only_install, count.only_recorded
                )?;
                for example in &count.examples {
                    writeln!(out, "      {example}")?;
                }
            }
        }
        Ok(())
    }
}

/// Compares every table of [`TABLE_RULES`] (or the one named `only`) of `install` with the one
/// of `recorded`.
///
/// # Errors
///
/// Returns [`ToolError`] when a table that is there cannot be read.
pub fn judge(
    install: &ContentLayout,
    recorded: &ContentLayout,
    only: Option<&str>,
) -> Result<Vec<TableReport>, ToolError> {
    let mut reports = Vec::new();
    for rule in TABLE_RULES {
        let name = rule.file.0.name;
        if only.is_some_and(|only| only != name) {
            continue;
        }
        let absent = [install, recorded]
            .into_iter()
            .map(|layout| layout.file(rule.file))
            .find(|path| !path.exists());
        if let Some(path) = absent {
            reports.push(TableReport {
                name,
                missing: Some(format!("no {}", path.display())),
                lists: Vec::new(),
                faults: rule.faults,
            });
            continue;
        }
        let ours: Value = service_table::load(install, rule.file)?;
        let theirs: Value = service_table::load(recorded, rule.file)?;
        reports.push(TableReport {
            name,
            missing: None,
            lists: rule
                .rows
                .iter()
                .map(|rows| compare(rows, &ours, &theirs))
                .collect(),
            faults: rule.faults,
        });
    }
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const RULE: RowRule = rows("spells", &["spell"]);

    #[test]
    fn counts_each_field_by_what_the_two_tables_hold() {
        let install = json!({"spells": [
            {"spell": 1, "speed": 10.0, "asset": "a", "members": ["0483310103000000"]},
            {"spell": 2, "speed": 5.0, "asset": "b", "extra": true},
            {"spell": 3}
        ]});
        let recorded = json!({"spells": [
            {"spell": 1, "speed": 10.01, "asset": "x", "members": ["04833101033c0000"]},
            {"spell": 2, "speed": 5.0, "asset": "b", "seen": 4},
            {"spell": 9}
        ]});
        let report = compare(&RULE, &install, &recorded);
        assert_eq!((report.both, report.only_install), (2, 1));
        assert_eq!(report.only_recorded, ["9"]);
        let count = |field: &str| {
            let count = &report.fields[field];
            (
                count.equal,
                count.differ,
                count.only_install,
                count.only_recorded,
            )
        };
        assert_eq!(count("speed"), (2, 0, 0, 0), "within the tolerance");
        assert_eq!(count("asset"), (1, 1, 0, 0));
        assert_eq!(
            count("members[3139]"),
            (0, 1, 0, 0),
            "by component and class"
        );
        assert_eq!(count("extra"), (0, 0, 1, 0));
        assert_eq!(count("seen"), (0, 0, 0, 1));
    }

    #[test]
    fn of_several_rows_with_one_key_the_nearest_counts() {
        let install = json!({"spells": [
            {"spell": 1, "parent": 7, "asset": "a"},
            {"spell": 1, "parent": 8, "asset": "b"}
        ]});
        let recorded = json!({"spells": [{"spell": 1, "asset": "b"}]});
        let report = compare(&RULE, &install, &recorded);
        assert_eq!(report.fields["asset"].equal, 1);
        assert_eq!(report.fields["asset"].differ, 0);
    }

    #[test]
    fn a_table_that_one_folder_lacks_is_named() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = ContentLayout::new(dir.path(), "1");
        let reports = judge(&layout, &layout, Some("spell-slices")).expect("reports");
        assert_eq!(reports.len(), 1);
        assert!(reports[0].missing.is_some());
    }
}
