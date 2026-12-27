// SPDX-License-Identifier: AGPL-3.0-or-later
//! what hangs on the joints of the mobs: the client puts a thing on its joint when the card of the
//! mob names it (`TransformLinkComponent`), and then the thing moves with the mob.
//!
//! Observed (recordings 404, 937 and 1018): the first state of the mob has an empty entry per joint;
//! 64 ms later one change names all things, and it goes out a few bundles in a row.

use nw_messages::transform_links::{TRANSFORM_LINK_TYPE_INDEX, transform_links};
use nw_messages::{BundleMember, MemberState, MessageError, RAW_ID_LEN};

use super::mob_beams::{CARD_LIST_VERSION, CHANGE_SENDS};
use crate::player_content::MobLook;

/// the things on the joints of a mob
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct MobLinks {
    /// the id of the thing on each joint
    pub(super) ids: Vec<Option<[u8; RAW_ID_LEN]>>,
    /// how often new things took the place of old ones
    pub(super) changes: u64,
}

/// how many cards of the mob come before its links: the things get their own cards first
const CARDS_BEFORE: u8 = 2;

/// what the cards of a mob told of its things
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ToldLinks {
    /// how many cards it showed since these things hang on it
    cards: u8,
    /// [`MobLinks::changes`] of these things
    changes: u64,
}

/// the links on the card of a mob
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CardLinks {
    links: MobLinks,
    /// they are news
    changed: bool,
}

impl ToldLinks {
    /// what the next card of a mob with `links` tells of them
    pub(super) fn tell(&mut self, links: Option<&MobLinks>) -> CardLinks {
        let Some(links) = links else {
            *self = Self::default();
            return CardLinks::none();
        };
        if self.changes != links.changes {
            *self = Self {
                cards: 0,
                changes: links.changes,
            };
        }
        self.cards = self.cards.saturating_add(1);
        if self.cards <= CARDS_BEFORE {
            return CardLinks::none();
        }
        CardLinks {
            links: links.clone(),
            changed: self.cards <= CARDS_BEFORE + CHANGE_SENDS,
        }
    }
}

impl CardLinks {
    /// a mob that nothing hangs on
    pub(super) const fn none() -> Self {
        Self {
            links: MobLinks {
                ids: Vec::new(),
                changes: 0,
            },
            changed: false,
        }
    }

    /// their state for the clients of a mob that looks like `look`: for one that gets its card
    /// (`carded`), or while they are news
    pub(super) fn member(
        &self,
        look: &MobLook,
        carded: bool,
    ) -> Result<Option<BundleMember>, MessageError> {
        let mut own = look.first.iter();
        let joints = own.find(|member| member.state.type_index() == TRANSFORM_LINK_TYPE_INDEX);
        let tells = !self.links.ids.is_empty() && (carded || self.changed);
        let Some(joints) = joints.filter(|_| tells) else {
            return Ok(None);
        };
        Ok(Some(BundleMember {
            component: joints.component,
            state: MemberState::Recorded {
                class: TRANSFORM_LINK_TYPE_INDEX,
                body: transform_links(
                    CARD_LIST_VERSION + 1 + self.links.changes,
                    self.links.ids.clone(),
                )?,
            },
        }))
    }
}

#[cfg(test)]
mod tests {
    use nw_content::mob_prefabs::PrefabPlace;
    use nw_messages::{AssetId, DYNAMIC_SLICE_SUB_ID};

    use super::*;

    const COMPONENT: u64 = 22;
    const JOINTS: usize = 3;

    /// an arm of the leviathan: three joints with nothing on them
    fn arm() -> MobLook {
        MobLook {
            asset: AssetId {
                id: [0x3c; 16],
                sub_id: DYNAMIC_SLICE_SUB_ID,
            },
            place: PrefabPlace::Alc(5),
            vitals_component: 9,
            effects_component: None,
            stats_component: None,
            look_component: None,
            alc: None,
            vitals: None,
            first: vec![state(CARD_LIST_VERSION, vec![None; JOINTS])],
            death: Vec::new(),
            drawn: Vec::new(),
            object: false,
            body_s: None,
            skinned_body_s: None,
        }
    }

    fn state(version: u64, ids: Vec<Option<[u8; RAW_ID_LEN]>>) -> BundleMember {
        BundleMember {
            component: COMPONENT,
            state: MemberState::Recorded {
                class: TRANSFORM_LINK_TYPE_INDEX,
                body: transform_links(version, ids).expect("encodes"),
            },
        }
    }

    fn eyes(ids: [u8; JOINTS], changes: u64) -> MobLinks {
        MobLinks {
            ids: ids.map(|id| Some([id; RAW_ID_LEN])).to_vec(),
            changes,
        }
    }

    /// retail (404, both arms): version 3 names the three eyes, 64 ms after the card of the arm
    #[test]
    fn the_eyes_go_on_the_arm_two_cards_after_it() {
        let first = eyes([52, 51, 49], 0);
        let news = |version: u64, eyes: &MobLinks| {
            let named = Some(state(version, eyes.ids.clone()));
            let mut sends = vec![None; usize::from(CARDS_BEFORE)];
            sends.extend(vec![named; usize::from(CHANGE_SENDS)]);
            sends.extend([None, None]);
            sends
        };
        let look = arm();
        let mut told = ToldLinks::default();
        let mut sent = |links: &MobLinks, carded: bool| {
            let links = told.tell(Some(links));
            links.member(&look, carded).expect("encodes")
        };
        let mut ticks =
            |links: &MobLinks| -> Vec<_> { (0..7).map(|_| sent(links, false)).collect() };
        assert_eq!(ticks(&first), news(3, &first));
        // a new eye on the last joint
        let second = eyes([52, 51, 60], 1);
        assert_eq!(ticks(&second), news(4, &second));
        let named = Some(state(4, second.ids.clone()));
        assert_eq!(sent(&second, true), named, "one who comes later");
        let nothing = told.tell(None);
        assert_eq!(nothing.member(&look, true).expect("encodes"), None);
    }
}
