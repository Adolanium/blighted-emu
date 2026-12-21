// SPDX-License-Identifier: AGPL-3.0-or-later
//! The mob prefab table (`mobs/mob-prefabs.json`, made by `content-tool mob-prefabs` from the
//! retail captures and, for each kind of a creature slice that no capture showed, from the
//! slice; mob-cards note, sections 1 and 2).
//!
//! A mob shows on the client only when its spawn card names the asset of its creature slice; the
//! world file gives only the vitals id. The table maps a vitals id to that asset, the components
//! of its ALC and vitals states, and the bodies of the other states of its first retail group and
//! of its death. A vitals id can have more than one prefab (retail: the two tutorial legionnaires
//! share `Legion_Legionnaire_FTUE` but have their own slice assets); the table keeps each, and the
//! one seen most often is the vitals id's default; a prefab that moves is the default before one
//! that stands.
//!
//! A prefab that stands and that retail never hurt is an object, not a mob ([`MobPrefab::is_object`];
//! retail captures of 2026-11-30, `content-tool mob-prefabs`): of the 287 standing prefabs, 155
//! with a damage receiver were hurt or killed (totems, nests, barrels, the Ennead obelisks
//! `Torso_Boss_Arcane_Conduit`), the others never were (boss attack objects that carry their
//! boss's vitals, such as the siren's tornado `Dryad_Siren`, hazards, beams). No standing prefab
//! has an ALC state, and 4 of 287 ever sent a second place. An object is no vitals id's default
//! and no mob of a slice; it shows by its card alone.
//!
//! A prefab made from its slice has no retail sighting (`seen` 0): it ranks after every retail
//! prefab of its vitals id, and of two such prefabs the one its vitals id's point spawners spawn
//! (`spawned`) comes first. Retail never hurt it, so the content tool says whether it is an
//! object (`object`): a standing slice without a damage receiver (Observed: 73 of 73 retail
//! standing prefabs without one were never hurt).

use std::collections::HashMap;
use std::path::PathBuf;

use serde::Deserialize;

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
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// The other states of the first group.
    pub first_members: Vec<PrefabMember>,
    /// The other states of the death group.
    pub death_members: Vec<PrefabMember>,
    /// The paperdoll states it sends right after a fresh spawn card (its draw).
    pub drawn_members: Vec<PrefabMember>,
    /// Whether it is an object, not a mob: it stands and retail never hurt it (its entities whose
    /// health retail took down through their damage receiver, 0 in a table made before they
    /// were counted), or, made from its slice, its slice has no damage receiver.
    pub object: bool,
}

impl MobPrefab {
    /// Whether it stands: no ALC state, its place in its position state.
    pub const fn stands(&self) -> bool {
        matches!(self.place, PrefabPlace::Position(_))
    }

