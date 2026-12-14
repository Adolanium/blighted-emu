// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool check-tables`: reads every JSON table of the content folder of the pinned build
//! and reports what is wrong with it. It writes nothing.
//!
//! The checks, for each JSON table of the registry ([`FILES`]):
//!
//! - the file is there and is JSON;
//! - it loads with the servers' own loader, for the tables that [`typed_load`] knows;
//! - the ids of the lists in [`UNIQUE_IDS`] are there and are unique;
//! - the links of [`check_references`] name rows or level folders that exist;
//! - each `position` or `place` of three numbers (and the `x`/`y` of an object without `w`) lies
//!   in the open world map, except in the tables of local offsets ([`LOCAL_OFFSET_TABLES`]);
//! - the file still has the size the manifest recorded (a warning: changed since);
//! - with `--pack` (a realm pack zip): each pack row is still in the folder's table, unchanged.
//!   A merge may add rows; a pack row that is gone or changed is an error.
//!
//! Observed (our folder 25810808, 2026-12-10): no list of [`UNIQUE_IDS`] has a missing or
//! repeated id. Inferred: tables whose ids repeat on purpose (`mob-prefabs` `asset`, the tutorial
//! mobs' `asset`) are left out of it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::Path;

use nw_content::creature_animations::CreatureAnimations;
use nw_content::dungeon_gates::DungeonGates;
use nw_content::layout::{
    BuildFile, ContentFile, ContentLayout, FILES, FileRef, LevelFile, Scope, Source, pack_files,
};
use nw_content::level_doors::LevelDoors;
use nw_content::manifest::FileStamp;
use nw_content::player_attacks::PlayerAttacks;
use nw_world::quest_volumes::LevelQuestVolumes;
use nw_world::territory_areas::LevelTerritoryAreas;
use serde_json::Value;

use crate::realm_pack::make::parse_pack_table;
use crate::realm_pack::manifest::table_file_name;

/// The east and north edge of the open world map, m (`nw_world::map_tiles`).
pub const OPEN_WORLD_M: f64 = 14_336.0;
/// The heights a position may have, m (a wide band that only catches broken numbers).
const HEIGHT_RANGE_M: (f64, f64) = (-1_000.0, 5_000.0);
/// Findings shown for each file and kind; the rest are counted.
const SHOWN_PER_KIND: usize = 10;
/// The longest text of a lost pack row in a finding.
const ROW_TEXT_MAX: usize = 160;

/// The lists whose ids must be unique: table, list key (`None`: the top-level list), id key.
pub const UNIQUE_IDS: &[(&str, Option<&str>, &str)] = &[
    ("encounter-roots", Some("props"), "slice"),
    ("encounter-objects", Some("props"), "slice"),
    ("town-stations", Some("slices"), "slice"),
    ("town-stations", Some("slots"), "place"),
    ("spell-slices", Some("spells"), "spell"),
    ("dungeon-entrances", Some("entrances"), "slice"),
    ("dungeon-gate-rules", Some("levels"), "script_slice"),
    ("dungeon-gates", Some("levels"), "script_slice"),
    ("invasion-forts", Some("forts"), "territory"),
    ("war-forts", Some("forts"), "territory"),
    ("outpost-structures", Some("maps"), "folder"),
    ("leaderboards", Some("boards"), "board_id"),
    ("store", Some("mounts"), "entitlement"),
    ("store", Some("tokens"), "entitlement"),
    ("player-attacks", None, "tags"),
    ("player-sequences", Some("abilities"), "ability"),
    ("creature-animations", None, "asset"),
    ("ftue-entities", Some("asset_entities"), "retail_gde_ref"),
    ("ftue-entities", Some("mobs"), "retail_gde_ref"),
    ("level-doors", Some("doors"), "capital"),
];

/// The tables whose positions are offsets from a tile or map origin, not world places.
pub const LOCAL_OFFSET_TABLES: &[&str] = &["catacomb-tiles", "outpost-structures"];

/// How bad a finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// The servers can go wrong with it: the command fails.
    Error,
    /// Worth a look; the command still passes.
    Warning,
}

/// One thing found in one table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// How bad it is.
    pub severity: Severity,
    /// The table's path in the build folder (`wars/war-forts.json`).
    pub file: String,
    /// The kind of check (`json`, `load`, `unique`, `reference`, `position`, `manifest`,
    /// `pack`, `missing`).
    pub kind: &'static str,
    /// What is wrong.
    pub text: String,
}

