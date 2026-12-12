// SPDX-License-Identifier: AGPL-3.0-or-later
//! The bugs a bot finds by itself while it plays, as a player would see them: its walk does not
//! move while it presses forward (stuck), the server holds its body under the ground or inside a
//! solid, or a move of the server (a door, a war gate, an unstuck, a teleport) puts it elsewhere
//! than retail does. Each one is a named finding with its place and its time in the report.
//!
//! The landing rules are the server's own where retail proved them:
//!
//! - a door pass lands [`nw_world::door_frames::DOOR_PASS_M`] past the door plane, at the same
//!   place along the door and the same height ([`nw_world::door_frames::DoorFrame::other_side`];
//!   Observed: 11 retail uses of 7 door slices, each within 0.01 m);
//! - an unstuck lands on the player's own earlier place, 0.00 to 0.17 m over the floor there
//!   (Observed: 13 retail landings, the sim's `travel` module text), and the body does not fall
//!   through the floor after it ([`FindingKind::UnderGround`] catches a fall);
//! - a teleport lands at the place it names (Inferred: within [`TELEPORT_NEAR_M`], a few states of
//!   latency).
//!
//! The landing is the first own state that moved the body ([`is_server_put`]): the states that
//! come between the request and the move still hold the place before it (runs8 2026-11-30: each
//! teleport "landing" 10 to 131 m off was the place of the teleport before; live 2026-12-09: an
//! unstuck "landing" 1.29 m over the floor was the stuck place, 1.8 s after the request, while
//! retail moves the body 10 s after the accept).

use std::fmt::Write as _;
use std::time::Duration;

use nw_sim_core::{Ground, Position};

use crate::record_walk::is_server_put;
use crate::retail_compare::{ActionKind, answer_window};

/// How near a door pass must land to the door rule's place, m: the place steps of the own state
/// (Observed: the retail landings were within 0.01 m of the rule).
pub const DOOR_NEAR_M: f32 = 0.05;
/// How near a teleport must land to the place it names, m (Inferred).
pub const TELEPORT_NEAR_M: f32 = 3.0;
/// How near an unstuck must land to a place of the body's own track, m (Inferred: the track has
/// a place each frame; the server's breadcrumbs are some of them).
pub const UNSTUCK_TRACK_M: f32 = 1.0;
/// How high over the floor an unstuck may land, m: the sim's lift of 0.2 m (retail 0.00 to 0.17)
/// and the place steps of the own state.
pub const UNSTUCK_OVER_FLOOR_M: f32 = 0.25;
/// How long the bot waits for the server's move after it asked for one (an unstuck: its retail
/// wait, [`Landing::wait`]).
pub const LANDING_WAIT: Duration = Duration::from_secs(10);
/// A body this far below the terrain with no floor of the level under its feet is under the
/// ground, m (Inferred: more than a step down, so a slope between two own states does not count).
pub const UNDER_GROUND_M: f32 = 1.0;
/// The bot looks for a floor this far over its feet, m (a body stands on a floor within a step).
const FLOOR_SEARCH_M: f32 = 0.5;
/// One finding of a kind at most this often: a bot that stands under the ground for a minute
/// finds it once a while, not every frame.
pub const FINDING_HOLD: Duration = Duration::from_secs(30);

/// What a finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FindingKind {
    /// The walk pressed forward and the body did not get nearer to its goal.
    Stuck,
    /// The server's own state put the body under the ground.
    UnderGround,
    /// The server's own state put the body inside a solid of the level.
    InsideSolid,
    /// A door pass landed elsewhere than the door rule.
    DoorLanding,
    /// A war gate pass landed elsewhere than the gate rule.
    GateLanding,
    /// An unstuck landed off the body's own track, or off the floor.
    UnstuckLanding,
    /// A teleport landed elsewhere than the place it names.
    TeleportLanding,
    /// The server did not move the body within [`LANDING_WAIT`] of the request.
    NoMove,
}

impl FindingKind {
    /// Its name in the report.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Stuck => "stuck",
            Self::UnderGround => "under the ground",
            Self::InsideSolid => "inside a solid",
            Self::DoorLanding => "door landing",
            Self::GateLanding => "gate landing",
            Self::UnstuckLanding => "unstuck landing",
            Self::TeleportLanding => "teleport landing",
            Self::NoMove => "no move",
        }
    }
}

/// One bug the bot found.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    /// What it is.
    pub kind: FindingKind,
    /// Where the body was.
    pub at: Position,
    /// When, from the registration.
    pub time: Duration,
    /// What it saw.
    pub detail: String,
}

