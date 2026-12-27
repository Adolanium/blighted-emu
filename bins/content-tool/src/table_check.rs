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
//!   in the open world map, with the exceptions in [`check_positions`] and [`LOCAL_OFFSET_TABLES`];
//! - each of the shots that a fragment has for one damage row is named by the player's script (a
//!   warning: the sim would fire the row's first shot for it);
//! - the file still has the size the manifest recorded (a warning: changed since).
//!
//! Observed (our folder 25810808, 2026-12-10): no list of [`UNIQUE_IDS`] has a missing or
//! repeated id. Inferred: tables whose ids repeat on purpose (`mob-prefabs` `asset`, the tutorial
//! mobs' `asset`) are left out of it.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use nw_content::creature_animations::CreatureAnimations;
use nw_content::dungeon_entrances::DungeonEntrances;
use nw_content::dungeon_gates::DungeonGates;
use nw_content::invasion_forts::InvasionForts;
use nw_content::layout::{
    BuildFile, ContentFile, ContentLayout, FILES, FileRef, LevelFile, PLAYER_SCRIPT, Scope,
};
use nw_content::level_doors::LevelDoors;
use nw_content::manifest::FileStamp;
use nw_content::mob_prefabs::MobPrefabs;
use nw_content::outpost_structures::OutpostStructures;
use nw_content::player_attacks::PlayerAttacks;
use nw_content::shot_entities::ShotEntities;
use nw_content::spell_slices::SpellSlices;
use nw_content::town_props::TownProps;
use nw_content::town_stations::TownStations;
use nw_content::war_forts::WarForts;
use nw_formats::objectstream::lowercase_crc32;
use nw_world::quest_volumes::LevelQuestVolumes;
use nw_world::territory_areas::LevelTerritoryAreas;
use nw_world::tutorial_level::TutorialLevel;
use serde_json::Value;

/// The east and north edge of the open world map, m (`nw_world::map_tiles`).
pub const OPEN_WORLD_M: f64 = 14_336.0;
/// The heights a position may have, m (a wide band that only catches broken numbers).
const HEIGHT_RANGE_M: (f64, f64) = (-1_000.0, 5_000.0);
/// Findings shown for each file and kind; the rest are counted.
const SHOWN_PER_KIND: usize = 10;

/// The lists whose ids must be unique: table, list key (`None`: the top-level list), id key.
pub const UNIQUE_IDS: &[(&str, Option<&str>, &str)] = &[
    ("encounter-roots", Some("props"), "slice"),
    ("encounter-objects", Some("props"), "slice"),
    ("town-stations", Some("slices"), "slice"),
    ("town-stations", Some("slots"), "place"),
    ("spell-slices", Some("spells"), "spell"),
    ("dungeon-entrances", Some("entrances"), "slice"),
    ("dungeon-gates", Some("levels"), "script_slice"),
    ("invasion-forts", Some("forts"), "territory"),
    ("war-forts", Some("forts"), "territory"),
    ("outpost-structures", Some("maps"), "folder"),
    ("leaderboards", Some("boards"), "board_id"),
    ("store", Some("mounts"), "entitlement"),
    ("store", Some("tokens"), "entitlement"),
    ("player-attacks", Some("stances"), "tags"),
    ("creature-animations", None, "asset"),
    ("level-doors", Some("doors"), "capital"),
];

/// The lists whose ids may repeat under another parent row: table, list key, parent key.
const PARENT_KEYS: &[(&str, &str, &str)] = &[("spell-slices", "spells", "parent")];

/// The tables whose positions are offsets from a tile or map origin, not world places.
pub const LOCAL_OFFSET_TABLES: &[&str] = &["catacomb-tiles", "outpost-structures"];

/// The lists whose rows can lie off the map: table, list key. A script's named place can be a
/// folder entity of the script slice, put anywhere (Observed: `Encounters` of the dunwood level
/// at y -451).
const OFF_MAP_LISTS: &[(&str, &str)] = &[("dungeon-gates", "places")];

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
    /// `missing`, `shot`).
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

/// Checks every JSON table of `layout`.
pub fn check_tables(layout: &ContentLayout) -> TableReport {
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
                    report.add(Severity::Error, &shown, "missing", error.to_string());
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
            check_positions(table.name, &table.file, &table.value, &mut report);
        }
    }
    check_references(&loaded, &level_folders(layout), &mut report);
    if let Ok(script) = std::fs::read(layout.file(PLAYER_SCRIPT)) {
        for table in &loaded {
            check_shot_names(&table.file, &table.value, &script, &mut report);
        }
    }
    report
}

