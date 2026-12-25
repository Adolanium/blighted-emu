// SPDX-License-Identifier: AGPL-3.0-or-later
//! A war or an invasion of a bot, as a player plays one (war note 2026-11-12):
//!
//! 1. The sign-up for one side of a territory's war (2762), which the server answers (2169).
//! 2. The raid invite (retail `arvaysa_ES_attacker_war_45vs45` 26.724 s: the 3495 of the invite
//!    moves the player to the fort about 15 minutes before the start).
//! 3. From the start (3454) the bot fights: a foe at hand, then the nearest capture point in
//!    view that is not locked, then a foe farther away ([`battle`]).
//! 4. After the end (245) it leaves its raid (2252), and the server moves it back (3455).
//!
//! No war has a game mode entity: the messages above are what tells its state.

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::GuideObject;
use nw_messages::RAW_ID_LEN;
use nw_messages::turrets::{BUILD_DEFENSIVE_STRUCTURE_TYPE_INDEX, siege_weapon};
use nw_messages::war_signup::REQUEST_SIGNUP_TYPE_INDEX;

use crate::armory;
use crate::brain::distance;
use crate::errand::{Errands, ObjectUse, Scene};
use crate::gunner::Gunner;
use crate::matches::{battle, foe_near, play};
use crate::quest::{QuestNext, flat};
use crate::sends::{Fill, ObjectRef};
use crate::turret_slices::{DEFENSE_SLICES, DefenseSlice, TURRET_SLICES};
use crate::world::{Seen, World};

/// The recipe of the sign-up.
const SIGNUP_RECIPE: &str = "war_join";
/// The recipe that accepts the raid invite.
const INVITE_RECIPE: &str = "group_accept";
/// The recipe that leaves the raid.
const LEAVE_RECIPE: &str = "group_leave";

/// The longest wait for the answer to the sign-up, ms.
const ANSWER_TIMEOUT_MS: u64 = 30_000;
/// How long the bot stays after the end, ms (Observed: a player left 47.6 s after it).
const LEAVE_AFTER_END_MS: u64 = 45_000;
/// The longest wait for the way back after the leave, ms.
const EXIT_TIMEOUT_MS: u64 = 60_000;

/// The slice asset of the armory of a fort (`siege_fortarmory`; 19 of 22 retail uses in wars).
const FORT_ARMORY_ASSET: [u8; RAW_ID_LEN] = [
    0xd8, 0x98, 0x71, 0x3c, 0x70, 0x06, 0x5a, 0x50, 0xa7, 0x71, 0xd0, 0x2f, 0xa7, 0x98, 0xd1, 0x87,
];
/// What the bot buys there (`ConversionID`), its price and the progression that pays it.
const ARMORY_OFFER: &str = "PotionCleanseFTW";
const ARMORY_PRICE: u64 = 20;
const BATTLE_TOKEN: &str = "Battle_Token";
/// The recipe and the interaction kind of the repair of a structure.
const REPAIR_RECIPE: &str = "siege_repair";
const REPAIR_KIND: u8 = 3;
/// The recipe of a weapon in the place of a structure of the fort, and its interaction kind
/// (`OpenTurretSelection`).
const BUILD_RECIPE: &str = "siege_build";
const BUILD_KIND: u8 = 62;
/// The weapon the bot builds: one it can use itself.
const BUILT_WEAPON: u32 = siege_weapon::BALLISTA;
/// How far the bot goes for the work of its side, m.
const WORK_M: f32 = 40.0;

/// The work of a bot in the raid of a war: a siege turret with a foe in its reach, then, while
/// no foe is near the bot, a purchase at the armory of the fort, the repair of a damaged
/// structure of its side and one weapon built. `None` when nothing near needs it.
pub fn work(gunner: &mut Gunner, errands: &mut Errands, scene: &Scene<'_>) -> Option<QuestNext> {
    let (world, here) = (scene.world, scene.here);
    if let Some(raid) = world.group_raid()
        && let Some(next) = gunner.step(errands, scene, TURRET_SLICES, raid)
    {
        return Some(next);
    }
    if foe_near(world, here) {
        return None;
    }
    if world.growth().points_of(lowercase_crc32(BATTLE_TOKEN)) >= ARMORY_PRICE {
        let armory = world
            .nearest_of_asset(FORT_ARMORY_ASSET, here)
            .filter(|armory| is_near(here, armory));
        if let Some(next) = armory::buy(errands, scene, armory, ARMORY_OFFER) {
            return Some(next);
        }
    }
    repair(errands, scene).or_else(|| build(gunner, errands, scene))
}

