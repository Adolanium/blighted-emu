//! The start objects that play a script of their own from their card to their end: retail sends
//! their timelines and delayed events at fixed times after the card, with no player or stage
//! action between, and the object goes after its last change.
//!
//! Observed (own capture of the Windsward Demon Storm quests, 2026-11-30, the storm priest
//! `Damned_Cultist_Named_03`): each of his swarmer portals is the part
//! `damned_cultist_chaplain_portal` (asset `89591a0b...`) of the nested slice
//! `damned_cultist_chaplain_minionspawn`. Its card came at 575.247, 590.148, 600.246 and
//! 608.713 s (the last one the refill of the first portal), each with the same members: two
//! timelines (1647, components 2 and 3) stopped at version 2, delayed events 4, 5 and 6 of no
//! delay and 7 and 8 of 6 s, none done. All four portals then sent the same changes at the same
//! times (ms after the card, within 35 ms): timeline 2 playing at version 3 (51 to 82 ms);
//! events 4 to 7 s, 5 and 6 to 8 s, 7 and 8 done (5,997 ms); timeline 3 playing at version 5
//! (6,030 ms); timeline 2 stopped at 12 s, version 6 (12,031 to 12,067 ms); event 4 done
//! (12,998 ms); events 5 and 6 done (13,998 ms). The first portal's slot was free for another
//! card 14,267 ms after its card. Inferred: the portal goes in the tick after its last change, as
//! a broken defended object does.

use nw_messages::timeline_state::TimelineState;
use nw_messages::{BundleMember, DelayedEventState, MemberState};

use super::DELAY_DONE;
use super::timeline_member;

/// The storm priest's swarmer portal.
const CHAPLAIN_PORTAL: &str = "slices/encounters/msq/damned_cultist_chaplain_portal.dynamicslice";
/// Its opening timeline and its closing timeline.
const PORTAL_OPEN_TIMELINE: u64 = 2;
const PORTAL_CLOSE_TIMELINE: u64 = 3;
/// Its delayed events: the one that ends first, the two that end last, and the two that end
/// when it starts to close.
const PORTAL_FIRST_END: u64 = 4;
const PORTAL_LAST_ENDS: [u64; 2] = [5, 6];
const PORTAL_CLOSE_STARTS: [u64; 2] = [7, 8];
/// When its opening timeline plays, ms after the card (Observed 51 to 82 ms).
const PORTAL_OPENS_MS: u64 = 50;
/// The length of its opening timeline (Observed: stopped at 12 s).
const PORTAL_OPEN_S: f32 = 12.0;
/// When it starts to close: the 6 s of its events 7 and 8 (Observed 5,997 ms).
const PORTAL_CLOSES_MS: u64 = 6_000;
/// When its closing timeline plays (Observed 6,030 to 6,032 ms).
const PORTAL_CLOSE_PLAYS_MS: u64 = 6_030;
/// The delays its events take when it starts to close.
const PORTAL_FIRST_END_S: f32 = 7.0;
const PORTAL_LAST_END_S: f32 = 8.0;
/// When its opening timeline ends: [`PORTAL_OPEN_S`] after it played.
const PORTAL_OPEN_ENDS_MS: u64 = 12_050;
/// When its events end: [`PORTAL_FIRST_END_S`] and [`PORTAL_LAST_END_S`] after it started to
/// close.
const PORTAL_FIRST_END_DONE_MS: u64 = 13_000;
const PORTAL_LAST_ENDS_DONE_MS: u64 = 14_000;
/// The timeline version of a card.
const CARD_VERSION: u64 = 2;
/// The timeline versions of its changes (Observed: 3, 5, 6).
const PORTAL_OPEN_VERSION: u64 = 3;
const PORTAL_CLOSE_VERSION: u64 = 5;
const PORTAL_OPEN_END_VERSION: u64 = 6;

/// One change of a scripted object's state.
#[derive(Debug, Clone, Copy, PartialEq)]
enum ScriptChange {
    /// Timeline `component` plays from its start at `version`.
    TimelinePlays { component: u64, version: u64 },
    /// Timeline `component` of `length_s` stopped at its end at `version`.
    TimelineEnds {
        component: u64,
        version: u64,
        length_s: f32,
    },
    /// Delayed event `component` starts its `delay_s`.
    EventStarts { component: u64, delay_s: f32 },
    /// Delayed event `component` is done.
    EventDone { component: u64 },
}