/// The shots in `value` that share fragment and damage row and whose name the bytes of the
/// player's `script` do not hold.
fn check_shot_names(file: &str, value: &Value, script: &[u8], report: &mut TableReport) {
    let mut names = BTreeSet::new();
    shots_of_one_row(value, &mut names);
    for (fragment, row, name) in names {
        // the script file writes a number as postcard does
        let crc = postcard::to_allocvec(&lowercase_crc32(&name)).expect("a number");
        if !script.windows(crc.len()).any(|bytes| bytes == crc) {
            report.add(
                Severity::Warning,
                file,
                "shot",
                format!("{fragment}: the script does not name `{name}` of row {row}"),
            );
        }
    }
}

/// Adds the fragment, the damage row and the name of each shot in `value` whose row has two or
/// more shot names in its fragment.
fn shots_of_one_row(value: &Value, out: &mut BTreeSet<(String, String, String)>) {
    let text = |of: &Value, key: &str| {
        of.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    if let Some(cases) = value.get("hit_cases").and_then(Value::as_array) {
        let mut by_row: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for case in cases {
            let name = text(case, "shot_name");
            if !name.is_empty() {
                by_row
                    .entry(text(case, "damage_row"))
                    .or_default()
                    .insert(name);
            }
        }
        for (row, names) in by_row.into_iter().filter(|(_, names)| names.len() > 1) {
            let fragment = text(value, "fragment");
            out.extend(
                names
                    .into_iter()
                    .map(|name| (fragment.clone(), row.clone(), name)),
            );
        }
    }
    match value {
        Value::Array(items) => items.iter().for_each(|item| shots_of_one_row(item, out)),
        Value::Object(fields) => fields
            .values()
            .for_each(|field| shots_of_one_row(field, out)),
        _ => {}
    }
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
        "mob-prefabs" => done(MobPrefabs::parse(text)),
        "ftue-entities" => done(TutorialLevel::parse(text)),
        "town-props" | "encounter-roots" | "encounter-objects" => done(TownProps::parse(text)),
        "spell-slices" => done(SpellSlices::parse(text)),
        "shot-entities" => done(ShotEntities::parse(text)),
        "dungeon-entrances" => done(DungeonEntrances::parse(text)),
        "invasion-forts" => done(InvasionForts::parse(text)),
        "war-forts" => done(WarForts::parse(text)),
        "outpost-structures" => done(OutpostStructures::parse(text)),
        "town-stations" => done(TownStations::parse(text)),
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
        let parent = PARENT_KEYS
            .iter()
            .find(|(table, of, _)| *table == name && *of == list_name)
            .map(|(_, _, parent)| *parent);
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        for row in rows_of(value, *list) {
            match row.get(*key) {
                Some(id) if !id.is_null() => {
                    let under = parent.and_then(|parent| row.get(parent));
                    let shown = match under {
                        Some(parent) => format!("{id} of parent {parent}"),
                        None => id.to_string(),
                    };
                    *seen.entry(shown).or_default() += 1;
                }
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

/// Check world positions and signed offsets in quest guide slices. Skip the lists in
/// [`OFF_MAP_LISTS`].
pub fn check_positions(name: &str, file: &str, value: &Value, report: &mut TableReport) {
    let mut found = Vec::new();
    positions(value, &mut String::new(), &mut found);
    for (_, list) in OFF_MAP_LISTS.iter().filter(|(table, _)| *table == name) {
        let rows = format!(".{list}[");
        found.retain(|(path, _, _)| !path.contains(&rows));
    }
    report.positions_checked += found.len();
    for (path, [x, y, z], has_height) in found {
        // GuideArea::spawned turns these offsets into world positions at spawn time.
        let local =
            name == "quest-guide" && path.starts_with(".slice_areas.") && path.ends_with("].place");
        let minimum = if local { -OPEN_WORLD_M } else { 0.0 };
        let bounds = minimum..=OPEN_WORLD_M;
        let east_north = bounds.contains(&x) && bounds.contains(&y);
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
    if let (Some(ftue), Some(prefabs)) = (table("ftue-entities"), table("mob-prefabs")) {
        let known = ids_of(&prefabs.value, None, "asset");
        for asset in ids_of(&ftue.value, Some("creatures"), "asset") {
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
    fn a_shot_of_a_shared_row_that_the_script_does_not_name_is_a_warning() {
        let case = |row: &str, name: &str| json!({ "damage_row": row, "shot_name": name });
        let table = json!({ "stances": [
            { "fragment": "Blast", "hit_cases": [case("Row", "Plain"), case("Row", "Upgraded")] },
            { "fragment": "Alone", "hit_cases": [case("RowA", "A"), case("RowB", "B")] },
        ] });
        let script = postcard::to_allocvec(&lowercase_crc32("Plain")).expect("a number");
        let mut report = TableReport::default();
        check_shot_names("player-attacks.json", &table, &script, &mut report);
        let [finding] = report.findings.as_slice() else {
            panic!("{:?}", report.findings);
        };
        assert_eq!(finding.severity, Severity::Warning);
        assert!(
            finding.text.contains("`Upgraded` of row Row"),
            "{}",
            finding.text
        );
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
        check_positions("level-doors", "levels/x/doors.json", &value, &mut report);
        assert_eq!(report.positions_checked, 4);
        assert_eq!(errors(&report, "position"), 3);
    }

    #[test]
    fn quest_slice_places_are_offsets_and_placed_areas_use_world_coordinates() {
        let mut report = TableReport::default();
        let offset = json!({"place": [-3.0, -4.0, 2.0]});
        let value = json!({
            "slice_areas": {"asset": [
                offset,
                {"place": [-20000.0, 0.0, 0.0]},
                {"place": [0.0, 0.0, 99999.0]}
            ]},
            "areas": [offset]
        });
        check_positions("quest-guide", "quest-guide.json", &value, &mut report);
        assert_eq!(report.positions_checked, 4);
        assert_eq!(errors(&report, "position"), 3);
        for path in [
            ".areas[0].place",
            ".slice_areas.asset[1].place",
            ".slice_areas.asset[2].place",
        ] {
            assert!(report.findings.iter().any(|f| f.text.starts_with(path)));
        }
    }

    #[test]
    fn a_script_s_place_can_lie_off_the_map_and_a_gate_cannot() {
        let mut report = TableReport::default();
        let row = json!([{"position": [100.0, -451.0, -97.0]}]);
        let value = json!({"levels": [{"places": row, "gates": row}]});
        check_positions("dungeon-gates", "gates.json", &value, &mut report);
        assert_eq!(errors(&report, "position"), 1);
    }

    #[test]
    fn a_spell_has_one_slice_under_each_parent() {
        let mut report = TableReport::default();
        let value = json!({"spells": [
            {"spell": 7, "parent": 1},
            {"spell": 7, "parent": 2},
            {"spell": 7},
        ]});
        check_unique("spell-slices", "spells.json", &value, &mut report);
        assert!(report.findings.is_empty(), "{:?}", report.findings);
        let value = json!({"spells": [{"spell": 7, "parent": 1}, {"spell": 7, "parent": 1}]});
        check_unique("spell-slices", "spells.json", &value, &mut report);
        assert_eq!(errors(&report, "unique"), 1);
    }

    #[test]
    fn a_folder_with_a_broken_and_an_empty_table_fails_and_says_why() {
        let dir = tempfile::tempdir().expect("dir");
        let layout = ContentLayout::new(dir.path(), "1");
        let wars = layout.build_dir().join("wars");
        std::fs::create_dir_all(&wars).expect("wars");
        std::fs::write(wars.join("war-forts.json"), "{not json").expect("write");
        std::fs::write(wars.join("invasion-forts.json"), r#"{"forts": []}"#).expect("write");
        let report = check_tables(&layout);
        assert_eq!(errors(&report, "json"), 1, "{:?}", report.findings);
        assert!(
            errors(&report, "missing") > 0,
            "the other tables are missing"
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
    fn a_gate_level_without_a_folder_is_a_reference_error() {
        let loaded = [Loaded {
            name: "dungeon-gates",
            level: None,
            file: "instances/dungeon-gates.json".to_owned(),
            value: json!({"levels": [{"script_slice": "s1", "level": "made_up_dungeon"}]}),
        }];
        let mut report = TableReport::default();
        check_references(&loaded, &BTreeSet::new(), &mut report);
        assert_eq!(errors(&report, "reference"), 1, "{:?}", report.findings);
        let mut clean = TableReport::default();
        check_references(
            &loaded,
            &BTreeSet::from(["made_up_dungeon".to_owned()]),
            &mut clean,
        );
        assert!(clean.findings.is_empty());
    }
}
