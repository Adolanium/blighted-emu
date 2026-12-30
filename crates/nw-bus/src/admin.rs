// SPDX-License-Identifier: AGPL-3.0-or-later
//! GM commands from the admin tool to the sim that owns the target (admin studio spec section
//! 8.1), request/reply on [`crate::subject::sim_admin`].

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::id::BusId;
use crate::layer::LayerId;
use crate::message::{CarriedItem, ItemPlace, Point, StaffHolds};

/// Before a number in [`AdminAction::WearItem`]'s item: the number is a client item index.
pub const ITEM_INDEX_PREFIX: char = '#';

/// The hours of a game day ([`ClockTime`]).
pub const HOURS_PER_DAY: u8 = 24;
/// The minutes of a game hour ([`ClockTime`]).
pub const MINUTES_PER_HOUR: u8 = 60;

/// A time of the game day, hour and minute (`!time`, [`AdminAction::TimeOfDay`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClockTime {
    /// The hour, 0 to 23.
    pub hour: u8,
    /// The minute, 0 to 59.
    pub minute: u8,
}

impl ClockTime {
    /// The time `hour:minute`; `None` outside the day.
    #[must_use]
    pub fn new(hour: u8, minute: u8) -> Option<Self> {
        Self { hour, minute }
            .in_day()
            .then_some(Self { hour, minute })
    }

    /// Whether the hour and the minute name a time of the day (a deserialized one may not).
    #[must_use]
    pub fn in_day(self) -> bool {
        self.hour < HOURS_PER_DAY && self.minute < MINUTES_PER_HOUR
    }
}

/// One GM command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdminCommand {
    /// Id of the request, as in the audit log.
    pub request: Uuid,
    /// The account that gave the command; `None` in local mode.
    pub actor: Option<Uuid>,
    /// What to do.
    pub action: AdminAction,
}

