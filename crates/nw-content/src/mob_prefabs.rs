// SPDX-License-Identifier: AGPL-3.0-or-later
//! The mob prefab table (`mobs/mob-prefabs.json`, made by `content-tool mob-prefabs` from the
//! creature slices of the client's paks; mob-cards note, sections 1 and 2).
//!
//! A mob shows on the client only when its spawn card names the asset of its creature slice; the
//! world file gives only the vitals id. The table maps a vitals id to that asset, the components
//! of its place, vitals and status effects states, and the bodies of the other states of its
//! card and of its death. A vitals id can have more than one prefab (the two tutorial
//! legionnaires share `Legion_Legionnaire_FTUE` but have their own slices); the table keeps
//! each, and one is the vitals id's default ([`DefaultRank`]).
//!
//! A prefab that stands and has no damage receiver is an object, not a mob
//! ([`MobPrefab::object`]): a boss attack object that carries its boss's vitals (the siren's
//! tornado), a hazard, a beam. Observed: 73 of 73 retail standing prefabs without one were never
//! hurt. So is a standing prefab with one that retail never hurt
//! ([`crate::measured::prefabs::MEASURED_OBJECTS`]). An object is no vitals id's default and no
//! mob of a slice; it shows by its card alone.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::PathBuf;

use serde::Deserialize;

use nw_formats::objectstream::lowercase_crc32;

use crate::Tables;
use crate::layout::{ContentLayout, MOB_PREFABS};

/// Bytes of a slice asset GUID.
pub const ASSET_ID_LEN: usize = 16;

/// One state of a prefab: its component, class and body bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefabMember {
    /// The component index.
    pub component: u64,
    /// The class type index.
    pub class: u64,
    /// The body bytes.
    pub body: Vec<u8>,
}

/// One mob prefab.
#[derive(Debug, Clone, PartialEq)]
pub struct MobPrefab {
    /// The creature slice asset GUID.
    pub asset: [u8; ASSET_ID_LEN],
    /// The asset sub id.
    pub sub_id: u32,
    /// Where its place goes: the component of its `ALCReplicatedState`, or of the
    /// `PositionInTheWorldReplicatedState` of a mob that stands (a totem).
    pub place: PrefabPlace,
    /// The component of the vitals state.
    pub vitals_component: u64,
    /// The component of the status effects state; none for a kind that shows no effect.
    pub effects_component: Option<u64>,
    /// The component of the stat multipliers state; none in an older table.
    pub stats_component: Option<u64>,
    /// the component of its look target; none for a kind that looks at nobody
    pub look_component: Option<u64>,
    /// The other states of the first group.
    pub first_members: Vec<PrefabMember>,
    /// The other states of the death group.
    pub death_members: Vec<PrefabMember>,
    /// The paperdoll states it sends right after a fresh spawn card (its draw).
    pub drawn_members: Vec<PrefabMember>,
    /// Whether it is an object, not a mob: it stands, and its slice has no damage receiver or
    /// retail never hurt it.
    pub object: bool,
    /// Whether its vitals id is the row its slice names itself.
    pub own_row: bool,
    /// How long its body stands after its death, s: as its slice says, else a measured time or the
    /// default; `None` for a body that stays until the respawn, or in an older table.
    pub body_s: Option<f32>,
    /// How long that body stands after it is skinned, s; `None` for one nobody can skin, or in
    /// an older table.
    pub skinned_body_s: Option<f32>,
}

impl MobPrefab {
    /// Whether it stands: no ALC state, its place in its position state.
    pub const fn stands(&self) -> bool {
        matches!(self.place, PrefabPlace::Position(_))
    }
}

/// The state of a mob prefab that carries its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefabPlace {
    /// The `ALCReplicatedState` of this component: a mob that moves.
    Alc(u64),
    /// The `PositionInTheWorldReplicatedState` of this component and no ALC state: a mob that
    /// stands where it spawns (retail `Lost_Totem_60` of `0716_0101_malevolentofferings`).
    Position(u64),
}

