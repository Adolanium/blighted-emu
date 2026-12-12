// SPDX-License-Identifier: AGPL-3.0-or-later
//! The stand-in tree check of `old-client-bot systems --check mob-trees`: one bot checks that the
//! mobs whose behaviour tree neither `Server.pak` nor the client holds fight with the tree the
//! content tool builds for them (`bins/content-tool/src/stand_in_trees.rs`).
//!
//! The bot notes where it stands (its field) and, for each family of [`FAMILIES`], plays one
//! activity (one report line with its verdict): with its game master invulnerability off, a
//! game master spawn of one mob of the family where the bot stands (`!spawn <vitals> <level>
//! 1`), a step [`AWAY_M`] away from it, then
//!
//! 1. the mob noticed the bot and moved: its place moved [`MOVED_M`] or more;
//! 2. the mob attacked and dealt damage: the bot took hits (3601) from it with damage;
//! 3. the mob dies when hit: the bot, healed (a game master's `!heal` raises a fallen player)
//!    and invulnerable again (a hit mob of level 60 can kill it), fights it and the mob's
//!    vitals say it died.
//!
//! The notes of each proved step give the numbers (how far it moved, how many hits and how much
//! damage). A family whose mob does not notice, move, hit or die stops at that step. Before each
//! family the bot ends a fight left from the one before, removes the game master mobs left
//! (`!despawn`), lives again when it died, heals and goes back to its field.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use nw_formats::objectstream::lowercase_crc32;
use nw_messages::WorldPosition;

use crate::activity::{Act, Activity, ActivityKind, BotSight, Proof, STEP_WAIT, Step, step};
use crate::systems::{READ_PAUSE, respawn_if_dead};

/// The families of mobs with a stand-in tree and the vitals id the bot spawns of each (an open
/// world row of the family in the vitals table).
pub const FAMILIES: [(&str, &str); 10] = [
    ("spider", "Spider_Wildlife_T1"),
    ("plague rat", "Rat_PlagueRat"),
    ("werewolf", "Werewolf_20211"),
    ("werebear", "Werebear_70"),
    ("Upyr thrall", "Upyr_Thrall_Grunt_70"),
    ("Inquisitor", "Inquisitor_Cleric"),
    ("feral ghoul", "Lost_FeralGhoul"),
    ("bloodbeast", "IoN_Lost_Bloodbeast"),
    ("ghastly sniper", "Dunwood_Ghastly_Sniper"),
    ("undead naga", "Dunwood_Undead_Naga"),
];
/// The level of the spawned mobs: high enough that a hit shows damage, low enough that the bot
/// at the top level with its top gear kills the mob.
const MOB_LEVEL: u32 = 60;
/// How far east of the mob the bot steps after the spawn, metres: the mob must come to it.
const AWAY_M: f32 = 8.0;
/// How far the mob must move from its spawn place to count as moved, metres.
const MOVED_M: f32 = 1.0;
/// How far around the bot it fights, metres: the spawned mob stands next to it then.
const FIGHT_RADIUS_M: f32 = 6.0;
/// How long the card of a spawned mob may take to come.
const SPAWN_WAIT: Duration = Duration::from_secs(15);
/// How long the mob may take to notice the bot and move.
const NOTICE_WAIT: Duration = Duration::from_secs(30);
/// How long the mob may take to hit the bot.
const ATTACK_WAIT: Duration = Duration::from_secs(45);
/// How long the bot's fight with the mob may take.
const KILL_WAIT: Duration = Duration::from_secs(120);

/// The flat distance of two places, metres.
fn flat_distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// A place in metres of `at`.
fn metres(at: WorldPosition) -> [f32; 3] {
    [at.x, at.y, at.z()]
}

/// The spawned mob of vitals id `vitals` in what the bot saw: the mob of that vitals id in view
/// that is not one of `older` (the mobs of earlier families), with its place.
fn spawned_mob(sight: &BotSight<'_>, vitals: u32, older: &[u64]) -> Option<(u64, [f32; 3])> {
    sight
        .combat
        .mobs()
        .filter(|(number, _)| !older.contains(number))
        .find(|(number, _)| sight.combat.vitals_of(*number) == Some(vitals))
        .map(|(number, at)| (number, metres(at)))
}