/// What `check-tables` found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableReport {
    /// Tables read.
    pub files_checked: usize,
    /// Positions looked at.
    pub positions_checked: usize,
    /// Pack tables compared.
    pub pack_tables: usize,
    /// Rows of those pack tables.
    pub pack_rows: usize,
    /// Rows the folder has beyond the pack's (added by merges).
    pub merged_rows: usize,
    /// Everything found.
    pub findings: Vec<Finding>,
}

impl TableReport {
    /// The findings of `severity`.
    pub fn count(&self, severity: Severity) -> usize {
        self.findings
            .iter()
            .filter(|finding| finding.severity == severity)
            .count()
    }

    /// The report to print: the findings (at most [`SHOWN_PER_KIND`] for each file and kind,
    /// then a count of the rest) and a summary line.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let mut shown: HashMap<(&str, &str), usize> = HashMap::new();
        let mut hidden: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        let mut sorted: Vec<&Finding> = self.findings.iter().collect();
        sorted.sort_by(|a, b| (a.severity, &a.file).cmp(&(b.severity, &b.file)));
        for finding in sorted {
            let key = (finding.file.as_str(), finding.kind);
            let seen = shown.entry(key).or_default();
            *seen += 1;
            if *seen > SHOWN_PER_KIND {
                *hidden.entry(key).or_default() += 1;
                continue;
            }
            let label = match finding.severity {
                Severity::Error => "ERROR",
                Severity::Warning => "WARN ",
            };
            lines.push(format!(
                "{label} {} [{}] {}",
                finding.file, finding.kind, finding.text
            ));
        }
        for ((file, kind), count) in hidden {
            lines.push(format!("      {file} [{kind}] ... and {count} more"));
        }
        if self.pack_tables > 0 {
            lines.push(format!(
                "pack: {} tables, {} pack rows, {} rows added by merges",
                self.pack_tables, self.pack_rows, self.merged_rows
            ));
        }
        lines.push(format!(
            "checked {} tables, {} positions: {} errors, {} warnings",
            self.files_checked,
            self.positions_checked,
            self.count(Severity::Error),
            self.count(Severity::Warning)
        ));
        lines
    }

    fn add(&mut self, severity: Severity, file: &str, kind: &'static str, text: String) {
        self.findings.push(Finding {
            severity,
            file: file.to_owned(),
            kind,
            text,
        });
    }
}

/// One JSON table of the folder: its registry name, level, path in the build folder and value.
struct Loaded {
    name: &'static str,
    level: Option<String>,
    file: String,
    value: Value,
}

/// Checks every JSON table of `layout`, and with `pack` (a realm pack zip) the pack rows.
pub fn check_tables(layout: &ContentLayout, pack: Option<&Path>) -> TableReport {
    let mut report = TableReport::default();
    let manifest = layout.read_manifest().unwrap_or_else(|error| {
        report.add(
            Severity::Warning,
            "manifest.json",
            "manifest",
            format!("does not read: {error}"),
        );
        None
    });
    let mut loaded = Vec::new();
    for file in FILES
        .iter()
        .copied()
        .filter(|file| file.extension() == ".json")
    {
        for file_ref in refs_of(layout, file, &mut report) {
            let path = layout.path(&file_ref);
            let shown = path
                .strip_prefix(layout.build_dir())
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(error) => {
                    let missing = error.kind() == std::io::ErrorKind::NotFound;
                    let severity = if missing && file.source != Source::Pack {
                        Severity::Warning
                    } else {
                        Severity::Error
                    };
                    report.add(severity, &shown, "missing", error.to_string());
                    continue;
                }
            };
            report.files_checked += 1;
            if let Some(entry) = manifest
                .as_ref()
                .and_then(|manifest| manifest.files.get(&file_ref.key()))
                && let Some(recorded) = &entry.stamp
                && let Some(now) = FileStamp::of(&path)
                && now.size != recorded.size
            {
                report.add(
                    Severity::Warning,
                    &shown,
                    "manifest",
                    format!(
                        "{} bytes, the manifest recorded {} (changed since)",
                        now.size, recorded.size
                    ),
                );
            }
            let value = match serde_json::from_str::<Value>(&text) {
                Ok(value) => value,
                Err(error) => {
                    report.add(Severity::Error, &shown, "json", error.to_string());
                    continue;
                }
            };
            if let Some(Err(reason)) = typed_load(file.name, &text) {
                report.add(Severity::Error, &shown, "load", reason);
            }
            loaded.push(Loaded {
                name: file.name,
                level: file_ref.level.clone(),
                file: shown,
                value,
            });
        }
    }
    for table in &loaded {
        check_unique(table.name, &table.file, &table.value, &mut report);
        if !LOCAL_OFFSET_TABLES.contains(&table.name) {
            check_positions(&table.file, &table.value, &mut report);
        }
    }
    check_references(&loaded, &level_folders(layout), &mut report);
    if let Some(pack) = pack {
        check_pack(layout, pack, &loaded, &mut report);
    }
    report
}

