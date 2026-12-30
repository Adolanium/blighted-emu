//! Start objects that play timelines and delayed events from their card or a gather.
//! The object then goes after its last change, or stays until its stage ends it.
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
//!
//! The holdout's door ([`HOLDOUT_DOOR`], timelines of components 2 and 3) opens by itself.
//! Observed (four whole plays of retail captures, ms after the card): timeline 3 plays at 49 to
//! 108 ms, timeline 2 at 60,914 to 61,047 ms (its head then 33 ms on), timeline 3 stops at
//! 62.25 s (62,181 to 62,313 ms), timeline 2 stops at 18.023 s (78,914 to 79,045 ms) and the
//! slot stops with the stages, 132.9 to 133.1 s. Observed in the slice's timelines: a clip of
//! timeline 3 turns timeline 2 on at 60.95 s, and a clip of timeline 2 turns the entity
//! `Collision` off at 10.308 s, which is 71.3 s after the card. No player was inside the door
//! before that; the first came through it 71.4 s after the card in two of the plays.
//!
//! The powder keg of the two Reekwater events ([`POWDER_KEG`]) burns down by itself. Observed in
//! its slice (build 25810808): `Fuse` starts with the slice and triggers `MicroDelay` after 8 s;
//! that triggers `Spawner` after 0.15 s, whose rerouter turns the entity `Mesh` with its body off
//! and triggers `VFXDelay` (1 s) and `DestroyDelay`, which destroys the slice after 5 s. No
//! capture shows a keg.
//!
//! Unknown, so not done: whom the slice that `Spawner` brings (`trapeffect_explosion_large`)
//! hurts. Observed in it: 0.2 s after its card one hit of row `PowderKeg_T1` of
//! `DamageTable_Structures` (coefficient 1) with 80,000 base damage in a sphere of 5 m, not
//! through walls. Its filter `ExplosionCast` takes every character, players and mobs, as that
//! of the explosive barrel does, whose blast hurt no player in retail; but a player owns the
//! barrel's blast and nobody owns the keg's.

use nw_messages::timeline_state::TimelineState;
use nw_messages::{BundleMember, DelayedEventState, MemberState};
use nw_world::cocoons::{LARGE_CONTAINER, SMALL_CONTAINER};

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

/// The holdout's door.
pub(super) const HOLDOUT_DOOR: &str =
    "slices/pois/ancient/design/holdout/worldevent_object_holdout_door_anim.dynamicslice";
/// Its timer timeline and its move timeline.
const DOOR_TIMER_TIMELINE: u64 = 3;
const DOOR_MOVE_TIMELINE: u64 = 2;
/// When its timer plays, ms after the card (Observed 49 to 108 ms).
const DOOR_TIMER_PLAYS_MS: u64 = 50;
/// Its timer's length, as retail sends it (`42790002`).
const DOOR_TIMER_S: f32 = 62.250_008;
const DOOR_TIMER_ENDS_MS: u64 = DOOR_TIMER_PLAYS_MS + 62_250;
/// When its move timeline plays: the timer's clip `Move` at 60.95 s.
const DOOR_MOVE_PLAYS_MS: u64 = DOOR_TIMER_PLAYS_MS + 60_950;
/// Its move timeline's length, as retail sends it (`41902eed`).
const DOOR_MOVE_S: f32 = 18.022_913;
const DOOR_MOVE_ENDS_MS: u64 = DOOR_MOVE_PLAYS_MS + 18_023;
/// When players can pass it: the move timeline's clip `collision` at 10.308 s.
pub(super) const DOOR_SOLIDS_GO_MS: u64 = DOOR_MOVE_PLAYS_MS + 10_308;
/// The timeline versions of its changes (one count for both, as a gate's).
const DOOR_TIMER_VERSION: u64 = 3;
const DOOR_MOVE_VERSION: u64 = 4;
const DOOR_TIMER_END_VERSION: u64 = 5;
const DOOR_MOVE_END_VERSION: u64 = 6;

/// When the delayed events of a cocoon's loot container end, ms after its card: it comes with
/// them running, 590 s and 600 s ([`super::cocoons`]).
const CONTAINER_FIRST_ENDS_MS: u64 = 590_000;
const CONTAINER_LAST_ENDS_MS: u64 = 600_000;