impl Finding {
    /// Its row in the report: the kind, the place, the time and what the bot saw.
    pub fn line(&self) -> String {
        format!(
            "| {} | {:.2} {:.2} {:.2} | {:.1} s | {} |",
            self.kind.name(),
            self.at.x,
            self.at.y,
            self.at.z,
            self.time.as_secs_f32(),
            self.detail
        )
    }
}

/// The findings of a run as a report table (none: a line that says so).
pub fn findings_table(findings: &[Finding]) -> String {
    if findings.is_empty() {
        return "No finding.\n".to_owned();
    }
    let mut table = "| Finding | Place | Time | What the bot saw |\n|---|---|---|---|\n".to_owned();
    for finding in findings {
        let _ = writeln!(table, "{}", finding.line());
    }
    table
}

/// A move of the server the bot waits for, and the rule it must land by.
#[derive(Debug, Clone, PartialEq)]
pub enum Landing {
    /// A door pass: the door rule's place.
    Door(Position),
    /// A war gate's door pass: the gate rule's place.
    Gate(Position),
    /// An unstuck: on one of `track`'s places (the body's own track before it), on the floor.
    Unstuck(Vec<Position>),
    /// A teleport: the place it names.
    Teleport(Position),
}

impl Landing {
    /// The kind of finding a bad landing is.
    const fn kind(&self) -> FindingKind {
        match self {
            Self::Door(_) => FindingKind::DoorLanding,
            Self::Gate(_) => FindingKind::GateLanding,
            Self::Unstuck(_) => FindingKind::UnstuckLanding,
            Self::Teleport(_) => FindingKind::TeleportLanding,
        }
    }

    /// How long the bot waits for the move: an unstuck moves the body after the retail wait of
    /// 10 s (the retail answers of [`ActionKind::Unstuck`]), every other move within
    /// [`LANDING_WAIT`].
    fn wait(&self) -> Duration {
        match self {
            Self::Unstuck(_) => answer_window(ActionKind::Unstuck),
            Self::Door(_) | Self::Gate(_) | Self::Teleport(_) => LANDING_WAIT,
        }
    }

    /// Whether the move puts the body away from `from`, its place at the request: then a state
    /// near `from` still holds the place before the move. An unstuck always does (Observed: the
    /// 31 retail landings of the sim's `travel_rules` module text were 39 to 264 m back on the
    /// trail); a door, a gate or a teleport when its rule's place is a put away.
    fn moves_from(&self, from: Position) -> bool {
        match self {
            Self::Door(rule) | Self::Gate(rule) | Self::Teleport(rule) => {
                is_server_put(from, *rule)
            }
            Self::Unstuck(_) => true,
        }
    }

    /// What is wrong with a landing at `at` over `ground`; `None` for a good one.
    fn fault(&self, at: Position, ground: &dyn Ground) -> Option<String> {
        let off = |rule: Position, near_m: f32| {
            let off_m = at.distance(rule);
            (off_m > near_m).then(|| {
                format!(
                    "landed {off_m:.2} m from the rule's place {:.2} {:.2} {:.2}",
                    rule.x, rule.y, rule.z
                )
            })
        };
        match self {
            Self::Door(rule) | Self::Gate(rule) => off(*rule, DOOR_NEAR_M),
            Self::Teleport(rule) => {
                let off_m = at.horizontal_distance(*rule);
                (off_m > TELEPORT_NEAR_M).then(|| {
                    format!(
                        "landed {off_m:.1} m from the named place {:.1} {:.1} {:.1}",
                        rule.x, rule.y, rule.z
                    )
                })
            }
            Self::Unstuck(track) => {
                let nearest_m = track
                    .iter()
                    .map(|place| place.horizontal_distance(at))
                    .fold(f32::INFINITY, f32::min);
                if nearest_m > UNSTUCK_TRACK_M {
                    return Some(format!(
                        "landed {nearest_m:.1} m from the nearest place of its own track"
                    ));
                }
                let floor = ground.floor_at(at.x, at.y, at.z + FLOOR_SEARCH_M)?;
                let over_m = at.z - floor;
                (!(-DOOR_NEAR_M..=UNSTUCK_OVER_FLOOR_M).contains(&over_m))
                    .then(|| format!("landed {over_m:.2} m over the floor there"))
            }
        }
    }
}

