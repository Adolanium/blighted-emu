// SPDX-License-Identifier: AGPL-3.0-or-later
//! The influence tower check of `old-client-bot systems --check influence-tower`: one bot of a
//! faction takes an influence tower (a faction control point) as the sim's `control_points`
//! module text has it, and the report says what the server sent of the tower in the claims'
//! list (3086 `replicatedFactionControlPointData`: an entry's bit 0 contested, bit 1 active,
//! bits 2 to 3 the owner faction).
//!
//! A tower is active only in the race window of its territory: the 45 minutes before the
//! territory's next conflict slot, which needs an owner company (its siege hour) and a race
//! that started at least `RACE_MIN_MS` (13.75 h) before (`nw_db::conflicts`). The bot joins
//! [`TOWER_FACTION`] and makes a company, a game master gives the company the territory
//! [`TOWER_TERRITORY`] (`!owner`), and the bot, its leader, sets the company's siege hour so
//! that the next slot is [`SLOT_AHEAD`] away (3615 `SetSiegeWindow`): the window is open. Once
//! the list shows the tower active, the bot goes to the tower, turns its PvP flag on (only
//! flagged players count) and stands in the capture shape until the list names its faction as
//! the tower's owner. At the end it turns the flag off and the territory is given back to no
//! owner.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nw_messages::social::SocialFacet;
use nw_messages::social::guilds::GuildCall;
use nw_world::control_point_rules::{ControlPointRules, TowerPoint};

use crate::activity::{
    Act, BotSight, Proof, STATE_LEVEL, STATE_PVP, STEP_WAIT, Step, faction_and_company, gm_done,
    step,
};
use crate::ffa_zone::own_flag_off;
use crate::systems::{READ_PAUSE, SystemsData, capitalized};

/// The faction of the bot.
const TOWER_FACTION: &str = "covenant";
/// Its faction byte in the claims' list (`nw_content::factions::COVENANT`).
const TOWER_FACTION_BYTE: u8 = nw_content::factions::COVENANT;
/// The territory whose tower the bot takes: a claim with a race in the world database at least
/// `RACE_MIN_MS` old (on the PC stack: territory 2, race since 2026-11-24).
const TOWER_TERRITORY: u16 = 2;
/// How far ahead of now the bot puts the next conflict slot: inside the 45 minutes of the race
/// window, with time for the capture.
const SLOT_AHEAD: Duration = Duration::from_secs(25 * 60);
/// How long before the siege hour a conflict slot is (`nw_db::conflicts::CONFLICT_BEFORE_SIEGE_MS`,
/// Observed: at minute 45).
const SLOT_BEFORE_SIEGE: Duration = Duration::from_secs(15 * 60);
/// Seconds of a day and of a minute, and minutes of an hour.
const DAY_S: u64 = 86_400;
const MINUTE_S: u64 = 60;
const HOUR_MINUTES: f32 = 60.0;
/// The end of the company name after the account name.
const COMPANY_END: &str = " Towers";
/// The bits of an entry of the claims' list (the sim's `control_points` module text).
const CONTESTED_BIT: u8 = 0b01;
const ACTIVE_BIT: u8 = 0b10;
const OWNER_SHIFT: u8 = 2;
const ENTRY_BITS: u8 = 0x0f;
const ENTRIES_PER_BYTE: u8 = 2;
/// How long the sim may take to read the new owner and siege hour from the world database and
/// show the tower active.
const ACTIVE_WAIT: Duration = Duration::from_secs(240);
/// How long a PvP flag takes to come on outside a sanctuary (the sim's `PVP_FLAG_DELAY_MS`,
/// 30 s) and a margin.
const PVP_FLAG_WAIT: Duration = Duration::from_secs(33);
/// The margin of the capture over the tower's capture time.
const CAPTURE_MARGIN: Duration = Duration::from_secs(90);
/// The value of a `!state` line's PvP flag part when the flag is on.
const STATE_ON: &str = "on";

/// One entry of the claims' list: contested, active and its owner faction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointShown {
    /// Bit 0.
    pub contested: bool,
    /// Bit 1.
    pub active: bool,
    /// Bits 2 to 3.
    pub owner: u8,
}

/// Entry `entry` of the claims' list `list` (two entries per byte, the low one first).
pub fn point_shown(list: &[u8], entry: u8) -> Option<PointShown> {
    let byte = *list.get(usize::from(entry / ENTRIES_PER_BYTE))?;
    let bits = if entry.is_multiple_of(ENTRIES_PER_BYTE) {
        byte & ENTRY_BITS
    } else {
        byte >> 4
    };
    Some(PointShown {
        contested: bits & CONTESTED_BIT != 0,
        active: bits & ACTIVE_BIT != 0,
        owner: bits >> OWNER_SHIFT,
    })
}

/// The siege hour (hours after midnight, Unix time) whose conflict slot comes
/// [`SLOT_AHEAD`] after Unix second `now_s`.
pub fn siege_hour_from(now_s: u64) -> f32 {
    let siege_s = (now_s + SLOT_AHEAD.as_secs() + SLOT_BEFORE_SIEGE.as_secs()) % DAY_S;
    // A minute of the day is below 1,440: a u16 holds it.
    f32::from(u16::try_from(siege_s / MINUTE_S).unwrap_or_default()) / HOUR_MINUTES
}

/// The tower of [`TOWER_TERRITORY`] with the lowest entry.
///
/// # Errors
///
/// Names the territory when the level has no tower in it.
fn tower(data: &SystemsData<'_>) -> Result<TowerPoint, String> {
    ControlPointRules::of(data.activity.tables, data.activity.world)
        .towers
        .into_iter()
        .filter(|tower| tower.territory == TOWER_TERRITORY)
        .min_by_key(|tower| tower.entry)
        .ok_or_else(|| format!("the level has no influence tower in territory {TOWER_TERRITORY}"))
}