/// The powder keg of `WorldEvent_SpawnGroup_Enc_PowderkegA_00` and `PowderkegB_00`.
pub(super) const POWDER_KEG: &str = "slices/worldevents/reekwater/interact/powderkega/worldevent_object_0511_powderkeg_00.dynamicslice";
/// Its delayed events: the fuse runs from its card on, the others start by a trigger.
const KEG_FUSE: u64 = 2;
const KEG_VFX_DELAY: u64 = 3;
const KEG_MICRO_DELAY: u64 = 4;
const KEG_DESTROY_DELAY: u64 = 5;
const KEG_FUSE_MS: u64 = 8_000;
const KEG_MICRO_DELAY_S: f32 = 0.15;
const KEG_VFX_DELAY_S: f32 = 1.0;
const KEG_DESTROY_DELAY_S: f32 = 5.0;
/// When it explodes, ms after its card: its body goes.
pub(super) const KEG_EXPLODES_MS: u64 = KEG_FUSE_MS + 150;
const KEG_VFX_MS: u64 = KEG_EXPLODES_MS + 1_000;
/// When it goes, ms after its card.
pub(super) const KEG_GOES_MS: u64 = KEG_EXPLODES_MS + 5_000;

/// The cave-in wall of Scratchrock Mine (build 25810808, `InteractObject_CaveIn`). Its script
/// starts at the end of a gather, not at its card. As read in its slice (PR 24): the move to
/// gatherable state 8 triggers `Visual_Depleted`, whose six delays start together; event 8
/// triggers `DestroyTimer` (14), event 5 activates `Galleon_Explosion`, which starts its own
/// delay (13), and event 6 turns off `Visual_Healthy`, which holds the collider. Inferred: the
/// order of changes due at the same time. No retail capture shows a gather of it.
pub(super) const CAVE_IN: &str = "slices/interactobjects/interactobject_cavein.dynamicslice";
/// Its delayed events.
const CAVE_IN_EXPLOSION_ON: u64 = 5;
const CAVE_IN_HEALTHY_OFF: u64 = 6;
/// The second event of 5.1 s; what it triggers is not named here.
const CAVE_IN_LATE_EVENT: u64 = 7;
const CAVE_IN_DESTROY_TRIGGER: u64 = 8;
const CAVE_IN_FUSE_OFF: u64 = 9;
const CAVE_IN_FUSE_ON: u64 = 10;
const CAVE_IN_EXPLOSION_DELAY: u64 = 13;
const CAVE_IN_DESTROY_TIMER: u64 = 14;
/// Their delays.
const CAVE_IN_FUSE_S: f32 = 0.1;
const CAVE_IN_BLAST_S: f32 = 5.0;
const CAVE_IN_HEALTHY_OFF_S: f32 = 5.1;
const CAVE_IN_EXPLOSION_DELAY_S: f32 = 0.2;
const CAVE_IN_DESTROY_S: f32 = 20.0;
/// When its script starts: at the gather's end.
const CAVE_IN_GATHERED_MS: u64 = 0;
/// When they end, ms after the gather.
const CAVE_IN_FUSE_MS: u64 = 100;
const CAVE_IN_BLAST_MS: u64 = 5_000;
/// When its body goes, ms after the gather: [`CAVE_IN_HEALTHY_OFF_S`].
pub(super) const CAVE_IN_OPENS_MS: u64 = 5_100;
const CAVE_IN_EXPLOSION_MS: u64 = CAVE_IN_BLAST_MS + 200;
/// When it goes, ms after the gather.
pub(super) const CAVE_IN_GOES_MS: u64 = CAVE_IN_FUSE_MS + 20_000;

/// What starts the script of an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScriptStart {
    /// The object's card goes out.
    Card,
    /// A player's gather of the object ends.
    Gather,
}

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
    /// A clip of its playing timeline or an event turns its solids off; sends nothing.
    SolidsGo,
}

impl ScriptChange {
    /// The member that sends it; `None` for a change the client makes by itself.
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
            Self::SolidsGo => None,
        }
    }
}

/// The changes a scripted object sends `at_ms` after its script starts.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ScriptStep {
    at_ms: u64,
    changes: &'static [ScriptChange],
}

