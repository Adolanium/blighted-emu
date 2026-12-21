// SPDX-License-Identifier: AGPL-3.0-or-later
//! Duels (game mode study 2026-11-11: two duels of retail `duel_capture`; duel study
//! 2026-12-12: the duels of `Hive bow and spear in duels`, `20260927-223955-324` and the other
//! players' duels of `retail-2026-11-19-towns-duels`). A duel is a small game mode. It starts
//! when the invited player accepts a `Duel` invite ([`super::invites`]).
//!
//! Observed, with the times of the first retail duel (seconds from the capture's start):
//!
//! - 67.299: the server spawns the game mode entity (a card of the duel mode's slice and the
//!   game mode state 2343 on component 2): script state 1, both players as participants with
//!   status 3 and teams 0 and 1, and a timer that ends 6 s later. Each player's participant
//!   state (3312) names the mode, with the join flags and its team.
//! - 73.315: script state 3 and a new timer 90 s later; each player's participant flags change
//!   and its temporary affiliation (3563) names its own team (kind 1) and the other (kind 4).
//!   From here the two can hurt each other; in the countdown before, they cannot, whatever
//!   their open-world flags (Inferred: no hit between the two in either countdown).
//! - each hit between the two: the timer again, 90 s after the hit.
//! - 83.896: one player's health reaches 0. It goes down (the incapacitated state), it does
//!   not die. Script state 0, its status 11, the value `WinningTeamIdx` (CRC `428ad202`) set to
//!   the other player's team, the timer again; each player's affiliation is empty again and its
//!   participant flags change. The value is the winner's team in 4 of 4 retail ends (2 losers of
//!   team 1, 2 of team 0); the duel HUD (`duelhud.luac`) shows the victory to the players of
//!   that team and the defeat to the others.
//! - 86.931: the loser's status is 3 again; it stands up with its whole health.
//! - 91.966: each player's participant state names no mode; the game mode entity goes.
//!
//! Group duels: a player in a group may invite a player of another group to a group duel
//! (`genericinvitecommon.luac`: the invite's forward type `eForwardType_Group`). Observed
//! (`retail-2026-11-19-towns-duels`): 2 of 19 duels of other players had two players on each
//! team, each with its team in its participant state and the same affiliations as a lone
//! duelist. The client's begin text names up to five players on a side (`ui_duel_begin_message_5`).
//! Inferred: the teams are the inviter's and the invited player's group mates on this sim that
//! may take part and stand within the invite's distance of their leader (any count on a side
//! up to a group's five); a duelist that goes down is out (status 11 at once) and a team whose
//! every duelist is out loses.
//!
//! The duel's script is in the client (`DuelState`, a `SlayerScriptTemplate`; sweep functions
//! `FUN_1471fa650` to `FUN_1471fd5b0`; its HUD is `duelhud.luac`). Observed in that code:
//!
//! - its states (`FUN_1471fb100`) by the CRC-32 the HUD names them with: `PreDuel` (the
//!   countdown), `Dueling` (the fight), `Finished`, `Interference` and `Draw`; its timers: the
//!   countdown (6 s, `0x147efb380`), the fight (90 s, `0x147f41160`), the end (3 s, `0x147efb378`:
//!   then the duelists stand up), the leave (5 s more, `0x147efb37c`), and a check every 3 s in
//!   the fight (`0xb5c09b28`, a call whose meaning is Unknown).
//! - the countdown's end (`FUN_1471fc1e0`): the fight when both teams have a player; `Draw` when
//!   neither has; else `Finished`.
//! - a hit between two duelists sets the fight's timer again; a hit between a duelist and one
//!   that is no participant in the fight is `Interference` (`FUN_1471fb7b0`, `FUN_1471fb950`,
//!   `FUN_1471fb8d0`).
//! - the fight's timer runs out: `Draw`.
//! - the forfeit event (`FUN_1471fb690`: `0xbcbc6c5e`, the HUD's `DuelRequest_Forfeit`) and an
//!   area event named `sanctuary` (`FUN_1471fb750`: the CRC-32 `4bf9648d`) put the duelist out;
//!   in the fight, a team with no player left is beaten (`FUN_1471fbf70`): `Finished`.
//! - a duelist that leaves in the fight (`FUN_1471fbaa0`): out when its team has another player
//!   and the other team a player, else `Draw`.
//! - `Finished` (`FUN_1471fcda0`) sets `WinningTeamIdx` to the team that is not beaten; `Draw`
//!   (`FUN_1471fc7a0`) and `Interference` (`FUN_1471fd320`) set none, and the HUD shows their
//!   own texts (`ui_duel_resolution_draw`, `ui_duel_resolution_interference`).
//!
//! The retail ends: 5 of 5 ends that a participant saw came from a health loss, each with
//! the winner's `WinningTeamIdx` (the 4 above and one of `opr_que_and_lost`, its loser on team 0).
//! Searched for an end with no winner: the 13 ledgers with the duel's mode CRC and the 4 with
//! its slice; the only other views are bystanders' (`retail-2026-11-19-towns-duels`: 36 duels),
//! and a bystander gets no game mode state. Two of them may be a timeout (116 s from the
//! fight's first flags to the end) and a duelist that left (its participant state names no
//! mode at the other's end); their script states are Unknown.
//!
//! The script states on the wire: Observed `PreDuel` 1, `Dueling` 3, `Finished` 0. Inferred:
//! `Interference` 2 and `Draw` 4. The client keeps the states in a hash map with a power of two
//! buckets (`FUN_14607a840`, hash `FUN_1414a1220`) and numbers them in its order; with 16
//! buckets the order of the five CRCs gives the three observed ids and these two (with 8 or 32
//! buckets it gives none of them). No retail capture holds either.
//!
//! Inferred: a duelist that stands in a sanctuary is out (the script's area event); a duelist
//! that was out already and leaves changes nothing; a duelist that leaves in the countdown is
//! out, and the countdown's end decides. Unknown: the duel area. Searched: the `Duel` rows of
//! `GameModeData` (no radius; `AllowMounts` 0) and `GenericInviteData` (only the invite's
//! 20 m), the duel slice, the en-us localization (no leave-area text), the client's lua
//! (`duelhud.luac`, `genericinvitecommon.luac`: no area or out-of-bounds warning), the client's
//! cvars (only `javelin.enable-game-mode-duels`) and the sweep (only the 3 s check above, whose
//! call `0xc88` is not resolved). Also Unknown: the meaning of the participant flag bits and of
//! the status values, the names of the timers, and the rule of the team ids (a pair of numbers
//! one apart; this server takes them from the game mode entity's slot key).

