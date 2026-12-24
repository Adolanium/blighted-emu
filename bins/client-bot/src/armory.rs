// SPDX-License-Identifier: AGPL-3.0-or-later
//! A purchase at the armory of a match or a war (retail: 34 uses of interaction kind 78; the
//! purchase goes out while the interaction is open).

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::GuideObject;
use nw_messages::shop::PURCHASE_ITEM_TYPE_INDEX;

use crate::errand::{Errands, ObjectUse, Scene};
use crate::quest::QuestNext;
use crate::sends::Fill;

/// The recipe and the interaction kind of a purchase at an armory.
pub const ARMORY_RECIPE: &str = "armory_buy";
const ARMORY_KIND: u8 = 78;

/// The step that buys one lot of `offer` (`ConversionID`) at `armory`; `None` with no armory or
/// one the bot used a moment ago.
pub fn buy(
    errands: &mut Errands,
    scene: &Scene<'_>,
    armory: Option<GuideObject>,
    offer: &str,
) -> Option<QuestNext> {
    let armory = armory.filter(|armory| errands.may_use(scene, armory))?;
    let how = ObjectUse {
        recipe: ARMORY_RECIPE,
        kind: ARMORY_KIND,
        name: "",
        gatherable: None,
        hold_ms: 0,
    };
    let offer = Fill::ShopBuy {
        conversion: lowercase_crc32(offer),
        count: 1,
    };
    errands
        .use_object(scene, &armory, how, vec![(PURCHASE_ITEM_TYPE_INDEX, offer)])
        .ok()
}