/// The script of the start objects of one slice.
#[derive(Debug, PartialEq)]
pub(super) struct ObjectScript {
    slice: &'static str,
    starts: ScriptStart,
    /// Whether the object goes in the tick after its last change.
    goes_at_end: bool,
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
const OBJECT_SCRIPTS: [ObjectScript; 6] = [
    ObjectScript {
        slice: CHAPLAIN_PORTAL,
        starts: ScriptStart::Card,
        goes_at_end: true,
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
    },
    ObjectScript {
        slice: HOLDOUT_DOOR,
        starts: ScriptStart::Card,
        goes_at_end: false,
        steps: &[
            ScriptStep {
                at_ms: DOOR_TIMER_PLAYS_MS,
                changes: &[ScriptChange::TimelinePlays {
                    component: DOOR_TIMER_TIMELINE,
                    version: DOOR_TIMER_VERSION,
                }],
            },
            ScriptStep {
                at_ms: DOOR_MOVE_PLAYS_MS,
                changes: &[ScriptChange::TimelinePlays {
                    component: DOOR_MOVE_TIMELINE,
                    version: DOOR_MOVE_VERSION,
                }],
            },
            ScriptStep {
                at_ms: DOOR_TIMER_ENDS_MS,
                changes: &[ScriptChange::TimelineEnds {
                    component: DOOR_TIMER_TIMELINE,
                    version: DOOR_TIMER_END_VERSION,
                    length_s: DOOR_TIMER_S,
                }],
            },
            ScriptStep {
                at_ms: DOOR_SOLIDS_GO_MS,
                changes: &[ScriptChange::SolidsGo],
            },
            ScriptStep {
                at_ms: DOOR_MOVE_ENDS_MS,
                changes: &[ScriptChange::TimelineEnds {
                    component: DOOR_MOVE_TIMELINE,
                    version: DOOR_MOVE_END_VERSION,
                    length_s: DOOR_MOVE_S,
                }],
            },
        ],
    },
    ObjectScript {
        slice: SMALL_CONTAINER,
        starts: ScriptStart::Card,
        goes_at_end: true,
        steps: &[
            ScriptStep {
                at_ms: CONTAINER_FIRST_ENDS_MS,
                changes: &[
                    ScriptChange::EventDone { component: 3 },
                    ScriptChange::EventDone { component: 5 },
                ],
            },
            ScriptStep {
                at_ms: CONTAINER_LAST_ENDS_MS,
                changes: &[ScriptChange::EventDone { component: 4 }],
            },
        ],
    },
    ObjectScript {
        slice: LARGE_CONTAINER,
        starts: ScriptStart::Card,
        goes_at_end: true,
        steps: &[
            ScriptStep {
                at_ms: CONTAINER_FIRST_ENDS_MS,
                changes: &[
                    ScriptChange::EventDone { component: 4 },
                    ScriptChange::EventDone { component: 6 },
                ],
            },
            ScriptStep {
                at_ms: CONTAINER_LAST_ENDS_MS,
                changes: &[ScriptChange::EventDone { component: 5 }],
            },
        ],
    },
    ObjectScript {
        slice: POWDER_KEG,
        starts: ScriptStart::Card,
        goes_at_end: true,
        steps: &[
            ScriptStep {
                at_ms: KEG_FUSE_MS,
                changes: &[
                    ScriptChange::EventDone {
                        component: KEG_FUSE,
                    },
                    ScriptChange::EventStarts {
                        component: KEG_MICRO_DELAY,
                        delay_s: KEG_MICRO_DELAY_S,
                    },
                ],
            },
            ScriptStep {
                at_ms: KEG_EXPLODES_MS,
                changes: &[
                    ScriptChange::EventStarts {
                        component: KEG_VFX_DELAY,
                        delay_s: KEG_VFX_DELAY_S,
                    },
                    ScriptChange::EventDone {
                        component: KEG_MICRO_DELAY,
                    },
                    ScriptChange::EventStarts {
                        component: KEG_DESTROY_DELAY,
                        delay_s: KEG_DESTROY_DELAY_S,
                    },
                    ScriptChange::SolidsGo,
                ],
            },
            ScriptStep {
                at_ms: KEG_VFX_MS,
                changes: &[ScriptChange::EventDone {
                    component: KEG_VFX_DELAY,
                }],
            },
            ScriptStep {
                at_ms: KEG_GOES_MS,
                changes: &[ScriptChange::EventDone {
                    component: KEG_DESTROY_DELAY,
                }],
            },
        ],
    },
    ObjectScript {
        slice: CAVE_IN,
        starts: ScriptStart::Gather,
        goes_at_end: true,
        steps: &[
            ScriptStep {
                at_ms: CAVE_IN_GATHERED_MS,
                changes: &[
                    ScriptChange::EventStarts {
                        component: CAVE_IN_EXPLOSION_ON,
                        delay_s: CAVE_IN_BLAST_S,
                    },
                    ScriptChange::EventStarts {
                        component: CAVE_IN_HEALTHY_OFF,
                        delay_s: CAVE_IN_HEALTHY_OFF_S,
                    },
                    ScriptChange::EventStarts {
                        component: CAVE_IN_LATE_EVENT,
                        delay_s: CAVE_IN_HEALTHY_OFF_S,
                    },
                    ScriptChange::EventStarts {
                        component: CAVE_IN_DESTROY_TRIGGER,
                        delay_s: CAVE_IN_FUSE_S,
                    },
                    ScriptChange::EventStarts {
                        component: CAVE_IN_FUSE_OFF,
                        delay_s: CAVE_IN_BLAST_S,
                    },
                    ScriptChange::EventStarts {
                        component: CAVE_IN_FUSE_ON,
                        delay_s: CAVE_IN_FUSE_S,
                    },
                ],
            },
            ScriptStep {
                at_ms: CAVE_IN_FUSE_MS,
                changes: &[
                    ScriptChange::EventDone {
                        component: CAVE_IN_DESTROY_TRIGGER,
                    },
                    ScriptChange::EventDone {
                        component: CAVE_IN_FUSE_ON,
                    },
                    ScriptChange::EventStarts {
                        component: CAVE_IN_DESTROY_TIMER,
                        delay_s: CAVE_IN_DESTROY_S,
                    },
                ],
            },
            ScriptStep {
                at_ms: CAVE_IN_BLAST_MS,
                changes: &[
                    ScriptChange::EventDone {
                        component: CAVE_IN_EXPLOSION_ON,
                    },
                    ScriptChange::EventDone {
                        component: CAVE_IN_FUSE_OFF,
                    },
                    ScriptChange::EventStarts {
                        component: CAVE_IN_EXPLOSION_DELAY,
                        delay_s: CAVE_IN_EXPLOSION_DELAY_S,
                    },
                ],
            },
            ScriptStep {
                at_ms: CAVE_IN_OPENS_MS,
                changes: &[
                    ScriptChange::EventDone {
                        component: CAVE_IN_HEALTHY_OFF,
                    },
                    ScriptChange::EventDone {
                        component: CAVE_IN_LATE_EVENT,
                    },
                    ScriptChange::SolidsGo,
                ],
            },
            ScriptStep {
                at_ms: CAVE_IN_EXPLOSION_MS,
                changes: &[ScriptChange::EventDone {
                    component: CAVE_IN_EXPLOSION_DELAY,
                }],
            },
            ScriptStep {
                at_ms: CAVE_IN_GOES_MS,
                changes: &[ScriptChange::EventDone {
                    component: CAVE_IN_DESTROY_TIMER,
                }],
            },
        ],
    },
];

/// The script of the start objects of slice `slice` that `starts` starts, when they have one.
pub(super) fn script_of(slice: &str, starts: ScriptStart) -> Option<&'static ObjectScript> {
    OBJECT_SCRIPTS
        .iter()
        .find(|script| script.slice == slice && script.starts == starts)
}