use bevy_ecs::entity::Entity;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::NS_PER_MS;
use nw_messages::game_mode_participant::{
    ActiveGameMode, GameModeParticipantState, PARTICIPANT_FLAGS_LEN,
};
use nw_messages::game_mode_state::GameModeState;
use nw_messages::items::FullList;
use nw_messages::list_delta::{ListChange, ReplicatedList};
use nw_messages::temporary_affiliation::Affiliation;
use nw_messages::wire::RAW_ID_LEN;

use super::arena_match::WINNING_TEAM;
use super::attack::Vitals;
use super::game_mode_entity::{
    FIRST_LIST_VERSION, GAME_MODE_FACET, OTHER_TEAM_KIND, PLAYING_STATUS, full, left_state,
    mode_facet, participant_of,
};
use super::{Body, Player, SimWorld};

/// The game mode name of a duel (`IfInGameMode GameModeName="Duel"` of the action lists).
pub(super) const DUEL_GAME_MODE: &str = "Duel";

/// The `GameModeId` of a duel, and the activity of its invite.
pub(super) const DUEL_MODE: &str = "Duel";
/// The client event of a duelist that forfeits (Observed: the HUD's `DuelRequest_Forfeit`
/// 3166465118, and the script's forfeit handler `FUN_1471fb690`).
pub(super) const FORFEIT_EVENT: u32 = 0xbcbc_6c5e;
/// The teams of a duel.
pub(super) const TEAMS: usize = 2;
/// The most duelists on a team: a whole group (Observed: the client's begin text names up to
/// five players).
pub(super) const MAX_TEAM_SIZE: usize = 5;
/// The slice asset of the duel's game mode entity (Observed: the card of both retail duels).
const DUEL_MODE_ASSET: [u8; RAW_ID_LEN] = [
    0x96, 0xa9, 0xa5, 0xa7, 0xc9, 0x9c, 0x5a, 0x5c, 0xb0, 0x67, 0xf8, 0xa2, 0xb8, 0x72, 0xaa, 0xd6,
];
/// The namespace of the `GdeRef`s of duel entities ("duelmode").
const DUEL_NAMESPACE: u64 = 0x6475_656c_6d6f_6465;
/// The script states of a duel: the countdown (`PreDuel`), the fight (`Dueling`), a won end
/// (`Finished`), an end by a third party (`Interference`, Inferred) and a draw (`Draw`,
/// Inferred).
const COUNTDOWN_STATE: u8 = 1;
const FIGHT_STATE: u8 = 3;
const FINISHED_STATE: u8 = 0;
const INTERFERENCE_STATE: u8 = 2;
const DRAW_STATE: u8 = 4;
/// The status of a duelist that is out, until the duel's end lets it stand up.
const LOST_STATUS: u8 = 11;
/// The keys of the duel's timers: the countdown's end and the fight's end.
const COUNTDOWN_TIMER: u32 = 0xf920_f724;
const FIGHT_TIMER: u32 = 0x47d6_e652;
/// The countdown before the fight.
const COUNTDOWN_MS: u64 = 6_000;
/// The fight ends this long after its start or its last hit.
const FIGHT_MS: u64 = 90_000;
/// The duelists that are out stand up this long after the duel's end (Observed: 3.03 s).
const STAND_UP_MS: u64 = 3_000;
/// The players leave the mode this long after the duel's end (Observed: 8.05 s).
const LEAVE_MS: u64 = 8_000;
/// The participant flags of each phase.
const JOIN_FLAGS: [u8; PARTICIPANT_FLAGS_LEN] = [0x00, 0x00, 0x17, 0x10, 0x00, 0x00];
const FIGHT_FLAGS: [u8; PARTICIPANT_FLAGS_LEN] = [0xef, 0x17, 0x17, 0x30, 0x00, 0x00];
const ENDED_FLAGS: [u8; PARTICIPANT_FLAGS_LEN] = [0xec, 0x17, 0x17, 0x70, 0x00, 0x00];
/// The kind of the own team's temporary affiliation in a duel (Observed: 1).
const OWN_TEAM_KIND: u32 = 1;
/// The versions of its players' participant lists each duel takes: its join and its leave.
const LIST_VERSIONS: u64 = 2;
/// The phase of a duel's mode in the participant state: none (Observed: 0).
const NO_PHASE: u64 = 0;
/// The version of a list change after the first one in one state (retail: 0).
const LATER_CHANGE_VERSION: u64 = 0;

/// Where a duel is; its times are server ms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// The countdown: the fight starts at this sim ms.
    Countdown { fight_ms: u64 },
    /// The fight: it ends at this sim ms without a hit.
    Fight { ends_ms: u64 },
    /// The duel ended at `ended_ms`; `risen` once its duelists that were out stood up.
    Ended { ended_ms: u64, risen: bool },
}

/// How a duel ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// The team of this index won.
    Won(usize),
    /// The fight's timer ran out, no team had a player at the countdown's end, or a lone
    /// duelist left its fight.
    Draw,
    /// A player that is no duelist of the fight hit one of its duelists, or one of them hit it.
    Interference,
}

