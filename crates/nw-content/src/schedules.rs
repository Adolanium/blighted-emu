// SPDX-License-Identifier: AGPL-3.0-or-later
//! When each schedule of the game data is open: the `ScheduleData` rows and the remote config's
//! `javelin.schedule-overrides` (findings `2026-11-24-seasonal-event-schedules.md`).
//!
//! **Observed**: a row has a `StartDate` and an `EndDate` (`2025-10-28T13:00:00`), or weekdays
//! only (the `_Rotation` rows and the cooldown schedules `Hourly`, `Daily`, `Weekly`). The
//! retail remote config of 2026-09-18 moved four schedules to their retail weeks with an
//! override `<ScheduleId>;<start>;<end>` (`LegacyOfCrassus;2026-08-25T17:00:00;2026-09-22T17:00:00`):
//! the table's own dates of those rows are of 2023 and 2024. A world boss spawner names its
//! boss's schedule (`nw_world::level_script::SCHEDULE_CONSTRAINT_TYPE`).
//!
//! **Inferred**: an override takes the place of the row's dates; a time with no zone is UTC
//! (the overrides start at 17:00, the hour of the retail weekly maintenance end in UTC); a row
//! of weekdays only has no window here (no schedule a spawner names is of that kind). A time
//! that does not read as a date and time is left out (one retail override,
//! `FireNaga2;2026-06-30-T17:00:0;...`).

use std::collections::{HashMap, HashSet};

use jiff::civil::DateTime;
use jiff::tz::TimeZone;

use crate::gameplay_config::ScheduleOverride;
use crate::generated::ScheduleData;
use crate::resets::{ResetClock, ResetCycle};

/// Nanoseconds in one millisecond.
const NS_PER_MS: i128 = 1_000_000;
/// Milliseconds in one second.
const MS_PER_SECOND: u64 = 1_000;
/// Milliseconds in one minute.
const MS_PER_MINUTE: u64 = 60_000;
/// Milliseconds in one hour.
const MS_PER_HOUR: u64 = 3_600_000;
/// The `StartDate` of `Minutely`.
const EACH_MINUTE: &str = "*-*-*T*:*:00";
/// The `StartDate` of `Hourly`.
const EACH_HOUR: &str = "*-*-*T*:00:00";
/// The `StartDate` of `Daily`.
const DAILY_COOLDOWN: &str = "*-*-*TDailyCooldown";
/// The `StartWeekday` of `Weekly`.
const WEEKLY_COOLDOWN: &str = "WeeklyCooldown";

/// When a reset point schedule resets ([`is_reset_point`]): the end of the cooldown of a
/// repeatable objective that names it ([`Schedules::reset_point`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetPoint {
    /// `StartDate` `*-*-*T*:*:00`: at each minute.
    EachMinute,
    /// `StartDate` `*-*-*T*:00:00`: at each hour.
    EachHour,
    /// `StartDate` `*-*-*TDailyCooldown`: at the server's daily reset.
    Daily,
    /// `StartWeekday` `WeeklyCooldown`: at the server's weekly reset.
    Weekly,
}

impl ResetPoint {
    /// The reset point a schedule row names; `None` for a row that is no reset point.
    fn of(row: &ScheduleData) -> Option<Self> {
        if !is_reset_point(row) {
            return None;
        }
        match (row.start_date.as_deref(), row.start_weekday.as_deref()) {
            (Some(EACH_MINUTE), _) => Some(Self::EachMinute),
            (Some(EACH_HOUR), _) => Some(Self::EachHour),
            (Some(DAILY_COOLDOWN), _) => Some(Self::Daily),
            (_, Some(WEEKLY_COOLDOWN)) => Some(Self::Weekly),
            _ => None,
        }
    }