/// A bad table file.
#[derive(Debug, thiserror::Error)]
pub enum MobPrefabsError {
    /// The file cannot be read.
    #[error("mob prefab table {path}: {source}")]
    Read {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table's JSON.
    #[error("mob prefab table: {0}")]
    Json(#[from] serde_json::Error),
    /// An entry names neither an ALC nor a position component.
    #[error("mob prefab table: vitals {vitals_id}: no ALC and no position component")]
    NoPlace {
        /// The entry.
        vitals_id: u32,
    },
    /// A hex field is not hex or not the right length.
    #[error("mob prefab table: vitals {vitals_id}: bad hex in {field}")]
    Hex {
        /// The entry.
        vitals_id: u32,
        /// The field.
        field: &'static str,
    },
}

#[derive(Debug, Deserialize)]
struct MemberRow {
    component: u64,
    class: u64,
    body: String,
}

#[derive(Debug, Deserialize)]
struct PrefabRow {
    vitals_id: u32,
    asset: String,
    sub_id: u32,
    /// Absent for a mob placed by its position state alone.
    #[serde(default)]
    alc_component: Option<u64>,
    /// Present for a mob placed by its position state alone.
    #[serde(default)]
    position_component: Option<u64>,
    vitals_component: u64,
    first_members: Vec<MemberRow>,
    death_members: Vec<MemberRow>,
    drawn_members: Vec<MemberRow>,
    #[serde(default)]
    effects_component: Option<u64>,
    #[serde(default)]
    stats_component: Option<u64>,
    /// always there, so a table from before it is refused
    #[serde(deserialize_with = "Option::deserialize")]
    look_component: Option<u64>,
    /// The vitals row is the slice's own.
    #[serde(default)]
    own_row: bool,
    /// The point spawners that spawn its slice with its vitals row.
    #[serde(default)]
    spawners: u32,
    /// It is an object.
    #[serde(default)]
    object: bool,
    /// It is the slice that retail showed most for its row.
    #[serde(default)]
    measured_look: bool,
    #[serde(default)]
    body_s: Option<f32>,
    #[serde(default)]
    skinned_body_s: Option<f32>,
}

/// A vitals id and the slice asset of one of its prefabs.
pub type PrefabKey = (u32, [u8; ASSET_ID_LEN]);

/// How a prefab ranks as its vitals id's default: it is the row's measured look
/// ([`crate::measured::prefabs::MEASURED_LOOKS`]), it moves, the number of its row's spawners that
/// spawn it, its slice names the row, then the lowest asset. A standing prefab of a vitals id that
/// also moves is an object of that mob (the siren's tornado), not its look.
type DefaultRank = (bool, bool, u32, bool, Reverse<[u8; ASSET_ID_LEN]>);

/// The `MinionVitalsId` of each vitals row that names one, by vitals id: the row of what the
/// creature summons. A level row has its base row's.
pub fn minion_vitals(tables: &Tables) -> HashMap<u32, &str> {
    let of_base: HashMap<u32, &str> = tables
        .vitals_base_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let minion = row.minion_vitals_id.as_deref()?;
            Some((lowercase_crc32(&row.vitals_id), minion))
        })
        .collect();
    let of_levels: HashMap<u32, &str> = tables
        .vitals_level_variant_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let minion = of_base.get(&lowercase_crc32(&row.base_vitals_id))?;
            Some((lowercase_crc32(&row.vitals_id), *minion))
        })
        .collect();
    let mut minions = of_levels;
    minions.extend(of_base);
    minions
}

/// Every prefab in the table, by vitals id and asset.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MobPrefabs {
    by_key: HashMap<PrefabKey, MobPrefab>,
    /// The default asset of each vitals id: its prefab of the highest [`DefaultRank`] that is
    /// no object.
    default_asset: HashMap<u32, [u8; ASSET_ID_LEN]>,
}

impl MobPrefabs {
    /// The table of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`MobPrefabsError`] when the file is missing or bad.
    pub fn load(layout: &ContentLayout) -> Result<Self, MobPrefabsError> {
        let path = layout.file(MOB_PREFABS);
        let text = std::fs::read_to_string(&path)
            .map_err(|source| MobPrefabsError::Read { path, source })?;
        Self::parse(&text)
    }

