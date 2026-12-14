// SPDX-License-Identifier: AGPL-3.0-or-later
//! The row of each variant in its variation table (`VariationData` datasheets). A slice's
//! `MB::VariationComponentReplicatedState` names its variant by this row: the client reads the
//! row of its own build's table. Observed: the retail start object cards name the row of their
//! slice's selected variant in `Gatherable_Quest` and `Gatherable_Quest_Proximity` (the sun disk
//! shield `1624_0401_DiskAtumStart` 359, the Everard start `17_ZQURU3_EncStartEverard` 227 of
//! the proximity table). A card mined from a ledger of an older client build names that build's
//! row: the wolf lure's card of `factionintro_syndicate_01` names 673, and the 25810808 table
//! holds `98_Syndicate_01_WolfLure` at 675 and `98_Marauders_03_ExplosivePlacementA` (a
//! Marauders quest object, only on quest) at 673.

use std::collections::HashMap;

use crate::Tables;

/// The rows of the variants, by lowercase table id and lowercase variant id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VariationRows {
    rows: HashMap<(String, String), u16>,
}

impl VariationRows {
    /// The variant rows of the `VariationData` tables of `tables`; the first row of a variant met
    /// twice in one table, and the first table of an id met twice.
    pub fn from_tables(tables: &Tables) -> Self {
        let mut rows = HashMap::new();
        for table in &tables.variation_data {
            let table_id = table.unique_id.to_lowercase();
            for (row, data) in table.rows.iter().enumerate() {
                let (Some(variant), Ok(row)) = (data.variant_id.as_deref(), u16::try_from(row))
                else {
                    continue;
                };
                rows.entry((table_id.clone(), variant.to_lowercase()))
                    .or_insert(row);
            }
        }
        Self { rows }
    }

    /// The row of variant `variant` in table `table` (any case).
    pub fn row(&self, table: &str, variant: &str) -> Option<u16> {
        self.rows
            .get(&(table.to_lowercase(), variant.to_lowercase()))
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generated::VariationData;
    use crate::table::Table;

    const QUEST_TABLE: &str = "Gatherable_Quest";
    const LURE: &str = "98_Syndicate_01_WolfLure";
    const BARREL: &str = "98_Marauders_03_ExplosivePlacementA";

    fn variant(id: &str) -> VariationData {
        serde_json::from_value(serde_json::json!({ "variant_id": id })).expect("variation row")
    }

    #[test]
    fn a_variant_s_row_is_its_place_in_its_own_table() {
        let tables = Tables {
            variation_data: vec![
                Table {
                    source_path: String::new(),
                    unique_id: "Gatherable_Bushes".to_owned(),
                    rows: vec![variant(LURE)],
                },
                Table {
                    source_path: String::new(),
                    unique_id: QUEST_TABLE.to_owned(),
                    rows: vec![variant(BARREL), variant(LURE), variant(LURE)],
                },
            ],
            ..Tables::default()
        };
        let rows = VariationRows::from_tables(&tables);
        assert_eq!(
            rows.row(QUEST_TABLE, LURE),
            Some(1),
            "its own table, first row"
        );
        assert_eq!(rows.row("gatherable_quest", &LURE.to_uppercase()), Some(1));
        assert_eq!(rows.row("Gatherable_Bushes", LURE), Some(0));
        assert_eq!(rows.row(QUEST_TABLE, BARREL), Some(0));
        assert_eq!(rows.row(QUEST_TABLE, "Unknown"), None);
    }
}
