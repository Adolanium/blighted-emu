// SPDX-License-Identifier: AGPL-3.0-or-later
//! The bot's actions against retail recordings of the same actions: for each action kind, the
//! server answers a retail client got after the same call, in their order and within the time
//! retail took (each with the capture that shows it), and the card members retail sent with the
//! slices the bot sees. Each difference is a line of the report: an answer missing, an answer
//! that came later than retail's latest, answers out of retail's order, an error answer retail
//! never sent, a card without a member retail's card of the same slice had.
//!
//! The times are those the retail client saw (the server's answer plus the network); a bot near
//! the server gets its answers sooner, so only an answer later than retail's latest, or one that
//! never comes, is a difference (Inferred: a faster answer is no fault a player sees).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::time::Duration;

use nw_messages::travel::{
    FAST_TRAVEL_COMPLETED_TYPE_INDEX, FAST_TRAVEL_FAILED_TYPE_INDEX, UNSTUCK_ACCEPTED_TYPE_INDEX,
    UNSTUCK_COMPLETED_TYPE_INDEX, UNSTUCK_DENIED_TYPE_INDEX,
};

/// `InteractorComponentClientFacet_SyncInteractionValidationResult`.
pub const VALIDATION_TYPE_INDEX: u64 = 3743;
/// `InteractorComponentClientFacet_CancelCurrentInteraction`: the interaction ended.
pub const INTERACTION_ENDED_TYPE_INDEX: u64 = 3746;
/// `GameModeParticipantComponentClientFacet_OnGameModeSchedulerRefreshed`, after a turn-in.
pub const SCHEDULER_REFRESHED_TYPE_INDEX: u64 = 6426;
/// The own state that moves the body (a replicated state bundle with the own place).
pub const OWN_MOVE: u64 = u64::MAX;

/// What the bot did, as retail recordings group the client's calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ActionKind {
    /// A teleport door's pass (interaction 67).
    Door,
    /// A gather (an interaction of a gatherable).
    Gather,
    /// A quest's accept (3772).
    QuestTake,
    /// A quest's turn-in (794).
    TurnIn,
    /// An unstuck (388).
    Unstuck,
    /// A fast travel to a landmark (3713).
    FastTravel,
    /// A card of a slice the server spawned in the bot's view.
    Card,
}

impl ActionKind {
    /// Its name in the report.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Door => "door pass",
            Self::Gather => "gather",
            Self::QuestTake => "quest take",
            Self::TurnIn => "turn-in",
            Self::Unstuck => "unstuck",
            Self::FastTravel => "fast travel",
            Self::Card => "card",
        }
    }
}

/// One server answer of a retail recording: its type (or [`OWN_MOVE`]), the latest time after
/// the client's call that retail got it, and the capture that shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetailAnswer {
    /// The type index.
    pub type_index: u64,
    /// The latest time after the call (Observed, with a margin for the network named in
    /// [`ANSWER_MARGIN`]).
    pub latest: Duration,
    /// The capture.
    pub source: &'static str,
}

/// What retail took more than a recording's latest, for the network and the server's tick
/// (Inferred: two ticks of 33 ms and a round trip of 100 ms).
pub const ANSWER_MARGIN: Duration = Duration::from_millis(166);

/// The retail answers of `kind`, in their retail order, and the answers retail never sent for
/// it (an error answer the client shows).
pub fn retail_answers(kind: ActionKind) -> (&'static [RetailAnswer], &'static [u64]) {
    match kind {
        ActionKind::Door => (&DOOR, &[]),
        ActionKind::Gather => (&GATHER, &[]),
        ActionKind::QuestTake => (&[], &[]),
        ActionKind::TurnIn => (&TURN_IN, &[]),
        ActionKind::Unstuck => (&UNSTUCK, &[UNSTUCK_DENIED_TYPE_INDEX]),
        ActionKind::FastTravel => (&FAST_TRAVEL, &[FAST_TRAVEL_FAILED_TYPE_INDEX]),
        ActionKind::Card => (&[], &[]),
    }
}

/// A door pass: the 3743 24 ms after the request and the move 44 to 80 ms after it (Observed:
/// `12a_msq_20_collectcrown` 337.881 to 337.905 s; 11 uses of 7 door slices, the sim's
/// `door_frames` module text).
const DOOR: [RetailAnswer; 2] = [
    RetailAnswer {
        type_index: VALIDATION_TYPE_INDEX,
        latest: Duration::from_millis(52),
        source: "12a_msq_20_collectcrown 337.905 s, war gates 14 to 52 ms",
    },
    RetailAnswer {
        type_index: OWN_MOVE,
        latest: Duration::from_millis(80),
        source: "11 door uses, 44 to 80 ms (sim door_frames)",
    },
];

