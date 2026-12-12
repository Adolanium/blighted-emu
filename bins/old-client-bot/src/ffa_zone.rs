// SPDX-License-Identifier: AGPL-3.0-or-later
//! The free-for-all zone check of `old-client-bot systems --check ffa-zone`: two bots check the
//! free-for-all PvP areas (Cutlass Keys' Cursed Mists, the territories with `IsFFA` in the
//! territory table) as the sim's `faction` module text has them.
//!
//! Each bot leaves a group of an earlier run (group members are no free-for-all foes) and turns
//! its own PvP flag off. Both go into one free-for-all area (a game master's teleport to a
//! landmark of the area, within a swing of each other, and the client's territory entry, 2297)
//! and wait for the free-for-all flag of their own faction state (3152 `ffaFlag`, 30 s after the
//! entry), while `!state` still shows their own PvP flag off. Then both fight each other for
//! [`HIT_FIGHT`] with their game master invulnerability off (a player with it takes no hit, the
//! sim's `attack` module): each must deal hits (2071) and take hits (3601) in the fight. Both
//! heal; the first turns its invulnerability on and fights the second until it dies; the second
//! notes its bag before and at its death, the first the loot bags it saw. Both leave
//! the area (6416) and their free-for-all flags go off (5 s after the exit).

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use nw_messages::ClientFacetMsg;
use nw_messages::wire::RAW_ID_LEN;
use nw_world::metadata::SHRINE_LANDMARK_TYPE;
use nw_world::records::Position;

use crate::activity::{
    Act, BotSight, MatchEnd, MatchGoal, Proof, STATE_LEVEL, STATE_PVP, STEP_WAIT, Step,
    pvp_flag_shown, pvp_toggle_call, step,
};
use crate::group::{GroupSeat, leave_group_step};
use crate::play::{CALL_COMPONENT, entered};
use crate::systems::{
    OTHER_BOT_WAIT, READ_PAUSE, SystemsBoard, SystemsData, respawn_if_dead, tell, wait_for,
};
use nw_messages::FacetHeader;

/// The bots of the check: the one that kills, and the one that dies.
pub const FFA_BOTS: usize = 2;
/// The seat of the bot that dies.
const VICTIM_SEAT: usize = 1;
/// How far east of the first bot the second stands, metres: within the bot's reach of a swing
/// (2.5 m), so that neither walks (live 2026-11-27 22:13Z: at 3 m every walk toward the other
/// bot was refused and the server moved it back).
const BOT_GAP_M: f32 = 1.5;
/// How long the free-for-all flag may take to go on (the sim's `FFA_ON_DELAY_MS`, 30 s), and
/// to go off (`FFA_OFF_DELAY_MS`, 5 s), with a margin.
const FLAG_ON_WAIT: Duration = Duration::from_secs(60);
const FLAG_OFF_WAIT: Duration = Duration::from_secs(20);
/// How long both bots fight each other with their invulnerability on.
const HIT_FIGHT: Duration = Duration::from_secs(30);
/// How long the first bot fights the second after it turned its invulnerability off.
const DEATH_FIGHT: Duration = Duration::from_secs(120);
/// The margin of a timed fight over its time.
const FIGHT_MARGIN: Duration = Duration::from_secs(30);
/// The board keys: each bot's flag, its end of the fight, the victim's turn off of its
/// invulnerability and its death.
const KEY_FLAGGED: [&str; FFA_BOTS] = ["ffa flagged 0", "ffa flagged 1"];
const KEY_FOUGHT: [&str; FFA_BOTS] = ["ffa fought 0", "ffa fought 1"];
const KEY_VULNERABLE: &str = "ffa victim vulnerable";
const KEY_DIED: &str = "ffa victim died";
/// The value of a `!state` line's PvP flag part when the flag is off.
const STATE_OFF: &str = "off";