/// Where one scripted start object is in its script.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ScriptRun {
    script: &'static ObjectScript,
    /// When the script started (sim ms).
    started_ms: u64,
    /// Its next step.
    next: usize,
}

impl ScriptRun {
    /// Script `script` of an object, started at `started_ms`.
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

    /// Whether a gather started it ([`ScriptStart::Gather`]).
    pub(super) fn started_by_gather(&self) -> bool {
        self.script.starts == ScriptStart::Gather
    }

    /// Every step of its script went out.
    fn ended(&self) -> bool {
        self.next >= self.script.steps.len()
    }

    /// Whether its object goes now: its script ended and takes the object with it.
    pub(super) fn takes_object(&self) -> bool {
        self.script.goes_at_end && self.ended()
    }

    /// Whether the object's solids still stand; `None` when its script does not say when they go.
    pub(super) fn solids_stand(&self) -> Option<bool> {
        self.script
            .steps
            .iter()
            .position(|step| step.changes.contains(&ScriptChange::SolidsGo))
            .map(|goes| goes >= self.next)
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

    /// The changes the script of `slice` sends: (ms after the card, component, state), and the
    /// ms at which its solids stopped standing.
    fn played(slice: &str) -> (Vec<(u64, u64, MemberState)>, Option<u64>) {
        const START_MS: u64 = 1_000_000;
        const STEP_MS: u64 = 10;
        let script = script_of(slice, ScriptStart::Card).expect("the object's script");
        let mut run = ScriptRun::new(script, START_MS);
        let mut sent = Vec::new();
        let mut solids_went = None;
        let mut now = START_MS;
        while !run.ended() {
            now += STEP_MS;
            let stood = run.solids_stand();
            for member in run.due(now) {
                sent.push((now - START_MS, member.component, member.state));
            }
            if stood == Some(true) && run.solids_stand() == Some(false) {
                solids_went = Some(now - START_MS);
            }
        }
        (sent, solids_went)
    }

    /// Checks that `sent` are the changes of `retail`, each within [`TICKS_MS`].
    fn assert_as_retail(sent: &[(u64, u64, MemberState)], retail: &[(u64, u64, MemberState)]) {
        assert_eq!(sent.len(), retail.len(), "{sent:?}");
        for ((ms, component, state), (retail_ms, retail_component, retail_state)) in
            sent.iter().zip(retail)
        {
            assert_eq!((component, state), (retail_component, retail_state));
            assert!(ms.abs_diff(*retail_ms) <= TICKS_MS, "{ms} vs {retail_ms}");
        }
    }

    #[test]
    fn the_chaplain_portal_sends_the_retail_changes_at_the_retail_times() {
        let (sent, solids_went) = played(CHAPLAIN_PORTAL);
        assert_as_retail(&sent, &retail_changes());
        assert_eq!(solids_went, None);
    }

    /// Retail `99a_msq_01b_learnsoulwardens` (card at 245.635 s), with our versions: the
    /// capture's count also goes up with each play head it sends.
    #[test]
    fn the_holdout_door_opens_at_the_retail_times() {
        /// The first player inside the door, ms after the card (to 0.1 s), in two retail plays.
        const FIRST_PLAYER_THROUGH_MS: u64 = 71_400;
        let timeline = |body: [u8; 15]| MemberState::Recorded {
            class: TIMELINE_TYPE_INDEX,
            body: body.to_vec(),
        };
        let retail = [
            (
                68,
                3,
                timeline([1, 3, 0, 1, 3, 1, 1, 0, 1, 3, 1, 0, 0, 0, 0]),
            ),
            (
                61_033,
                2,
                timeline([1, 3, 0, 1, 4, 1, 1, 0, 1, 4, 1, 0, 0, 0, 0]),
            ),
            (
                62_268,
                3,
                timeline([1, 3, 0, 1, 5, 1, 0, 0, 1, 5, 1, 0x42, 0x79, 0x00, 0x02]),
            ),
            (
                79_031,
                2,
                timeline([1, 3, 0, 1, 6, 1, 0, 0, 1, 6, 1, 0x41, 0x90, 0x2e, 0xed]),
            ),
        ];
        let (sent, solids_went) = played(HOLDOUT_DOOR);
        assert_as_retail(&sent, &retail);
        let went = solids_went.expect("its solids go");
        assert!(
            (FIRST_PLAYER_THROUGH_MS - 2 * TICKS_MS..=FIRST_PLAYER_THROUGH_MS).contains(&went),
            "{went}"
        );
    }

    /// The chain of the keg slice's delayed events (build 25810808; no capture shows a keg).
    #[test]
    fn the_powder_keg_burns_down_as_its_slice_says() {
        const BURNT_MS: u64 = 8_000;
        const EXPLODED_MS: u64 = 8_150;
        const VFX_MS: u64 = 9_150;
        const GONE_MS: u64 = 13_150;
        let starts = |delay_s| {
            MemberState::DelayedEvent(DelayedEventState {
                total_delay_s: Some(delay_s),
                completed: None,
            })
        };
        let done = || MemberState::DelayedEvent(DELAY_DONE);
        let (sent, solids_went) = played(POWDER_KEG);
        assert_eq!(
            sent,
            [
                (BURNT_MS, 2, done()),
                (BURNT_MS, 4, starts(0.15)),
                (EXPLODED_MS, 3, starts(1.0)),
                (EXPLODED_MS, 4, done()),
                (EXPLODED_MS, 5, starts(5.0)),
                (VFX_MS, 3, done()),
                (GONE_MS, 5, done()),
            ]
        );
        assert_eq!(solids_went, Some(EXPLODED_MS));
    }

    #[test]
    fn a_slice_without_a_script_has_none() {
        assert!(
            script_of(
                "slices/encounters/msq/damned_cultist_chaplain_glyph.dynamicslice",
                ScriptStart::Card
            )
            .is_none()
        );
    }
}