impl Outcome {
    /// The script state of the end.
    const fn script_state(self) -> u8 {
        match self {
            Self::Won(_) => FINISHED_STATE,
            Self::Draw => DRAW_STATE,
            Self::Interference => INTERFERENCE_STATE,
        }
    }

    /// The winning team, if one won.
    const fn winner(self) -> Option<usize> {
        match self {
            Self::Won(team) => Some(team),
            Self::Draw | Self::Interference => None,
        }
    }
}

/// One player of a duel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Duelist {
    number: u64,
    entity: Entity,
    /// Its team index.
    team: usize,
    /// It went down, forfeited, stood in a sanctuary or left.
    out: bool,
    /// It left the sim.
    left: bool,
}

/// One duel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Duel {
    /// The slot key of its game mode entity.
    entity: u64,
    /// Its players in participant order: the first team, then the second.
    duelists: Vec<Duelist>,
    phase: Phase,
    /// The version of the newest list change of its game mode state.
    version: u64,
    /// The version of its players' participant lists.
    list_version: u64,
}

/// The duels of this sim.
#[derive(Debug, Default)]
pub(super) struct Duels {
    running: Vec<Duel>,
    /// The duels started so far: each takes [`LIST_VERSIONS`] versions of its players'
    /// participant lists.
    started: u64,
}

impl Duels {
    /// Whether players `first` and `second` fight each other in a duel: both are in its fight,
    /// on two teams, and neither is out.
    pub(super) fn fighting(&self, first: u64, second: u64) -> bool {
        self.running.iter().any(|duel| duel.fights(first, second))
    }

    /// Whether players `first` and `second` wait in the countdown of one duel (module doc).
    pub(super) fn counting_down(&self, first: u64, second: u64) -> bool {
        self.running.iter().any(|duel| {
            matches!(duel.phase, Phase::Countdown { .. })
                && duel.index_of(first).is_some()
                && duel.index_of(second).is_some()
        })
    }

    /// Whether player `number` is in a duel it did not leave.
    pub(super) fn dueling(&self, number: u64) -> bool {
        self.running
            .iter()
            .any(|duel| duel.duelist(number).is_some_and(|duelist| !duelist.left))
    }
}

impl Duel {
    fn index_of(&self, number: u64) -> Option<usize> {
        self.duelists
            .iter()
            .position(|duelist| duelist.number == number)
    }

    fn duelist(&self, number: u64) -> Option<&Duelist> {
        self.duelists
            .iter()
            .find(|duelist| duelist.number == number)
    }

    /// Whether players `first` and `second` fight each other here: both are in its fight, on
    /// two teams, and neither is out.
    fn fights(&self, first: u64, second: u64) -> bool {
        let fighter = |number| self.duelist(number).filter(|duelist| !duelist.out);
        matches!(self.phase, Phase::Fight { .. })
            && fighter(first)
                .zip(fighter(second))
                .is_some_and(|(first, second)| first.team != second.team)
    }

    /// The duelists of team `team` that are not out.
    fn standing(&self, team: usize) -> usize {
        self.duelists
            .iter()
            .filter(|duelist| duelist.team == team && !duelist.out)
            .count()
    }

    /// The team that lost because its every duelist is out, if one did.
    fn beaten_team(&self) -> Option<usize> {
        (0..TEAMS).find(|team| self.standing(*team) == 0)
    }

    /// Whether the duel is in its fight and exactly one of players `first` and `second` is
    /// one of its duelists: a hit between them is an interference.
    fn interfered(&self, first: u64, second: u64) -> bool {
        matches!(self.phase, Phase::Fight { .. })
            && self.duelist(first).is_some() != self.duelist(second).is_some()
    }
}

/// The team index of the other team of a duel.
const fn other_team(team: usize) -> usize {
    TEAMS - 1 - team
}

/// A participant index or a team index of a duel as a list change and a value write it.
fn wire_index(index: usize) -> u32 {
    // A duel has at most TEAMS * MAX_TEAM_SIZE participants.
    u32::try_from(index).unwrap_or(u32::MAX)
}

/// A team index of a duel as the team list and the participant state write it.
fn wire_team(team: usize) -> u8 {
    // A team index is below TEAMS.
    u8::try_from(team).unwrap_or(u8::MAX)
}

/// The status changes `changes` (participant index, status) at `version`: the first carries
/// it, the others [`LATER_CHANGE_VERSION`] (retail).
fn status_changes(changes: &[(usize, u8)], version: u64) -> Option<ReplicatedList<u8>> {
    (!changes.is_empty()).then(|| {
        ReplicatedList::Changes(
            changes
                .iter()
                .enumerate()
                .map(|(order, (index, status))| ListChange {
                    index: wire_index(*index),
                    version: if order == 0 {
                        version
                    } else {
                        LATER_CHANGE_VERSION
                    },
                    value: *status,
                })
                .collect(),
        )
    })
}

/// The team id of team `team` of the duel whose game mode entity has slot key `entity`.
fn team_id(entity: u64, team: usize) -> u32 {
    // The low bits of a slot key and a team index of 0 or 1.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the low bits name the team"
    )]
    let id = (entity as u32)
        .wrapping_mul(TEAMS as u32)
        .wrapping_add(team as u32);
    id
}

