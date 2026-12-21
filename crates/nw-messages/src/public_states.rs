// SPDX-License-Identifier: AGPL-3.0-or-later
//! The public part of a player's own replicated states: what the other players near it get of
//! them.
//!
//! **Observed** (all 1,267 retail ledgers, 2026-12-20: 42,636 cards of other players in 763
//! ledgers): each state class sends other clients the same slots, and only those: slot 0 of the
//! classes in [`MIRRORED_CLASSES`] (the owner's slots never), under the own player's component
//! number. A class's public part goes on another player's card once the class changed (the
//! incapacitated state in 3,492 cards, the groups in 26,910, the interactor in 30,263), the
//! musical performance on every card (42,355), and each change of it goes to the viewers too.
//! The classes with a reader of their own for other players (vitals, paperdoll, faction, look,
//! mount and the rest) are not here.

use crate::member_layouts::{ClassLayout, SetChild, body_of, changed_value, layout, set_children};
use crate::payload::{BundleMember, MemberState};
use crate::player_components::{EmptyState, PLAYER_EMPTY_COMPONENTS};
use crate::wire::{MessageError, Writer};

/// One class whose public part other players get.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MirroredClass {
    /// The class type index.
    class: u64,
    /// The slot bits other players get.
    public_slots: u8,
    /// Its public part goes on every card, from the own card on; else from its first change.
    every_card: bool,
}

/// Slot 0, the public slot of every mirrored class.
const SLOT_0: u8 = 0x01;

const fn after_change(class: u64) -> MirroredClass {
    MirroredClass {
        class,
        public_slots: SLOT_0,
        every_card: false,
    }
}

/// The mirrored classes, by type index (Observed counts: cards of other players that carry the
/// class / its changes to other players).
const MIRRORED_CLASSES: [MirroredClass; 14] = [
    // `MB::IncapacitatedReplicatedState` `enabled` (3,492 / 7,661).
    after_change(670),
    // `Javelin::GroupsComponentReplicatedState` `groupId`, `raidId`, `opposingRaidId`
    // (26,910 / 2,746).
    after_change(1994),
    // `MB::BuilderComponentReplicatedState` `playerBuilderState` (390 / 1,130).
    after_change(2270),
    // `MB::AlignToTerrainComponentReplicatedState` `AlignmentMode` (2,844 / 1,930).
    after_change(2850),
    // `MB::InteractReplicatedState` `Enabled`, `HasInteractors`, `CooldownUpdates`
    // (3,477 / 6,636).
    after_change(2930),
    // `Javelin::GuildsComponentReplicatedState` `guildId`, `guildRank` (28,929 / 29).
    after_change(3147),
    // `Javelin::GameModeParticipantReplicatedState` slot 0: the game modes, flags, queues and
    // `lastTeamIndex` (22,544 / 16,007).
    after_change(3312),
    // `Javelin::PlayerGenericInviteReplicatedState` `m_inviteId` (4,556 / 2,349).
    after_change(3408),
    // `MB::TemporaryAffiliationReplicatedState` `affiliations` (13,648 / 10,209).
    after_change(3563),
    // `MB::InteractorComponentReplicatedState` `m_cachedCommittedInteractGDEID`
    // (30,263 / 76,042).
    after_change(3752),
    // `Javelin::ObjectivesComponentReplicatedState` `gracePeriodEndTime` (6,749 / 968).
    after_change(3857),
    // `MB::WaterLevelComponentReplicatedState` `m_isBeingGatheredFrom` (155 / 581).
    after_change(4320),
    // `Javelin::MusicalPerformancePlayerComponentReplicatedState` `performanceId`
    // (42,355 / 184).
    MirroredClass {
        class: 4878,
        public_slots: SLOT_0,
        every_card: true,
    },
    // `MB::StealthInvisibilityComponentReplicatedState` `m_isStealthed` (72 / 241).
    after_change(6883),
];