    /// Whether it is an object ([`MobPrefab::object`]).
    pub const fn is_object(&self) -> bool {
        self.object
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
    /// Absent in tables made before the draw was recorded.
    #[serde(default)]
    drawn_members: Vec<MemberRow>,
    /// Retail first groups seen; 0 for a prefab made from its slice.
    seen: u32,
    /// Absent in tables made before retail's behaviour was counted.
    #[serde(default)]
    behaviour: BehaviourRow,
    /// A prefab made from its slice: its vitals id's point spawners spawn its slice.
    #[serde(default)]
    spawned: bool,
    /// A prefab made from its slice: it is an object.
    #[serde(default)]
    object: bool,
}

/// The `seen` of a prefab made from its slice: no retail first group.
pub const SLICE_MADE_SEEN: u32 = 0;

#[derive(Debug, Default, Deserialize)]
struct BehaviourRow {
    #[serde(default)]
    hurt: u32,
}

/// A vitals id and the slice asset of one of its prefabs.
pub type PrefabKey = (u32, [u8; ASSET_ID_LEN]);

/// How a prefab ranks as its vitals id's default: moving, then sightings, then a slice its
/// spawners spawn.
type DefaultRank = (bool, u32, bool);

/// Every prefab in the table, by vitals id and asset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MobPrefabs {
    by_key: HashMap<PrefabKey, MobPrefab>,
    /// The default asset of each vitals id: of its prefabs that move, the one seen most often;
    /// of one with none that moves, its prefab seen most often that is no object.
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
        // A standing prefab of a vitals id that also moves is an object of that mob (the
        // tornado `Dryad_Siren` of the siren boss, `dryad_siren_spawn_tornado_phase2`), not its
        // look: the default ranks moving before standing, then by sightings, then a slice its
        // spawners spawn.
        let mut most_seen: HashMap<u32, (DefaultRank, [u8; ASSET_ID_LEN])> = HashMap::new();
        for row in rows {
            let vitals_id = row.vitals_id;
            let (seen, spawned) = (row.seen, row.spawned);
            let prefab = prefab_of(row)?;
            let rank: DefaultRank = (!prefab.stands(), seen, spawned);
            if !prefab.is_object()
                && most_seen
                    .get(&vitals_id)
                    .is_none_or(|(most, _)| rank > *most)
            {
                most_seen.insert(vitals_id, (rank, prefab.asset));
            }
            by_key.insert((vitals_id, prefab.asset), prefab);
        }
        Ok(Self {
            by_key,
            default_asset: most_seen
                .into_iter()
                .map(|(vitals_id, (_, asset))| (vitals_id, asset))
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
    let stands = matches!(place, PrefabPlace::Position(_));
    let object = if row.seen == SLICE_MADE_SEEN {
        row.object
    } else {
        stands && row.behaviour.hurt == 0
    };
    Ok(MobPrefab {
        asset,
        sub_id: row.sub_id,
        place,
        vitals_component: row.vitals_component,
        first_members: members(row.first_members, "first_members")?,
        death_members: members(row.death_members, "death_members")?,
        drawn_members: members(row.drawn_members, "drawn_members")?,
        object,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAILOR: u32 = 2_288_616_137;
    const SAILOR_ASSET: &str = "b7e33b294bcf57b8a476abdc3a31fae7";

    fn row(asset: &str, seen: u32) -> String {
        format!(
            r#"{{"vitals_id":{SAILOR},"vitals_name":null,"asset":"{asset}","sub_id":2,
               "alc_component":5,"vitals_component":9,
               "first_members":[{{"component":6,"class":12,"body":"010104"}}],
               "death_members":[],"seen":{seen}}}"#
        )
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
        let totem = row(SAILOR_ASSET, 1)
            .replace(r#""alc_component":5"#, r#""position_component":3"#)
            .replace(r#""seen":1"#, r#""seen":1,"behaviour":{"hurt":1}"#);
        let table = MobPrefabs::parse(&format!("[{totem}]")).expect("table");
        assert_eq!(
            table.prefab(SAILOR).expect("totem").place,
            PrefabPlace::Position(3)
        );
        let neither = row(SAILOR_ASSET, 1).replace(r#""alc_component":5,"#, "");
        assert!(matches!(
            MobPrefabs::parse(&format!("[{neither}]")),
            Err(MobPrefabsError::NoPlace { vitals_id: SAILOR })
        ));
    }

    /// A standing prefab seen more often than the moving one of its vitals id is an object of
    /// that mob, not its look (`Undead_Admiral_Brute_DG_Cutlass_00`: standing `50312e95...`
    /// seen 1,063 times, the boss itself twice).
    #[test]
    fn a_prefab_that_moves_is_the_default_before_one_that_stands() {
        let object = "00112233445566778899aabbccddeeff";
        let standing = row(object, 9)
            .replace(r#""alc_component":5"#, r#""position_component":3"#)
            .replace(r#""seen":9"#, r#""seen":9,"behaviour":{"hurt":2}"#);
        let text = format!("[{standing},{}]", row(SAILOR_ASSET, 2));
        let table = MobPrefabs::parse(&text).expect("table");
        let sailor = table.prefab(SAILOR).expect("sailor");
        assert_eq!(hex::encode(sailor.asset), SAILOR_ASSET);
        assert!(!sailor.stands());
        let only_standing = MobPrefabs::parse(&format!("[{standing}]")).expect("table");
        assert!(only_standing.prefab(SAILOR).expect("standing").stands());
    }

    /// A standing prefab that retail never hurt is an object: no vitals id's default, but kept
    /// in the table with its card.
    #[test]
    fn a_standing_prefab_never_hurt_is_an_object() {
        let object =
            row(SAILOR_ASSET, 4).replace(r#""alc_component":5"#, r#""position_component":3"#);
        let table = MobPrefabs::parse(&format!("[{object}]")).expect("table");
        assert_eq!(table.prefab(SAILOR), None);
        assert_eq!(table.default_assets().count(), 0);
        let (_, prefab) = table.iter().next().expect("kept");
        assert!(prefab.is_object());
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
            assert!(prefab.stands() && !prefab.is_object(), "{vitals}");
        }
        let siren = nw_formats::objectstream::lowercase_crc32("Dryad_Siren");
        let objects: Vec<&MobPrefab> = table
            .iter()
            .filter(|((vitals, _), prefab)| *vitals == siren && prefab.stands())
            .map(|(_, prefab)| prefab)
            .collect();
        assert!(!objects.is_empty());
        assert!(objects.iter().all(|prefab| prefab.is_object()));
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
    fn the_most_seen_prefab_of_a_vitals_id_is_its_default() {
        let other = "00112233445566778899aabbccddeeff";
        let text = format!("[{},{}]", row(other, 1), row(SAILOR_ASSET, 3));
        let table = MobPrefabs::parse(&text).expect("table");
        assert_eq!(table.len(), 2, "each asset's prefab is kept");
        let sailor = table.prefab(SAILOR).expect("sailor");
        assert_eq!(hex::encode(sailor.asset), SAILOR_ASSET);
        assert_eq!(
            (sailor.place, sailor.vitals_component),
            (PrefabPlace::Alc(5), 9)
        );
        assert_eq!(
            sailor.first_members,
            vec![PrefabMember {
                component: 6,
                class: 12,
                body: vec![1, 1, 4],
            }]
        );
        assert_eq!(table.prefab(1), None);
    }

    /// A prefab made from its slice (`seen` 0) ranks after every retail prefab of its vitals
    /// id; of two made from slices, the one its spawners spawn is the default.
    #[test]
    fn a_retail_prefab_is_the_default_before_one_made_from_its_slice() {
        let other = "00112233445566778899aabbccddeeff";
        let made = |asset: &str, spawned: bool| {
            row(asset, 0).replace(r#""seen":0"#, &format!(r#""seen":0,"spawned":{spawned}"#))
        };
        let with_retail = format!("[{},{}]", made(other, true), row(SAILOR_ASSET, 1));
        let table = MobPrefabs::parse(&with_retail).expect("table");
        assert_eq!(
            hex::encode(table.prefab(SAILOR).expect("sailor").asset),
            SAILOR_ASSET
        );
        let both_made = format!("[{},{}]", made(other, false), made(SAILOR_ASSET, true));
        let table = MobPrefabs::parse(&both_made).expect("table");
        assert_eq!(
            hex::encode(table.prefab(SAILOR).expect("sailor").asset),
            SAILOR_ASSET,
            "the slice its spawners spawn"
        );
    }

    /// A prefab made from its slice is an object as the content tool says, not by retail hurts,
    /// which it has none of.
    #[test]
    fn a_prefab_made_from_its_slice_takes_its_object_flag() {
        let standing = |object: bool| {
            row(SAILOR_ASSET, 0)
                .replace(r#""alc_component":5"#, r#""position_component":3"#)
                .replace(r#""seen":0"#, &format!(r#""seen":0,"object":{object}"#))
        };
        let mob = MobPrefabs::parse(&format!("[{}]", standing(false))).expect("table");
        assert!(!mob.prefab(SAILOR).expect("standing mob").is_object());
        let object = MobPrefabs::parse(&format!("[{}]", standing(true))).expect("table");
        assert_eq!(object.prefab(SAILOR), None);
        assert!(object.iter().next().expect("kept").1.is_object());
    }

    #[test]
    fn bad_hex_is_refused() {
        assert!(matches!(
            MobPrefabs::parse(&format!("[{}]", row("xyz", 1))),
            Err(MobPrefabsError::Hex { .. })
        ));
    }
}