/// Whether the bot goes from `here` to `object` for the work of its side.
fn is_near(here: [f32; 2], object: &GuideObject) -> bool {
    distance(here, flat(object.place)) <= WORK_M
}

/// The repair of a damaged structure of the bot's side.
fn repair(errands: &mut Errands, scene: &Scene<'_>) -> Option<QuestNext> {
    let structure = scene
        .world
        .damaged_structure(scene.world.group_raid()?, scene.here)
        .filter(|structure| is_near(scene.here, structure))
        .filter(|structure| errands.may_use(scene, structure))?;
    let how = ObjectUse {
        recipe: REPAIR_RECIPE,
        kind: REPAIR_KIND,
        name: "",
        gatherable: None,
        hold_ms: 0,
    };
    errands.use_object(scene, &structure, how, Vec::new()).ok()
}

/// The one weapon the bot builds in a war, in the place of a defensive structure of its side. The
/// client shows no price and sends the choice at once (`turretshop.lua`).
fn build(gunner: &mut Gunner, errands: &mut Errands, scene: &Scene<'_>) -> Option<QuestNext> {
    if gunner.built {
        return None;
    }
    let cards = scene.world.cards().map(|(_, _, seen)| seen);
    let (site, structure) = weapon_site(cards, scene.world.group_raid()?, scene.here)?;
    if !errands.may_use(scene, &site) {
        return None;
    }
    let how = ObjectUse {
        recipe: BUILD_RECIPE,
        kind: BUILD_KIND,
        name: "",
        gatherable: None,
        hold_ms: 0,
    };
    let weapon = Fill::SiegeBuild {
        structure,
        weapon: BUILT_WEAPON,
    };
    let more = vec![(BUILD_DEFENSIVE_STRUCTURE_TYPE_INDEX, weapon)];
    let next = errands.use_object(scene, &site, how, more).ok()?;
    gunner.built = matches!(next, QuestNext::Play { .. });
    Some(next)
}

/// The defensive structure of the raid `own_raid` among `cards` nearest to `here` that stands and
/// is no [`BUILT_WEAPON`], and how a build names it.
fn weapon_site<'s>(
    cards: impl Iterator<Item = &'s Seen>,
    own_raid: u64,
    here: [f32; 2],
) -> Option<(GuideObject, ObjectRef)> {
    let slice_of = |seen: &Seen| -> Option<&'static DefenseSlice> {
        DEFENSE_SLICES
            .iter()
            .find(|slice| seen.asset == Some(slice.asset) && slice.weapon != Some(BUILT_WEAPON))
    };
    cards
        .filter(|seen| seen.owner_raid == Some(own_raid) && !seen.dead)
        .filter(|seen| seen.health.is_none_or(|health| health > 0.0))
        .filter_map(|seen| {
            let (slice, place) = (slice_of(seen)?, seen.place?);
            let (id, entity) = (seen.id?, seen.facet?);
            let site = GuideObject {
                place: [place.x, place.y, place.z()],
                id: Some(entity),
                ..GuideObject::default()
            };
            let structure = ObjectRef {
                id,
                entity,
                target: slice.builder.target(entity),
            };
            Some((site, structure))
        })
        .filter(|(site, _)| is_near(here, site))
        .min_by(|(a, _), (b, _)| {
            distance(here, flat(a.place)).total_cmp(&distance(here, flat(b.place)))
        })
}

/// What the server told of the bot's war since the bot signed up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WarNews {
    /// The answer to the sign-up: done, or the reason of the refusal.
    pub signup: Option<Result<(), u32>>,
    /// The war of the bot's raid started.
    pub started: bool,
    /// The war of the bot's raid ended.
    pub ended: bool,
    /// The bot is out of the war.
    pub completed: bool,
}

/// Where a war stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// The bot did not sign up yet.
    Start,
    /// It waits for the answer.
    SigningUp,
    /// It is signed up and waits for the raid invite.
    SignedUp,
    /// It took the invite and waits for the start.
    InRaid,
    /// The war runs.
    Fighting,
    /// The war ended.
    Ended,
    /// The leave went out.
    Leaving,
    /// The war is over for the bot.
    Over,
}