/// A gather: the 3743 at once and the end (3746) after the gather time (Observed: the holdout
/// glyph of `99a_msq_01b_learnsoulwardens`, its 3743 at 240.569 s, the end at 242.570 s; the
/// gatherables' `BaseGatherTime` sets the end, up to 10 s for the portal stone of Outpost Rush).
const GATHER: [RetailAnswer; 2] = [
    RetailAnswer {
        type_index: VALIDATION_TYPE_INDEX,
        latest: Duration::from_millis(52),
        source: "99a_msq_01b_learnsoulwardens 240.569 s",
    },
    RetailAnswer {
        type_index: INTERACTION_ENDED_TYPE_INDEX,
        latest: Duration::from_secs(10),
        source: "99a_msq_01b_learnsoulwardens 242.570 s; OPR portal stone 10 s",
    },
];

/// A turn-in: the scheduler refresh 21 ms after the 794 (Observed: `12a_msq_20_collectcrown`
/// 635.001 to 635.022 s).
const TURN_IN: [RetailAnswer; 1] = [RetailAnswer {
    type_index: SCHEDULER_REFRESHED_TYPE_INDEX,
    latest: Duration::from_millis(21),
    source: "12a_msq_20_collectcrown 635.022 s",
}];

/// An unstuck: the accept at once (3980), the end of the wait (2190) after the 10 s wait, and
/// the move (Observed: the sim's `travel` module text, `OBSERVED_UNSTUCK_DELAY_MS`).
const UNSTUCK: [RetailAnswer; 3] = [
    RetailAnswer {
        type_index: UNSTUCK_ACCEPTED_TYPE_INDEX,
        latest: Duration::from_millis(52),
        source: "travel study run 15: accepted at once",
    },
    RetailAnswer {
        type_index: UNSTUCK_COMPLETED_TYPE_INDEX,
        latest: Duration::from_millis(10_052),
        source: "travel study run 15: the 10 s wait",
    },
    RetailAnswer {
        type_index: OWN_MOVE,
        latest: Duration::from_millis(10_100),
        source: "13 retail unstuck landings",
    },
];

/// A fast travel: the end of the 10 s channel (3696) (Observed: the sim's `travel` module text,
/// `OBSERVED_CHANNEL_MS`).
const FAST_TRAVEL: [RetailAnswer; 1] = [RetailAnswer {
    type_index: FAST_TRAVEL_COMPLETED_TYPE_INDEX,
    latest: Duration::from_millis(10_052),
    source: "travel study run 15: the 10 s channel",
}];

/// One difference from retail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    /// The action.
    pub kind: ActionKind,
    /// When the bot did it, from the registration.
    pub at: Duration,
    /// What differs.
    pub what: String,
}

impl Difference {
    /// Its row in the report.
    pub fn line(&self) -> String {
        format!(
            "| {} | {:.1} s | {} |",
            self.kind.name(),
            self.at.as_secs_f32(),
            self.what
        )
    }
}

/// An action not judged yet: its kind, its time, and the answers after it (type, time).
type OpenAction = (ActionKind, Duration, Vec<(u64, Duration)>);

/// The bot's actions under comparison and what came after each.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Compare {
    /// Each action not judged yet: its kind, its time, and the answers after it (type, time).
    open: Vec<OpenAction>,
    differences: Vec<Difference>,
    /// The actions judged, by kind.
    judged: BTreeMap<ActionKind, u32>,
}

impl Compare {
    /// The bot did `kind` at `at`.
    pub fn did(&mut self, kind: ActionKind, at: Duration) {
        self.open.push((kind, at, Vec::new()));
    }

    /// An answer of `type_index` (or [`OWN_MOVE`]) came at `at`.
    pub fn got(&mut self, type_index: u64, at: Duration) {
        for (_, _, answers) in &mut self.open {
            answers.push((type_index, at));
        }
    }

    /// The actions whose retail window ended by `now` are judged.
    pub fn tick(&mut self, now: Duration) {
        let (due, open): (Vec<_>, Vec<_>) = std::mem::take(&mut self.open)
            .into_iter()
            .partition(|(kind, at, _)| now.saturating_sub(*at) > answer_window(*kind));
        self.open = open;
        for (kind, at, answers) in due {
            *self.judged.entry(kind).or_default() += 1;
            self.differences.extend(judge(kind, at, &answers));
        }
    }