impl SimWorld {
    /// Starts the duel of the players of `teams` (the inviter's team first); `false` when a
    /// team is empty or too big, or one of its players is not here, is dead or duels already.
    /// A duel's times are server times.
    pub(super) fn start_duel(&mut self, teams: [Vec<Entity>; TEAMS]) -> bool {
        if teams
            .iter()
            .any(|team| team.is_empty() || team.len() > MAX_TEAM_SIZE)
        {
            return false;
        }
        let facts = |world: &Self, entity: Entity| {
            let player = world.world.get::<Player>(entity)?;
            let vitals = world.world.get::<Vitals>(entity)?;
            let at = world.world.get::<Body>(entity)?.motion.position();
            (!vitals.fallen() && !world.duels.dueling(player.number)).then_some((
                player.number,
                *player.character.as_bytes(),
                at,
            ))
        };
        let mut players = Vec::new();
        for (team, entities) in teams.iter().enumerate() {
            for entity in entities {
                let Some(fact) = facts(self, *entity) else {
                    return false;
                };
                if players
                    .iter()
                    .any(|(_, _, (number, _, _))| *number == fact.0)
                {
                    return false;
                }
                players.push((team, *entity, fact));
            }
        }
        let server_ms = self.server_ms;
        let mode = lowercase_crc32(DUEL_MODE);
        let team_indexes = players
            .iter()
            .map(|(team, _, _)| wire_team(*team))
            .collect();
        let state = GameModeState {
            script_state: Some(COUNTDOWN_STATE),
            spawned: Some(full(FIRST_LIST_VERSION, Vec::new())),
            mode: Some(mode),
            map: Some(mode),
            participants: Some(ReplicatedList::Full(full(
                FIRST_LIST_VERSION,
                players
                    .iter()
                    .map(|(_, _, (number, _, _))| participant_of(*number))
                    .collect(),
            ))),
            statuses: Some(ReplicatedList::Full(full(
                FIRST_LIST_VERSION,
                vec![PLAYING_STATUS; players.len()],
            ))),
            teams: Some(ReplicatedList::Full(full(FIRST_LIST_VERSION, team_indexes))),
            characters: Some(ReplicatedList::Full(full(
                FIRST_LIST_VERSION,
                players
                    .iter()
                    .map(|(_, _, (_, character, _))| *character)
                    .collect(),
            ))),
            raids: Some(ReplicatedList::Full(full(FIRST_LIST_VERSION, Vec::new()))),
            values: Some(full(FIRST_LIST_VERSION, Vec::new())),
            timers: Some(full(
                FIRST_LIST_VERSION,
                vec![(COUNTDOWN_TIMER, server_ms.saturating_add(COUNTDOWN_MS))],
            )),
            no_affliction: true,
            linked_mode: Some(0),
            ..GameModeState::default()
        };
        let count = f32::from(u16::try_from(players.len()).unwrap_or(u16::MAX));
        let sum = players.iter().fold((0.0, 0.0, 0.0), |sum, (_, _, fact)| {
            (sum.0 + fact.2.x, sum.1 + fact.2.y, sum.2 + fact.2.z)
        });
        let middle = nw_sim_core::Position {
            x: sum.0 / count,
            y: sum.1 / count,
            z: sum.2 / count,
        };
        let (entity, gde_ref) =
            self.place_game_mode_entity(DUEL_NAMESPACE, Some(DUEL_MODE_ASSET), middle, state);
        self.duels.started += 1;
        let list_version = self.duels.started.saturating_mul(LIST_VERSIONS);
        let mode_facet = mode_facet(&gde_ref);
        let joined = ActiveGameMode {
            raw_id: gde_ref,
            facet: mode_facet,
            second: mode_facet.wrapping_add(GAME_MODE_FACET),
            mode,
            map: mode,
            joined_ns: server_ms.saturating_mul(NS_PER_MS),
            phase: NO_PHASE,
        };
        for (team, entity, _) in &players {
            self.put_participant_state(
                *entity,
                GameModeParticipantState {
                    active: Some(full(list_version, vec![joined])),
                    flags: Some(JOIN_FLAGS),
                    last_team: Some(wire_team(*team)),
                    ..GameModeParticipantState::default()
                },
            );
        }
        let duelists: Vec<Duelist> = players
            .iter()
            .map(|(team, entity, (number, _, _))| Duelist {
                number: *number,
                entity: *entity,
                team: *team,
                out: false,
                left: false,
            })
            .collect();
        let numbers: Vec<u64> = duelists.iter().map(|duelist| duelist.number).collect();
        self.duels.running.push(Duel {
            entity,
            duelists,
            phase: Phase::Countdown {
                fight_ms: server_ms.saturating_add(COUNTDOWN_MS),
            },
            version: FIRST_LIST_VERSION,
            list_version,
        });
        tracing::info!(?numbers, "duel started");
        true
    }

    /// Sends the change `change` of the game mode state of the duel at `index`.
    fn change_duel_state(&mut self, index: usize, change: GameModeState) {
        let entity = self.duels.running[index].entity;
        self.change_game_mode_state(entity, change);
    }

    /// The fight timer of the duel at `index` from now, as a full list with a new version.
    fn fight_timer(&mut self, index: usize) -> FullList<(u32, u64)> {
        let duel = &mut self.duels.running[index];
        duel.version += 1;
        full(
            duel.version,
            vec![(FIGHT_TIMER, self.server_ms.saturating_add(FIGHT_MS))],
        )
    }

    /// A hit of player `attacker` on player `target` landed: a fight that only one of them
    /// duels in ends as an interference; else the fight of their duel goes on [`FIGHT_MS`]
    /// more, a target that went down is out, and the duel ends when its team is.
    pub(super) fn duel_hit(&mut self, attacker: u64, target: u64) {
        let now_ms = self.server_ms;
        for index in 0..self.duels.running.len() {
            if self.duels.running[index].interfered(attacker, target) {
                self.end_duel(index, Outcome::Interference, now_ms);
            }
        }
        let Some(index) = self
            .duels
            .running
            .iter()
            .position(|duel| duel.fights(attacker, target))
        else {
            return;
        };
        let downed = self.duels.running[index].index_of(target).filter(|at| {
            let entity = self.duels.running[index].duelists[*at].entity;
            self.world.get::<Vitals>(entity).is_some_and(Vitals::fallen)
        });
        if let Some(at) = downed {
            self.duels.running[index].duelists[at].out = true;
        }
        if let Some(beaten) = self.duels.running[index].beaten_team() {
            self.end_duel(index, Outcome::Won(other_team(beaten)), now_ms);
            return;
        }
        self.duels.running[index].phase = Phase::Fight {
            ends_ms: now_ms.saturating_add(FIGHT_MS),
        };
        let timers = self.fight_timer(index);
        let version = self.duels.running[index].version;
        self.change_duel_state(
            index,
            GameModeState {
                statuses: downed.and_then(|at| status_changes(&[(at, LOST_STATUS)], version)),
                timers: Some(timers),
                ..GameModeState::default()
            },
        );
    }