/// What a GM command does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AdminAction {
    /// Moves the player with this entity number to `to`.
    TeleportPlayer {
        /// The player's entity number (as in the sim snapshot).
        entity: u64,
        /// Where to, in metres.
        to: Point,
        /// The layer to move it to; `None` keeps it on its own.
        #[serde(default)]
        layer: Option<LayerId>,
    },
    /// A game master's chat line that names a player who is not on its sim, sent to every sim
    /// ([`crate::subject::sims_admin`]): the sim that has the player runs it and answers
    /// ([`AdminReply::Lines`], [`AdminReply::Place`]); the others do not answer.
    ChatLine {
        /// The player's name.
        player: String,
        /// The line.
        line: String,
    },
    /// Saves the player and closes its connection.
    Kick {
        /// The player.
        entity: u64,
    },
    /// Saves and closes the connection of every player of an account on the sim (a ban):
    /// [`AdminReply::Done`] when one was here, [`AdminReply::NotMine`] when none was.
    KickAccount {
        /// The account (global database).
        account: Uuid,
    },
    /// Fills the player's health; brings a dead player back.
    Heal {
        /// The player.
        entity: u64,
    },
    /// Takes all of the player's health.
    Kill {
        /// The player.
        entity: u64,
    },
    /// Sends the player in an instance back to where it entered from, as its own exit does.
    ExitInstance {
        /// The player.
        entity: u64,
    },
    /// Turns damage to the player off or on.
    GodMode {
        /// The player.
        entity: u64,
        /// True: no damage.
        on: bool,
    },
    /// Puts items into the player's bag.
    GiveItem {
        /// The player.
        entity: u64,
        /// The item id (`MasterItemDefinitions` `ItemID`).
        item: String,
        /// How many.
        quantity: u32,
    },
    /// Starts a quest for the player (one at a time; a done quest only when repeatable).
    StartQuest {
        /// The player.
        entity: u64,
        /// The objective id (`Objectives` `ObjectiveID`).
        objective: String,
    },
    /// Resets a quest of the player, running or done, so it can be taken again from its first
    /// step: its progress, its done mark and the achievements it set go.
    ResetQuest {
        /// The player.
        entity: u64,
        /// The objective id (`Objectives` `ObjectiveID`).
        objective: String,
    },
    /// Wears, for each item the player wears, the best item of its kind (the same item classes)
    /// at the highest gear score that item allows; each item taken off goes into the bag.
    GearUp {
        /// The player.
        entity: u64,
    },
    /// Takes an item from the player: from one stack, or every stack of it.
    TakeItem {
        /// The player.
        entity: u64,
        /// The item id.
        item: String,
        /// The one stack to take from; `None`: every stack of the item.
        #[serde(default)]
        stack: Option<StackTake>,
    },
    /// Lists what the player wears and carries in its bag ([`AdminReply::Items`]).
    ListItems {
        /// The player.
        entity: u64,
    },
    /// Spawns `count` GM mobs of a mob type around a point.
    SpawnMobs {
        /// The vitals id (`VitalsBaseData` `VitalsID`).
        vitals: String,
        /// Their level.
        level: u32,
        /// Where, in metres.
        at: Point,
        /// How many.
        count: u32,
    },
    /// Removes GM mobs: these entities, or every GM mob of the sim when empty.
    DespawnMobs {
        /// The mobs; empty: all GM mobs here.
        entities: Vec<u64>,
    },
    /// Starts an event of the design data at a point (admin studio spec section 8.3).
    StartEvent {
        /// The event id.
        event: String,
        /// Its point, in metres.
        at: Point,
    },
    /// Stops a running event and removes its mobs.
    StopEvent {
        /// The event id.
        event: String,
    },
    /// The events running on the sim.
    ListEvents,
    /// The world's time of day ([`AdminReply::Lines`]: the game time and the phase, as `!time`
    /// answers); with `set`, first a new time of day: the sim stores it in the world database
    /// and answers once the database took it, and every sim of the world follows it.
    TimeOfDay {
        /// The new time; `None` only reads it.
        set: Option<ClockTime>,
    },
    /// Gives the player progression unlocks as the game data gives them (`!unlock`,
    /// [`AdminReply::Lines`]: what it gave): for a quest id, every quest and achievement the
    /// quest's requirement needs; for an achievement id, the achievement with the quests before
    /// it and the quest whose end sets it.
    Unlock {
        /// The player.
        entity: u64,
        /// The objective id (`Objectives` `ObjectiveID`) or the achievement id.
        id: String,
    },
    /// Adds experience points to the player; its level follows them.
    GiveExperience {
        /// The player.
        entity: u64,
        /// How many points.
        amount: u32,
    },
    /// Sets the player's level: its experience becomes the start of that level.
    SetLevel {
        /// The player.
        entity: u64,
        /// The level, zero-based (the client shows level + 1).
        level: u32,
    },
    /// Adds experience to one weapon mastery of the player; its rank follows it.
    GiveMasteryExperience {
        /// The player.
        entity: u64,
        /// The `CategoricalProgressionData` id, for example `GreatSwordAbilityTable`.
        mastery: String,
        /// How many points.
        amount: u32,
    },
    /// Sets the rank of one weapon mastery of the player, or of every one.
    SetMasteryRank {
        /// The player.
        entity: u64,
        /// The `CategoricalProgressionData` id; `None` is every weapon mastery.
        mastery: Option<String>,
        /// The rank, zero-based (the client shows rank + 1); above the top it is the top.
        rank: u16,
    },
    /// Sets the player's coins.
    SetCoins {
        /// The player.
        entity: u64,
        /// The coins.
        coins: u64,
    },
    /// Sets the player's azoth; above the azoth cap it is the cap.
    SetAzoth {
        /// The player.
        entity: u64,
        /// The azoth.
        azoth: u32,
    },
    /// Gives the player's account Marks of Fortune, the store currency (a negative amount takes
    /// them; a wallet never goes below 0). The player's client gets the new wallet at once.
    GiveMarks {
        /// The player.
        entity: u64,
        /// How many Marks of Fortune.
        amount: i64,
    },
    /// Sends a staff warning to the player of a character as a system chat line:
    /// [`AdminReply::Done`] when it is on the sim, [`AdminReply::NotMine`] when not.
    WarnCharacter {
        /// The character (world database).
        character: Uuid,
        /// The warning.
        text: String,
    },
    /// Gives every player of an account on the sim these staff holds (they replace the holds
    /// it had): [`AdminReply::Done`] when one was here, [`AdminReply::NotMine`] when none was.
    SetHolds {
        /// The account (global database).
        account: Uuid,
        /// The holds.
        holds: StaffHolds,
    },
    /// Takes coins and items from the player of a character, all or nothing (a staff
    /// rollback): [`AdminReply::Failed`] when it holds too few, [`AdminReply::NotMine`] when it
    /// is not on the sim.
    TakeGoods {
        /// The character (world database).
        character: Uuid,
        /// Coins, hundredths.
        coins: u64,
        /// Item ids and counts, taken from the bag.
        items: Vec<(String, u32)>,
    },
    /// Wears a new item in one paperdoll slot; the item worn there goes into the bag.
    WearItem {
        /// The player.
        entity: u64,
        /// The item: its id, or [`ITEM_INDEX_PREFIX`] and its client item index.
        item: String,
        /// The paperdoll slot id (`nw_messages::paperdoll::slot`).
        slot: u32,
        /// Its gear score, within the item's own range.
        gear_score: u32,
    },
    /// Takes the item worn in one paperdoll slot off into the bag; an empty slot stays empty.
    TakeOff {
        /// The player.
        entity: u64,
        /// The paperdoll slot id.
        slot: u32,
    },
    /// The maintenance notice, sent to the director ([`crate::subject::director_admin`]): it
    /// starts a countdown of `countdown_s` from the time it gets the notice (a new notice
    /// replaces a running countdown) and refuses every join until a cancel or its stop. Each sim
    /// follows it from the cell table: it tells its players the time left at its marks, refuses
    /// every handoff, then saves each player and closes as a stop of the servers does.
    /// [`AdminReply::Done`].
    StartMaintenance {
        /// Seconds from the notice to the close; 0 closes at once.
        countdown_s: u64,
    },
    /// Ends the director's maintenance: [`AdminReply::Done`] when one ran,
    /// [`AdminReply::NotMine`] when none did.
    CancelMaintenance,
    /// The director gives a block of a layer to another sim of the layer while the world runs:
    /// [`AdminReply::Done`]; the players in it go with it and nobody logs out.
    MoveBlock {
        /// The layer.
        layer: LayerId,
        /// The block.
        block: u16,
        /// The sim that takes it.
        to: BusId,
    },
}

