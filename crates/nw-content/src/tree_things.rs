// SPDX-License-Identifier: AGPL-3.0-or-later
//! The things that a tree of the game makes (`ExecuteSpawn`), that are no creature and that no
//! spell casts: the vent manager of the corrupted naga of Tempest's Heart, its vents and the point
//! its core comes out at. The sim runs one as a spell area of the mob whose tree made it, so each
//! has a spell row here. The ids of the rows are ours: the slices have no spell component, so no
//! client gets them.
//!
//! Observed (recording 1029, three fights): one manager stands for a whole fight; a vent stands
//! 6.57 s and the point 6.0 s.

use std::sync::LazyLock;

use crate::generated::SpellData;
use crate::town_props::ASSET_ID_LEN;

/// the side of the manager and of the vents
const FRIENDS: &str = "Friend";

/// a thing that a tree makes
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeThing {
    /// the asset of its slice, as the tree names it
    pub asset: [u8; ASSET_ID_LEN],
    /// the id of its row in [`tree_thing_rows`]
    pub spell: &'static str,
    /// its slice
    pub slice: &'static str,
    /// it has a tree of its own
    pub thinks: bool,
}

/// the things
pub const TREE_THINGS: [TreeThing; 3] = [
    TreeThing {
        asset: 0x0d77_97ca_d7aa_5e21_b5bc_911d_fca1_a842_u128.to_be_bytes(),
        spell: "Tree_Naga_Corrupted_VentManager",
        slice: "slices/characters/spellslices/naga_corrupted/naga_corrupted_ventmanager.dynamicslice",
        thinks: true,
    },
    TreeThing {
        asset: 0x7095_254e_7ee4_529d_9ac8_c4ac_ddba_997e_u128.to_be_bytes(),
        spell: "Tree_Naga_Corrupted_CorruptionVent",
        slice: "slices/characters/spellslices/naga_corrupted/ai_naga_corrupted_corruptionvent.dynamicslice",
        thinks: false,
    },
    TreeThing {
        asset: 0xad67_ea4d_fad4_597d_909c_6b25_f037_ee7a_u128.to_be_bytes(),
        spell: "Tree_Naga_Corrupted_CoreSpawnPoint",
        slice: "slices/characters/spellslices/naga_corrupted/ai_naga_corrupted_corespawnpoint.dynamicslice",
        thinks: false,
    },
];

/// the thing of slice asset `asset`
pub fn tree_thing(asset: &[u8; ASSET_ID_LEN]) -> Option<&'static TreeThing> {
    TREE_THINGS.iter().find(|thing| thing.asset == *asset)
}

/// whether `path` is the slice of a thing
pub fn is_tree_thing_slice(path: &str) -> bool {
    TREE_THINGS.iter().any(|thing| thing.slice == path)
}

/// the spell row of each thing, in the order of [`TREE_THINGS`].
///
/// The vent gives `AI_Naga_Corrupted_Active_Vent` to each AI within 50 m while it stands (its
/// `Apply_StatusEffect_To_Naga`), and its damage volume is in its slice. The manager has no time of
/// its own.
pub fn tree_thing_rows() -> &'static [SpellData] {
    static ROWS: LazyLock<Vec<SpellData>> = LazyLock::new(|| {
        let [manager, vent, point] = TREE_THINGS;
        let prefab = |thing: TreeThing| {
            let path = thing.slice.strip_prefix("slices/");
            path.and_then(|path| path.strip_suffix(".dynamicslice"))
        };
        let rows = serde_json::json!([
            {
                "spell_id": manager.spell,
                "spell_prefab_path": prefab(manager),
                "end_on_caster_death": true,
            },
            {
                "spell_id": vent.spell,
                "spell_prefab_path": prefab(vent),
                "end_on_caster_death": true,
                "duration": 6_570,
                "radius": 50.0,
                "target_types": FRIENDS,
                "status_effects": "AI_Naga_Corrupted_Active_Vent",
                "clear_on_exit": "TRUE",
                "clear_on_end": true,
            },
            {
                "spell_id": point.spell,
                "spell_prefab_path": prefab(point),
                "end_on_caster_death": true,
                "duration": 6_000,
            },
        ]);
        serde_json::from_value(rows).unwrap_or_default()
    });
    &ROWS
}

/// a tagged place that a tree of the game looks for and that no slice of the client holds
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedMark {
    /// the folder of its level
    pub level: &'static str,
    /// its networked tag
    pub tag: &'static str,
    /// where it is, m
    pub at: [f32; 3],
}

/// the places. Observed: the manager of the corrupted naga comes out at `VentManager`, and its card
/// stood at this very place in each of the three fights of recording 1029
pub const PLACED_MARKS: [PlacedMark; 1] = [PlacedMark {
    level: "nw_dungeon_shattermtn_00",
    tag: "VentManager",
    at: [668.0373, 689.387_27, 143.467],
}];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_thing_has_its_row() {
        let rows = tree_thing_rows();
        assert_eq!(rows.len(), TREE_THINGS.len());
        for (thing, row) in TREE_THINGS.iter().zip(rows) {
            assert_eq!(row.spell_id, thing.spell);
            let prefab = row.spell_prefab_path.as_deref().expect("a prefab");
            assert_eq!(format!("slices/{prefab}.dynamicslice"), thing.slice);
            assert_eq!(tree_thing(&thing.asset), Some(thing));
            assert!(is_tree_thing_slice(thing.slice));
        }
        assert_eq!(tree_thing(&[0; ASSET_ID_LEN]), None);
    }
}