    /// A card of slice `asset` came at `at` without the members `missing` (component, class)
    /// that retail's card of the slice had ([`RetailCards::missing`]).
    pub fn card_missing(&mut self, asset: &[u8; 16], missing: &[(u64, u64)], at: Duration) {
        *self.judged.entry(ActionKind::Card).or_default() += 1;
        if missing.is_empty() {
            return;
        }
        let asset: String = asset.iter().map(|byte| format!("{byte:02x}")).collect();
        let members: Vec<String> = missing
            .iter()
            .map(|(component, class)| format!("component {component} class {class}"))
            .collect();
        self.differences.push(Difference {
            kind: ActionKind::Card,
            at,
            what: format!(
                "the card of slice {asset} has no {}, which retail's card had",
                members.join(", ")
            ),
        });
    }

    /// The differences found so far.
    pub fn differences(&self) -> &[Difference] {
        &self.differences
    }

    /// The report's section: the actions compared by kind and each difference.
    pub fn table(&self) -> String {
        let mut text = String::new();
        for (kind, count) in &self.judged {
            let _ = writeln!(text, "- {}: {count} compared with retail", kind.name());
        }
        if self.differences.is_empty() {
            let _ = writeln!(text, "\nNo difference from retail.");
            return text;
        }
        let _ = writeln!(text, "\n| Action | Time | Difference |\n|---|---|---|");
        for difference in &self.differences {
            let _ = writeln!(text, "{}", difference.line());
        }
        text
    }
}

/// How long after an action its answers are taken: its latest retail answer and the margin.
pub fn answer_window(kind: ActionKind) -> Duration {
    let (answers, _) = retail_answers(kind);
    answers
        .iter()
        .map(|answer| answer.latest)
        .max()
        .unwrap_or_default()
        + ANSWER_MARGIN
}

/// The differences of the answers `answers` after action `kind` at `at` from retail's.
fn judge(kind: ActionKind, at: Duration, answers: &[(u64, Duration)]) -> Vec<Difference> {
    let (retail, never) = retail_answers(kind);
    let difference = |what: String| Difference { kind, at, what };
    let mut found = Vec::new();
    let mut last_index = None;
    for wanted in retail {
        let Some(index) = answers
            .iter()
            .position(|(type_index, _)| *type_index == wanted.type_index)
        else {
            found.push(difference(format!(
                "no {} within {} ms (retail: {})",
                type_name(wanted.type_index),
                (wanted.latest + ANSWER_MARGIN).as_millis(),
                wanted.source
            )));
            continue;
        };
        let after = answers[index].1.saturating_sub(at);
        if after > wanted.latest + ANSWER_MARGIN {
            found.push(difference(format!(
                "{} {} ms after the call, retail at most {} ms ({})",
                type_name(wanted.type_index),
                after.as_millis(),
                wanted.latest.as_millis(),
                wanted.source
            )));
        }
        if last_index.is_some_and(|last| index < last) {
            found.push(difference(format!(
                "{} came before the answer retail sends first",
                type_name(wanted.type_index)
            )));
        }
        last_index = Some(index);
    }
    let errors: BTreeSet<u64> = answers
        .iter()
        .map(|(type_index, _)| *type_index)
        .filter(|type_index| never.contains(type_index))
        .collect();
    for error in errors {
        found.push(difference(format!(
            "{} came, which retail never sent for this action",
            type_name(error)
        )));
    }
    found
}

/// A type's name in the report.
fn type_name(type_index: u64) -> String {
    if type_index == OWN_MOVE {
        "the own move".to_owned()
    } else {
        type_index.to_string()
    }
}

/// The retail members of each slice's spawn group, by slice asset: (component, class) of each
/// member besides the card (the content's retail tables: the town props, the encounter roots
/// and the encounter objects, `nw_content::town_props`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RetailCards {
    members: BTreeMap<[u8; 16], BTreeSet<(u64, u64)>>,
}