impl ScriptChange {
    /// The member that sends it.
    fn member(self) -> Option<BundleMember> {
        let event = |component, state| BundleMember {
            component,
            state: MemberState::DelayedEvent(state),
        };
        match self {
            Self::TimelinePlays { component, version } => {
                timeline_member(component, &TimelineState::start(version))
            }
            Self::TimelineEnds {
                component,
                version,
                length_s,
            } => timeline_member(component, &TimelineState::end(version, length_s)),
            Self::EventStarts { component, delay_s } => Some(event(
                component,
                DelayedEventState {
                    total_delay_s: Some(delay_s),
                    completed: None,
                },
            )),
            Self::EventDone { component } => Some(event(component, DELAY_DONE)),
        }
    }
}

/// The changes a scripted object sends `at_ms` after its card.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ScriptStep {
    at_ms: u64,
    changes: &'static [ScriptChange],
}

/// The script of the start objects of one slice.
#[derive(Debug, PartialEq)]
pub(super) struct ObjectScript {
    slice: &'static str,
    /// In time order.
    steps: &'static [ScriptStep],
}

impl ObjectScript {
    /// Puts each timeline the script plays back to its card's state in `members`: not played yet
    /// (Observed on the portal's four cards). The object table gives a timeline that runs from
    /// its start as already playing.
    pub(super) fn at_card(&self, members: &mut [BundleMember]) {
        let played = |component| {
            self.steps.iter().flat_map(|step| step.changes).any(|change| {
                matches!(change, ScriptChange::TimelinePlays { component: of, .. } if *of == component)
            })
        };
        for member in members {
            if played(member.component)
                && let Some(card) =
                    timeline_member(member.component, &TimelineState::unplayed(CARD_VERSION))
            {
                *member = card;
            }
        }
    }
}

/// The scripted start objects.
const OBJECT_SCRIPTS: [ObjectScript; 1] = [ObjectScript {
    slice: CHAPLAIN_PORTAL,
    steps: &[
        ScriptStep {
            at_ms: PORTAL_OPENS_MS,
            changes: &[ScriptChange::TimelinePlays {
                component: PORTAL_OPEN_TIMELINE,
                version: PORTAL_OPEN_VERSION,
            }],
        },
        ScriptStep {
            at_ms: PORTAL_CLOSES_MS,
            changes: &[
                ScriptChange::EventStarts {
                    component: PORTAL_FIRST_END,
                    delay_s: PORTAL_FIRST_END_S,
                },
                ScriptChange::EventStarts {
                    component: PORTAL_LAST_ENDS[0],
                    delay_s: PORTAL_LAST_END_S,
                },
                ScriptChange::EventStarts {
                    component: PORTAL_LAST_ENDS[1],
                    delay_s: PORTAL_LAST_END_S,
                },
                ScriptChange::EventDone {
                    component: PORTAL_CLOSE_STARTS[0],
                },
                ScriptChange::EventDone {
                    component: PORTAL_CLOSE_STARTS[1],
                },
            ],
        },
        ScriptStep {
            at_ms: PORTAL_CLOSE_PLAYS_MS,
            changes: &[ScriptChange::TimelinePlays {
                component: PORTAL_CLOSE_TIMELINE,
                version: PORTAL_CLOSE_VERSION,
            }],
        },
        ScriptStep {
            at_ms: PORTAL_OPEN_ENDS_MS,
            changes: &[ScriptChange::TimelineEnds {
                component: PORTAL_OPEN_TIMELINE,
                version: PORTAL_OPEN_END_VERSION,
                length_s: PORTAL_OPEN_S,
            }],
        },
        ScriptStep {
            at_ms: PORTAL_FIRST_END_DONE_MS,
            changes: &[ScriptChange::EventDone {
                component: PORTAL_FIRST_END,
            }],
        },
        ScriptStep {
            at_ms: PORTAL_LAST_ENDS_DONE_MS,
            changes: &[
                ScriptChange::EventDone {
                    component: PORTAL_LAST_ENDS[0],
                },
                ScriptChange::EventDone {
                    component: PORTAL_LAST_ENDS[1],
                },
            ],
        },
    ],
}];