/// One bot's war.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct War {
    territory: u16,
    side: u32,
    stage: Stage,
    since_ms: Option<u64>,
    refusal: Option<String>,
    gunner: Gunner,
}

impl War {
    /// The war of `territory` on the side `side` (`SIDE_ATTACKER` or `SIDE_DEFENDER`; an
    /// invasion has the defender side only).
    pub fn new(territory: u16, side: u32) -> Self {
        Self {
            territory,
            side,
            stage: Stage::Start,
            since_ms: None,
            refusal: None,
            gunner: Gunner::default(),
        }
    }

    /// Whether the bot has nothing more to do in it.
    pub fn over(&self) -> bool {
        self.stage == Stage::Over
    }

    /// The turret work of the bot, when it is in the raid of the war and may do the [`work`] of
    /// its side.
    pub fn at_work(&mut self) -> Option<&mut Gunner> {
        matches!(self.stage, Stage::InRaid | Stage::Fighting).then_some(&mut self.gunner)
    }

    /// Why the war was not played to its end.
    pub fn refusal(&self) -> Option<&str> {
        self.refusal.as_deref()
    }

    /// One report line.
    pub fn line(&self) -> String {
        let of = format!("war of territory {}, side {}", self.territory, self.side);
        match &self.refusal {
            Some(refusal) => format!("{of}: stopped: {refusal}"),
            None => format!(
                "{of}: {:?}, {} turret shots",
                self.stage,
                self.gunner.fired()
            ),
        }
    }

    /// The bot's next step at `here` (east and north, m) at `now_ms`.
    pub fn step(&mut self, world: &World, here: [f32; 2], now_ms: u64) -> QuestNext {
        let since = *self.since_ms.get_or_insert(now_ms);
        let waited = now_ms.saturating_sub(since);
        let news = world.war_news();
        match self.stage {
            Stage::Start => {
                self.enter(Stage::SigningUp, now_ms);
                play(
                    SIGNUP_RECIPE,
                    vec![(
                        REQUEST_SIGNUP_TYPE_INDEX,
                        Fill::WarSide {
                            side: self.side,
                            territory: self.territory,
                        },
                    )],
                    here,
                )
            }
            Stage::SigningUp => {
                match news.signup {
                    Some(Ok(())) => self.enter(Stage::SignedUp, now_ms),
                    Some(Err(reason)) => {
                        self.refuse(&format!("the sign-up was refused, reason {reason}"));
                    }
                    None if waited >= ANSWER_TIMEOUT_MS => self.refuse("no answer to the sign-up"),
                    None => {}
                }
                QuestNext::Stand
            }
            // The war starts at its own time: the bot waits as long as its run lasts.
            Stage::SignedUp if world.group_invite().is_some() => {
                self.enter(Stage::InRaid, now_ms);
                play(INVITE_RECIPE, Vec::new(), here)
            }
            Stage::SignedUp => QuestNext::Stand,
            Stage::InRaid => {
                if news.started {
                    self.enter(Stage::Fighting, now_ms);
                }
                QuestNext::Stand
            }
            Stage::Fighting => {
                if news.ended {
                    self.enter(Stage::Ended, now_ms);
                    return QuestNext::Stand;
                }
                battle(world, here).unwrap_or(QuestNext::Stand)
            }
            Stage::Ended => {
                if news.completed {
                    self.enter(Stage::Over, now_ms);
                } else if waited >= LEAVE_AFTER_END_MS {
                    self.enter(Stage::Leaving, now_ms);
                    return play(LEAVE_RECIPE, Vec::new(), here);
                }
                QuestNext::Stand
            }
            Stage::Leaving => {
                if news.completed {
                    self.enter(Stage::Over, now_ms);
                } else if waited >= EXIT_TIMEOUT_MS {
                    self.refuse("the server kept the bot in the ended war");
                }
                QuestNext::Stand
            }
            Stage::Over => QuestNext::Done,
        }
    }

    fn enter(&mut self, stage: Stage, now_ms: u64) {
        self.stage = stage;
        self.since_ms = Some(now_ms);
    }

