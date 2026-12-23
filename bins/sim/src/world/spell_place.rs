// SPDX-License-Identifier: AGPL-3.0-or-later
//! The raycast state of a player's spell place (`m_spawnPosState` of its `MagicComponent`), told
//! to its own client.
//!
//! The client never finds the place itself: it starts a placed spell once the server told it
//! [`SpellPlace::Passed`], in the first record whose input head names that bundle or a newer one
//! ([`nw_messages::InputHead::newest_bundle`]). Observed: 20 of 20 bow shots of a retail
//! recording. So the script of the server gets the answer in that record too.
//!
//! Observed (3 retail recordings): the aim alone keeps [`SpellPlace::Pending`] (87 to 2,867 ms),
//! the ask for the place turns it to [`SpellPlace::Passed`], the cast turns it back to
//! [`SpellPlace::None`], and each change goes out again until the client has it.

use nw_messages::BundleMember;
use nw_messages::player_components::spell_place_member;
use nw_sim_core::slayer_script::components::SpellPlace;

/// The raycast state of one player's spell place.
#[derive(Debug, Default)]
pub(super) struct ToldSpellPlace {
    state: SpellPlace,
    /// The first bundle that told the client `state`.
    told_in: Option<u64>,
    /// The client does not have `state` yet.
    tells: bool,
    /// The script does not have `state` yet.
    answers: bool,
    /// The newest input record and the newest bundle its client had, when it named one.
    client: Option<(u16, u64)>,
}

impl ToldSpellPlace {
    fn set(&mut self, state: SpellPlace) {
        if self.state != state {
            self.state = state;
            self.told_in = None;
            self.tells = true;
        }
    }

    /// An input came: its newest record, and the newest bundle the client had then.
    pub(super) fn note_input(&mut self, record: u16, newest_bundle: Option<u64>) {
        self.client = newest_bundle.map(|bundle| (record, bundle));
    }

    /// The aim of a spell starts.
    pub(super) fn aim(&mut self) {
        self.set(SpellPlace::Pending);
        self.answers = false;
    }

    /// The script asked for the place of a spell, and the ray went as `found`.
    pub(super) fn found(&mut self, found: SpellPlace) {
        self.set(found);
        self.answers = true;
    }

    /// The aim ends. A place the script has stays while the loadout is closed
    /// (`FUN_14488f0f0`).
    pub(super) fn aim_ends(&mut self, loadout_open: bool) {
        let script_has_it = self.state == SpellPlace::Passed && !self.answers;
        if self.state != SpellPlace::None && (!script_has_it || loadout_open) {
            self.reset();
        }
    }

    /// A spell was cast: its place is used up.
    pub(super) fn cast(&mut self) {
        if self.state == SpellPlace::Passed {
            self.found(SpellPlace::None);
        }
    }

    /// No spell has a place, and the script knows it.
    pub(super) fn reset(&mut self) {
        self.set(SpellPlace::None);
        self.answers = false;
    }

    /// The answer the script gets in input record `record`: at once when the place is used up,
    /// else in the first record its client made with the answer. A client that names no bundle
    /// is not held back.
    pub(super) fn take_answer(&mut self, record: u16) -> Option<SpellPlace> {
        let has = self.state == SpellPlace::None
            || self
                .client
                .is_none_or(|(newest, _)| newest == record && self.client_has());
        (self.answers && has).then(|| {
            self.answers = false;
            self.state
        })
    }

    fn client_has(&self) -> bool {
        self.told_in
            .zip(self.client)
            .is_some_and(|(told_in, (_, newest))| newest >= told_in)
    }

    /// The state for the next own state, which goes out in bundle `bundle`, until the client has
    /// it. The first card (`first`) tells [`SpellPlace::None`] by itself.
    pub(super) fn take_member(&mut self, first: bool, bundle: u64) -> Option<BundleMember> {
        if first {
            self.told_in = None;
            self.tells = self.state != SpellPlace::None;
            return None;
        }
        if self.client.is_none() && self.told_in.is_some() || self.client_has() {
            self.tells = false;
        }
        self.tells.then(|| {
            self.told_in.get_or_insert(bundle);
            spell_place_member(self.state as i32)
        })
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::MemberState;

    use super::*;

    fn body(member: Option<BundleMember>) -> Option<String> {
        member.map(|member| match member.state {
            MemberState::Recorded { body, .. } => {
                body.iter().map(|byte| format!("{byte:02x}")).collect()
            }
            other => panic!("{other:?}"),
        })
    }

    /// Retail bow shot of record 2470 (2026-09, unix ms 1789671627235): the click is record
    /// 2467, bundle 5605 tells the place, record 2469 still names bundle 5604, and the shot
    /// starts in record 2470, which names 5606.
    #[test]
    fn a_placed_spell_starts_in_the_first_record_that_has_its_place() {
        const AIMED: &str = "010100000001";
        const PLACED: &str = "010100000002";
        const USED_UP: &str = "010100000000";
        let mut place = ToldSpellPlace::default();
        place.note_input(2466, Some(5597));
        assert_eq!(body(place.take_member(false, 5598)), None);
        place.aim();
        assert_eq!(body(place.take_member(false, 5599)), Some(AIMED.into()));
        assert_eq!(place.take_answer(2467), None, "the aim has no answer");
        place.found(SpellPlace::Passed);
        assert_eq!(body(place.take_member(false, 5605)), Some(PLACED.into()));
        for (record, newest) in [(2468, 5602), (2469, 5604)] {
            place.note_input(record, Some(newest));
            assert_eq!(place.take_answer(record), None, "record {record}");
        }
        assert_eq!(body(place.take_member(false, 5606)), Some(PLACED.into()));
        place.note_input(2470, Some(5606));
        assert_eq!(place.take_answer(2470), Some(SpellPlace::Passed));
        assert_eq!(place.take_answer(2471), None, "once");
        assert_eq!(body(place.take_member(false, 5609)), None);
        place.aim_ends(false);
        assert_eq!(body(place.take_member(false, 5610)), None);
        place.cast();
        assert_eq!(body(place.take_member(false, 5620)), Some(USED_UP.into()));
        assert_eq!(place.take_answer(2478), Some(SpellPlace::None));
    }

    /// An older record that came late in the same input was made before the newest one, so the
    /// bundle the head names does not count for it.
    #[test]
    fn an_older_record_of_an_input_does_not_have_the_place() {
        let mut place = ToldSpellPlace::default();
        place.note_input(9, Some(20));
        place.found(SpellPlace::Passed);
        assert!(place.take_member(false, 21).is_some());
        place.note_input(11, Some(21));
        assert_eq!(place.take_answer(10), None);
        assert_eq!(place.take_answer(11), Some(SpellPlace::Passed));
    }
}