    /// Player `number` forfeits its duel (the client event [`FORFEIT_EVENT`]): in the countdown
    /// or the fight it is out ([`SimWorld::put_duelist_out`]).
    pub(super) fn forfeit_duel(&mut self, number: u64) {
        let Some((index, at)) = self
            .duels
            .running
            .iter()
            .enumerate()
            .find_map(|(index, duel)| {
                let at = duel.index_of(number)?;
                (!matches!(duel.phase, Phase::Ended { .. }) && !duel.duelists[at].out)
                    .then_some((index, at))
            })
        else {
            return;
        };
        tracing::info!(player = number, "duel forfeited");
        self.put_duelist_out(index, at);
    }

    /// The duelist at `at` of the duel at `index` is out: in the fight its team loses once its
    /// every duelist is; in the countdown the countdown's end decides.
    fn put_duelist_out(&mut self, index: usize, at: usize) {
        let now_ms = self.server_ms;
        self.duels.running[index].duelists[at].out = true;
        if matches!(self.duels.running[index].phase, Phase::Fight { .. })
            && let Some(beaten) = self.duels.running[index].beaten_team()
        {
            self.end_duel(index, Outcome::Won(other_team(beaten)), now_ms);
            return;
        }
        let duel = &mut self.duels.running[index];
        duel.version += 1;
        let version = duel.version;
        self.change_duel_state(
            index,
            GameModeState {
                statuses: status_changes(&[(at, LOST_STATUS)], version),
                ..GameModeState::default()
            },
        );
    }

    /// Ends the duel at `index` at `now_ms` with `outcome`: the script state of the outcome, each
    /// duelist that is out gets the lost status, a won duel names the winning team.
    fn end_duel(&mut self, index: usize, outcome: Outcome, now_ms: u64) {
        let timers = self.fight_timer(index);
        let duel = &mut self.duels.running[index];
        duel.phase = Phase::Ended {
            ended_ms: now_ms,
            risen: false,
        };
        let version = duel.version;
        let out: Vec<(usize, u8)> = duel
            .duelists
            .iter()
            .enumerate()
            .filter(|(_, duelist)| duelist.out)
            .map(|(at, _)| (at, LOST_STATUS))
            .collect();
        let entities: Vec<Entity> = duel.duelists.iter().map(|duelist| duelist.entity).collect();
        let list_version = duel.list_version;
        self.change_duel_state(
            index,
            GameModeState {
                script_state: Some(outcome.script_state()),
                statuses: status_changes(&out, version),
                values: outcome
                    .winner()
                    .map(|team| full(version, vec![(WINNING_TEAM, u64::from(wire_index(team)))])),
                timers: Some(timers),
                ..GameModeState::default()
            },
        );
        for entity in entities {
            self.put_affiliations(entity, list_version.saturating_add(1), Vec::new());
            self.put_participant_state(
                entity,
                GameModeParticipantState {
                    flags: Some(ENDED_FLAGS),
                    ..GameModeParticipantState::default()
                },
            );
        }
        tracing::info!(?outcome, "duel ended");
    }

    /// Runs the duels: a duelist that left or stands in a sanctuary is out
    /// ([`SimWorld::duelists_gone`]), a countdown that ended starts its fight or ends the duel,
    /// a fight whose timer ran out ends in a draw, the duelists that were out stand up, and the
    /// players leave an ended duel. A duel whose every player left goes at once.
    pub(super) fn tick_duels(&mut self) {
        let now_ms = self.server_ms;
        let mut index = 0;
        while index < self.duels.running.len() {
            self.duelists_gone(index);
            let duel = self.duels.running[index].clone();
            match duel.phase {
                _ if duel.duelists.iter().all(|duelist| duelist.left) => {
                    self.leave_duel(index);
                    continue;
                }
                Phase::Countdown { fight_ms } if now_ms >= fight_ms => {
                    self.end_countdown(index, now_ms)
                }
                Phase::Fight { ends_ms } if now_ms >= ends_ms => {
                    self.end_duel(index, Outcome::Draw, now_ms)
                }
                Phase::Ended { ended_ms, risen } => {
                    if !risen && now_ms >= ended_ms.saturating_add(STAND_UP_MS) {
                        self.stand_duelists_up(index);
                    }
                    if now_ms >= ended_ms.saturating_add(LEAVE_MS) {
                        self.leave_duel(index);
                        continue;
                    }
                }
                Phase::Countdown { .. } | Phase::Fight { .. } => {}
            }
            index += 1;
        }
    }