/// What a bot watches for its findings, and what it found.
#[derive(Debug, Clone, Default)]
pub struct Watch {
    findings: Vec<Finding>,
    /// The move it waits for, and when it asked.
    landing: Option<(Landing, Duration)>,
    /// When each kind was last found ([`FINDING_HOLD`]).
    last: Vec<(FindingKind, Duration)>,
    /// Its walk was stuck at its last look (one finding per stuck walk).
    was_stuck: bool,
    /// The server's newest place of the body, and the one when it asked for a move.
    last_place: Option<Position>,
    asked_from: Option<Position>,
}

impl Watch {
    /// What it found so far, in order.
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    /// The findings, taken.
    pub fn take(&mut self) -> Vec<Finding> {
        std::mem::take(&mut self.findings)
    }

    /// Notes `kind` at `at` `since` the registration unless one of its kind came within
    /// [`FINDING_HOLD`].
    fn found(&mut self, kind: FindingKind, at: Position, since: Duration, detail: String) {
        let held = self
            .last
            .iter()
            .any(|(known, when)| *known == kind && since.saturating_sub(*when) < FINDING_HOLD);
        if held {
            return;
        }
        self.last.retain(|(known, _)| *known != kind);
        self.last.push((kind, since));
        self.findings.push(Finding {
            kind,
            at,
            time: since,
            detail,
        });
    }

    /// The bot's walk at `at` is `stuck` (or not) `since` the registration, toward `goal`: one
    /// finding each time it gets stuck.
    pub fn walk(&mut self, stuck: bool, at: Position, goal: Option<Position>, since: Duration) {
        if stuck && !self.was_stuck {
            let detail = goal.map_or_else(
                || "pressed forward with no move".to_owned(),
                |goal| {
                    format!(
                        "pressed forward with no move toward {:.1} {:.1} {:.1}, {:.1} m away",
                        goal.x,
                        goal.y,
                        goal.z,
                        at.horizontal_distance(goal)
                    )
                },
            );
            self.found(FindingKind::Stuck, at, since, detail);
        }
        self.was_stuck = stuck;
    }

    /// The server's own state put the body at `at` `since` the registration, over `ground` with
    /// the sea at `sea_level_m`: under the ground, inside a solid (not while it swims), and the
    /// landing it waited for.
    pub fn server_place(
        &mut self,
        at: Position,
        since: Duration,
        ground: &dyn Ground,
        sea_level_m: f32,
    ) {
        // A state that did not move the body away from its place at the request is from before
        // the move; a move to a place near the body is judged at once.
        let before_move = self.landing.as_ref().is_some_and(|(landing, _)| {
            self.asked_from
                .is_some_and(|from| landing.moves_from(from) && !is_server_put(from, at))
        });
        self.last_place = Some(at);
        if before_move {
            return;
        }
        if let Some((landing, _)) = self.landing.take()
            && let Some(fault) = landing.fault(at, ground)
        {
            self.found(landing.kind(), at, since, fault);
        }
        let swimming = ground
            .water_surface(at.x, at.y, sea_level_m)
            .is_some_and(|surface| surface > at.z);
        let floor = ground.floor_at(at.x, at.y, at.z + FLOOR_SEARCH_M);
        if let Some(terrain) = ground.height_at(at.x, at.y)
            && at.z < terrain - UNDER_GROUND_M
            && floor
                .is_none_or(|floor| floor > at.z + FLOOR_SEARCH_M || floor < at.z - UNDER_GROUND_M)
            && !swimming
        {
            self.found(
                FindingKind::UnderGround,
                at,
                since,
                format!(
                    "{:.2} m under the terrain, no floor under the feet",
                    terrain - at.z
                ),
            );
        }
        if !swimming && ground.no_stand(at) {
            self.found(
                FindingKind::InsideSolid,
                at,
                since,
                "the feet are inside a solid of the level".to_owned(),
            );
        }
    }

    /// The bot asked the server for a move `since` the registration: its next own state must
    /// land by `landing`.
    pub fn expect(&mut self, landing: Landing, since: Duration) {
        self.asked_from = self.last_place;
        self.landing = Some((landing, since));
    }

    /// Whether it waits for a move.
    pub const fn waiting(&self) -> bool {
        self.landing.is_some()
    }

