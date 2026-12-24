// SPDX-License-Identifier: AGPL-3.0-or-later
//! Two calls of the journal that go on the player's `ObjectivesComponent`: a quest starts again
//! (5600) and a recipe becomes a quest (1814).

use crate::combat::{read_string, write_string};
use crate::facet::FacetHeader;
use crate::wire::{MessageError, Reader, Writer};

/// `ObjectivesComponentServerFacet_ResetObjective`.
pub const RESET_OBJECTIVE_TYPE_INDEX: u64 = 5600;
/// `ObjectivesComponentServerFacet_AddObjectiveFromRecipe`.
pub const ADD_OBJECTIVE_FROM_RECIPE_TYPE_INDEX: u64 = 1814;
/// Most ingredients of a recipe quest: the ingredient columns of the recipe table.
const MAX_INGREDIENTS: u8 = 7;

/// A call of the journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestCall {
    /// 5600: a quest of the journal starts again.
    Reset {
        /// The header (the player's `ObjectivesComponent`).
        header: FacetHeader,
        /// The objective's instance.
        instance: u64,
    },
    /// 1814: a quest to collect the ingredients of a recipe.
    FromRecipe {
        /// The header (the player's `ObjectivesComponent`).
        header: FacetHeader,
        /// The `RecipeID`, as the table writes it.
        recipe: Vec<u8>,
        /// 0 in the 4 retail calls; its meaning is Unknown.
        word: u32,
        /// The chosen ingredients, each the CRC-32 of its lowercase `ItemID`.
        ingredients: Vec<u32>,
    },
}

impl QuestCall {
    /// Decodes `body` when `type_index` is one of the two calls; `None` otherwise.
    pub fn decode(type_index: u64, body: &[u8]) -> Option<Result<Self, MessageError>> {
        let read = |reader: &mut Reader<'_>| -> Result<Self, MessageError> {
            let header = FacetHeader::read(reader)?;
            if type_index == RESET_OBJECTIVE_TYPE_INDEX {
                return Ok(Self::Reset {
                    header,
                    instance: reader.u64()?,
                });
            }
            let recipe = read_string(reader)?;
            let word = reader.u32()?;
            let count = reader.u8()?;
            if count > MAX_INGREDIENTS {
                return Err(MessageError::CountTooLarge {
                    count: u64::from(count),
                    limit: u64::from(MAX_INGREDIENTS),
                });
            }
            let ingredients = (0..count)
                .map(|_| reader.u32())
                .collect::<Result<_, MessageError>>()?;
            Ok(Self::FromRecipe {
                header,
                recipe,
                word,
                ingredients,
            })
        };
        matches!(
            type_index,
            RESET_OBJECTIVE_TYPE_INDEX | ADD_OBJECTIVE_FROM_RECIPE_TYPE_INDEX
        )
        .then(|| {
            let mut reader = Reader::new(body);
            let call = read(&mut reader)?;
            reader.finish()?;
            Ok(call)
        })
    }

    /// The body bytes.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError::CountTooLarge`] for a recipe id that is too long.
    pub fn encode(&self) -> Result<Vec<u8>, MessageError> {
        let mut writer = Writer::new();
        match self {
            Self::Reset { header, instance } => {
                header.write(&mut writer);
                writer.u64(*instance);
            }
            Self::FromRecipe {
                header,
                recipe,
                word,
                ingredients,
            } => {
                header.write(&mut writer);
                write_string(&mut writer, recipe)?;
                writer.u32(*word).u8_count(ingredients.len())?;
                for ingredient in ingredients {
                    writer.u32(*ingredient);
                }
            }
        }
        Ok(writer.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex"))
            .collect()
    }

    #[test]
    fn the_two_calls_are_the_retail_bytes() {
        // craft_one_and_batch_craft 1781363530093 ms
        const FROM_RECIPE: &str =
            "454b322d565c0b9eecc0d62abb7008f20854696d626572543200000000018a914427";
        // Hive_join_yellow_faction_quest 1782053712409 ms
        const RESET: &str = "3ba3e4a2eb60e35ce31988a05074e0b0084244430ca2f885";
        let body = bytes(FROM_RECIPE);
        let call = QuestCall::decode(ADD_OBJECTIVE_FROM_RECIPE_TYPE_INDEX, &body)
            .expect("type")
            .expect("body");
        assert!(matches!(
            &call,
            QuestCall::FromRecipe { recipe, word: 0, ingredients, .. }
                if recipe == b"TimberT2" && *ingredients == [0x8a91_4427]
        ));
        assert_eq!(call.encode(), Ok(body));
        let body = bytes(RESET);
        let call = QuestCall::decode(RESET_OBJECTIVE_TYPE_INDEX, &body)
            .expect("type")
            .expect("body");
        assert!(matches!(
            call,
            QuestCall::Reset {
                instance: 0x0842_4443_0ca2_f885,
                ..
            }
        ));
        assert_eq!(call.encode(), Ok(body));
    }
}