/// A free-for-all area of the level and a place in it: the lowest `IsFFA` territory id of the
/// territory table that a landmark of the level names, with that landmark's place (no shrine:
/// a shrine's sanctuary is no place for a fight).
///
/// # Errors
///
/// Names the free-for-all areas when no landmark is in one.
pub fn ffa_area(data: &SystemsData<'_>) -> Result<(u16, Position), String> {
    let mut areas: Vec<u16> = data
        .activity
        .tables
        .territory_definition
        .iter()
        .flat_map(|table| &table.rows)
        .filter(|row| row.is_ffa == Some(true))
        .filter_map(|row| u16::try_from(row.territory_id).ok())
        .collect();
    areas.sort_unstable();
    areas
        .iter()
        .find_map(|area| {
            data.activity
                .world
                .landmarks
                .iter()
                .find(|landmark| {
                    landmark.territory_ids.contains(area)
                        && landmark.landmark_type != SHRINE_LANDMARK_TYPE
                })
                .map(|landmark| (*area, landmark.position))
        })
        .ok_or_else(|| format!("no landmark of the level is in a free-for-all area {areas:?}"))
}

/// The sum of the quantities in `bag`.
fn bag_total(bag: &[nw_messages::ItemRecord]) -> u32 {
    bag.iter().map(|item| item.quantity).sum()
}

/// The newest `!state` line among `lines`.
fn state_line(lines: &[String]) -> Option<&String> {
    lines
        .iter()
        .rev()
        .find(|line| line.starts_with(STATE_LEVEL))
}

/// The steps that turn the bot's own PvP flag off: a read of `!state`, a toggle when it shows
/// the flag on or on its way on, and a read that shows it off.
pub(crate) fn own_flag_off() -> Vec<Step> {
    let shown: Rc<Cell<bool>> = Rc::default();
    let noted = Rc::clone(&shown);
    vec![
        step(
            "read the own PvP flag (!state)",
            vec![Act::Gm("!state".to_owned()), Act::Pause(READ_PAUSE)],
            Proof::Check(
                Box::new(move |sight| {
                    noted.set(pvp_flag_shown(state_line(sight.lines)?));
                    Some(Ok(()))
                }),
                "a state line".to_owned(),
            ),
            STEP_WAIT,
        ),
        step(
            "turn the own PvP flag off (2525 when it is on)",
            vec![
                Act::Dynamic(Box::new(move |sight| {
                    if !shown.get() {
                        return Some(Ok(Vec::new()));
                    }
                    Some(pvp_toggle_call(sight.own).map(|call| vec![call]))
                })),
                Act::Gm("!state".to_owned()),
                Act::Pause(READ_PAUSE),
            ],
            pvp_off(),
            STEP_WAIT,
        ),
    ]
}

/// Whether `!state` line `line` shows the own PvP flag off.
fn pvp_shows_off(line: &str) -> bool {
    line.contains(&format!("{STATE_PVP}{STATE_OFF} "))
}

/// A proof that the newest `!state` line shows the own PvP flag off.
fn pvp_off() -> Proof {
    Proof::Check(
        Box::new(|sight| {
            state_line(sight.lines).map(|line| {
                if pvp_shows_off(line) {
                    Ok(())
                } else {
                    Err(format!("the own PvP flag is not off: {line}"))
                }
            })
        }),
        "a state line with the PvP flag off".to_owned(),
    )
}

/// A proof that the own free-for-all flag is `wanted`, described.
fn ffa_flag_is(wanted: bool, described: &str) -> Proof {
    Proof::Check(
        Box::new(move |sight| (sight.world.ffa_flag() == Some(wanted)).then_some(Ok(()))),
        described.to_owned(),
    )
}

/// A fight of the nearest other player for `time` (the bot has no faction foe: the
/// free-for-all flag makes it one).
fn fight_for(time: Duration) -> Act {
    Act::PlayMatch {
        end: MatchEnd::After(time),
        goal: MatchGoal::Fight { ready_up: false },
        longest: time + FIGHT_MARGIN,
    }
}

/// The client's exit from territory `territory` (6416).
fn exit(territory: u16) -> Act {
    Act::Call(Box::new(move |own| {
        let call = ClientFacetMsg::TerritoryExited {
            header: FacetHeader::of(CALL_COMPONENT, own),
            area: [0; RAW_ID_LEN],
            area_entity: 0,
            extra: 0,
            territory,
        };
        Ok((call.type_index(), call.encode()?))
    }))
}