/// The files of `file` in `layout`: one for the build, or one for each level folder that has it.
fn refs_of(
    layout: &ContentLayout,
    file: &'static ContentFile,
    report: &mut TableReport,
) -> Vec<FileRef> {
    match file.scope {
        Scope::Build | Scope::FixedLevel(_) => vec![FileRef::build(BuildFile(file))],
        Scope::Level => match layout.levels_with(LevelFile(file)) {
            Ok(levels) => levels
                .iter()
                .map(|level| FileRef::level(LevelFile(file), level))
                .collect(),
            Err(error) => {
                report.add(Severity::Error, file.name, "missing", error.to_string());
                Vec::new()
            }
        },
    }
}

/// The level folders of the build folder.
fn level_folders(layout: &ContentLayout) -> BTreeSet<String> {
    std::fs::read_dir(layout.build_dir().join("levels"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.path().is_dir())
                .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Loads table `name` with the servers' loader; `None` for a table with no loader here.
fn typed_load(name: &str, text: &str) -> Option<Result<(), String>> {
    fn done<T, E: std::fmt::Display>(result: Result<T, E>) -> Result<(), String> {
        result.map(drop).map_err(|error| error.to_string())
    }
    Some(match name {
        "player-attacks" => done(PlayerAttacks::parse(text)),
        "creature-animations" => done(CreatureAnimations::parse(text)),
        "dungeon-gates" => done(DungeonGates::parse(text)),
        "level-doors" => done(LevelDoors::parse(text)),
        "quest-volumes" => done(LevelQuestVolumes::parse(text)),
        "territory-areas" => done(LevelTerritoryAreas::parse(text)),
        _ if pack_files().any(|file| file.name == name) => done(parse_pack_table(name, text)),
        _ => return None,
    })
}

/// The rows of list `list` of `value` (`None`: `value` itself is the list).
fn rows_of<'a>(value: &'a Value, list: Option<&str>) -> &'a [Value] {
    match list {
        Some(key) => value.get(key),
        None => Some(value),
    }
    .and_then(Value::as_array)
    .map_or(&[][..], Vec::as_slice)
}

/// The [`UNIQUE_IDS`] rules of table `name`.
pub fn check_unique(name: &str, file: &str, value: &Value, report: &mut TableReport) {
    for (_, list, key) in UNIQUE_IDS.iter().filter(|(table, _, _)| *table == name) {
        let list_name = list.unwrap_or("rows");
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        for row in rows_of(value, *list) {
            match row.get(*key) {
                Some(id) if !id.is_null() => *seen.entry(id.to_string()).or_default() += 1,
                _ => report.add(
                    Severity::Error,
                    file,
                    "unique",
                    format!("a row of `{list_name}` has no `{key}`"),
                ),
            }
        }
        for (id, count) in seen.into_iter().filter(|(_, count)| *count > 1) {
            report.add(
                Severity::Error,
                file,
                "unique",
                format!("`{list_name}` has {key} {id} {count} times"),
            );
        }
    }
}

/// One position found in a table: its JSON path, east/north/height, and whether it has a height.
type Position = (String, [f64; 3], bool);