/// The number of mirrored classes: the most states [`PublicStates`] holds.
pub const MIRRORED_CLASS_COUNT: usize = MIRRORED_CLASSES.len();

/// The most body bytes of one public state: above the largest retail one (110 bytes, a game
/// mode participant state of the same capture set).
pub const MAX_PUBLIC_BODY_BYTES: usize = 256;

/// The public part of one state class.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PublicState {
    component: u64,
    layout: &'static ClassLayout,
    children: Vec<SetChild>,
}

impl PublicState {
    const fn class(&self) -> u64 {
        self.layout.class
    }

    fn body(&self) -> Vec<u8> {
        body_of(self.layout, &self.children)
    }

    fn member(&self, children: &[SetChild]) -> BundleMember {
        BundleMember {
            component: self.component,
            state: MemberState::Recorded {
                class: self.class(),
                body: body_of(self.layout, children),
            },
        }
    }
}

/// The layout of mirrored class `class`.
fn mirrored_layout(class: u64) -> Result<&'static ClassLayout, MessageError> {
    MIRRORED_CLASSES
        .iter()
        .any(|mirrored| mirrored.class == class)
        .then(|| layout(class))
        .flatten()
        .ok_or(MessageError::LengthMismatch { field: FIELD })
}

const FIELD: &str = "public state";

/// The public parts of one player's states, as its viewers get them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PublicStates {
    states: Vec<PublicState>,
}

impl PublicStates {
    /// The public parts of a player before its own card goes out: the classes on every card, as
    /// its own card holds them ([`PLAYER_EMPTY_COMPONENTS`]). Its viewers may get its card in
    /// the tick of its own card.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when a first body does not read by its layout.
    pub fn of_new_player() -> Result<Self, MessageError> {
        let mut states = Self::default();
        for (component, class) in PLAYER_EMPTY_COMPONENTS {
            if MIRRORED_CLASSES
                .iter()
                .any(|mirrored| mirrored.class == class && mirrored.every_card)
            {
                states.note(
                    &BundleMember {
                        component,
                        state: MemberState::Empty(EmptyState { class }),
                    },
                    true,
                )?;
            }
        }
        Ok(states)
    }

    /// Takes in one own member of the player: its public part changes the held one. `card` is a
    /// member of the own card: only a class on every card takes its public part from it.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the member's body does not read by its layout, a list
    /// change does not apply, or the public body would pass [`MAX_PUBLIC_BODY_BYTES`]; the held
    /// part then stays as it was.
    pub fn note(&mut self, member: &BundleMember, card: bool) -> Result<(), MessageError> {
        let class = member.state.type_index();
        let Some(mirrored) = MIRRORED_CLASSES
            .iter()
            .find(|mirrored| mirrored.class == class)
        else {
            return Ok(());
        };
        if card && !mirrored.every_card {
            return Ok(());
        }
        let layout = mirrored_layout(class)?;
        let mut writer = Writer::new();
        member.state.write(&mut writer)?;
        let public: Vec<SetChild> = set_children(layout, &writer.finish())?
            .into_iter()
            .filter(|set| mirrored.public_slots & 1 << set.slot != 0)
            .collect();
        if public.is_empty() {
            return Ok(());
        }
        let mut state = self
            .states
            .iter()
            .find(|held| held.class() == class)
            .cloned()
            .unwrap_or(PublicState {
                component: member.component,
                layout,
                children: Vec::new(),
            });
        state.component = member.component;
        for set in public {
            let wire = layout.slots[usize::from(set.slot)][usize::from(set.child)].wire;
            match state
                .children
                .iter_mut()
                .find(|held| held.slot == set.slot && held.child == set.child)
            {
                Some(held) => held.value = changed_value(wire, &held.value, &set.value)?,
                None => state.children.push(set),
            }
        }
        state.children.sort_by_key(|set| (set.slot, set.child));
        let len = state.body().len();
        if len > MAX_PUBLIC_BODY_BYTES {
            return Err(MessageError::CountTooLarge {
                count: len as u64,
                limit: MAX_PUBLIC_BODY_BYTES as u64,
            });
        }
        match self.states.iter_mut().find(|held| held.class() == class) {
            Some(held) => *held = state,
            None => {
                self.states.push(state);
                self.states.sort_by_key(PublicState::class);
            }
        }
        Ok(())
    }