/// What the mob of a family did: its entity number and spawn place, once seen.
#[derive(Default)]
struct Watched {
    mob: Cell<Option<(u64, [f32; 3])>>,
}

impl Watched {
    fn number(&self) -> Option<u64> {
        self.mob.get().map(|(number, _)| number)
    }
}

/// The activities of the check: the field and the invulnerability first, then one per family.
pub fn mob_tree_activities(start: Vec<Step>) -> Vec<Activity> {
    let field: Rc<Cell<Option<[f32; 3]>>> = Rc::default();
    let noted = Rc::clone(&field);
    let mut first = start;
    first.push(step(
        "note the field where the mobs are spawned",
        Vec::new(),
        Proof::Noted(
            Box::new(move |sight| {
                let place = sight.place?;
                noted.set(Some(place));
                Some(Ok(format!(
                    "{:.1} {:.1} {:.1}",
                    place[0], place[1], place[2]
                )))
            }),
            "the bot's own place".to_owned(),
        ),
        STEP_WAIT,
    ));
    let seen: Rc<RefCell<Vec<u64>>> = Rc::default();
    let mut activities = vec![Activity {
        kind: ActivityKind::Systems,
        steps: Ok(first),
    }];
    activities.extend(FAMILIES.iter().map(|(family, vitals)| Activity {
        kind: ActivityKind::Systems,
        steps: Ok(family_steps(family, vitals, &field, &seen)),
    }));
    activities
}