    /// `since` the registration, with the body at `at`: a move it waited for longer than its
    /// wait ([`Landing::wait`]) is a finding.
    pub fn tick(&mut self, at: Position, since: Duration) {
        if let Some((landing, asked)) = &self.landing
            && since.saturating_sub(*asked) > landing.wait()
        {
            let detail = format!(
                "no move of the server within {:.1} s of the request ({})",
                landing.wait().as_secs_f32(),
                landing.kind().name()
            );
            self.landing = None;
            self.found(FindingKind::NoMove, at, since, detail);
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_sim_core::test_support::FlatGround;

    use super::*;

    const GROUND_M: f32 = 50.0;
    const SEA_M: f32 = 0.0;

    fn at(x: f32, y: f32, z: f32) -> Position {
        Position { x, y, z }
    }

    /// Flat ground with a solid box from (0, 0) to (2, 2), up to 2 m over the ground.
    struct Boxed;

    impl Ground for Boxed {
        fn height_at(&self, _: f32, _: f32) -> Option<f32> {
            Some(GROUND_M)
        }

        fn no_stand(&self, feet: Position) -> bool {
            (0.0..=2.0).contains(&feet.x)
                && (0.0..=2.0).contains(&feet.y)
                && feet.z < GROUND_M + 2.0
        }
    }

    #[test]
    fn a_body_under_the_ground_or_in_a_solid_is_a_finding_once_a_while() {
        let mut watch = Watch::default();
        let ground = Boxed;
        watch.server_place(at(10.0, 10.0, GROUND_M), Duration::ZERO, &ground, SEA_M);
        assert!(watch.findings().is_empty(), "on the ground");
        let under = at(10.0, 10.0, GROUND_M - 3.0);
        watch.server_place(under, Duration::from_secs(1), &ground, SEA_M);
        watch.server_place(under, Duration::from_secs(2), &ground, SEA_M);
        watch.server_place(
            at(1.0, 1.0, GROUND_M),
            Duration::from_secs(3),
            &ground,
            SEA_M,
        );
        let kinds: Vec<FindingKind> = watch.findings().iter().map(|found| found.kind).collect();
        assert_eq!(kinds, [FindingKind::UnderGround, FindingKind::InsideSolid]);
        watch.server_place(under, FINDING_HOLD + Duration::from_secs(1), &ground, SEA_M);
        assert_eq!(watch.findings().len(), 3, "again after the hold");
    }

    #[test]
    fn a_stuck_walk_is_one_finding_until_it_moves_again() {
        let mut watch = Watch::default();
        let here = at(1.0, 2.0, 3.0);
        watch.walk(false, here, None, Duration::ZERO);
        watch.walk(true, here, Some(at(10.0, 2.0, 3.0)), Duration::from_secs(1));
        watch.walk(true, here, None, Duration::from_secs(2));
        assert_eq!(watch.findings().len(), 1);
        assert!(
            watch.findings()[0].detail.contains("9.0 m away"),
            "{:?}",
            watch.findings()
        );
        watch.walk(false, here, None, FINDING_HOLD * 2);
        watch.walk(true, here, None, FINDING_HOLD * 2 + Duration::from_secs(1));
        assert_eq!(watch.findings().len(), 2);
    }

    /// The bug of game VM 2026-11-29 20:24:09Z: the server took a record's camera place as the
    /// move after a door pass, and the player landed 6.4 m from the door rule's place.
    #[test]
    fn a_door_pass_off_the_door_rule_is_a_finding() {
        let ground = FlatGround(GROUND_M);
        let rule = at(7924.443, 2749.4614, 92.56);
        let mut watch = Watch::default();
        watch.expect(Landing::Door(rule), Duration::ZERO);
        assert!(watch.waiting());
        watch.server_place(
            at(7924.45, 2749.46, 92.56),
            Duration::from_millis(80),
            &ground,
            SEA_M,
        );
        assert!(watch.findings().is_empty(), "on the rule");
        watch.expect(Landing::Door(rule), Duration::from_secs(5));
        let camera = at(7930.0, 2752.0, 98.9);
        watch.server_place(camera, Duration::from_secs(5), &ground, SEA_M);
        assert_eq!(watch.findings().len(), 1);
        assert_eq!(watch.findings()[0].kind, FindingKind::DoorLanding);
    }

    /// The bug of game VM 2026-11-29 21:48:17Z: an unstuck put the player exactly on a rock's face;
    /// a landing on the own track and on the floor is good, one off the track or in the air is
    /// not.
    #[test]
    fn an_unstuck_lands_on_the_own_track_and_on_the_floor() {
        let ground = FlatGround(GROUND_M);
        let track = vec![at(0.0, 0.0, GROUND_M), at(5.0, 0.0, GROUND_M)];
        let mut watch = Watch::default();
        watch.expect(Landing::Unstuck(track.clone()), Duration::ZERO);
        watch.server_place(
            at(5.0, 0.2, GROUND_M + 0.1),
            Duration::from_secs(3),
            &ground,
            SEA_M,
        );
        assert!(watch.findings().is_empty(), "{:?}", watch.findings());
        watch.expect(Landing::Unstuck(track.clone()), Duration::from_secs(10));
        watch.server_place(
            at(40.0, 0.0, GROUND_M),
            Duration::from_secs(13),
            &ground,
            SEA_M,
        );
        watch.expect(Landing::Unstuck(track), FINDING_HOLD * 2);
        watch.server_place(
            at(0.0, 0.0, GROUND_M + 2.0),
            FINDING_HOLD * 2,
            &ground,
            SEA_M,
        );
        let details: Vec<&str> = watch
            .findings()
            .iter()
            .map(|found| found.detail.as_str())
            .collect();
        assert_eq!(details.len(), 2, "{details:?}");
        assert!(details[0].contains("own track") && details[1].contains("over the floor"));
    }

    /// The states between a teleport's request and its move hold the place before it: the
    /// landing is the state that moved.
    #[test]
    fn a_teleport_lands_with_the_state_that_moved_the_body() {
        let ground = FlatGround(GROUND_M);
        let mut watch = Watch::default();
        let here = at(1.0, 1.0, GROUND_M);
        let named = at(500.0, 500.0, GROUND_M);
        watch.server_place(here, Duration::ZERO, &ground, SEA_M);
        watch.expect(Landing::Teleport(named), Duration::ZERO);
        watch.server_place(here, Duration::from_millis(33), &ground, SEA_M);
        assert!(watch.waiting(), "the place before the move");
        watch.server_place(named, Duration::from_millis(66), &ground, SEA_M);
        assert!(!watch.waiting());
        assert!(watch.findings().is_empty(), "{:?}", watch.findings());
        watch.expect(Landing::Teleport(here), Duration::from_secs(1));
        watch.server_place(
            at(80.0, 1.0, GROUND_M),
            Duration::from_secs(2),
            &ground,
            SEA_M,
        );
        assert_eq!(watch.findings()[0].kind, FindingKind::TeleportLanding);
    }

    /// Live 2026-12-09: the states of the stuck place in the 10 s before an unstuck's move were
    /// judged as its landing. The landing is the state that moved the body, and no move is a
    /// finding only after the retail wait.
    #[test]
    fn an_unstuck_lands_with_the_state_that_moved_the_body_after_the_retail_wait() {
        let ground = FlatGround(GROUND_M);
        let mut watch = Watch::default();
        let stuck = at(100.0, 0.0, GROUND_M + 1.29);
        let track = vec![at(0.0, 0.0, GROUND_M), at(50.0, 0.0, GROUND_M), stuck];
        watch.server_place(stuck, Duration::ZERO, &ground, SEA_M);
        watch.expect(Landing::Unstuck(track), Duration::ZERO);
        watch.server_place(stuck, Duration::from_millis(1_800), &ground, SEA_M);
        watch.tick(stuck, LANDING_WAIT + Duration::from_millis(100));
        assert!(watch.waiting(), "the stuck place is from before the move");
        assert!(watch.findings().is_empty(), "{:?}", watch.findings());
        watch.server_place(
            at(50.0, 0.0, GROUND_M + 0.1),
            Duration::from_millis(10_100),
            &ground,
            SEA_M,
        );
        assert!(!watch.waiting());
        assert!(watch.findings().is_empty(), "{:?}", watch.findings());
        watch.expect(Landing::Unstuck(vec![stuck]), Duration::from_secs(20));
        watch.tick(stuck, Duration::from_secs(20) + LANDING_WAIT);
        assert!(watch.findings().is_empty(), "within the retail wait");
        watch.tick(
            stuck,
            Duration::from_secs(20) + answer_window(ActionKind::Unstuck) + Duration::from_millis(1),
        );
        assert_eq!(watch.findings()[0].kind, FindingKind::NoMove);
    }

    #[test]
    fn a_move_that_never_comes_is_a_finding() {
        let mut watch = Watch::default();
        let here = at(1.0, 1.0, GROUND_M);
        watch.expect(
            Landing::Teleport(at(500.0, 500.0, GROUND_M)),
            Duration::ZERO,
        );
        watch.tick(here, LANDING_WAIT);
        assert!(watch.findings().is_empty());
        watch.tick(here, LANDING_WAIT + Duration::from_secs(1));
        assert_eq!(watch.findings()[0].kind, FindingKind::NoMove);
        assert!(!watch.waiting());
        assert!(findings_table(watch.findings()).contains("| no move |"));
    }
}