    /// The duelists of the duel at `index` that left the sim or stand in a sanctuary. In its
    /// countdown or its fight, one that stands in a sanctuary is out; one that left is out when
    /// it was not and the duel is in its countdown, or in its fight with another duelist of its
    /// team and one of the other team standing; a lone duelist that leaves the fight ends it in
    /// a draw. After the end a duelist that leaves only leaves.
    fn duelists_gone(&mut self, index: usize) {
        let now_ms = self.server_ms;
        for at in 0..self.duels.running[index].duelists.len() {
            let duelist = self.duels.running[index].duelists[at];
            if duelist.left {
                continue;
            }
            let ended = matches!(self.duels.running[index].phase, Phase::Ended { .. });
            let player = self
                .world
                .get::<Player>(duelist.entity)
                .filter(|player| player.number == duelist.number && player.left_ms.is_none());
            let Some(player) = player else {
                self.duels.running[index].duelists[at].left = true;
                let duel = &self.duels.running[index];
                let lone = matches!(duel.phase, Phase::Fight { .. })
                    && !duelist.out
                    && (duel.standing(duelist.team) <= 1
                        || duel.standing(other_team(duelist.team)) == 0);
                if lone {
                    self.end_duel(index, Outcome::Draw, now_ms);
                } else if !ended && !duelist.out {
                    self.put_duelist_out(index, at);
                }
                continue;
            };
            if !ended && !duelist.out && player.pvp_wait.in_sanctuary() {
                tracing::info!(player = duelist.number, "duelist in a sanctuary");
                self.put_duelist_out(index, at);
            }
        }
    }

    /// The countdown of the duel at `index` ended at `now_ms`: the fight starts when both teams
    /// have a duelist that is not out; else the duel ends, a draw when neither has one.
    fn end_countdown(&mut self, index: usize, now_ms: u64) {
        let duel = &self.duels.running[index];
        let beaten: Vec<usize> = (0..TEAMS)
            .filter(|team| duel.standing(*team) == 0)
            .collect();
        match beaten.as_slice() {
            [] => self.start_fight(index, now_ms),
            [team] => self.end_duel(index, Outcome::Won(other_team(*team)), now_ms),
            _ => self.end_duel(index, Outcome::Draw, now_ms),
        }
    }

    /// The fight of the duel at `index` starts at `now_ms`.
    fn start_fight(&mut self, index: usize, now_ms: u64) {
        self.duels.running[index].phase = Phase::Fight {
            ends_ms: now_ms.saturating_add(FIGHT_MS),
        };
        let timers = self.fight_timer(index);
        self.change_duel_state(
            index,
            GameModeState {
                script_state: Some(FIGHT_STATE),
                timers: Some(timers),
                ..GameModeState::default()
            },
        );
        let duel = self.duels.running[index].clone();
        for duelist in duel.duelists {
            self.put_participant_state(
                duelist.entity,
                GameModeParticipantState {
                    flags: Some(FIGHT_FLAGS),
                    ..GameModeParticipantState::default()
                },
            );
            self.put_affiliations(
                duelist.entity,
                duel.list_version,
                vec![
                    Affiliation {
                        id: team_id(duel.entity, duelist.team),
                        kind: OWN_TEAM_KIND,
                    },
                    Affiliation {
                        id: team_id(duel.entity, other_team(duelist.team)),
                        kind: OTHER_TEAM_KIND,
                    },
                ],
            );
        }
    }