/// The steps of the bot of `seat` in the free-for-all check (module text), or what the level
/// lacks.
///
/// # Errors
///
/// Names the free-for-all areas when no landmark of the level is in one.
pub fn ffa_steps(seat: &GroupSeat, data: &SystemsData<'_>) -> Result<Vec<Step>, String> {
    let (area, [x, y, z]) = ffa_area(data)?;
    let number = seat.number();
    let other = usize::from(number == 0);
    let east = if number == VICTIM_SEAT {
        BOT_GAP_M
    } else {
        0.0
    };
    let place = [x + east, y, z];
    let board = &data.board;
    let mut steps = vec![leave_group_step("leave the group of an earlier run")];
    steps.extend(own_flag_off());
    steps.push(step(
        format!("go into the free-for-all area {area} (2297)"),
        vec![
            Act::Teleport(place),
            Act::Call(Box::new(move |own| {
                let call = entered(FacetHeader::of(CALL_COMPONENT, own), area);
                Ok((call.type_index(), call.encode()?))
            })),
        ],
        Proof::Sent,
        STEP_WAIT,
    ));
    steps.push(step(
        "the free-for-all flag goes on (3152 ffaFlag)",
        vec![tell(board, KEY_FLAGGED[number], |_| String::new())],
        ffa_flag_is(true, "ffaFlag on in the own faction state"),
        FLAG_ON_WAIT,
    ));
    steps.push(step(
        "the own PvP flag stays off (!state)",
        vec![Act::Gm("!state".to_owned()), Act::Pause(READ_PAUSE)],
        pvp_off(),
        STEP_WAIT,
    ));
    steps.push(wait_for(board, KEY_FLAGGED[other], "free-for-all flag"));
    let before: Rc<Cell<(u64, u64)>> = Rc::default();
    let noted = Rc::clone(&before);
    steps.push(step(
        "heal, turn the game master invulnerability off (a player with it takes no hit) and \
         note the hits before the fight",
        vec![
            Act::Gm("!heal".to_owned()),
            Act::Gm("!god off".to_owned()),
            Act::Pause(READ_PAUSE),
        ],
        Proof::Check(
            Box::new(move |sight| {
                noted.set((sight.combat.hits_dealt(), sight.combat.hits_taken()));
                Some(Ok(()))
            }),
            "the hit counts".to_owned(),
        ),
        STEP_WAIT,
    ));
    steps.push(step(
        format!(
            "fight the other bot for {} s with no PvP flag",
            HIT_FIGHT.as_secs()
        ),
        vec![fight_for(HIT_FIGHT)],
        Proof::Noted(
            Box::new(move |sight| {
                let (dealt_before, taken_before) = before.get();
                let dealt = sight.combat.hits_dealt().saturating_sub(dealt_before);
                let taken = sight.combat.hits_taken().saturating_sub(taken_before);
                let counts = format!("dealt {dealt} hits (2071), took {taken} (3601)");
                Some(if dealt > 0 && taken > 0 {
                    Ok(counts)
                } else {
                    Err(counts)
                })
            }),
            "hits dealt and taken".to_owned(),
        ),
        STEP_WAIT,
    ));
    steps.push(step(
        "tell the other bot the fight ended",
        vec![tell(board, KEY_FOUGHT[number], |_| String::new())],
        Proof::Sent,
        STEP_WAIT,
    ));
    steps.push(wait_for(board, KEY_FOUGHT[other], "end of the fight"));
    if number == VICTIM_SEAT {
        steps.extend(victim_steps(board));
    } else {
        steps.extend(killer_steps(board));
    }
    steps.push(step(
        format!("leave the free-for-all area {area} (6416)"),
        vec![exit(area)],
        ffa_flag_is(false, "ffaFlag off in the own faction state"),
        FLAG_OFF_WAIT,
    ));
    Ok(steps)
}

