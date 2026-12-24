// SPDX-License-Identifier: AGPL-3.0-or-later
//! The entities of the tutorial level that one player sees, and the spells cast at it there.
//!
//! The client has the level entities itself: their card names only their `GdeRef`, in the phase
//! of the player's copy of the level. A new entity's card names its slice asset and a `GdeRef`
//! that the server makes, one per player and entity ([`asset_gde_ref`]).

use std::collections::{BTreeMap, VecDeque};

use nw_messages::entity_ids::phased_gde_ref;
use nw_messages::wire::RAW_ID_LEN;
use nw_messages::{
    AssetId, BundleGroup, BundleMember, GdeMetadataReplicatedState, MemberState, as_dynamic_raw_id,
};
use nw_world::tutorial_level::EntityCard;
use uuid::Uuid;

use super::crafting::CARD_COMPONENT;
use super::slots::Slot;

/// First slot key of a tutorial entity: its place in the table is added. Keys are never sent;
/// they stay above every player and mob number.
pub(super) const TUTORIAL_ENTITY_BASE: u64 = 1 << 40;
/// The keys of the spells cast at the player, after those of the level's entities.
const CAST_KEYS: u64 = 1 << 32;
/// Names the `GdeRef`s this server makes for tutorial entities.
const TUTORIAL_GDE_REF_NAMESPACE: u64 = 0x6173_7365_7473;

/// The `GdeRef` of the tutorial entity with key `key` for player `player`: the same on every
/// call, other for every player and entity.
fn asset_gde_ref(player: u64, key: u64) -> [u8; RAW_ID_LEN] {
    let namespace = Uuid::from_u64_pair(TUTORIAL_GDE_REF_NAMESPACE, player);
    as_dynamic_raw_id(*Uuid::new_v5(&namespace, &key.to_be_bytes()).as_bytes())
}

/// The `GdeRef` of cast `cast` at player `player`.
pub(super) fn cast_gde_ref(player: u64, cast: u32) -> [u8; RAW_ID_LEN] {
    asset_gde_ref(player, CAST_KEYS + u64::from(cast))
}

/// How an entity is carded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Card {
    /// The GDE id of an entity of the client's level.
    Level(u64),
    /// A new entity.
    New(GdeMetadataReplicatedState),
}

/// One shown entity.
#[derive(Debug, Clone, PartialEq)]
struct Shown {
    card: Card,
    /// The newest state sent of each component.
    states: BTreeMap<u64, BundleMember>,
    /// The groups to send, in order.
    pending: VecDeque<Vec<BundleMember>>,
}

/// The tutorial entities one player sees.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct TutorialView {
    shown: BTreeMap<u64, Shown>,
}

impl TutorialView {
    /// Shows entity `index` of the level, carded as `card`, to player `player` with `states`.
    pub(super) fn show(
        &mut self,
        (player, index): (u64, usize),
        card: EntityCard,
        states: Vec<BundleMember>,
    ) {
        let key = index as u64;
        let card = match card {
            EntityCard::Level(id) => Card::Level(id),
            EntityCard::Asset { id, sub_id } => Card::New(GdeMetadataReplicatedState {
                asset: Some(AssetId { id, sub_id }),
                gde_ref: Some(asset_gde_ref(player, key)),
            }),
        };
        self.insert(key, card, states);
    }

    /// Shows cast `cast`, carded as `card`, with `states`.
    pub(super) fn show_cast(
        &mut self,
        cast: u32,
        card: GdeMetadataReplicatedState,
        states: Vec<BundleMember>,
    ) {
        self.insert(CAST_KEYS + u64::from(cast), Card::New(card), states);
    }

    fn insert(&mut self, key: u64, card: Card, states: Vec<BundleMember>) {
        let states = states
            .into_iter()
            .map(|member| (member.component, member))
            .collect();
        self.shown.insert(
            key,
            Shown {
                card,
                states,
                pending: VecDeque::new(),
            },
        );
    }

    /// Queues `members` as the next group of shown entity `index`.
    pub(super) fn change(&mut self, index: usize, members: Vec<BundleMember>) {
        if let Some(shown) = self.shown.get_mut(&(index as u64)) {
            shown.pending.push_back(members);
        }
    }

    /// Hides entity `index`.
    pub(super) fn hide(&mut self, index: usize) {
        self.shown.remove(&(index as u64));
    }

    /// Hides cast `cast`.
    pub(super) fn hide_cast(&mut self, cast: u32) {
        self.shown.remove(&(CAST_KEYS + u64::from(cast)));
    }