    /// The duelists of the ended duel at `index` that were out stand up: one that went down
    /// with its whole health, and the status of each is the playing one again.
    fn stand_duelists_up(&mut self, index: usize) {
        let duel = &mut self.duels.running[index];
        if let Phase::Ended { risen, .. } = &mut duel.phase {
            *risen = true;
        }
        duel.version += 1;
        let version = duel.version;
        let out: Vec<(usize, Duelist)> = duel
            .duelists
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, duelist)| duelist.out)
            .collect();
        for (_, duelist) in &out {
            if let Some(mut vitals) = self.world.get_mut::<Vitals>(duelist.entity)
                && vitals.downed()
            {
                vitals.health.refill();
                vitals.rise();
                self.mobs.forget(duelist.number);
            }
        }
        let changes: Vec<(usize, u8)> = out.iter().map(|(at, _)| (*at, PLAYING_STATUS)).collect();
        if let Some(statuses) = status_changes(&changes, version) {
            self.change_duel_state(
                index,
                GameModeState {
                    statuses: Some(statuses),
                    ..GameModeState::default()
                },
            );
        }
    }

    /// The players of the duel at `index` leave it: their participant states name no mode, a
    /// duelist that still lies down stands up, and the game mode entity goes.
    fn leave_duel(&mut self, index: usize) {
        let duel = self.duels.running.remove(index);
        self.stations.remove_camp(duel.entity);
        for duelist in duel.duelists {
            if let Some(mut vitals) = self.world.get_mut::<Vitals>(duelist.entity)
                && vitals.downed()
            {
                vitals.health.refill();
                vitals.rise();
            }
            self.put_participant_state(
                duelist.entity,
                left_state(duel.list_version.saturating_add(1)),
            );
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use nw_messages::{FacetHeader, GameModeClientMsg, MemberState};

    use super::*;
    use crate::trading_post::{Settlement, Settlements};
    use crate::world::tests::{MANY, connection, join, settings, world_with_spawns_in};

    /// The players of the test duels, in a row two metres apart.
    const FIRST: u64 = 1;
    const SECOND: u64 = 2;
    const THIRD: u64 = 3;
    const FOURTH: u64 = 4;
    const SPACING_M: f32 = 2.0;
    /// The players of the team size test: a whole group and two more.
    const MANY_PLAYERS: u64 = 7;
    /// The header of the test client events.
    const HEADER: FacetHeader = FacetHeader {
        target: 0,
        entity: 0,
    };

    /// A world with the players `numbers` in a row.
    fn world_of(numbers: &[u64]) -> SimWorld {
        let cap = u32::try_from(numbers.len()).expect("a few players");
        let mut world = world_with_spawns_in(settings(MANY, cap), Vec::new());
        for (place, number) in numbers.iter().enumerate() {
            let x = f32::from(u16::try_from(place).expect("a few players")) * SPACING_M;
            join(&mut world, *number, x);
        }
        world
    }

    fn entity(world: &mut SimWorld, number: u64) -> Entity {
        world.player_by_number(number).expect("player")
    }

    /// Starts the duel of the teams of player numbers `teams` and runs its countdown out.
    fn fighting(world: &mut SimWorld, teams: [&[u64]; TEAMS]) {
        let teams = teams.map(|team| {
            team.iter()
                .map(|number| entity(world, *number))
                .collect::<Vec<_>>()
        });
        assert!(world.start_duel(teams));
        world.server_ms += COUNTDOWN_MS;
        world.tick_duels();
    }

    /// The game mode state of the first duel as a later viewer gets it.
    fn duel_state(world: &SimWorld) -> GameModeState {
        let entity = world.duels.running[0].entity;
        world
            .stations
            .members(entity)
            .expect("the game mode entity")
            .iter()
            .find_map(|member| match &member.state {
                MemberState::GameMode(state) => Some((**state).clone()),
                _ => None,
            })
            .expect("the game mode state")
    }

    /// The `WinningTeamIdx` of the first duel, if it is set.
    pub(in crate::world) fn winner(world: &SimWorld) -> Option<u64> {
        duel_state(world).values.and_then(|values| {
            values
                .elements
                .iter()
                .find(|(key, _)| *key == WINNING_TEAM)
                .map(|(_, team)| *team)
        })
    }

    /// The statuses of the first duel's participants, in participant order.
    pub(in crate::world) fn statuses(world: &SimWorld) -> Vec<u8> {
        match duel_state(world).statuses {
            Some(ReplicatedList::Full(list)) => list.elements,
            other => panic!("statuses {other:?}"),
        }
    }

    #[test]
    fn the_keys_are_the_crcs_of_their_names() {
        assert_eq!(lowercase_crc32(DUEL_MODE), 0x9bb4_a762);
        assert_eq!(WINNING_TEAM, lowercase_crc32("WinningTeamIdx"));
    }

    /// The HUD's forfeit (1980 `DuelRequest_Forfeit`) in the fight: the forfeiting player's
    /// team loses, so `WinningTeamIdx` names the other, and the duel ends.
    #[test]
    fn a_forfeit_in_the_fight_ends_the_duel_and_the_other_team_wins() {
        let mut world = world_of(&[FIRST, SECOND]);
        fighting(&mut world, [&[FIRST], &[SECOND]]);
        assert!(world.duels.fighting(FIRST, SECOND));
        world.game_mode_call(
            &connection(FIRST),
            GameModeClientMsg::ReceivedClientEvent {
                header: HEADER,
                event: FORFEIT_EVENT,
            },
        );
        assert!(!world.duels.fighting(FIRST, SECOND), "the duel ended");
        assert_eq!(duel_state(&world).script_state, Some(FINISHED_STATE));
        assert_eq!(winner(&world), Some(1), "the second player's team");
        assert_eq!(statuses(&world), [LOST_STATUS, PLAYING_STATUS]);
        world.server_ms += STAND_UP_MS;
        world.tick_duels();
        assert_eq!(statuses(&world), [PLAYING_STATUS; 2], "it stands again");
        world.server_ms += LEAVE_MS - STAND_UP_MS;
        world.tick_duels();
        assert!(!world.duels.dueling(FIRST) && !world.duels.dueling(SECOND));
    }

    /// The HUD's `DuelRequest_Forfeit` (3166465118) is the event the script's forfeit handler
    /// takes (`FUN_1471fb690`).
    #[test]
    fn the_forfeit_event_is_the_huds() {
        const HUD_FORFEIT: u32 = 3_166_465_118;
        assert_eq!(FORFEIT_EVENT, HUD_FORFEIT);
    }

    /// Starts the duel of the lone players `first` and `second`.
    fn counting_down(world: &mut SimWorld, first: u64, second: u64) {
        let teams = [vec![entity(world, first)], vec![entity(world, second)]];
        assert!(world.start_duel(teams));
    }

    /// A forfeit in the countdown puts the player out; the countdown's end then ends the duel
    /// before its fight, and the first team wins when the second forfeited.
    #[test]
    fn a_forfeit_in_the_countdown_ends_the_duel_at_the_countdowns_end() {
        let mut world = world_of(&[FIRST, SECOND]);
        counting_down(&mut world, FIRST, SECOND);
        world.forfeit_duel(SECOND);
        assert_eq!(statuses(&world), [PLAYING_STATUS, LOST_STATUS]);
        assert_eq!(duel_state(&world).script_state, Some(COUNTDOWN_STATE));
        world.server_ms += COUNTDOWN_MS;
        world.tick_duels();
        assert!(!world.duels.fighting(FIRST, SECOND), "no fight starts");
        assert_eq!(duel_state(&world).script_state, Some(FINISHED_STATE));
        assert_eq!(winner(&world), Some(0));
        world.forfeit_duel(FIRST);
        assert_eq!(winner(&world), Some(0), "an ended duel takes no forfeit");
    }

    /// Both players forfeit in the countdown: no team has a player at its end, a draw.
    #[test]
    fn a_countdown_with_no_team_left_ends_in_a_draw() {
        let mut world = world_of(&[FIRST, SECOND]);
        counting_down(&mut world, FIRST, SECOND);
        world.forfeit_duel(FIRST);
        world.forfeit_duel(SECOND);
        world.server_ms += COUNTDOWN_MS;
        world.tick_duels();
        assert_eq!(duel_state(&world).script_state, Some(DRAW_STATE));
        assert_eq!(winner(&world), None);
    }

    /// A hit between a duelist and a player of no duel in the fight is an interference: the
    /// duel ends with no `WinningTeamIdx`; the players leave as after any end.
    #[test]
    fn a_third_players_hit_ends_the_duel_as_an_interference() {
        let mut world = world_of(&[FIRST, SECOND, THIRD]);
        fighting(&mut world, [&[FIRST], &[SECOND]]);
        world.duel_hit(FIRST, SECOND);
        assert!(world.duels.fighting(FIRST, SECOND), "a duel hit goes on");
        world.duel_hit(THIRD, SECOND);
        assert!(!world.duels.fighting(FIRST, SECOND), "the duel ended");
        assert_eq!(duel_state(&world).script_state, Some(INTERFERENCE_STATE));
        assert_eq!(winner(&world), None);
        world.server_ms += LEAVE_MS;
        world.tick_duels();
        assert!(!world.duels.dueling(FIRST) && !world.duels.dueling(SECOND));
    }

    /// A lone duelist that leaves the sim in the fight ends the duel in a draw.
    #[test]
    fn a_lone_duelist_that_leaves_the_fight_ends_it_in_a_draw() {
        let mut world = world_of(&[FIRST, SECOND]);
        fighting(&mut world, [&[FIRST], &[SECOND]]);
        assert!(world.leave(&connection(SECOND)).is_some(), "it leaves");
        world.tick_duels();
        assert!(!world.duels.dueling(SECOND), "it left");
        assert!(world.duels.dueling(FIRST), "the other is still in the mode");
        assert_eq!(duel_state(&world).script_state, Some(DRAW_STATE));
        assert_eq!(winner(&world), None);
    }

    /// A duelist that leaves a group duel's fight with a mate standing is out; the duel goes on.
    #[test]
    fn a_duelist_that_leaves_with_a_mate_standing_is_out() {
        let mut world = world_of(&[FIRST, SECOND, THIRD, FOURTH]);
        fighting(&mut world, [&[FIRST, THIRD], &[SECOND, FOURTH]]);
        assert!(world.leave(&connection(THIRD)).is_some(), "it leaves");
        world.tick_duels();
        assert!(!world.duels.dueling(THIRD));
        assert!(world.duels.fighting(FIRST, SECOND), "the duel goes on");
        assert_eq!(
            statuses(&world),
            [PLAYING_STATUS, LOST_STATUS, PLAYING_STATUS, PLAYING_STATUS]
        );
    }

    /// A duelist in a sanctuary is out (the script's area event `sanctuary`): the first team,
    /// whose lone duelist is the first in the participant order, loses.
    #[test]
    fn a_duelist_in_a_sanctuary_is_out() {
        const SETTLEMENT: u64 = 1;
        let mut world = world_of(&[FIRST, SECOND]);
        fighting(&mut world, [&[FIRST], &[SECOND]]);
        std::sync::Arc::make_mut(&mut world.content).settlements =
            Settlements::of(vec![Settlement {
                id: SETTLEMENT,
                x: 0.0,
                y: 0.0,
            }]);
        world.tick_pvp_flags(world.server_ms);
        world.tick_duels();
        assert_eq!(duel_state(&world).script_state, Some(FINISHED_STATE));
        assert_eq!(winner(&world), Some(1));
    }

    /// A fight whose timer runs out is a draw: the duel ends with no `WinningTeamIdx`, so no
    /// player's HUD shows a victory or a defeat, and nobody is out.
    #[test]
    fn a_timeout_ends_in_a_draw_with_no_winner() {
        let mut world = world_of(&[FIRST, SECOND]);
        fighting(&mut world, [&[FIRST], &[SECOND]]);
        world.server_ms += FIGHT_MS;
        world.tick_duels();
        assert_eq!(duel_state(&world).script_state, Some(DRAW_STATE));
        assert_eq!(winner(&world), None);
        assert_eq!(statuses(&world), [PLAYING_STATUS; 2]);
    }

    /// A group duel (retail `retail-2026-11-19-towns-duels`: two players on a side): each
    /// player is a participant with its team, only players of two teams fight, and a team loses
    /// only when its every duelist is out.
    #[test]
    fn a_group_duel_ends_when_a_whole_team_is_out() {
        let mut world = world_of(&[FIRST, SECOND, THIRD, FOURTH]);
        fighting(&mut world, [&[FIRST, THIRD], &[SECOND, FOURTH]]);
        assert_eq!(
            duel_state(&world).teams,
            Some(ReplicatedList::Full(full(
                FIRST_LIST_VERSION,
                vec![0, 0, 1, 1]
            )))
        );
        assert!(world.duels.fighting(FIRST, SECOND) && world.duels.fighting(THIRD, FOURTH));
        assert!(!world.duels.fighting(FIRST, THIRD), "one team");
        world.forfeit_duel(SECOND);
        assert!(!world.duels.fighting(FIRST, SECOND), "it is out");
        assert!(world.duels.fighting(FIRST, FOURTH), "its mate fights on");
        assert_eq!(winner(&world), None);
        assert_eq!(
            statuses(&world),
            [PLAYING_STATUS, PLAYING_STATUS, LOST_STATUS, PLAYING_STATUS]
        );
        world.forfeit_duel(FOURTH);
        assert_eq!(winner(&world), Some(0));
        assert_eq!(duel_state(&world).script_state, Some(FINISHED_STATE));
    }

    #[test]
    fn a_duel_needs_two_teams_of_up_to_a_group() {
        let numbers: Vec<u64> = (1..=MANY_PLAYERS).collect();
        let mut world = world_of(&numbers);
        let entities: Vec<Entity> = numbers
            .iter()
            .map(|number| entity(&mut world, *number))
            .collect();
        let (whole_group, rest) = entities.split_at(MAX_TEAM_SIZE);
        assert!(
            !world.start_duel([Vec::new(), vec![entities[0]]]),
            "an empty team"
        );
        let too_many: Vec<Entity> = entities[..=MAX_TEAM_SIZE].to_vec();
        assert!(
            !world.start_duel([too_many, rest[rest.len() - 1..].to_vec()]),
            "more than a group on a team"
        );
        assert!(
            !world.start_duel([vec![entities[0]], vec![entities[0]]]),
            "one player on both teams"
        );
        assert!(world.start_duel([whole_group.to_vec(), rest.to_vec()]));
    }
}