    /// Its first reset after Unix millisecond `now_ms`, on the server's resets `clock`.
    pub fn next_ms(self, clock: ResetClock, now_ms: u64) -> u64 {
        let after_each = |period_ms: u64| (now_ms / period_ms + 1).saturating_mul(period_ms);
        let after_reset = |cycle: ResetCycle| {
            let now_s = i64::try_from(now_ms / MS_PER_SECOND).unwrap_or(i64::MAX);
            u64::try_from(clock.next(cycle, now_s))
                .unwrap_or_default()
                .saturating_mul(MS_PER_SECOND)
        };
        match self {
            Self::EachMinute => after_each(MS_PER_MINUTE),
            Self::EachHour => after_each(MS_PER_HOUR),
            Self::Daily => after_reset(ResetCycle::Daily),
            Self::Weekly => after_reset(ResetCycle::Weekly),
        }
    }
}

/// One open time of a schedule: from `start_ms` to `end_ms` (Unix milliseconds, the end not in
/// it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// Its start.
    pub start_ms: u64,
    /// Its end.
    pub end_ms: u64,
}

impl Window {
    /// Whether `now_ms` is in it.
    pub const fn holds(self, now_ms: u64) -> bool {
        self.start_ms <= now_ms && now_ms < self.end_ms
    }
}

/// The open time of each schedule, by its lower case id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Schedules {
    windows: HashMap<String, Window>,
    /// The lower case ids of the rows that have an end, or no time at all: such a schedule is
    /// closed outside its window ([`Self::is_limited`]).
    limited: HashSet<String>,
    /// The reset point of each reset point row, by its lower case id.
    reset_points: HashMap<String, ResetPoint>,
}

impl Schedules {
    /// The windows of `rows` with `overrides` in the place of their rows' dates (module text).
    pub fn build<'a>(
        rows: impl IntoIterator<Item = &'a ScheduleData>,
        overrides: &[ScheduleOverride],
    ) -> Self {
        let rows: Vec<&ScheduleData> = rows.into_iter().collect();
        let limited = rows
            .iter()
            .filter(|row| !is_reset_point(row))
            .map(|row| row.schedule_id.to_lowercase())
            .collect();
        let reset_points = rows
            .iter()
            .filter_map(|row| Some((row.schedule_id.to_lowercase(), ResetPoint::of(row)?)))
            .collect();
        let mut windows: HashMap<String, Window> = rows
            .into_iter()
            .filter_map(|row| {
                let window = window_of(row.start_date.as_deref()?, row.end_date.as_deref()?)?;
                Some((row.schedule_id.to_lowercase(), window))
            })
            .collect();
        for entry in overrides {
            if let Some(window) = window_of(&entry.start, &entry.end) {
                windows.insert(entry.id.to_lowercase(), window);
            }
        }
        Self {
            windows,
            limited,
            reset_points,
        }
    }

    /// The reset point of schedule `id` (any case); `None` for a schedule that is no reset
    /// point.
    pub fn reset_point(&self, id: &str) -> Option<ResetPoint> {
        self.reset_points.get(&id.to_lowercase()).copied()
    }

    /// Whether schedule `id` (any case) limits what names it to its window: a row with an end
    /// (`EventSummer`, the weekday rotations) or with no time (`EventWinter`, open only by an
    /// override). A reset point is no limit ([`is_reset_point`]), nor is an id with no row
    /// (`Season_2_Perm`, which three game events name: what it does is Unknown).
    pub fn is_limited(&self, id: &str) -> bool {
        self.limited.contains(&id.to_lowercase())
    }

    /// The window of schedule `id` (any case); `None` for a schedule with none.
    pub fn window(&self, id: &str) -> Option<Window> {
        self.windows.get(&id.to_lowercase()).copied()
    }

    /// Whether schedule `id` (any case) is open at `now_ms`.
    pub fn is_open(&self, id: &str, now_ms: u64) -> bool {
        self.window(id).is_some_and(|window| window.holds(now_ms))
    }
}

/// Whether `row` is a reset point: a start with no end. Observed (content bundle 25810808):
/// `Hourly` starts at `*-*-*T*:00:00`, `Daily` at `*-*-*TDailyCooldown` ("resets at daily
/// cooldown config time"), `Weekly` on weekday `WeeklyCooldown`, `Minutely` at `*-*-*T*:*:00`,
/// none has an end, and each has a `ScheduledQuestDescription` (`@objective_daily_description`).
/// 244 repeatable objectives name one of them: it is the time their cooldown ends, not a window.
fn is_reset_point(row: &ScheduleData) -> bool {
    (row.start_date.is_some() || row.start_weekday.is_some())
        && row.end_date.is_none()
        && row.end_weekday.is_none()
}