/// The steps of the bot that dies: it turns its invulnerability off, notes its bag, waits for
/// its death, notes its bag then, and lives again.
fn victim_steps(board: &Arc<SystemsBoard>) -> Vec<Step> {
    let before: Rc<Cell<u32>> = Rc::default();
    let noted = Rc::clone(&before);
    vec![
        step(
            "live again when the fight killed the bot, heal and note the bag",
            vec![
                respawn_if_dead(),
                Act::Gm("!heal".to_owned()),
                Act::Pause(READ_PAUSE),
                tell(board, KEY_VULNERABLE, |_| String::new()),
            ],
            Proof::Noted(
                Box::new(move |sight: &BotSight<'_>| {
                    let total = bag_total(sight.bag);
                    noted.set(total);
                    Some(Ok(format!("{total} items in the bag")))
                }),
                "the bag".to_owned(),
            ),
            STEP_WAIT,
        ),
        step(
            "die to the other bot",
            Vec::new(),
            Proof::Noted(
                Box::new(move |sight| {
                    sight.dead.then(|| {
                        Ok(format!(
                            "dead; {} items in the bag before, {} at the death",
                            before.get(),
                            bag_total(sight.bag)
                        ))
                    })
                }),
                "the own vitals that say the bot is dead".to_owned(),
            ),
            DEATH_FIGHT + FIGHT_MARGIN,
        ),
        step(
            "live again (1938) and turn the invulnerability on",
            vec![
                tell(board, KEY_DIED, |_| String::new()),
                respawn_if_dead(),
                Act::Pause(READ_PAUSE),
                Act::Gm("!god on".to_owned()),
            ],
            Proof::Noted(
                Box::new(|sight| {
                    (!sight.dead).then(|| {
                        Ok(format!(
                            "{} items in the bag after the respawn, {} loot bags seen",
                            bag_total(sight.bag),
                            sight.combat.bags().len()
                        ))
                    })
                }),
                "the own vitals that say the bot lives".to_owned(),
            ),
            OTHER_BOT_WAIT,
        ),
    ]
}

/// The steps of the bot that kills: it waits for the other's turn off of its invulnerability
/// and fights it, then notes the loot bags it saw.
fn killer_steps(board: &Arc<SystemsBoard>) -> Vec<Step> {
    let before: Rc<Cell<usize>> = Rc::default();
    let noted = Rc::clone(&before);
    vec![
        step(
            "live again when the fight killed the bot, heal and turn the invulnerability on",
            vec![
                respawn_if_dead(),
                Act::Gm("!heal".to_owned()),
                Act::Gm("!god on".to_owned()),
                Act::Pause(READ_PAUSE),
            ],
            Proof::Check(
                Box::new(|sight| (!sight.dead).then_some(Ok(()))),
                "the own vitals that say the bot lives".to_owned(),
            ),
            OTHER_BOT_WAIT,
        ),
        wait_for(board, KEY_VULNERABLE, "heal"),
        step(
            "note the loot bags seen before the kill",
            Vec::new(),
            Proof::Noted(
                Box::new(move |sight| {
                    let bags = sight.combat.bags().len();
                    noted.set(bags);
                    Some(Ok(format!("{bags} loot bags")))
                }),
                "the loot bags".to_owned(),
            ),
            STEP_WAIT,
        ),
        step(
            format!(
                "fight the other bot for {} s, to its death",
                DEATH_FIGHT.as_secs()
            ),
            vec![fight_for(DEATH_FIGHT)],
            Proof::Noted(
                Box::new(move |sight| {
                    Some(Ok(format!(
                        "{} new loot bags seen, {} hits dealt in all",
                        sight.combat.bags().len().saturating_sub(before.get()),
                        sight.combat.hits_dealt()
                    )))
                }),
                "the loot bags".to_owned(),
            ),
            STEP_WAIT,
        ),
        wait_for(board, KEY_DIED, "death"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_state_line_is_read() {
        let lines = [
            "state level 65 xp 0 coins 0 faction 0 pvp on inn none mount foot quests 0 done 0"
                .to_owned(),
            "another line".to_owned(),
            "state level 65 xp 0 coins 0 faction 0 pvp off inn none mount foot quests 0 done 0"
                .to_owned(),
        ];
        let newest = state_line(&lines).expect("a state line");
        assert!(pvp_shows_off(newest));
        assert!(!pvp_shows_off(&lines[0]));
        assert!(!pvp_flag_shown(newest));
        assert_eq!(state_line(&lines[1..2]), None);
    }

    #[test]
    fn a_timed_fight_ends_after_its_time() {
        let Act::PlayMatch { end, longest, .. } = fight_for(HIT_FIGHT) else {
            panic!("a fight is a match play");
        };
        assert_eq!(end, MatchEnd::After(HIT_FIGHT));
        assert_eq!(longest, HIT_FIGHT + FIGHT_MARGIN);
    }
}