/// The steps of one family (module text).
fn family_steps(
    family: &str,
    vitals: &str,
    field: &Rc<Cell<Option<[f32; 3]>>>,
    seen: &Rc<RefCell<Vec<u64>>>,
) -> Vec<Step> {
    let crc = lowercase_crc32(vitals);
    let watched = Rc::new(Watched::default());
    let back = Rc::clone(field);
    let found = Rc::clone(&watched);
    let older = Rc::clone(seen);
    let away = Rc::clone(&watched);
    let moved = Rc::clone(&watched);
    let hit = Rc::clone(&watched);
    let target = Rc::clone(&watched);
    let died = Rc::clone(&watched);
    vec![
        step(
            format!(
                "{family}: end the last fight, clear the mobs, heal, go to the field and turn \
                 the invulnerability off"
            ),
            vec![
                Act::Hunt(None),
                respawn_if_dead(),
                Act::Gm("!despawn".to_owned()),
                Act::Gm("!heal".to_owned()),
                Act::TeleportTo(Box::new(move |_| back.get())),
                Act::Gm("!god off".to_owned()),
                Act::Pause(READ_PAUSE),
            ],
            Proof::Sent,
            STEP_WAIT,
        ),
        step(
            format!("{family}: spawn {vitals} at level {MOB_LEVEL} where the bot stands"),
            vec![Act::Gm(format!("!spawn {vitals} {MOB_LEVEL} 1"))],
            Proof::Noted(
                Box::new(move |sight| {
                    let (number, at) = spawned_mob(sight, crc, &older.borrow())?;
                    older.borrow_mut().push(number);
                    found.mob.set(Some((number, at)));
                    Some(Ok(format!("mob {number}")))
                }),
                format!("the card of a {vitals} in view"),
            ),
            SPAWN_WAIT,
        ),
        step(
            format!("{family}: step {AWAY_M} m away from the mob"),
            vec![Act::TeleportTo(Box::new(move |_| {
                let (_, [x, y, z]) = away.mob.get()?;
                Some([x + AWAY_M, y, z])
            }))],
            Proof::Sent,
            STEP_WAIT,
        ),
        step(
            format!("{family}: the mob noticed the bot and moved"),
            Vec::new(),
            Proof::Noted(
                Box::new(move |sight| {
                    let (number, spawned_at) = moved.mob.get()?;
                    let Some((_, now)) = sight.combat.mobs().find(|(mob, _)| *mob == number) else {
                        return Some(Err("the mob left the bot's view".to_owned()));
                    };
                    let now = metres(now);
                    let gone = flat_distance(spawned_at, now);
                    (gone >= MOVED_M).then(|| {
                        let to_bot = sight
                            .place
                            .map_or(f32::NAN, |place| flat_distance(place, now));
                        Ok(format!("moved {gone:.1} m, {to_bot:.1} m from the bot"))
                    })
                }),
                format!("a move of {MOVED_M} m or more"),
            ),
            NOTICE_WAIT,
        ),
        step(
            format!("{family}: the mob attacked and dealt damage (3601)"),
            Vec::new(),
            Proof::Noted(
                Box::new(move |sight| {
                    let (hits, damage) = sight.combat.hits_from(hit.number()?);
                    (hits > 0).then(|| {
                        if damage > 0.0 {
                            Ok(format!("{hits} hits, {damage:.0} damage"))
                        } else {
                            Err(format!("{hits} hits with no damage"))
                        }
                    })
                }),
                "a hit of the mob on the bot".to_owned(),
            ),
            ATTACK_WAIT,
        ),
        step(
            format!(
                "{family}: the bot, healed and invulnerable again, fights the mob, and the mob \
                 dies"
            ),
            vec![
                Act::Gm("!heal".to_owned()),
                Act::Gm("!god on".to_owned()),
                Act::TeleportTo(Box::new(move |sight| {
                    let number = target.number()?;
                    let (_, at) = sight.combat.mobs().find(|(mob, _)| *mob == number)?;
                    Some(metres(at))
                })),
                Act::Hunt(Some(FIGHT_RADIUS_M)),
            ],
            Proof::Noted(
                Box::new(move |sight| {
                    let number = died.number()?;
                    sight
                        .combat
                        .corpses_of(crc)
                        .any(|(corpse, _)| corpse == number)
                        .then(|| {
                            Ok(format!(
                                "died; the bot was hit {} times in all",
                                sight.combat.hits_taken()
                            ))
                        })
                }),
                "the mob's vitals that say it died".to_owned(),
            ),
            KILL_WAIT,
        ),
        step(
            format!("{family}: end the fight"),
            vec![Act::Hunt(None)],
            Proof::Sent,
            STEP_WAIT,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_family_spawns_one_known_vitals_row() {
        let mut ids: Vec<&str> = FAMILIES.iter().map(|(_, vitals)| *vitals).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), FAMILIES.len(), "one vitals id per family");
    }

    #[test]
    fn a_flat_distance_leaves_out_the_height() {
        const EAST: f32 = 3.0;
        const NORTH: f32 = 4.0;
        const HIGH: f32 = 100.0;
        const FLAT: f32 = 5.0;
        assert!((flat_distance([0.0, 0.0, 0.0], [EAST, NORTH, HIGH]) - FLAT).abs() < f32::EPSILON);
    }

    #[test]
    fn every_family_plays_its_spawn_move_hit_and_kill() {
        let field = Rc::default();
        let seen = Rc::default();
        let steps = family_steps("spider", "Spider_Wildlife_T1", &field, &seen);
        let whats: Vec<&str> = steps.iter().map(|step| step.what.as_str()).collect();
        assert_eq!(
            whats,
            [
                "spider: end the last fight, clear the mobs, heal, go to the field and turn the \
                 invulnerability off",
                "spider: spawn Spider_Wildlife_T1 at level 60 where the bot stands",
                "spider: step 8 m away from the mob",
                "spider: the mob noticed the bot and moved",
                "spider: the mob attacked and dealt damage (3601)",
                "spider: the bot, healed and invulnerable again, fights the mob, and the mob dies",
                "spider: end the fight",
            ]
        );
        let activities = mob_tree_activities(Vec::new());
        assert_eq!(activities.len(), FAMILIES.len() + 1);
    }
}