/// The window from `start` to `end` (date and time texts, UTC); `None` when one does not read
/// or the end is not after the start.
fn window_of(start: &str, end: &str) -> Option<Window> {
    let start_ms = unix_ms(start)?;
    let end_ms = unix_ms(end)?;
    (end_ms > start_ms).then_some(Window { start_ms, end_ms })
}

/// The Unix milliseconds of date and time text `text` in UTC; `None` when it does not read or is
/// before 1970.
fn unix_ms(text: &str) -> Option<u64> {
    let zoned = text
        .trim()
        .parse::<DateTime>()
        .ok()?
        .to_zoned(TimeZone::UTC)
        .ok()?;
    u64::try_from(zoned.timestamp().as_nanosecond() / NS_PER_MS).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-08-25T17:00:00Z.
    const CRASSUS_START_MS: u64 = 1_787_677_200_000;
    /// 2026-09-22T17:00:00Z.
    const CRASSUS_END_MS: u64 = 1_790_096_400_000;
    /// One millisecond.
    const ONE_MS: u64 = 1;

    fn row(id: &str, start: Option<&str>, end: Option<&str>) -> ScheduleData {
        ScheduleData {
            comments: None,
            end_date: end.map(str::to_owned),
            end_weekday: None,
            main_menu_coat_override: None,
            main_menu_override: None,
            schedule_id: id.to_owned(),
            scheduled_quest_description: None,
            start_date: start.map(str::to_owned),
            start_weekday: None,
            utc: Some(true),
        }
    }

    fn entry(id: &str, start: &str, end: &str) -> ScheduleOverride {
        ScheduleOverride {
            id: id.to_owned(),
            start: start.to_owned(),
            end: end.to_owned(),
        }
    }

    /// The retail override moves `LegacyOfCrassus` from its row's 2023 dates to its retail
    /// weeks; a row with no override keeps its own dates.
    #[test]
    fn an_override_takes_the_place_of_its_rows_dates() {
        let rows = [
            row(
                "LegacyOfCrassus",
                Some("2023-08-01T17:00:00"),
                Some("2023-08-29T17:00:00"),
            ),
            row(
                "Admiral",
                Some("2025-05-06T17:00:00"),
                Some("2025-05-13T17:00:00"),
            ),
        ];
        let overrides = [entry(
            "LegacyOfCrassus",
            "2026-08-25T17:00:00",
            "2026-09-22T17:00:00",
        )];
        let schedules = Schedules::build(&rows, &overrides);
        assert_eq!(
            schedules.window("legacyofcrassus"),
            Some(Window {
                start_ms: CRASSUS_START_MS,
                end_ms: CRASSUS_END_MS
            })
        );
        assert!(schedules.is_open("LegacyOfCrassus", CRASSUS_START_MS));
        assert!(!schedules.is_open("LegacyOfCrassus", CRASSUS_END_MS));
        assert!(!schedules.is_open("LegacyOfCrassus", CRASSUS_START_MS - ONE_MS));
        assert!(!schedules.is_open("Admiral", CRASSUS_START_MS));
        assert!(schedules.window("Admiral").is_some());
    }

    /// A row of weekdays only and an override whose time does not read have no window.
    #[test]
    fn a_schedule_without_dates_that_read_has_no_window() {
        let rows = [row("Daily", None, None)];
        let overrides = [entry(
            "FireNaga2",
            "2026-06-30-T17:00:0",
            "2026-07-07T17:00:00",
        )];
        let schedules = Schedules::build(&rows, &overrides);
        assert_eq!(schedules.window("Daily"), None);
        assert_eq!(schedules.window("FireNaga2"), None);
    }

    /// Content bundle 25810808: `Daily` and `Weekly` are reset points; `EventSummer` has an end,
    /// `EventWinter` no time, and a rotation a weekday window.
    #[test]
    fn a_reset_point_limits_nothing_and_an_event_row_does() {
        let weekly = ScheduleData {
            start_weekday: Some("WeeklyCooldown".to_owned()),
            ..row("Weekly", None, None)
        };
        let rotation = ScheduleData {
            start_weekday: Some("Sunday".to_owned()),
            end_weekday: Some("Tuesday".to_owned()),
            ..row("EventLunarNewYear_Rotation01", None, None)
        };
        let rows = [
            row("Daily", Some("*-*-*TDailyCooldown"), None),
            weekly,
            rotation,
            row(
                "EventSummer",
                Some("2024-06-04T*:*:*"),
                Some("2024-07-02T*:*:*"),
            ),
            row("EventWinter", None, None),
        ];
        let schedules = Schedules::build(&rows, &[]);
        for reset in ["daily", "Weekly", "Season_2_Perm"] {
            assert!(!schedules.is_limited(reset), "{reset}");
        }
        for event in ["EventSummer", "eventwinter", "EventLunarNewYear_Rotation01"] {
            assert!(schedules.is_limited(event), "{event}");
            assert!(!schedules.is_open(event, CRASSUS_START_MS), "{event}");
        }
    }

    /// Content bundle 25810808: the four reset point rows. Observed (the achievement bits of
    /// the repeatable objectives in the first state of each retail ledger,
    /// `local-data/scratch-work/quest-recheck/groupC/daily_done_bits.py`): the `AchievementId` of
    /// `0699_0101_Barkimedes_v2` (`Daily`) was set at 2026-06-13 16:49:22 UTC
    /// (`HiveNormaleExpedition` 1316.4 s, an EU Central server) and was clear in the first state
    /// of `HiveChangeSkins` (2026-06-14 06:28), the next ledger of that capture set; that of
    /// `Quest_02799` (`Weekly`), set by Saturday 2026-10-10 12:30 (`quest_18004`), was still
    /// set on Sunday 10-11 19:14 (`EXP-Amrine-Excavation`). Inferred: `Hourly` and `Minutely`
    /// at each UTC hour and minute, as their `StartDate` reads.
    #[test]
    fn a_reset_point_schedule_ends_a_cooldown_at_its_next_reset() {
        use crate::resets::ServerRegion;
        const DONE_MS: u64 = 1_781_369_362_000;
        const DAILY_RESET_MS: u64 = 1_781_406_000_000;
        const NEXT_MINUTE_MS: u64 = 1_781_369_400_000;
        const NEXT_HOUR_MS: u64 = 1_781_370_000_000;
        const WEEKLY_DONE_MS: u64 = 1_791_635_400_000;
        /// Tuesday 2026-10-13 03:00 UTC.
        const WEEKLY_RESET_MS: u64 = 1_791_860_400_000;
        const DAY_MS: u64 = 86_400_000;
        let weekly = ScheduleData {
            start_weekday: Some(WEEKLY_COOLDOWN.to_owned()),
            ..row("Weekly", None, None)
        };
        let rows = [
            row("Minutely", Some(EACH_MINUTE), None),
            row("Hourly", Some(EACH_HOUR), None),
            row("Daily", Some(DAILY_COOLDOWN), None),
            weekly,
            row(
                "EventSummer",
                Some("2024-06-04T*:*:*"),
                Some("2024-07-02T*:*:*"),
            ),
        ];
        let schedules = Schedules::build(&rows, &[]);
        let clock = ResetClock {
            region: ServerRegion::EuCentral,
        };
        let next = |id: &str, now_ms| {
            schedules
                .reset_point(id)
                .map(|point| point.next_ms(clock, now_ms))
        };
        assert_eq!(next("daily", DONE_MS), Some(DAILY_RESET_MS));
        assert_eq!(next("Hourly", DONE_MS), Some(NEXT_HOUR_MS));
        assert_eq!(next("Minutely", DONE_MS), Some(NEXT_MINUTE_MS));
        assert_eq!(next("Weekly", WEEKLY_DONE_MS), Some(WEEKLY_RESET_MS));
        assert_eq!(next("Daily", DAILY_RESET_MS), Some(DAILY_RESET_MS + DAY_MS));
        assert_eq!(schedules.reset_point("EventSummer"), None);
    }
}
