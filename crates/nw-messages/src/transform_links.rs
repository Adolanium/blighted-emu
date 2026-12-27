// SPDX-License-Identifier: AGPL-3.0-or-later
//! `MB::TransformLinkComponentReplicatedState` (type 5980): the things that hang on the joints of
//! a creature. One child: `m_childGDEVector`, one entry per joint of the slice, in its order.
//!
//! Observed (recordings 404, 937 and 1018): the card of the creature holds the list with an empty
//! entry each, and the next state holds all ids at once.

use crate::entity_ids::{RAW_ID_LEN, facet_of_raw_id};
use crate::items::FullList;
use crate::slots::{SLOT_0, children_mask, write_children};
use crate::wire::{MessageError, Writer};

/// Type index of `MB::TransformLinkComponentReplicatedState`.
pub const TRANSFORM_LINK_TYPE_INDEX: u64 = 5980;
const TRANSFORM_LINK_CHILDREN: u8 = 1;
/// The entity of an empty entry.
const NOTHING_LINKED: u64 = 0x0000_0000_ffff_ffff;

/// The state with the raw ids `links` at list version `version`; `None` is an empty entry.
///
/// # Errors
///
/// Returns [`MessageError`] when the list cannot be written.
pub fn transform_links(
    version: u64,
    links: Vec<Option<[u8; RAW_ID_LEN]>>,
) -> Result<Vec<u8>, MessageError> {
    let list = FullList {
        version: Some(version),
        elements: links,
    };
    let mut writer = Writer::new();
    writer.u8(SLOT_0);
    write_children(
        &mut writer,
        children_mask(&[true]),
        TRANSFORM_LINK_CHILDREN,
        |writer, _| {
            list.write(writer, |writer, link| {
                match link {
                    Some(raw) => writer.bytes(raw).u64(facet_of_raw_id(raw)),
                    None => writer.bytes(&[0; RAW_ID_LEN]).u64(NOTHING_LINKED),
                };
                Ok(())
            })
        },
    )?;
    Ok(writer.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: &str = "0000000000000000000000000000000000000000ffffffff";

    fn raw(id: &str) -> [u8; RAW_ID_LEN] {
        hex::decode(id).expect("hex").try_into().expect("a raw id")
    }

    /// An arm of a retail leviathan (recording 404): its card, then its three eyes 64 ms later.
    #[test]
    fn the_links_are_those_of_a_retail_arm() {
        const CARD_VERSION: u64 = 2;
        let empty = transform_links(CARD_VERSION, vec![None; 3]).expect("written");
        assert_eq!(
            hex::encode(empty),
            format!("010100010203{}", EMPTY.repeat(3))
        );

        let eyes = [
            "eabd19ea3145791ca109f69b36748232",
            "12cf4f3a69a52027e56712ffc82d0a3c",
            "38fd8d7e9c637a0c93a90da3e0e79995",
        ];
        let links = eyes.map(|eye| Some(raw(eye))).to_vec();
        let linked = transform_links(CARD_VERSION + 1, links).expect("written");
        let retail = [
            "010100010303",
            eyes[0],
            "1c794531ea19bdea",
            eyes[1],
            "2720a5693a4fcf12",
            eyes[2],
            "0c7a639c7e8dfd38",
        ];
        assert_eq!(hex::encode(linked), retail.concat());
    }

    /// The first mammoth of the First Light dungeon in recording 937 holds one thing.
    #[test]
    fn a_creature_with_one_joint_has_one_entry() {
        let empty = transform_links(2, vec![None]).expect("written");
        assert_eq!(hex::encode(empty), format!("010100010201{EMPTY}"));
    }
}