    /// The table in `text`.
    ///
    /// # Errors
    ///
    /// Returns [`MobPrefabsError`] when the text is not the table.
    pub fn parse(text: &str) -> Result<Self, MobPrefabsError> {
        let rows: Vec<PrefabRow> = serde_json::from_str(text)?;
        let mut by_key = HashMap::new();
        let mut defaults: HashMap<u32, DefaultRank> = HashMap::new();
        for row in rows {
            let vitals_id = row.vitals_id;
            let (measured, spawners) = (row.measured_look, row.spawners);
            let prefab = prefab_of(row)?;
            if !prefab.object {
                let rank = (
                    measured,
                    !prefab.stands(),
                    spawners,
                    prefab.own_row,
                    Reverse(prefab.asset),
                );
                let best = defaults.entry(vitals_id).or_insert(rank);
                *best = rank.max(*best);
            }
            by_key.insert((vitals_id, prefab.asset), prefab);
        }
        Ok(Self {
            by_key,
            default_asset: defaults
                .into_iter()
                .map(|(vitals_id, (.., Reverse(asset)))| (vitals_id, asset))
                .collect(),
        })
    }

    /// The default prefab of vitals id `vitals_id`.
    pub fn prefab(&self, vitals_id: u32) -> Option<&MobPrefab> {
        let asset = self.default_asset.get(&vitals_id)?;
        self.by_key.get(&(vitals_id, *asset))
    }

    /// The default asset of each vitals id.
    pub fn default_assets(&self) -> impl Iterator<Item = (u32, [u8; ASSET_ID_LEN])> {
        self.default_asset
            .iter()
            .map(|(vitals_id, asset)| (*vitals_id, *asset))
    }

    /// Every prefab with its vitals id and asset, objects too.
    pub fn iter(&self) -> impl Iterator<Item = (PrefabKey, &MobPrefab)> {
        self.by_key.iter().map(|(key, prefab)| (*key, prefab))
    }

    /// Prefabs in the table.
    pub fn len(&self) -> usize {
        self.by_key.len()
    }

    /// Whether the table is empty.
    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }
}