/// The positions of `value`: each `position` or `place` of three numbers, and each object with
/// number `x` and `y` and no `w` (a rotation has `w`), with its JSON path.
fn positions(value: &Value, path: &mut String, out: &mut Vec<Position>) {
    match value {
        Value::Object(map) => {
            if let (Some(x), Some(y)) = (
                map.get("x").and_then(Value::as_f64),
                map.get("y").and_then(Value::as_f64),
            ) && !map.contains_key("w")
            {
                let z = map.get("z").and_then(Value::as_f64);
                out.push((path.clone(), [x, y, z.unwrap_or(0.0)], z.is_some()));
            }
            for (key, inner) in map {
                let len = path.len();
                path.push('.');
                path.push_str(key);
                match inner.as_array().map(Vec::as_slice) {
                    Some([x, y, z])
                        if (key == "position" || key == "place")
                            && x.is_number()
                            && y.is_number()
                            && z.is_number() =>
                    {
                        let at = [x, y, z].map(|n| n.as_f64().unwrap_or(f64::NAN));
                        out.push((path.clone(), at, true));
                    }
                    _ => positions(inner, path, out),
                }
                path.truncate(len);
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                let len = path.len();
                path.push_str(&format!("[{index}]"));
                positions(item, path, out);
                path.truncate(len);
            }
        }
        _ => {}
    }
}

/// Each position of `value` lies in the open world map.
pub fn check_positions(file: &str, value: &Value, report: &mut TableReport) {
    let mut found = Vec::new();
    positions(value, &mut String::new(), &mut found);
    report.positions_checked += found.len();
    for (path, [x, y, z], has_height) in found {
        let east_north = (0.0..=OPEN_WORLD_M).contains(&x) && (0.0..=OPEN_WORLD_M).contains(&y);
        let height = !has_height || (HEIGHT_RANGE_M.0..=HEIGHT_RANGE_M.1).contains(&z);
        if !(east_north && height) {
            report.add(
                Severity::Error,
                file,
                "position",
                format!("{path} = [{x}, {y}, {z}] is outside the map"),
            );
        }
    }
}

/// The text values of `key` in the rows of list `list` of `value`.
fn ids_of(value: &Value, list: Option<&str>, key: &str) -> BTreeSet<String> {
    rows_of(value, list)
        .iter()
        .filter_map(|row| row.get(key).and_then(Value::as_str))
        .map(str::to_owned)
        .collect()
}

/// The links between tables, and from tables to level folders.
fn check_references(loaded: &[Loaded], levels: &BTreeSet<String>, report: &mut TableReport) {
    let table = |name: &str| {
        loaded
            .iter()
            .find(|table| table.name == name && table.level.is_none())
    };
    let mut level_refs: Vec<(&str, String, String)> = Vec::new();
    if let Some(gates) = table("dungeon-gates") {
        for level in ids_of(&gates.value, Some("levels"), "level") {
            level_refs.push((&gates.file, "a gate level".to_owned(), level));
        }
    }
    if let Some(scripts) = table("dungeon-scripts")
        && let Some(modes) = scripts.value.get("game_modes").and_then(Value::as_object)
    {
        for (mode, row) in modes {
            if let Some(level) = row.get("level").and_then(Value::as_str) {
                level_refs.push((
                    &scripts.file,
                    format!("game mode `{mode}`"),
                    level.to_owned(),
                ));
            }
        }
    }
    if let Some(structures) = table("outpost-structures") {
        for level in ids_of(&structures.value, Some("maps"), "folder") {
            level_refs.push((&structures.file, "an Outpost Rush map".to_owned(), level));
        }
    }
    if let Some(areas) = table("effect-areas")
        && let Some(by_level) = areas.value.get("levels").and_then(Value::as_object)
    {
        for level in by_level.keys() {
            level_refs.push((&areas.file, "an effect area list".to_owned(), level.clone()));
        }
    }
    for (file, what, level) in level_refs {
        if !levels.contains(&level) {
            report.add(
                Severity::Error,
                file,
                "reference",
                format!("{what} names level `{level}`, which has no level folder"),
            );
        }
    }
    if let (Some(rules), Some(gates)) = (table("dungeon-gate-rules"), table("dungeon-gates")) {
        let known = ids_of(&gates.value, Some("levels"), "script_slice");
        for slice in ids_of(&rules.value, Some("levels"), "script_slice") {
            if !known.contains(&slice) {
                report.add(
                    Severity::Error,
                    &rules.file,
                    "reference",
                    format!("gate rules for `{slice}`, which dungeon-gates does not have"),
                );
            }
        }
    }
    if let (Some(ftue), Some(prefabs)) = (table("ftue-entities"), table("mob-prefabs")) {
        let known = ids_of(&prefabs.value, None, "asset");
        for asset in ids_of(&ftue.value, Some("mobs"), "asset") {
            if !known.contains(&asset) {
                report.add(
                    Severity::Error,
                    &ftue.file,
                    "reference",
                    format!("tutorial mob asset {asset} is not in mob-prefabs"),
                );
            }
        }
    }
}