    /// The members of its card for another client: each held public part whole.
    pub fn card_members(&self) -> Vec<BundleMember> {
        self.states
            .iter()
            .map(|state| state.member(&state.children))
            .collect()
    }

    /// The members of its change since viewers saw `seen`: per class, the children that
    /// changed.
    pub fn changes_from(&self, seen: &Self) -> Vec<BundleMember> {
        let mut members = Vec::new();
        for state in &self.states {
            let before = seen
                .states
                .iter()
                .find(|held| held.class() == state.class());
            let changed: Vec<SetChild> = state
                .children
                .iter()
                .filter(|set| before.is_none_or(|before| !before.children.contains(set)))
                .cloned()
                .collect();
            if !changed.is_empty() {
                members.push(state.member(&changed));
            }
        }
        members
    }

    /// Each held part as its component, class and public body (for a sim next door).
    pub fn bodies(&self) -> Vec<(u64, u64, Vec<u8>)> {
        self.states
            .iter()
            .map(|state| (state.component, state.class(), state.body()))
            .collect()
    }

    /// The parts of `bodies` ([`Self::bodies`]).
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] for a class that is not mirrored or a body that does not read.
    pub fn of_bodies(bodies: &[(u64, u64, Vec<u8>)]) -> Result<Self, MessageError> {
        let mut states = Vec::with_capacity(bodies.len());
        for (component, class, body) in bodies {
            let layout = mirrored_layout(*class)?;
            states.push(PublicState {
                component: *component,
                layout,
                children: set_children(layout, body)?,
            });
        }
        states.sort_by_key(PublicState::class);
        Ok(Self { states })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MUSIC: u64 = 4878;
    const MUSIC_COMPONENT: u64 = 71;
    const GROUPS: u64 = 1994;
    const GROUPS_COMPONENT: u64 = 51;
    const AFFILIATION: u64 = 3563;
    const AFFILIATION_COMPONENT: u64 = 17;

    fn member(component: u64, class: u64, body: &str) -> BundleMember {
        BundleMember {
            component,
            state: MemberState::Recorded {
                class,
                body: hex::decode(body).expect("hex"),
            },
        }
    }

    fn bodies(states: &PublicStates) -> Vec<(u64, u64, String)> {
        states
            .bodies()
            .into_iter()
            .map(|(component, class, body)| (component, class, hex::encode(body)))
            .collect()
    }

    #[test]
    fn the_performance_goes_on_every_card_without_the_owner_slot() {
        let mut states = PublicStates::default();
        // Our own card's body (retail new character): slot 0 and the owner's slot 1.
        states
            .note(
                &member(
                    MUSIC_COMPONENT,
                    MUSIC,
                    "030100000000ffffffff060000000000ffffffff",
                ),
                true,
            )
            .expect("note");
        // Retail: `010100000000ffffffff` on 5,882 of 5,986 cards of other players.
        assert_eq!(
            bodies(&states),
            [(MUSIC_COMPONENT, MUSIC, "010100000000ffffffff".to_owned())]
        );
    }

    #[test]
    fn a_new_player_shows_the_classes_of_every_card_from_the_start() {
        assert_eq!(
            bodies(&PublicStates::of_new_player().expect("first bodies")),
            [(MUSIC_COMPONENT, MUSIC, "010100000000ffffffff".to_owned())]
        );
    }

    #[test]
    fn a_class_goes_on_cards_from_its_first_change_on() {
        let mut states = PublicStates::default();
        let joined = member(
            GROUPS_COMPONENT,
            GROUPS,
            "010171b27f632b1f4944ad2941c5320b904c",
        );
        states.note(&joined, true).expect("card");
        assert_eq!(states, PublicStates::default());
        states.note(&joined, false).expect("change");
        assert_eq!(
            states.card_members(),
            [joined],
            "retail other-player card: 010171b27f632b1f4944ad2941c5320b904c"
        );
    }

    #[test]
    fn viewers_get_the_children_that_changed_alone() {
        let mut seen = PublicStates::default();
        seen.note(
            &member(
                GROUPS_COMPONENT,
                GROUPS,
                "0107ff2f389740be4d0bb25fb4fb0b9e4cf500000000000016e50000000000000000",
            ),
            false,
        )
        .expect("note");
        let mut now = seen.clone();
        // Retail leave: `groupId` and `raidId` back to zero.
        let left = member(
            GROUPS_COMPONENT,
            GROUPS,
            "0103000000000000000000000000000000000000000000000000",
        );
        now.note(&left, false).expect("note");
        assert_eq!(now.changes_from(&seen), [left]);
        assert_eq!(now.changes_from(&now), []);
    }

    #[test]
    fn a_list_change_applies_to_the_held_list() {
        use crate::list_delta::ReplicatedList;
        use crate::temporary_affiliation::TemporaryAffiliationState;
        use crate::wire::Reader;

        let read = |body: &[u8]| {
            TemporaryAffiliationState::read(&mut Reader::new(body))
                .expect("read")
                .affiliations
                .expect("list")
        };
        // Retail 337152: the full list of two affiliations, then a change of the second and a
        // new third.
        let full = hex::decode("01010001bfa4026683099a0000000492ff64ed00000003").expect("hex");
        let change =
            hex::decode("010102030101ce43026683099a0000000402010092ff64ed00000003").expect("hex");
        let (ReplicatedList::Full(mut expected), ReplicatedList::Changes(changes)) =
            (read(&full), read(&change))
        else {
            panic!("a full list and a change");
        };
        for change in &changes {
            let index = usize::try_from(change.index).expect("index");
            if index < expected.elements.len() {
                expected.elements[index] = change.value;
            } else {
                expected.elements.push(change.value);
            }
        }
        expected.version = changes.first().map(|change| change.version);
        let mut states = PublicStates::default();
        states
            .note(
                &member(AFFILIATION_COMPONENT, AFFILIATION, &hex::encode(&full)),
                false,
            )
            .expect("full");
        let mut changed = states.clone();
        changed
            .note(
                &member(AFFILIATION_COMPONENT, AFFILIATION, &hex::encode(&change)),
                false,
            )
            .expect("change");
        let [(_, _, held)] = changed.bodies().try_into().expect("one");
        assert_eq!(read(&held), ReplicatedList::Full(expected));
        assert_eq!(
            changed.changes_from(&states)[0].state.type_index(),
            AFFILIATION
        );
    }

    #[test]
    fn the_parts_go_to_a_sim_next_door_whole() {
        let mut states = PublicStates::default();
        states
            .note(
                &member(
                    MUSIC_COMPONENT,
                    MUSIC,
                    "030100000000ffffffff060000000000ffffffff",
                ),
                true,
            )
            .expect("music");
        states
            .note(
                &member(
                    GROUPS_COMPONENT,
                    GROUPS,
                    "010171b27f632b1f4944ad2941c5320b904c",
                ),
                false,
            )
            .expect("groups");
        let carried = states.bodies();
        assert_eq!(PublicStates::of_bodies(&carried).expect("read"), states);
        // The name tag has a reader of its own for other players.
        const NAME_TAG: u64 = 100;
        assert!(PublicStates::of_bodies(&[(0, NAME_TAG, vec![])]).is_err());
    }
}
