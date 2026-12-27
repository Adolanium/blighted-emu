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

/// the id of the thing on each joint of a mob
pub(super) type MobLinks = Vec<Option<[u8; RAW_ID_LEN]>>;

/// how many cards of the mob come before its links: the things get their own cards first
const CARDS_BEFORE: u8 = 2;

/// how many cards a mob showed since its things hang on it
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ToldLinks(u8);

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
            self.0 = 0;
            return CardLinks::none();
        };
        self.0 = self.0.saturating_add(1);
        if self.0 <= CARDS_BEFORE {
            return CardLinks::none();
        }
        CardLinks {
            links: links.clone(),
            changed: self.0 <= CARDS_BEFORE + CHANGE_SENDS,
        }
    }
}

impl CardLinks {
    /// a mob that nothing hangs on
    pub(super) const fn none() -> Self {
        Self {
            links: Vec::new(),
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
        let tells = !self.links.is_empty() && (carded || self.changed);
        let Some(joints) = joints.filter(|_| tells) else {
            return Ok(None);
        };
        Ok(Some(BundleMember {
            component: joints.component,
            state: MemberState::Recorded {
                class: TRANSFORM_LINK_TYPE_INDEX,
                body: transform_links(CARD_LIST_VERSION + 1, self.links.clone())?,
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
            look_component: None,
            alc: None,
            vitals: None,
            first: vec![state(CARD_LIST_VERSION, vec![None; 3])],
            death: Vec::new(),
            drawn: Vec::new(),
            object: false,
            body_s: None,
            skinned_body_s: None,
        }
    }

    fn state(version: u64, links: MobLinks) -> BundleMember {
        BundleMember {
            component: COMPONENT,
            state: MemberState::Recorded {
                class: TRANSFORM_LINK_TYPE_INDEX,
                body: transform_links(version, links).expect("encodes"),
            },
        }
    }

    /// retail (404, both arms): version 3 names the three eyes, 64 ms after the card of the arm
    #[test]
    fn the_eyes_go_on_the_arm_two_cards_after_it() {
        let eyes: MobLinks = [52, 51, 49].map(|id| Some([id; RAW_ID_LEN])).to_vec();
        let named = Some(state(3, eyes.clone()));
        let look = arm();
        let mut told = ToldLinks::default();
        let mut sent = |carded: bool| {
            let links = told.tell(Some(&eyes));
            links.member(&look, carded).expect("encodes")
        };
        let ticks: Vec<_> = (0..7).map(|_| sent(false)).collect();
        let none = None::<BundleMember>;
        let news = [&none, &none, &named, &named, &named, &none, &none];
        assert_eq!(ticks.iter().collect::<Vec<_>>(), news);
        assert_eq!(sent(true), named, "one who comes later");
        let nothing = told.tell(None);
        assert_eq!(nothing.member(&look, true).expect("encodes"), None);
    }
}