/// The newest show of `entry` in what the bot saw, as text.
fn shown_text(sight: &BotSight<'_>, entry: u8) -> String {
    point_shown(sight.world.control_points(), entry).map_or_else(
        || "no claims' list".to_owned(),
        |shown| format!("{shown:?}"),
    )
}

/// The steps of the influence tower check (module text), or what the level lacks.
///
/// # Errors
///
/// Names the territory when the level has no tower in it.
pub fn influence_tower_steps(data: &SystemsData<'_>) -> Result<Vec<Step>, String> {
    let tower = tower(data)?;
    let entry = tower.entry;
    let company = format!("{}{COMPANY_END}", capitalized(&data.first_account));
    let capture = Duration::from_secs(u64::from(tower.capture_s));
    let contested_seen: Rc<Cell<bool>> = Rc::default();
    let seen = Rc::clone(&contested_seen);
    let mut steps = faction_and_company(TOWER_FACTION, &company);
    steps.push(gm_done(format!("!owner {TOWER_TERRITORY} {company}")));
    steps.push(step(
        "set the company's siege hour so that the race window is open (3615)",
        vec![Act::Call(Box::new(|own| {
            let now_s = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let call = GuildCall::SetSiegeWindow {
                hour: siege_hour_from(now_s),
            };
            Ok((
                call.type_index(),
                call.encode(SocialFacet::Guilds.header(own))?,
            ))
        }))],
        Proof::Sent,
        STEP_WAIT,
    ));
    steps.push(step(
        format!(
            "the claims' list (3086) shows tower {} (entry {entry}) active",
            tower.tower_id
        ),
        Vec::new(),
        Proof::Noted(
            Box::new(move |sight| {
                let shown = point_shown(sight.world.control_points(), entry)?;
                shown.active.then(|| Ok(format!("{shown:?}")))
            }),
            format!("entry {entry} with its active bit"),
        ),
        ACTIVE_WAIT,
    ));
    let [x, y, z] = tower.position;
    steps.push(step(
        format!(
            "go to tower {} and turn the PvP flag on (2525)",
            tower.tower_id
        ),
        vec![Act::Teleport([x, y, z]), Act::PvpFlagOn],
        Proof::Sent,
        STEP_WAIT,
    ));
    steps.push(step(
        "the PvP flag is on (!state)",
        vec![
            Act::Pause(PVP_FLAG_WAIT),
            Act::Gm("!state".to_owned()),
            Act::Pause(READ_PAUSE),
        ],
        Proof::Line(
            Box::new(|line| {
                line.starts_with(STATE_LEVEL) && line.contains(&format!("{STATE_PVP}{STATE_ON} "))
            }),
            "a state line with the PvP flag on".to_owned(),
        ),
        STEP_WAIT,
    ));
    steps.push(step(
        format!(
            "stand in the tower's capture shape until the claims' list names faction \
             {TOWER_FACTION_BYTE} its owner"
        ),
        Vec::new(),
        Proof::Noted(
            Box::new(move |sight| {
                let shown = point_shown(sight.world.control_points(), entry)?;
                if shown.contested {
                    seen.set(true);
                }
                (shown.owner == TOWER_FACTION_BYTE).then(|| {
                    Ok(format!(
                        "{shown:?}; contested shown during the capture: {}",
                        seen.get()
                    ))
                })
            }),
            format!("entry {entry} with owner {TOWER_FACTION_BYTE}"),
        ),
        capture + CAPTURE_MARGIN,
    ));
    steps.push(step(
        "read what the claims' list shows of the tower now",
        Vec::new(),
        Proof::Noted(
            Box::new(move |sight| Some(Ok(shown_text(sight, entry)))),
            "the claims' list".to_owned(),
        ),
        STEP_WAIT,
    ));
    steps.extend(own_flag_off());
    steps.push(gm_done(format!("!owner {TOWER_TERRITORY} clear")));
    Ok(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_reads_from_its_half_of_a_byte() {
        // Entry 18 (low half of byte 9): active and owned by faction 3; entry 19 (high half):
        // contested, owned by faction 1.
        const TOWER: u8 = 18;
        const NEXT: u8 = 19;
        const PAST_THE_LIST: u8 = 20;
        const BYTE: u8 = 0b0101_1110;
        const SYNDICATE: u8 = 1;
        let mut list = vec![0; usize::from(PAST_THE_LIST / ENTRIES_PER_BYTE)];
        list[usize::from(TOWER / ENTRIES_PER_BYTE)] = BYTE;
        assert_eq!(
            point_shown(&list, TOWER),
            Some(PointShown {
                contested: false,
                active: true,
                owner: TOWER_FACTION_BYTE
            })
        );
        assert_eq!(
            point_shown(&list, NEXT),
            Some(PointShown {
                contested: true,
                active: false,
                owner: SYNDICATE
            })
        );
        assert_eq!(point_shown(&list, PAST_THE_LIST), None);
    }

    #[test]
    fn the_siege_hour_puts_the_next_slot_ahead() {
        // 2026-11-27 22:00:00 UTC: the slot at 22:25, the siege hour at 22:40.
        const NOW_S: u64 = 1_795_816_800;
        const SIEGE_HOUR: f32 = 22.0 + 40.0 / HOUR_MINUTES;
        const CLOSE: f32 = 1e-4;
        assert!((siege_hour_from(NOW_S) - SIEGE_HOUR).abs() < CLOSE);
    }
}