/// The rows of a table for the pack compare: the top-level list, or each top-level list by its
/// key; each row as its JSON text.
pub fn table_rows(value: &Value) -> BTreeMap<String, Vec<String>> {
    let mut lists = BTreeMap::new();
    match value {
        Value::Array(rows) => {
            lists.insert(String::new(), rows.iter().map(Value::to_string).collect());
        }
        Value::Object(map) => {
            for (key, inner) in map {
                if let Some(rows) = inner.as_array() {
                    lists.insert(key.clone(), rows.iter().map(Value::to_string).collect());
                }
            }
        }
        _ => {}
    }
    lists
}

/// The rows of `pack` that `folder` lost or changed (list, row), the pack's row count, and the
/// rows `folder` has beyond the pack's.
pub fn pack_rows_lost(pack: &Value, folder: &Value) -> (Vec<(String, String)>, usize, usize) {
    let folder_lists = table_rows(folder);
    let mut lost = Vec::new();
    let (mut pack_rows, mut added) = (0, 0);
    for (list, rows) in table_rows(pack) {
        pack_rows += rows.len();
        let mut have: HashMap<&str, usize> = HashMap::new();
        for row in folder_lists.get(&list).map_or(&[][..], Vec::as_slice) {
            *have.entry(row.as_str()).or_default() += 1;
        }
        for row in &rows {
            match have.get_mut(row.as_str()) {
                Some(count) if *count > 0 => *count -= 1,
                _ => lost.push((list.clone(), row.clone())),
            }
        }
        added += have.values().sum::<usize>();
    }
    (lost, pack_rows, added)
}

/// Compares each pack table of the zip `pack` with the folder's table.
fn check_pack(layout: &ContentLayout, pack: &Path, loaded: &[Loaded], report: &mut TableReport) {
    let shown = pack.to_string_lossy().into_owned();
    let entries = match read_zip(pack) {
        Ok(entries) => entries,
        Err(error) => {
            report.add(
                Severity::Error,
                &shown,
                "pack",
                format!("does not read: {error}"),
            );
            return;
        }
    };
    for file in pack_files() {
        let entry = table_file_name(file.name, layout.client_build());
        let Some(bytes) = entries.get(&entry) else {
            report.add(Severity::Warning, &shown, "pack", format!("has no {entry}"));
            continue;
        };
        let Ok(pack_value) = serde_json::from_slice::<Value>(bytes) else {
            report.add(
                Severity::Error,
                &shown,
                "pack",
                format!("{entry} is not JSON"),
            );
            continue;
        };
        let Some(table) = loaded.iter().find(|table| table.name == file.name) else {
            continue;
        };
        let (lost, rows, added) = pack_rows_lost(&pack_value, &table.value);
        report.pack_tables += 1;
        report.pack_rows += rows;
        report.merged_rows += added;
        for (list, mut row) in lost {
            row.truncate(row.floor_char_boundary(ROW_TEXT_MAX));
            let list_name = if list.is_empty() { "rows" } else { &list };
            report.add(
                Severity::Error,
                &table.file,
                "pack",
                format!("pack row of `{list_name}` is gone or changed: {row}"),
            );
        }
    }
}