impl RetailCards {
    /// The retail members of each asset of `rows` (asset, member encodings as the tables hold
    /// them); a row whose members do not read is left out.
    pub fn of_rows<'a>(rows: impl IntoIterator<Item = (&'a [u8; 16], &'a [Vec<u8>])>) -> Self {
        let mut members: BTreeMap<[u8; 16], BTreeSet<(u64, u64)>> = BTreeMap::new();
        for (asset, encoded) in rows {
            let read: Option<BTreeSet<(u64, u64)>> = encoded
                .iter()
                .map(|bytes| {
                    nw_messages::BundleMember::read_from(bytes)
                        .ok()
                        .map(|(member, _)| (member.component, member.state.type_index()))
                })
                .collect();
            if let Some(read) = read {
                members.entry(*asset).or_default().extend(read);
            }
        }
        Self { members }
    }

    /// What a spawn group of slice `asset` with `members` (component, class) leaves out of
    /// retail's: each missing member; empty for a slice retail's tables do not hold.
    pub fn missing(&self, asset: &[u8; 16], members: &BTreeSet<(u64, u64)>) -> Vec<(u64, u64)> {
        self.members
            .get(asset)
            .map(|retail| retail.difference(members).copied().collect())
            .unwrap_or_default()
    }

    /// Whether retail's tables hold slice `asset`.
    pub fn knows(&self, asset: &[u8; 16]) -> bool {
        self.members.contains_key(asset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    #[test]
    fn a_door_pass_like_retail_has_no_difference() {
        let mut compare = Compare::default();
        compare.did(ActionKind::Door, ms(1_000));
        compare.got(VALIDATION_TYPE_INDEX, ms(1_020));
        compare.got(OWN_MOVE, ms(1_060));
        compare.tick(ms(2_000));
        assert!(
            compare.differences().is_empty(),
            "{:?}",
            compare.differences()
        );
        assert!(compare.table().contains("door pass: 1 compared"));
    }

    /// The retail unstuck of the `NH-MSQ-1` capture: the request (388) at 895.009 s, the accept
    /// (3980) 29 ms after it, the end of the wait (2190) 10,130 ms after it, then the move.
    #[test]
    fn an_unstuck_like_retail_has_no_difference() {
        let mut compare = Compare::default();
        compare.did(ActionKind::Unstuck, ms(0));
        compare.got(UNSTUCK_ACCEPTED_TYPE_INDEX, ms(29));
        compare.got(UNSTUCK_COMPLETED_TYPE_INDEX, ms(10_130));
        compare.got(OWN_MOVE, ms(10_140));
        compare.tick(ms(20_000));
        assert!(
            compare.differences().is_empty(),
            "{:?}",
            compare.differences()
        );
    }

    #[test]
    fn a_missing_late_or_unordered_answer_and_an_error_retail_never_sent_are_differences() {
        let mut compare = Compare::default();
        compare.did(ActionKind::Door, ms(0));
        compare.got(OWN_MOVE, ms(30));
        compare.got(VALIDATION_TYPE_INDEX, ms(40));
        compare.did(ActionKind::Unstuck, ms(100));
        compare.got(UNSTUCK_DENIED_TYPE_INDEX, ms(120));
        compare.did(ActionKind::TurnIn, ms(200));
        compare.got(SCHEDULER_REFRESHED_TYPE_INDEX, ms(900));
        compare.tick(ms(20_000));
        let whats: Vec<&str> = compare
            .differences()
            .iter()
            .map(|difference| difference.what.as_str())
            .collect();
        assert!(
            whats.iter().any(|what| what.contains("came before")),
            "{whats:?}"
        );
        assert!(
            whats.iter().any(|what| what.starts_with("no 3980")),
            "{whats:?}"
        );
        assert!(
            whats.iter().any(|what| what.contains("retail never sent")),
            "{whats:?}"
        );
        assert!(
            whats.iter().any(|what| what.starts_with("6426 700 ms")),
            "{whats:?}"
        );
    }

    #[test]
    fn an_action_waits_for_its_window_before_it_is_judged() {
        let mut compare = Compare::default();
        compare.did(ActionKind::Gather, ms(0));
        compare.got(VALIDATION_TYPE_INDEX, ms(30));
        compare.tick(ms(5_000));
        assert!(compare.differences().is_empty(), "the gather may still end");
        compare.got(INTERACTION_ENDED_TYPE_INDEX, ms(6_000));
        compare.tick(ms(11_000));
        assert!(
            compare.differences().is_empty(),
            "{:?}",
            compare.differences()
        );
    }

    #[test]
    fn a_card_without_a_member_of_retails_card_is_a_difference() {
        let asset = [7; 16];
        // Component 3 class 13 (a position) and component 4 class 12 (a gatherable controller).
        let rows = [(
            &asset,
            &[
                hex_bytes("030d010345edf4d9453a47ef1617007e98794c4e5a"),
                hex_bytes("040c010104"),
            ][..],
        )];
        let cards = RetailCards::of_rows(rows.iter().map(|(asset, members)| (*asset, *members)));
        assert!(cards.knows(&asset));
        let sent = BTreeSet::from([(3, 13)]);
        assert_eq!(cards.missing(&asset, &sent), [(4, 12)]);
        assert!(cards.missing(&[1; 16], &sent).is_empty(), "no retail row");
    }

    fn hex_bytes(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&text[index..index + 2], 16).expect("hex"))
            .collect()
    }
}