/// The script of the start objects of slice `slice`, when they have one.
pub(super) fn script_of(slice: &str) -> Option<&'static ObjectScript> {
    OBJECT_SCRIPTS.iter().find(|script| script.slice == slice)
}

/// Where one scripted start object is in its script.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ScriptRun {
    script: &'static ObjectScript,
    /// When its card went out (sim ms).
    started_ms: u64,
    /// Its next step.
    next: usize,
}

impl ScriptRun {
    /// Script `script` of an object whose card goes out at `started_ms`.
    pub(super) fn new(script: &'static ObjectScript, started_ms: u64) -> Self {
        Self {
            script,
            started_ms,
            next: 0,
        }
    }

    /// The members of the steps due by `now_ms`, in their order; the run moves past them.
    pub(super) fn due(&mut self, now_ms: u64) -> Vec<BundleMember> {
        let elapsed_ms = now_ms.saturating_sub(self.started_ms);
        let mut members = Vec::new();
        while let Some(step) = self
            .script
            .steps
            .get(self.next)
            .filter(|step| step.at_ms <= elapsed_ms)
        {
            members.extend(step.changes.iter().filter_map(|change| change.member()));
            self.next += 1;
        }
        members
    }

    /// Every step of its script went out.
    pub(super) fn ended(&self) -> bool {
        self.next >= self.script.steps.len()
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::timeline_state::TIMELINE_TYPE_INDEX;

    use super::*;

    /// The retail portal's changes, ms after its card, by component: (ms, component, timeline
    /// body or delayed event state), as the four portals of the capture sent them (the earliest
    /// time of each).
    fn retail_changes() -> Vec<(u64, u64, MemberState)> {
        let timeline = |body: [u8; 15]| MemberState::Recorded {
            class: TIMELINE_TYPE_INDEX,
            body: body.to_vec(),
        };
        let starts = |delay_s| {
            MemberState::DelayedEvent(DelayedEventState {
                total_delay_s: Some(delay_s),
                completed: None,
            })
        };
        let done = MemberState::DelayedEvent(DelayedEventState {
            total_delay_s: Some(0.0),
            completed: Some(true),
        });
        vec![
            (
                51,
                2,
                timeline([1, 3, 0, 1, 3, 1, 1, 0, 1, 3, 1, 0, 0, 0, 0]),
            ),
            (5_997, 4, starts(7.0)),
            (5_997, 5, starts(8.0)),
            (5_997, 6, starts(8.0)),
            (5_997, 7, done.clone()),
            (5_997, 8, done.clone()),
            (
                6_030,
                3,
                timeline([1, 3, 0, 1, 5, 1, 1, 0, 1, 5, 1, 0, 0, 0, 0]),
            ),
            (
                12_031,
                2,
                timeline([1, 3, 0, 1, 6, 1, 0, 0, 1, 6, 1, 0x41, 0x40, 0, 0]),
            ),
            (12_998, 4, done.clone()),
            (13_998, 5, done.clone()),
            (13_998, 6, done),
        ]
    }

    /// A tolerance of two server ticks on the retail times.
    const TICKS_MS: u64 = 70;

    #[test]
    fn the_chaplain_portal_sends_the_retail_changes_at_the_retail_times() {
        const START_MS: u64 = 1_000_000;
        const STEP_MS: u64 = 10;
        let script = script_of(CHAPLAIN_PORTAL).expect("the portal's script");
        let mut run = ScriptRun::new(script, START_MS);
        let mut sent: Vec<(u64, u64, MemberState)> = Vec::new();
        let mut now = START_MS;
        while !run.ended() {
            now += STEP_MS;
            for member in run.due(now) {
                sent.push((now - START_MS, member.component, member.state));
            }
        }
        let retail = retail_changes();
        assert_eq!(sent.len(), retail.len(), "{sent:?}");
        for ((ms, component, state), (retail_ms, retail_component, retail_state)) in
            sent.iter().zip(&retail)
        {
            assert_eq!((component, state), (retail_component, retail_state));
            assert!(ms.abs_diff(*retail_ms) <= TICKS_MS, "{ms} vs {retail_ms}");
        }
    }

    #[test]
    fn a_slice_without_a_script_has_none() {
        assert!(
            script_of("slices/encounters/msq/damned_cultist_chaplain_glyph.dynamicslice").is_none()
        );
    }
}