    /// The places in the level's table of the shown entities.
    pub(super) fn indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.shown
            .range(..CAST_KEYS)
            .filter_map(|(key, _)| usize::try_from(*key).ok())
    }

    /// The slot keys of the shown entities.
    pub(super) fn numbers(&self) -> impl Iterator<Item = u64> + '_ {
        self.shown.keys().map(|key| TUTORIAL_ENTITY_BASE + key)
    }

    /// The group of the entity of slot key `number` in `slot`, for a level in phase `phase`: its
    /// card and states when the slot is new, else its next group; `None` for no shown entity or
    /// nothing to send.
    pub(super) fn group(&mut self, number: u64, slot: Slot, phase: u64) -> Option<BundleGroup> {
        let shown = self
            .shown
            .get_mut(&number.checked_sub(TUTORIAL_ENTITY_BASE)?)?;
        let members = if slot.new {
            let card = match shown.card {
                Card::Level(id) => GdeMetadataReplicatedState {
                    asset: None,
                    gde_ref: Some(phased_gde_ref(id, phase)),
                },
                Card::New(card) => card,
            };
            let card = BundleMember {
                component: CARD_COMPONENT,
                state: MemberState::GdeMetadata(card),
            };
            std::iter::once(card)
                .chain(shown.states.values().cloned())
                .collect()
        } else {
            let members = shown.pending.pop_front()?;
            let newest = members.iter().map(|member| (member.component, member));
            shown
                .states
                .extend(newest.map(|(component, member)| (component, member.clone())));
            members
        };
        Some(BundleGroup {
            interest: u64::from(slot.interest),
            members,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAYER: u64 = 1;
    const PHASE: u64 = 0x1a2b_3c4d;
    const DOOR_ID: u64 = 0xab80_2c01_7240_b307;
    const STATE_CLASS: u64 = 3139;

    fn state(component: u64, body: u8) -> BundleMember {
        BundleMember {
            component,
            state: MemberState::Recorded {
                class: STATE_CLASS,
                body: vec![body],
            },
        }
    }

    const fn slot(new: bool) -> Slot {
        Slot { interest: 6, new }
    }

    fn card_of(group: &BundleGroup) -> GdeMetadataReplicatedState {
        match group.members[0].state {
            MemberState::GdeMetadata(card) => card,
            ref other => panic!("no card: {other:?}"),
        }
    }

    #[test]
    fn a_level_entity_is_carded_in_the_phase_and_its_changes_go_out_in_order() {
        let mut view = TutorialView::default();
        view.show(
            (PLAYER, 3),
            EntityCard::Level(DOOR_ID),
            vec![state(4, 0), state(5, 0)],
        );
        let number = TUTORIAL_ENTITY_BASE + 3;
        assert_eq!(view.numbers().collect::<Vec<_>>(), [number]);
        view.change(3, vec![state(4, 1)]);
        view.change(3, vec![state(4, 2)]);
        let first = view.group(number, slot(true), PHASE).expect("card");
        assert_eq!(
            card_of(&first),
            GdeMetadataReplicatedState {
                asset: None,
                gde_ref: Some(phased_gde_ref(DOOR_ID, PHASE)),
            }
        );
        assert_eq!(first.members[1..], [state(4, 0), state(5, 0)]);
        for body in [1, 2] {
            let next = view.group(number, slot(false), PHASE).expect("change");
            assert_eq!(next.members, [state(4, body)]);
        }
        assert_eq!(view.group(number, slot(false), PHASE), None);
        let again = view.group(number, slot(true), PHASE).expect("card");
        assert_eq!(
            again.members[1..],
            [state(4, 2), state(5, 0)],
            "a new slot gets the newest states"
        );
        view.hide(3);
        assert_eq!(view.numbers().count(), 0);
        assert_eq!(view.group(number, slot(true), PHASE), None);
    }

    #[test]
    fn a_new_entity_has_its_own_reference_and_a_cast_is_no_level_entity() {
        let card = EntityCard::Asset {
            id: [7; 16],
            sub_id: 2,
        };
        let mut view = TutorialView::default();
        view.show((PLAYER, 0), card, Vec::new());
        view.show((PLAYER, 1), card, Vec::new());
        let gde_ref = cast_gde_ref(PLAYER, 0);
        let cast = GdeMetadataReplicatedState {
            asset: None,
            gde_ref: Some(gde_ref),
        };
        view.show_cast(0, cast, Vec::new());
        assert_eq!(view.indices().collect::<Vec<_>>(), [0, 1]);
        let numbers: Vec<u64> = view.numbers().collect();
        let mut refs: Vec<_> = numbers
            .iter()
            .filter_map(|number| view.group(*number, slot(true), PHASE))
            .map(|group| card_of(&group).gde_ref)
            .collect();
        assert_eq!(refs.last(), Some(&Some(gde_ref)));
        refs.sort_unstable();
        refs.dedup();
        assert_eq!(refs.len(), numbers.len(), "all different");
        view.hide_cast(0);
        assert_eq!(view.numbers().count(), 2);
    }
}