    fn refuse(&mut self, why: &str) {
        self.refusal = Some(why.to_owned());
        self.stage = Stage::Over;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_formats::quest_guide::QuestGuide;
    use nw_messages::WorldPosition;
    use nw_messages::war_signup::SIDE_ATTACKER;

    use super::*;

    const HERE: [f32; 2] = [0.0, 0.0];
    const TERRITORY: u16 = 8;
    const DAILY_LIMIT: u32 = 12;

    #[test]
    fn a_signed_up_bot_waits_fights_and_leaves_after_the_end() {
        let mut war = War::new(TERRITORY, SIDE_ATTACKER);
        let step = |war: &mut War, news: WarNews, now_ms| {
            war.step(&World::in_war(news), HERE, now_ms);
            war.stage
        };
        let mut news = WarNews::default();
        assert_eq!(step(&mut war, news, 0), Stage::SigningUp);
        assert_eq!(step(&mut war, news, 1), Stage::SigningUp);
        news.signup = Some(Ok(()));
        assert_eq!(step(&mut war, news, 2), Stage::SignedUp);
        assert_eq!(step(&mut war, news, 3), Stage::SignedUp, "no invite yet");
        war.stage = Stage::InRaid;
        news.started = true;
        assert_eq!(step(&mut war, news, 4), Stage::Fighting);
        news.ended = true;
        assert_eq!(step(&mut war, news, 5), Stage::Ended);
        assert_eq!(step(&mut war, news, 5 + LEAVE_AFTER_END_MS), Stage::Leaving);
        news.completed = true;
        assert_eq!(step(&mut war, news, 6 + LEAVE_AFTER_END_MS), Stage::Over);
        assert_eq!(war.refusal(), None);
    }

    #[test]
    fn a_bot_repairs_the_damaged_structure_of_its_own_raid() {
        const RAID: u64 = 9_428;
        const PLACE: [f32; 2] = [0.5, 0.0];
        const MOST: f32 = 100.0;
        let repair = |health: f32| {
            let world = World::with_structure(RAID, PLACE, health, MOST);
            let mut errands = Errands::new(Arc::new(QuestGuide::default()), 1);
            let scene = Scene {
                world: &world,
                here: HERE,
                now_ms: 0,
                near: &[],
            };
            work(&mut Gunner::default(), &mut errands, &scene)
        };
        assert!(matches!(
            repair(MOST / 2.0),
            Some(QuestNext::Play {
                recipe: REPAIR_RECIPE,
                ..
            })
        ));
        assert_eq!(repair(MOST), None, "a whole structure needs no repair");
    }

    /// The bot builds on the nearest defensive structure of its own raid that stands and is no
    /// ballista.
    #[test]
    fn a_weapon_goes_in_the_place_of_another_structure_of_the_own_raid() {
        const RAID: u64 = 9_428;
        const NEAR_M: f32 = 5.0;
        let slice_of = |weapon| {
            DEFENSE_SLICES
                .iter()
                .find(|slice| slice.weapon == weapon)
                .expect("the table has it")
        };
        let seen = |weapon, raid, x| Seen {
            place: WorldPosition::from_metres(x, 0.0, 0.0),
            id: Some([1; RAW_ID_LEN]),
            facet: Some(1),
            asset: Some(slice_of(weapon).asset),
            owner_raid: Some(raid),
            ..Seen::default()
        };
        let site = |cards: &[Seen]| weapon_site(cards.iter(), RAID, HERE);
        let socket = seen(None, RAID, NEAR_M);
        let horn = seen(Some(siege_weapon::HORN_OF_RESILIENCE), RAID, 2.0 * NEAR_M);
        let (at, structure) = site(&[horn, socket.clone()]).expect("a site");
        assert!((at.place[0] - NEAR_M).abs() < 0.1);
        assert_eq!(structure.target, slice_of(None).builder.target(1));
        let broken = Seen {
            health: Some(0.0),
            ..socket
        };
        let none = [
            seen(Some(BUILT_WEAPON), RAID, NEAR_M),
            seen(None, RAID + 1, NEAR_M),
            seen(None, RAID, 2.0 * WORK_M),
            broken,
        ];
        assert_eq!(site(&none), None);
    }

    #[test]
    fn a_refused_sign_up_ends_the_war_with_its_reason() {
        let mut war = War::new(TERRITORY, SIDE_ATTACKER);
        war.step(&World::default(), HERE, 0);
        let refused = WarNews {
            signup: Some(Err(DAILY_LIMIT)),
            ..WarNews::default()
        };
        war.step(&World::in_war(refused), HERE, 1);
        assert!(war.over());
        assert_eq!(war.refusal(), Some("the sign-up was refused, reason 12"));
    }
}