fn prefab_of(row: PrefabRow) -> Result<MobPrefab, MobPrefabsError> {
    let vitals_id = row.vitals_id;
    let bad = |field| MobPrefabsError::Hex { vitals_id, field };
    let asset = hex::decode(&row.asset)
        .ok()
        .and_then(|bytes| <[u8; ASSET_ID_LEN]>::try_from(bytes).ok())
        .ok_or_else(|| bad("asset"))?;
    let members = |rows: Vec<MemberRow>, field| {
        rows.into_iter()
            .map(|member| {
                Ok(PrefabMember {
                    component: member.component,
                    class: member.class,
                    body: hex::decode(&member.body).map_err(|_| bad(field))?,
                })
            })
            .collect::<Result<Vec<_>, MobPrefabsError>>()
    };
    let place = match (row.alc_component, row.position_component) {
        (Some(alc), _) => PrefabPlace::Alc(alc),
        (None, Some(position)) => PrefabPlace::Position(position),
        (None, None) => {
            return Err(MobPrefabsError::NoPlace {
                vitals_id: row.vitals_id,
            });
        }
    };
    Ok(MobPrefab {
        asset,
        sub_id: row.sub_id,
        place,
        vitals_component: row.vitals_component,
        effects_component: row.effects_component,
        stats_component: row.stats_component,
        look_component: row.look_component,
        first_members: members(row.first_members, "first_members")?,
        death_members: members(row.death_members, "death_members")?,
        drawn_members: members(row.drawn_members, "drawn_members")?,
        object: row.object,
        own_row: row.own_row,
        body_s: row.body_s,
        skinned_body_s: row.skinned_body_s,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAILOR: u32 = 2_288_616_137;
    const SAILOR_ASSET: &str = "b7e33b294bcf57b8a476abdc3a31fae7";

    const OTHER_ASSET: &str = "00112233445566778899aabbccddeeff";

    fn row(asset: &str, flags: &str) -> String {
        format!(
            r#"{{"vitals_id":{SAILOR},"vitals_name":"","asset":"{asset}","sub_id":2,
               "alc_component":5,"vitals_component":9,"effects_component":7,"stats_component":6,
               "look_component":4,
               "first_members":[{{"component":6,"class":12,"body":"010104"}}],
               "death_members":[],"drawn_members":[]{flags}}}"#
        )
    }

    fn standing(asset: &str, flags: &str) -> String {
        row(asset, flags).replace(r#""alc_component":5"#, r#""position_component":3"#)
    }

    fn table(rows: &[String]) -> MobPrefabs {
        MobPrefabs::parse(&format!("[{}]", rows.join(","))).expect("table")
    }

    fn default_asset(rows: &[String]) -> Option<String> {
        table(rows)
            .prefab(SAILOR)
            .map(|prefab| hex::encode(prefab.asset))
    }

    /// The Ennead Goliaths take the prefabs of their retail cards (`EXP-The-Ennead`: Horus
    /// asset `9622b823...`, Brute `e85dc728...`); the table of 2026-11-05 had neither, so the sim
    /// sent them as cards without vitals (no health, no invulnerability).
    #[test]
    fn the_content_table_gives_the_ennead_goliaths_their_retail_prefabs() {
        let table = MobPrefabs::load(&crate::layout::repo_layout()).expect("table");
        for (vitals, asset) in [
            (
                "AnubianGuardian_Horus_Boss",
                "9622b823843c52c1a028987c18bdc44e",
            ),
            (
                "AnubianGuardian_Brute_Boss",
                "e85dc728525b5641a987b4a4ede0ecda",
            ),
        ] {
            let prefab = table
                .prefab(nw_formats::objectstream::lowercase_crc32(vitals))
                .expect(vitals);
            assert_eq!(hex::encode(prefab.asset), asset, "{vitals}");
        }
    }

    /// A totem's card carries its place in its position state and has no ALC state; an entry
    /// with neither does not load.
    #[test]
    fn a_prefab_without_an_alc_state_takes_its_place_from_its_position_state() {
        let table = table(&[standing(SAILOR_ASSET, "")]);
        assert_eq!(
            table.prefab(SAILOR).expect("totem").place,
            PrefabPlace::Position(3)
        );
        let neither = row(SAILOR_ASSET, "").replace(r#""alc_component":5,"#, "");
        assert!(matches!(
            MobPrefabs::parse(&format!("[{neither}]")),
            Err(MobPrefabsError::NoPlace { vitals_id: SAILOR })
        ));
    }

    #[test]
    fn a_default_is_measured_then_moves_then_is_most_spawned_then_names_its_row() {
        const SPAWNED: &str = r#","spawners":1"#;
        const OWN: &str = r#","own_row":true"#;
        let sailor = Some(SAILOR_ASSET.to_owned());
        for (best, other) in [
            (
                standing(SAILOR_ASSET, r#","measured_look":true"#),
                row(OTHER_ASSET, SPAWNED),
            ),
            (row(SAILOR_ASSET, ""), standing(OTHER_ASSET, SPAWNED)),
            (
                row(SAILOR_ASSET, r#","spawners":2"#),
                row(OTHER_ASSET, SPAWNED),
            ),
            (row(SAILOR_ASSET, SPAWNED), row(OTHER_ASSET, OWN)),
            (row(SAILOR_ASSET, OWN), row(OTHER_ASSET, "")),
        ] {
            assert_eq!(default_asset(&[best.clone(), other.clone()]), sailor);
            assert_eq!(default_asset(&[other, best]), sailor);
        }
        assert_eq!(
            default_asset(&[row(SAILOR_ASSET, ""), row(OTHER_ASSET, "")]).as_deref(),
            Some(OTHER_ASSET),
            "the lowest asset"
        );
    }

    /// An object is no vitals id's default, but stays in the table with its card.
    #[test]
    fn an_object_is_no_default() {
        let table = table(&[standing(SAILOR_ASSET, r#","object":true"#)]);
        assert_eq!(table.prefab(SAILOR), None);
        assert_eq!(table.default_assets().count(), 0);
        let (_, prefab) = table.iter().next().expect("kept");
        assert!(prefab.object && prefab.stands());
    }

    /// In the content table the Ennead obelisk and the totem of malevolent offerings stand and
    /// take hits, as on retail; the siren's tornado is an object.
    #[test]
    fn the_content_table_tells_standing_mobs_from_objects() {
        let table = MobPrefabs::load(&crate::layout::repo_layout()).expect("table");
        for vitals in ["Torso_Boss_Arcane_Conduit", "Lost_Totem_60"] {
            let prefab = table
                .prefab(nw_formats::objectstream::lowercase_crc32(vitals))
                .expect(vitals);
            assert!(prefab.stands() && !prefab.object, "{vitals}");
        }
        let siren = nw_formats::objectstream::lowercase_crc32("Dryad_Siren");
        let objects: Vec<&MobPrefab> = table
            .iter()
            .filter(|((vitals, _), prefab)| *vitals == siren && prefab.stands())
            .map(|(_, prefab)| prefab)
            .collect();
        assert!(!objects.is_empty());
        assert!(objects.iter().all(|prefab| prefab.object));
    }

    /// The bosses whose objects stand more often than they show keep their moving look in the
    /// content table.
    #[test]
    fn the_content_table_gives_bosses_with_standing_objects_their_moving_look() {
        let table = MobPrefabs::load(&crate::layout::repo_layout()).expect("table");
        for vitals in [
            "Undead_Admiral_Brute_DG_Cutlass_00",
            "Hercyne_Broodmother",
            "Isabella_DG_Ebonscale_00",
            "Sandworm",
            "Dryad_Siren",
        ] {
            let prefab = table
                .prefab(nw_formats::objectstream::lowercase_crc32(vitals))
                .expect(vitals);
            assert!(!prefab.stands(), "{vitals}");
        }
    }

    #[test]
    fn a_prefab_keeps_its_states_and_components() {
        let table = table(&[row(SAILOR_ASSET, ""), row(OTHER_ASSET, r#","spawners":1"#)]);
        assert_eq!(table.len(), 2, "each asset's prefab is kept");
        let other = table.prefab(SAILOR).expect("sailor");
        assert_eq!(
            (other.place, other.vitals_component, other.effects_component),
            (PrefabPlace::Alc(5), 9, Some(7))
        );
        assert_eq!(other.look_component, Some(4));
        assert_eq!(other.stats_component, Some(6));
        assert_eq!(
            other.first_members,
            vec![PrefabMember {
                component: 6,
                class: 12,
                body: vec![1, 1, 4],
            }]
        );
        assert_eq!(table.prefab(1), None);
    }

    #[test]
    fn a_level_row_has_the_minions_of_its_base_row() {
        let base = serde_json::json!(
            {"vitals_id": "Test_Caster", "minion_vitals_id": "Test_Minion",
                "can_drop_loot": true, "health_initial": "100", "health_min": 0}
        );
        let level = |id: &str, base: &str| {
            serde_json::from_value(serde_json::json!({"vitals_id": id, "base_vitals_id": base}))
                .expect("level row")
        };
        let tables = Tables {
            vitals_base_data: vec![crate::table::Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows: vec![serde_json::from_value(base).expect("base row")],
            }],
            vitals_level_variant_data: vec![crate::table::Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows: vec![
                    level("Test_Caster_60", "Test_Caster"),
                    level("Test_Wolf_60", "Test_Wolf"),
                ],
            }],
            ..Tables::default()
        };
        assert_eq!(
            minion_vitals(&tables),
            HashMap::from([
                (lowercase_crc32("Test_Caster"), "Test_Minion"),
                (lowercase_crc32("Test_Caster_60"), "Test_Minion"),
            ])
        );
    }

    #[test]
    fn a_table_from_before_the_look_target_is_refused() {
        let look = r#""look_component":4,"#;
        let none = row(SAILOR_ASSET, "").replace(look, r#""look_component":null,"#);
        assert_eq!(
            table(&[none]).prefab(SAILOR).expect("row").look_component,
            None
        );
        let old = row(SAILOR_ASSET, "").replace(look, "");
        assert!(matches!(
            MobPrefabs::parse(&format!("[{old}]")),
            Err(MobPrefabsError::Json(_))
        ));
    }

    #[test]
    fn bad_hex_is_refused() {
        assert!(matches!(
            MobPrefabs::parse(&format!("[{}]", row("xyz", ""))),
            Err(MobPrefabsError::Hex { .. })
        ));
    }
}