/// One running event of a sim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningEvent {
    /// The event id.
    pub event: String,
    /// Unix ms of its start.
    pub started_ms: u64,
    /// Its mobs alive now.
    pub mobs_alive: u32,
    /// Its waves still to spawn.
    pub waves_left: u32,
}

/// One block a running script passed (admin studio spec section 7.5, the run log).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptLogLine {
    /// Unix ms.
    pub time_ms: u64,
    /// The script id.
    pub script: String,
    /// The node id.
    pub node: String,
    /// The node's block.
    pub block: String,
    /// The run's player, when it has one.
    pub player: Option<u64>,
    /// What happened, when more than "passed".
    pub note: String,
}

/// Sim to admin: the run log lines of one tick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptLog {
    /// The sim.
    pub sim: BusId,
    /// The lines in order.
    pub lines: Vec<ScriptLogLine>,
}

/// The answer for a [`StackTake`] that the items do not match any more.
pub const STACK_CHANGED: &str = "the items changed: load them again";

/// A part of one stack that a player holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackTake {
    /// Where the stack is.
    pub place: ItemPlace,
    /// How many to take, 1 or more.
    pub quantity: u32,
}

/// The sim's answer to an [`AdminCommand`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AdminReply {
    /// Done.
    Done,
    /// Done; the GM mobs it spawned.
    Spawned {
        /// Their entity numbers.
        entities: Vec<u64>,
    },
    /// The target is not on this sim (it left, or moved to another sim).
    NotMine,
    /// The sim refused the command.
    Failed {
        /// Why, for the page and the audit log.
        reason: String,
    },
    /// The events running on the sim.
    Events {
        /// The events.
        running: Vec<RunningEvent>,
    },
    /// What the player of an [`AdminAction::ListItems`] wears and carries.
    Items {
        /// The stacks.
        items: Vec<CarriedItem>,
    },
    /// The answer lines of an [`AdminAction::ChatLine`].
    Lines {
        /// The lines.
        lines: Vec<String>,
    },
    /// Where the player of an [`AdminAction::ChatLine`] is that wants to go to it.
    Place {
        /// Where it stands.
        at: Point,
        /// Its layer; `None` on a sim that all layers share.
        layer: Option<LayerId>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{ItemState, decode, encode};

    #[test]
    fn a_clock_time_is_a_time_of_the_day() {
        assert_eq!(
            ClockTime::new(23, 59),
            Some(ClockTime {
                hour: 23,
                minute: 59
            })
        );
        assert_eq!(ClockTime::new(HOURS_PER_DAY, 0), None);
        assert_eq!(ClockTime::new(0, MINUTES_PER_HOUR), None);
        assert!(
            !ClockTime {
                hour: 25,
                minute: 0
            }
            .in_day()
        );
    }

    #[test]
    fn commands_and_replies_round_trip() {
        let command = AdminCommand {
            request: Uuid::from_u128(1),
            actor: Some(Uuid::from_u128(2)),
            action: AdminAction::TeleportPlayer {
                entity: 7,
                to: Point {
                    x: 1.0,
                    y: 2.0,
                    z: 3.0,
                },
                layer: Some(LayerId::FIRST),
            },
        };
        assert_eq!(
            decode::<AdminCommand>(&encode(&command).unwrap()).unwrap(),
            command
        );
        for action in [
            AdminAction::GiveExperience {
                entity: 7,
                amount: 500,
            },
            AdminAction::SetLevel {
                entity: 7,
                level: 59,
            },
            AdminAction::GiveMasteryExperience {
                entity: 7,
                mastery: "GreatSwordAbilityTable".to_owned(),
                amount: 20,
            },
            AdminAction::SetMasteryRank {
                entity: 7,
                mastery: None,
                rank: 19,
            },
            AdminAction::SetCoins {
                entity: 7,
                coins: 1_000_000,
            },
            AdminAction::SetAzoth {
                entity: 7,
                azoth: 2_500,
            },
            AdminAction::ResetQuest {
                entity: 7,
                objective: "12A_MSQ_20_CollectCrown".to_owned(),
            },
            AdminAction::WarnCharacter {
                character: Uuid::from_u128(3),
                text: "stop spamming".to_owned(),
            },
            AdminAction::SetHolds {
                account: Uuid::from_u128(4),
                holds: StaffHolds {
                    chat_muted_until_ms: Some(1_800_000_000_000),
                    jailed_until_ms: None,
                },
            },
            AdminAction::TakeGoods {
                character: Uuid::from_u128(3),
                coins: 1_000,
                items: vec![("OreT1".to_owned(), 4)],
            },
            AdminAction::StartMaintenance { countdown_s: 300 },
            AdminAction::TimeOfDay { set: None },
            AdminAction::TimeOfDay {
                set: ClockTime::new(22, 0),
            },
            AdminAction::Unlock {
                entity: 7,
                id: "16_Side_01_Glyphs".to_owned(),
            },
            AdminAction::CancelMaintenance,
            AdminAction::ListItems { entity: 7 },
            AdminAction::TakeItem {
                entity: 7,
                item: "OreT1".to_owned(),
                stack: Some(StackTake {
                    place: ItemPlace::Worn(24),
                    quantity: 1,
                }),
            },
            AdminAction::MoveBlock {
                layer: LayerId::FIRST,
                block: 4,
                to: BusId::try_from("sim-2".to_owned()).expect("id"),
            },
        ] {
            let command = AdminCommand {
                action,
                ..command.clone()
            };
            assert_eq!(
                decode::<AdminCommand>(&encode(&command).unwrap()).unwrap(),
                command
            );
        }
        for reply in [
            AdminReply::Done,
            AdminReply::Spawned {
                entities: vec![1, 2],
            },
            AdminReply::Events {
                running: vec![RunningEvent {
                    event: "town_invasion".to_owned(),
                    started_ms: 5,
                    mobs_alive: 3,
                    waves_left: 1,
                }],
            },
            AdminReply::NotMine,
            AdminReply::Failed {
                reason: "off the level".to_owned(),
            },
            AdminReply::Items {
                items: vec![CarriedItem {
                    item_id: "OreT1".to_owned(),
                    quantity: 4,
                    place: ItemPlace::Bag(2),
                    state: ItemState::default(),
                }],
            },
        ] {
            assert_eq!(
                decode::<AdminReply>(&encode(&reply).unwrap()).unwrap(),
                reply
            );
        }
    }
}