/// Each entry of the zip at `path`, by name.
fn read_zip(path: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|error| error.to_string())?;
    let mut entries = BTreeMap::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|error| error.to_string())?;
        let name = entry
            .name()
            .map_err(|error| error.to_string())?
            .into_owned();
        let mut bytes = Vec::new();
        entry
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        entries.insert(name, bytes);
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn errors(report: &TableReport, kind: &str) -> usize {
        report
            .findings
            .iter()
            .filter(|finding| finding.kind == kind && finding.severity == Severity::Error)
            .count()
    }

    #[test]
    fn a_repeated_id_and_a_row_without_one_are_errors() {
        let mut report = TableReport::default();
        let value = json!({"forts": [{"territory": 4}, {"territory": 4}, {"other": 1}]});
        check_unique("war-forts", "wars/war-forts.json", &value, &mut report);
        assert_eq!(errors(&report, "unique"), 2);
        let mut clean = TableReport::default();
        check_unique(
            "war-forts",
            "wars/war-forts.json",
            &json!({"forts": [{"territory": 4}, {"territory": 5}]}),
            &mut clean,
        );
        assert!(clean.findings.is_empty());
    }

    #[test]
    fn a_position_off_the_map_is_an_error_and_a_rotation_is_no_position() {
        let mut report = TableReport::default();
        let value = json!({
            "doors": [
                {"position": [2436.0, 1184.0, 44.0]},
                {"position": [-5.0, 100.0, 40.0]},
                {"position": [100.0, 100.0, 1.0e9]},
                {"rotation": {"x": -0.5, "y": 0.5, "z": 0.5, "w": 0.5}}
            ],
            "volumes": [{"place": [[1.0, 0.0, 0.0, 5.0], [0.0, 1.0, 0.0, 6.0], [0.0, 0.0, 1.0, 7.0]]}],
            "tiers": [{"x": 99999.0, "y": 10.0}]
        });
        check_positions("levels/x/doors.json", &value, &mut report);
        assert_eq!(report.positions_checked, 4);
        assert_eq!(errors(&report, "position"), 3);
    }

    #[test]
    fn a_merge_may_add_rows_but_not_change_a_pack_row() {
        let pack = json!({"props": [{"slice": "a", "cards": 1}, {"slice": "b", "cards": 2}]});
        let merged = json!({"props": [
            {"slice": "a", "cards": 1},
            {"slice": "b", "cards": 2},
            {"slice": "c", "cards": 3}
        ]});
        let (lost, rows, added) = pack_rows_lost(&pack, &merged);
        assert!(lost.is_empty());
        assert_eq!((rows, added), (2, 1));
        let changed = json!({"props": [{"slice": "a", "cards": 1}, {"slice": "b", "cards": 9}]});
        let (lost, _, added) = pack_rows_lost(&pack, &changed);
        assert_eq!(lost.len(), 1);
        assert!(lost[0].1.contains("\"b\""));
        assert_eq!(added, 1, "the changed row counts as an added one");
        let (lost, _, _) =
            pack_rows_lost(&json!({"forts": [{"territory": 4}]}), &json!({"forts": []}));
        assert_eq!(lost.len(), 1, "an empty table loses the pack rows");
    }

    #[test]
    fn a_folder_with_a_broken_and_an_empty_table_fails_and_says_why() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = ContentLayout::new(dir.path(), "1");
        let wars = layout.build_dir().join("wars");
        std::fs::create_dir_all(&wars).expect("wars");
        std::fs::write(wars.join("war-forts.json"), "{not json").expect("write");
        std::fs::write(wars.join("invasion-forts.json"), r#"{"forts": []}"#).expect("write");
        let report = check_tables(&layout, None);
        assert_eq!(errors(&report, "json"), 1, "{:?}", report.findings);
        assert!(
            errors(&report, "missing") > 0,
            "the other pack tables are missing"
        );
        let lines = report.lines();
        assert!(
            lines
                .last()
                .expect("summary")
                .starts_with("checked 2 tables"),
            "{lines:?}"
        );
        assert!(report.count(Severity::Error) > 0);
    }

    #[test]
    fn a_gate_rule_and_a_level_without_a_target_are_reference_errors() {
        let loaded = vec![
            Loaded {
                name: "dungeon-gates",
                level: None,
                file: "instances/dungeon-gates.json".to_owned(),
                value: json!({"levels": [{"script_slice": "s1", "level": "made_up_dungeon"}]}),
            },
            Loaded {
                name: "dungeon-gate-rules",
                level: None,
                file: "instances/dungeon-gate-rules.json".to_owned(),
                value: json!({"levels": [{"script_slice": "s1"}, {"script_slice": "s2"}]}),
            },
        ];
        let mut report = TableReport::default();
        check_references(&loaded, &BTreeSet::new(), &mut report);
        assert_eq!(errors(&report, "reference"), 2, "{:?}", report.findings);
        let mut clean = TableReport::default();
        check_references(
            &loaded[..1],
            &BTreeSet::from(["made_up_dungeon".to_owned()]),
            &mut clean,
        );
        assert!(clean.findings.is_empty());
    }
}
