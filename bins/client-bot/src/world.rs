// SPDX-License-Identifier: AGPL-3.0-or-later
//! What one light bot reads from the server's messages, as the client reads them (plan hard rule
//! 3): its own entity (`ClientAddEntryMsg`), its own states (place, state number, throttle flag:
//! `nw_rep_client::own_state`), its own life (its vitals), the level and phasing messages it
//! answers, the entities in view with their last place, the answers to its interactions, the
//! invites to it (its own groups and generic invite states), the system chat lines it gets
//! (the answers to its game master lines), what its build step reads: its bag, the unspent
//! and spent points of its weapon pools, its ability tables and its unspent attribute points,
//! and what its dungeon run reads: its group, its arena state, the arena answers and the end
//! of a run (a game mode state in view sets `endTimeSeconds`).
//! Everything is read with `nw-messages`; nothing is computed by a server rule.

use std::collections::{BTreeMap, BTreeSet};

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::GuideObject;
use nw_messages::achievements::AchievementBits;
use nw_messages::alc::AlcPosture;
use nw_messages::arena::{
    ArenaServerMsg, PLAYER_ARENA_COMPONENT, PLAYER_ARENA_TYPE_INDEX, PlayerArenaState,
};
use nw_messages::economy::EconomyMessage;
use nw_messages::entity_ids::IdHolder;
use nw_messages::faction_state::{FACTION_TYPE_INDEX, FactionStateChange};
use nw_messages::fishing::{FishingState, StateTransition};
use nw_messages::game_events::GameEventEntry;
use nw_messages::game_mode::GameModeServerMsg;
use nw_messages::game_mode_participant::{MatchmakingService, NO_TEAM};
use nw_messages::game_mode_state::{
    GAME_MODE_TYPE_INDEX, GameModeChanges, GameModeState, ParticipantRef,
};
use nw_messages::global_map_data::{
    GLOBAL_MAP_DATA_COMPONENT, GLOBAL_MAP_DATA_TYPE_INDEX, GlobalMapDataState, MapPoint,
};
use nw_messages::inventories::InventoriesMsg;
use nw_messages::keyed_list::IndexedList;
use nw_messages::loot::{LOOT_ROLLED, LootTrackerState, TrackedLoot};
use nw_messages::music::{NO_PERFORMANCE, PerformanceStage};
use nw_messages::objective_interactor::MissionParams;
use nw_messages::objectives::{ObjectiveRecord, TaskEntry};
use nw_messages::paperdoll::{ItemVisual, SlotBits, slot};
use nw_messages::player_components::{
    CHARGE_COMPONENT, CHARGE_TYPE_INDEX, INCAPACITATED_COMPONENT, INCAPACITATED_TYPE_INDEX,
    charge_in, incapacitated_in,
};
use nw_messages::position::Rotation;
use nw_messages::quick_course_state::{
    QUICK_COURSE_STATE_COMPONENT, QUICK_COURSE_STATE_TYPE_INDEX, QuickCourseState,
};
use nw_messages::social::SocialPush;
use nw_messages::social::chat::{
    ChatPush, RECEIVE_BATCHED_CHAT_MESSAGES_TYPE_INDEX, RECEIVE_CHAT_MESSAGE_TYPE_INDEX,
};
use nw_messages::social::group_calls::{AbandonPush, finder_invite_declined};
use nw_messages::social::groups::{
    GroupPush, SIEGE_WARFARE_COMPLETED_TYPE_INDEX, SIEGE_WARFARE_ENDED_TYPE_INDEX,
    SIEGE_WARFARE_STARTED_TYPE_INDEX,
};
use nw_messages::social::states::GroupsState;
use nw_messages::status_effects::{LightweightValue, LocalEffect};
use nw_messages::war::{
    UPDATE_FULL_WARBOARD_MANIFEST_TYPE_INDEX, UPDATE_WARBOARD_MANIFEST_TYPE_INDEX,
};
use nw_messages::war_signup::{RESULT_DONE, WarSignupServerMsg};
use nw_messages::war_states::{CAPTURE_POINT_LOCKED, TurretState};
use nw_messages::{
    AbilityState, AttributeState, BAG_COMPONENT, CurrencyState, FacetHeader, ItemRecord,
    LAND_CLAIM_MANAGER_TYPE_INDEX, LandClaimManagerState, MappedTable, PointEntry,
    ProgressionPointState, StartWhisperMsg,
};
use nw_messages::{
    EntitySlots, HEALTHY_GATHERABLE, InputPosition, LOCAL_PLAYER_INTEREST, MemberState,
    MessageError, PLAYER_VITALS_ID, RAW_ID_LEN, Reader, ServerMessage, SlotRead, SlotUpdate,
    VitalsData, WorldPosition, facet_of_raw_id, number_of_seen_raw_id, release_raw_id,
};
use nw_rep_client::own_state::{KeptState, OwnStateReader};
use nw_rep_client::rep::Received;
use thiserror::Error;

use crate::brain::distance;
use crate::claims::Claims;
use crate::growth::Growth;
use crate::holdings::Holdings;
use crate::last_lines::LastLines;
use crate::leave_vote::VoteNews;
use crate::matches::{MatchKind, MatchView};
use crate::quest::flat;
use crate::run_map::RunMap;
use crate::sends::{ObjectRef, SyncedClock};
use crate::social::{self, Social};
use crate::store::Catalog;
use crate::territories::SectorPhases;
use crate::war::WarNews;

/// The two weapon slots of a player, 24 and 25.
pub const WEAPON_SLOTS: [u32; 2] = [slot::MAIN_HAND_OPTION_1, slot::MAIN_HAND_OPTION_2];
/// The game mode value the client's progress screen reads as the run's end time
/// (`endTimeSeconds`, `mprogress.luac`): set once the run ended.
const END_TIME_VALUE: &str = "endTimeSeconds";
/// The least `waterDepth` of the own state in which the client swims. Observed: its swim test
/// `FUN_1421ad840` wants more than 1.
const SWIM_WATER_DEPTH: u8 = 2;
/// The least `distGround` of the own state at which the bot starts to swim, 0.31 m. Inferred: the
/// client starts when its feet are 1.4 m under the water's surface of its own level data
/// (`FUN_1421ad840`) and stops when they are less than 1.3 m under it (`FUN_1421ad980`); the
/// server does not send that surface. The limit keeps a player who stands in the water out.
/// With the stop at the floor this gives the swim flag of 46,675 of the 46,715 newest records of
/// three retail captures (`newchar-retail-2026-09-18`, `Swimming-53e93f2e030af49a`,
/// `20261010-141015-226-f4bd500f080cdcd4`): 32 swim records are missed and 8 are too many, at the
/// start and the end of a swim.
const SWIM_START_DISTANCE: u8 = 8;
/// The class of an encounter's state (`MB::EncounterComponentReplicatedState`).
const ENCOUNTER_TYPE_INDEX: u64 = 2133;
/// The bit of a participant's status in a match that says it is ready (Observed: 3 becomes 35
/// after the call 6824, 19 of 19, and 3 again after a second one; CAP-0009 1793933633793 ms. The
/// changed status is the one at the place of the own player in the participants, 4 of 4 ledgers:
/// `3v3_arena_group_2`, `CTF_QueueAndJoin`, `20261010-125035-658`, `Hive_3v3_group`).
const READY_STATUS: u8 = 0x20;
/// The mount id of a character with no mount.
const NO_MOUNT: u32 = 0;
/// The categorical progression that holds the repair parts.
const REPAIR_PARTS: &str = "Repair_T1";
/// The repair kits `RepairKitT1` to `RepairKitT5`: the client item index and the `Tier` of each
/// row of the client's item table `MasterItemDefinitions_Quest`.
const REPAIR_KITS: [(u32, u32); 5] = [
    (38_610, 1),
    (38_611, 2),
    (38_612, 3),
    (38_613, 4),
    (38_614, 5),
];

/// A server message that does not read.
#[derive(Debug, Error)]
pub enum WorldError {
    /// A message of a known type does not decode.
    #[error("message type {type_index} does not decode: {source}")]
    Message {
        /// Its type.
        type_index: u64,
        /// Why.
        #[source]
        source: MessageError,
    },
    /// An own state does not read.
    #[error("own state: {0}")]
    OwnState(String),
}

/// A message the client answers, read from the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// A level info change (1635): the client acknowledges its client context (5181).
    LevelInfo {
        /// The client context.
        client_context: u8,
    },
    /// A phasing update (6310): the client acknowledges its sequence (6745).
    Phasing {
        /// The sequence.
        sequence: u8,
    },
    /// The own spawn card came after the entry: the client is in the game, asks for the
    /// time (4248) and tells its options, once per level entry.
    InGame,
    /// The server's throttle flag of the own state changed: the client tells it its new input
    /// rate (998).
    Throttle {
        /// Whether the input is throttled.
        throttled: bool,
    },
    /// New steps of the own fishing came: the client tells the next sequence it expects (5339).
    Fishing {
        /// The next sequence.
        next_sequence: u16,
    },
    /// The matchmaking service asks for the sign-in (5449): the client confirms it (5450).
    MatchmakingLogin,
    /// The player is in a match or a war with a score board: the client turns the board on
    /// (3206), once per level entry (121 retail calls of 25 ledgers).
    BoardOn,
    /// A list of the players on the score board came (3530 or 2968): the client confirms it
    /// (5953).
    BoardList,
    /// A voice of a quest begins (5070): the client tells that it plays it (5235; 14 of 14
    /// retail cases read, 2 to 23 ms).
    Whisper(StartWhisperMsg),
    /// The results of a storage search are ready (7047): the client asks for them (7039).
    SearchResults {
        /// The header of the push: that of the own `GlobalStorageComponent`.
        header: FacetHeader,
    },
}

/// The server's answer to an interaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionAnswer {
    /// 3743: the interaction was taken (`status` 1) or refused.
    Validated {
        /// The interaction id.
        interaction: u64,
        /// The result.
        status: u8,
    },
    /// 3746: the interaction is over.
    Ended,
}

/// The states of a structure that takes resources: a foundation, and a ruin (retail Outpost Rush
/// structures: 4 not built, 5 built, 6 ruin).
const FOUNDATION_STATE: u8 = 4;
const RUIN_STATE: u8 = 6;

/// How many levels above its own a mob may be that a player starts a fight with on its way (our
/// choice; live 2026-12-25 23:40:24 UTC: an animal of 18658 health killed a bot 9 times that
/// hit it for 12 each time it walked past).
pub const OUTMATCH_LEVELS: u32 = 5;

/// An entity in view.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Seen {
    /// Its last place, once one came.
    pub place: Option<WorldPosition>,
    /// Whether its card is a mob's ([`is_mob_card`]).
    pub mob: bool,
    /// Whether its vitals said it died.
    pub dead: bool,
    /// Whether it is a player at death's door: down, and to be raised by another player.
    pub downed: bool,
    /// The id of its card (`GdeRef`): the object an interaction names.
    pub id: Option<[u8; RAW_ID_LEN]>,
    /// The slice asset its card names.
    pub asset: Option<[u8; RAW_ID_LEN]>,
    /// The facet entity of its card (`facet_of_raw_id` of the card's id): the id by which the
    /// own objectives name a quest POI.
    pub facet: Option<u64>,
    /// The `gatherableState` of its gatherable controller (a mob's remains have one too).
    pub gatherable: Option<u8>,
    /// A player's `lastTeamIndex` (its game mode participant state): only players have one
    /// (retail sends no character id in another player's card).
    pub team: Option<u8>,
    /// A player's visible worn items: their paperdoll slots.
    pub visible_slots: Vec<u32>,
    /// The items in [`Seen::visible_slots`], in the same order.
    pub visuals: Vec<ItemVisual>,
    /// Of a capture point: its kind and the side that holds or takes it.
    pub capture: Option<(u8, u64)>,
    /// Of a structure players build: its state.
    pub build_state: Option<u8>,
    /// The raid that owns it.
    pub owner_raid: Option<u64>,
    /// Its last health.
    pub health: Option<f32>,
    /// Its most health.
    pub health_max: Option<f32>,
    /// Its level, as the client shows it over a mob.
    pub level: Option<u32>,
    /// Of a player: how its body holds itself.
    pub posture: Option<AlcPosture>,
    /// Of a musical performance: its song.
    pub song: Option<u32>,
    /// The sheet columns of its performers, packed (1-based; 0 with none chosen).
    pub sheets: Option<u16>,
    /// The stage of that performance.
    pub stage: Option<PerformanceStage>,
    /// The reward chosen in that performance (CRC-32 of its lowercase id).
    pub reward: Option<u32>,
    /// Its facing about the up axis, radians (yaw 0 faces north), from its place state.
    pub yaw: Option<f32>,
    /// Of a siege turret: what its state (4276) said last.
    pub turret: Option<TurretState>,
}

impl Seen {
    /// Whether it is a foundation or a ruin, which takes resources.
    fn takes_resources(&self) -> bool {
        self.build_state
            .is_some_and(|state| [FOUNDATION_STATE, RUIN_STATE].contains(&state))
    }

    /// Its visible gear, by paperdoll slot.
    pub fn visible_gear(&self) -> BTreeMap<u32, u32> {
        let items = self.visuals.iter().map(|visual| visual.item_index);
        self.visible_slots.iter().copied().zip(items).collect()
    }

    /// Reads what `update` (of this entity) tells of it.
    fn read(&mut self, update: &SlotUpdate) {
        self.mob |= is_mob_card(update);
        if let Some(card) = update.card {
            self.id = card.gde_ref.or(self.id);
            self.asset = card.asset.map(|asset| asset.id).or(self.asset);
            self.facet = card.gde_ref.map(|id| facet_of_raw_id(&id)).or(self.facet);
        }
        if let Some(place) = update.position {
            self.place = Some(place);
        }
        if let Some(dead) = vitals_dead(update) {
            self.dead = dead;
        }
        self.downed = vitals_downed(update).unwrap_or(self.downed);
        for member in &update.members {
            match &member.state {
                MemberState::Vitals(state) => {
                    if let Some(slot) = &state.slot_0 {
                        self.health = slot.health_amount.or(self.health);
                        self.health_max = slot.health_max.or(self.health_max);
                        self.level = slot.vitals_level.or(self.level);
                    }
                }
                MemberState::Alc(state) => {
                    self.posture = state.posture().ok().flatten().or(self.posture);
                }
                MemberState::GameModeParticipant(state) => {
                    self.team = state.last_team.or(self.team);
                }
                MemberState::Paperdoll(state) => {
                    if let Some(public) = &state.public {
                        if let Some(slots) = &public.visible_slots {
                            slots.apply_to(&mut self.visible_slots);
                        }
                        if let Some(visuals) = &public.visuals {
                            visuals.apply_to(&mut self.visuals);
                        }
                    }
                }
                MemberState::CapturePoint(state) => {
                    self.capture = state
                        .cold
                        .map(|cold| (cold.kind, cold.value))
                        .or(self.capture);
                }
                MemberState::BuildableController(state) => {
                    self.build_state = state.current_state.or(self.build_state);
                }
                MemberState::Ownership(state) => {
                    self.owner_raid = state.raid_id.or(self.owner_raid);
                }
                MemberState::MusicalPerformance(state) => {
                    self.song = state.selected_song.or(self.song);
                    self.sheets = state.sheet_indices.or(self.sheets);
                    self.stage = state.stage.and_then(PerformanceStage::of).or(self.stage);
                    self.reward = state.selected_reward.or(self.reward);
                }
                MemberState::Position(state) => {
                    self.yaw = state.rotation.map(|turn| yaw_of(&turn)).or(self.yaw);
                }
                MemberState::Turret(state) => {
                    let last = self.turret.unwrap_or_default();
                    self.turret = Some(TurretState {
                        yaw: state.yaw.or(last.yaw),
                        pitch: state.pitch.or(last.pitch),
                        heat: state.heat.or(last.heat),
                        orientation: state.orientation.or(last.orientation),
                        interactor: state.interactor.or(last.interactor),
                        overheated: state.overheated.or(last.overheated),
                        blocked: state.blocked.or(last.blocked),
                    });
                }
                MemberState::GatherableController(state) => {
                    self.gatherable = state.gatherable_state.or(self.gatherable);
                }
                _ => {}
            }
        }
    }
}

/// The turn about the up axis of `rotation`, radians.
fn yaw_of(rotation: &Rotation) -> f32 {
    let [_, _, z, w] = rotation.quaternion();
    2.0 * z.atan2(w)
}

/// Who uses a turret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurretUser {
    /// Nobody: its interactor is all zero.
    Nobody,
    /// The bot.
    Own,
    /// Another player.
    Other,
}

/// How a turret fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurretFire {
    /// One projectile for each press: 4273 each frame and 4274 for the shot (Observed: every
    /// use of a ballista and of a cannon, `CAP-0062` 1800.7 s and `RS_offensive_war` 858 s).
    Projectile,
    /// Shots while the trigger is held: 4145 each frame (Observed: every use of a repeater,
    /// `CAP-0062` 1862.7 s and `joining_defending_war_2`).
    Repeater,
}

/// What the client's slice of a turret tells that no state of it does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TurretSlice {
    /// The slice asset.
    pub asset: [u8; RAW_ID_LEN],
    /// The slice's main entity id XOR the id of the entity that holds its `TurretComponent`.
    pub facet_xor: u64,
    /// The id of its `TurretComponent`.
    pub component: u64,
    /// How it fires: a repeater when its `m_holdToFireRepeatedly` is set.
    pub fire: TurretFire,
    /// How far the number of its shots counts; 1: it does not count.
    pub shots: u8,
    /// `m_yawAngleMax`, degrees either side of the facing.
    pub yaw_max_deg: f32,
    /// `m_pitchAngleMin`, degrees; negative looks down.
    pub pitch_min_deg: f32,
    /// `m_pitchAngleMax`, degrees.
    pub pitch_max_deg: f32,
    /// `m_fireSpeed` of its shot, m/s.
    pub fire_speed_mps: f32,
    /// `m_projectileGravity` of its shot, m/s².
    pub gravity_mps2: f32,
    /// `m_fireCooldown`, the time from one shot to the next, ms; 0 of a repeater.
    pub shot_wait_ms: u64,
}

impl TurretSlice {
    /// The facet target of the `TurretComponent` of the turret whose facet entity is `entity`.
    pub const fn facet_of(&self, entity: u64) -> u64 {
        (entity ^ self.facet_xor).wrapping_add(self.component)
    }
}

/// A siege turret in view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Turret {
    /// The turret as its calls name it; the target is the facet of its `TurretComponent`.
    pub object: ObjectRef,
    /// Its place: east, north and height, m.
    pub place: [f32; 3],
    /// Its facing about the up axis, radians (yaw 0 faces north); the aims are relative to it.
    pub yaw: f32,
    /// How it fires.
    pub fire: TurretFire,
    /// The raid that owns it.
    pub raid: Option<u64>,
    /// How far the number of its shots counts, from 1 when a player gets on; 1: no count.
    pub shots: u8,
    /// How far it turns either side of its facing, radians.
    pub yaw_max: f32,
    /// How far down (negative) and up it looks, radians.
    pub pitch_range: [f32; 2],
    /// `m_fireSpeed` of its shot, m/s.
    pub fire_speed_mps: f32,
    /// `m_projectileGravity` of its shot, m/s².
    pub gravity_mps2: f32,
    /// `m_fireCooldown`, the time from one shot to the next, ms; 0 of a repeater.
    pub shot_wait_ms: u64,
    /// Who uses it.
    pub user: TurretUser,
    /// Whether its heat stops its fire.
    pub overheated: bool,
    /// Whether the server blocks its use.
    pub blocked: bool,
}

/// What one bot knows of the world.
#[derive(Debug, Default)]
pub struct World {
    /// What the server told of a vote to leave the match.
    vote_news: VoteNews,
    /// The offers of the store, or why the client got none; `None` before it read them.
    store: Option<Result<Catalog, String>>,
    /// The server clock, once a time synch came.
    synced_clock: Option<SyncedClock>,
    holder: IdHolder,
    slots: EntitySlots,
    /// The own entity of the facet headers (`facet_of_raw_id` of the entry id).
    own_entity: Option<u64>,
    /// Whether the own spawn card came since the last entry.
    own_card_seen: bool,
    /// Whether the time ask of this entry was given.
    in_game_given: bool,
    /// Whether the client did not turn the score board of this level on yet.
    board_owed: bool,
    /// What the own vitals said last: dead or alive.
    own_dead: Option<bool>,
    /// Whether the own vitals said last that the bot lies at death's door.
    own_downed: bool,
    /// Whether the own incapacitated state is on.
    own_incapacitated: bool,
    /// Whether the last life block of the own vitals was the dead one, and how many came.
    own_dead_block: bool,
    own_deaths: u32,
    own_states: OwnStateReader,
    /// The own player's last state, by the kept-value rule.
    own_state: Option<KeptState>,
    /// Whether the own player swims, by its last state.
    swims: bool,
    throttled: Option<bool>,
    entities: BTreeMap<u64, Seen>,
    entries: u32,
    interactions: Vec<InteractionAnswer>,
    /// The invites to the own player's group, from the last full list of the own groups state.
    group_invites: Vec<[u8; RAW_ID_LEN]>,
    /// Whether the own generic invite state names an invite (its id is not all zero).
    generic_invite: bool,
    /// The facet entities of the own objectives' POIs, by list index.
    quest_pois: BTreeMap<u64, u64>,
    /// The own active objectives.
    own_objectives: Vec<ObjectiveRecord>,
    /// The missions the board offers that the player opened last, in list order.
    board_offers: Vec<MissionParams>,
    /// The states of the own objectives' tasks.
    own_tasks: Vec<TaskEntry>,
    /// The own `lastTeamIndex`.
    own_team: Option<u8>,
    /// The bodies of the last system chat lines (lines with no sender) not taken yet.
    system_lines: LastLines,
    /// The own bag, by bag slot.
    bag: Vec<ItemRecord>,
    /// The bags of the own loot tracker: the loot of the own kills.
    own_loot: Vec<TrackedLoot>,
    /// The own worn items: the visible items and the items of the other paperdoll slots (the
    /// paperdoll's owner children 1 and 2).
    worn_visible: Vec<ItemRecord>,
    worn_hidden: Vec<ItemRecord>,
    /// The paperdoll slots of the worn items: those of `worn_visible` and of `worn_hidden`.
    worn_visible_slots: Vec<u32>,
    /// The worn slots in use: the weapon in the hand.
    active_slots: SlotBits,
    /// The shots loaded in main-hand option 1 and in option 2.
    loaded_shots: [u8; 2],
    /// The own status effects, by their key in the sorted effect list.
    own_effects: BTreeMap<u16, LocalEffect>,
    own_light_effects: BTreeMap<u16, LightweightValue>,
    worn_hidden_slots: Vec<u32>,
    /// The durability of each item of `worn_visible` and of `worn_hidden` (the paperdoll's owner
    /// children 0 and 4): a loss of durability sends these lists alone.
    worn_visible_durability: Vec<u32>,
    worn_hidden_durability: Vec<u32>,
    /// The own categorical progressions: their ids, ranks and points inside the rank.
    progression_ids: Vec<u32>,
    progression_ranks: Vec<u16>,
    progression_points: Vec<u64>,
    /// The own achievements: bit `AchievementIndex`.
    achievements: Vec<u8>,
    /// The own faction; 0: none.
    faction: u8,
    /// The own character level, zero-based, once a state named it.
    own_level: Option<u32>,
    /// The folder name of the level the character is in (`ftue_v2`), once a 1635 named it.
    level_folder: Option<&'static str>,
    /// The phase of the private instance the character is in; 0 outside one.
    instance_phase: u64,
    /// The phases of the sectors of the world ([`SectorPhases`]).
    sectors: SectorPhases,
    /// Whether the own character rides.
    mounted: bool,
    /// The own mount (CRC-32 of its lowercase id; 0: none), once a state named it.
    mount_id: Option<u32>,
    /// Whether the own character is in an area where no mount may be summoned.
    no_mount_here: bool,
    /// What the own character holds besides its bag: storages, houses, company, orders.
    holdings: Holdings,
    /// What it knows of the players it deals with: trade, company, friends, groups, chat.
    social: Social,
    /// What the server tells of the territories.
    claims: Claims,
    /// The own coins, hundredths.
    own_coins: u64,
    /// The own health and its maximum, once the vitals named them.
    own_health: Option<f32>,
    /// How the own body holds itself, as the server says.
    own_posture: Option<AlcPosture>,
    own_health_max: Option<f32>,
    /// The own point pools and their unspent points (parallel lists).
    pool_ids: Vec<u32>,
    pool_counts: Vec<u16>,
    /// The own spent points.
    points: Vec<PointEntry>,
    /// The own ability tables with their mapped slots, in the order of the own ability state.
    ability_tables: Vec<MappedTable>,
    /// The own unspent attribute points.
    unspent_attributes: Option<u32>,
    /// The own group (`groupId` of the own groups state), while the bot is in one.
    own_group: Option<[u8; RAW_ID_LEN]>,
    /// The raid of the own group (0: none).
    group_raid: u64,
    /// The own arena state: in an instance, and its instance waits for the teleport.
    in_arena: bool,
    queued: bool,
    /// The own matchmaking service: the status and the id of the found match.
    match_service: MatchmakingService,
    /// The game mode the bot is in (CRC-32 of its lowercase id).
    running_mode: Option<u32>,
    /// The game mode entity of that mode: what a leave (3309) names.
    running_entity: Option<ObjectRef>,
    /// Whether the matchmaker brought the player into it (5449).
    matched: bool,
    /// The mutation difficulty of the own run; 0 in a normal one.
    mutation_difficulty: Option<u8>,
    /// The match of the bot, from the game mode entity in view.
    match_view: MatchView,
    /// The map of the run, when the server made its level.
    run_map: RunMap,
    /// The participants of that match and the status of each, in the same order.
    participants: Vec<ParticipantRef>,
    statuses: Vec<u8>,
    /// The bot's war.
    war_news: WarNews,
    /// The arena answers (5038, 6776) not taken yet.
    arena_answers: Vec<ArenaServerMsg>,
    /// A game mode state in view set its run's end time since the last take.
    run_ended: bool,
    /// The musical performance the own character plays in ([`NO_PERFORMANCE`]: none).
    performance: Option<u64>,
    /// What play brought the own character.
    growth: Growth,
    /// The last game events of the own character.
    game_events: Vec<GameEventEntry>,
    /// The charge of the own heart rune, percent.
    rune_charge: u8,
    /// The next section of each quick course the own character runs, by the course.
    course_sections: BTreeMap<u32, u8>,
    /// The points of the world map, by their key.
    map_points: BTreeMap<u64, MapPoint>,
    /// The last step of the own fishing.
    fishing: Option<StateTransition>,
    /// Whether a fishing step came that the client has not told of.
    fishing_owed: bool,
    received: u64,
}

impl World {
    /// Reads one server message: what it tells, and the answers the client owes for it.
    ///
    /// # Errors
    ///
    /// Returns [`WorldError`] for a message of a known type that does not decode.
    pub fn read(&mut self, received: &Received) -> Result<Vec<Answer>, WorldError> {
        self.received += 1;
        let envelope = &received.envelope;
        let type_index = envelope.type_index().unwrap_or_default();
        self.holdings.read_message(type_index);
        if let RECEIVE_CHAT_MESSAGE_TYPE_INDEX | RECEIVE_BATCHED_CHAT_MESSAGES_TYPE_INDEX =
            type_index
            && let Some(push) = SocialPush::decode(type_index, &envelope.body)
        {
            let lines = match push.map_err(|source| WorldError::Message { type_index, source })? {
                (_, SocialPush::Chat(ChatPush::Batch(lines))) => lines,
                (_, SocialPush::Chat(ChatPush::Message(line))) => vec![line],
                _ => Vec::new(),
            };
            for line in lines {
                if line.sender_id.is_empty() {
                    self.system_lines.push(line.body);
                } else {
                    self.social.hear(line);
                }
            }
            return Ok(Vec::new());
        }
        if social::PUSHES.contains(&type_index)
            && let Some(push) = SocialPush::decode(type_index, &envelope.body)
        {
            let (_, push) = push.map_err(|source| WorldError::Message { type_index, source })?;
            self.social.read_push(push);
            return Ok(Vec::new());
        }
        if let SIEGE_WARFARE_STARTED_TYPE_INDEX
        | SIEGE_WARFARE_ENDED_TYPE_INDEX
        | SIEGE_WARFARE_COMPLETED_TYPE_INDEX = type_index
            && let Some(push) = SocialPush::decode(type_index, &envelope.body)
        {
            let (_, push) = push.map_err(|source| WorldError::Message { type_index, source })?;
            if let SocialPush::Group(push) = push {
                self.read_war(&push);
            }
            return Ok(Vec::new());
        }
        if let UPDATE_FULL_WARBOARD_MANIFEST_TYPE_INDEX | UPDATE_WARBOARD_MANIFEST_TYPE_INDEX =
            type_index
        {
            return Ok(vec![Answer::BoardList]);
        }
        if let Some(push) = AbandonPush::decode(type_index, &envelope.body) {
            let push = push.map_err(|source| WorldError::Message { type_index, source })?;
            self.vote_news.read(push);
            return Ok(Vec::new());
        }
        if let Some(reason) = finder_invite_declined(type_index, &envelope.body) {
            let reason = reason.map_err(|source| WorldError::Message { type_index, source })?;
            self.social.invite_declined(reason);
            return Ok(Vec::new());
        }
        let Some(decoded) = ServerMessage::from_envelope(envelope) else {
            return Ok(Vec::new());
        };
        let failed = |source| WorldError::Message { type_index, source };
        let mut answers = Vec::new();
        match decoded.map_err(failed)? {
            ServerMessage::Bundle(bundle) => {
                let mut read = SlotRead::of(&bundle).map_err(failed)?;
                self.read_bundle(&mut read)?;
                if let Some(step) = self
                    .fishing
                    .filter(|_| std::mem::take(&mut self.fishing_owed))
                {
                    answers.push(Answer::Fishing {
                        next_sequence: step.sequence.wrapping_add(1),
                    });
                }
                if let Some(throttled) = self.own_state().and_then(KeptState::throttled)
                    && self.throttled != Some(throttled)
                {
                    // The client tells a change only: the first flag it reads is its start rate.
                    if self.throttled.is_some() {
                        answers.push(Answer::Throttle { throttled });
                    }
                    self.throttled = Some(throttled);
                }
                if self.own_card_seen && !self.in_game_given {
                    self.in_game_given = true;
                    answers.push(Answer::InGame);
                    self.board_owed = true;
                }
                if self.board_owed && self.has_score_board() {
                    self.board_owed = false;
                    answers.push(Answer::BoardOn);
                }
            }
            ServerMessage::ClientAddEntry(entry) => {
                self.own_entity = Some(facet_of_raw_id(&entry.entry_id));
                self.holdings.enter(entry.entry_id);
                self.entries += 1;
                self.own_card_seen = false;
                self.in_game_given = false;
                // A new level: the client unloads the old level's entities and their slots.
                for gone in std::mem::take(&mut self.entities).into_keys() {
                    release_raw_id(self.holder, gone);
                }
                self.slots = EntitySlots::default();
                self.match_view = MatchView::default();
                self.run_map = RunMap::default();
                self.participants.clear();
                self.statuses.clear();
                self.social.enter();
            }
            ServerMessage::LevelInfoChanged(level) => {
                self.level_folder = Some(level.level.folder);
                answers.push(Answer::LevelInfo {
                    client_context: level.client_context,
                });
            }
            ServerMessage::UpdatePhasing(phasing) => {
                self.sectors.read(&phasing.entries);
                self.instance_phase = phasing
                    .entries
                    .iter()
                    .find(|entry| entry.is_instance())
                    .map_or(0, |entry| entry.phase_id);
                answers.push(Answer::Phasing {
                    sequence: phasing.sequence,
                });
            }
            ServerMessage::InteractionValidated(answer) => {
                self.holdings.read_interaction(answer.status);
                self.interactions.push(InteractionAnswer::Validated {
                    interaction: answer.interaction,
                    status: answer.status,
                });
            }
            ServerMessage::InteractionEnded(_) => self.interactions.push(InteractionAnswer::Ended),
            ServerMessage::WarSignup(WarSignupServerMsg::SignupResponseReceived {
                result, ..
            }) => {
                let done = result.result == RESULT_DONE;
                self.war_news = WarNews {
                    signup: Some(if done { Ok(()) } else { Err(result.reason) }),
                    ..WarNews::default()
                };
            }
            ServerMessage::WarSignup(WarSignupServerMsg::SignupListReceived {
                entries, ..
            }) => self.holdings.read_signup_list(entries),
            ServerMessage::Arena(answer) => self.arena_answers.push(answer),
            ServerMessage::TimeSynch(synch) => {
                self.synced_clock = Some(SyncedClock::synched(synch.time));
            }
            ServerMessage::Economy(EconomyMessage::Contract(message)) => {
                self.holdings.read_contracts(&message);
            }
            ServerMessage::Economy(EconomyMessage::Trade(message)) => {
                self.social.read_trade(&message);
            }
            ServerMessage::Economy(EconomyMessage::Seasons(answer)) => {
                self.holdings.read_season_answer(answer);
            }
            ServerMessage::Travel(answer) => self.holdings.read_travel(&answer),
            ServerMessage::AvailableTitles(titles) => self.holdings.read_titles(titles.available),
            ServerMessage::Inventories(InventoriesMsg::QueryInventories { inventory, .. }) => {
                self.holdings.read_inventory(&inventory);
            }
            ServerMessage::TerritoryFacetReady(ready) => {
                self.holdings.read_access(ready.territory, ready.access);
            }
            ServerMessage::StartWhisper(whisper) => answers.push(Answer::Whisper(whisper)),
            ServerMessage::PlayerData(found) => self.social.read_found(&found),
            ServerMessage::StorageSearchReady(ready) => {
                answers.push(Answer::SearchResults {
                    header: ready.header,
                });
            }
            ServerMessage::GameMode(push) => {
                if matches!(push, GameModeServerMsg::MatchmakingLoginRequested { .. }) {
                    self.matched = true;
                    self.run_ended = false;
                    answers.push(Answer::MatchmakingLogin);
                }
            }
            _ => {}
        }
        Ok(answers)
    }

    /// The siege turrets in view that `slices` knows.
    pub fn turrets(&self, slices: &[TurretSlice]) -> Vec<Turret> {
        self.entities
            .values()
            .filter_map(|seen| {
                let state = seen.turret?;
                let asset = seen.asset?;
                let slice = slices.iter().find(|slice| slice.asset == asset)?;
                let (id, entity, place) = (seen.id?, seen.facet?, seen.place?);
                let interactor = state.interactor.as_ref()?.first_chunk::<RAW_ID_LEN>()?;
                Some(Turret {
                    object: ObjectRef {
                        id,
                        entity,
                        target: slice.facet_of(entity),
                    },
                    place: [place.x, place.y, place.z()],
                    yaw: seen.yaw?,
                    fire: slice.fire,
                    raid: seen.owner_raid,
                    shots: slice.shots,
                    yaw_max: slice.yaw_max_deg.to_radians(),
                    pitch_range: [slice.pitch_min_deg, slice.pitch_max_deg].map(f32::to_radians),
                    fire_speed_mps: slice.fire_speed_mps,
                    gravity_mps2: slice.gravity_mps2,
                    shot_wait_ms: slice.shot_wait_ms,
                    user: if *interactor == [0; RAW_ID_LEN] {
                        TurretUser::Nobody
                    } else if self.holdings.own_id() == Some(*interactor) {
                        TurretUser::Own
                    } else {
                        TurretUser::Other
                    },
                    overheated: state.overheated?,
                    blocked: state.blocked?,
                })
            })
            .collect()
    }

    /// The raw id of `entity` in view, once its card came.
    pub fn raw_id_of(&self, entity: u64) -> Option<[u8; RAW_ID_LEN]> {
        self.entities.get(&entity)?.id
    }

    /// The place (east, north and height, m) of the living entity in view with the raw id `id`.
    pub fn living_place(&self, id: &[u8; RAW_ID_LEN]) -> Option<[f32; 3]> {
        let seen = self
            .entities
            .values()
            .find(|seen| seen.id.as_ref() == Some(id))?;
        let place = seen.place.filter(|_| !seen.dead)?;
        Some([place.x, place.y, place.z()])
    }

    /// The server clock, once a time synch came.
    pub const fn synced_clock(&self) -> Option<SyncedClock> {
        self.synced_clock
    }

    fn read_bundle(&mut self, read: &mut SlotRead) -> Result<(), WorldError> {
        for update in read.updates.iter_mut() {
            if let Some(gde_ref) = update.card.and_then(|card| card.gde_ref) {
                update.entity = Some(number_of_seen_raw_id(self.holder, &gde_ref));
            }
        }
        for gone in self.slots.resolve(read) {
            self.entities.remove(&gone);
            self.social.gone(gone);
            release_raw_id(self.holder, gone);
        }
        for update in &read.updates {
            self.read_match(update)?;
            self.read_map_points(update)?;
            if update.interest == LOCAL_PLAYER_INTEREST {
                self.own_card_seen |= update.card.is_some();
                if let Some(dead) = vitals_dead(update) {
                    self.own_dead = Some(dead);
                }
                self.read_own_end(update);
                self.read_own_invites(update);
                self.read_own_goals(update);
                self.read_own_build(update);
                self.growth.read(update);
                if !self.achievements.is_empty() {
                    let held = self.achievements.iter().map(|byte| byte.count_ones()).sum();
                    self.growth.note_achievements(held);
                }
                self.read_own_arena(update)?;
                self.read_own_course(update)?;
                if let Some(charge) = recorded(update, CHARGE_COMPONENT, CHARGE_TYPE_INDEX)
                    .filter_map(charge_in)
                    .last()
                {
                    self.rune_charge = charge;
                }
                self.own_states
                    .add_members(0, self.received, &update.members)
                    .map_err(WorldError::OwnState)?;
                if let Some(state) = self.own_states.take_states().pop() {
                    self.swims = swims_after(self.swims, &state.kept);
                    self.own_state = Some(state.kept);
                }
                continue;
            }
            let Some(entity) = update.entity else {
                continue;
            };
            self.entities.entry(entity).or_default().read(update);
            for member in &update.members {
                if member.state.type_index() == ENCOUNTER_TYPE_INDEX {
                    self.holdings.read_encounter();
                }
                match &member.state {
                    MemberState::Recorded {
                        class: LAND_CLAIM_MANAGER_TYPE_INDEX,
                        body,
                    } => {
                        if let Ok(claims) = LandClaimManagerState::decode(body) {
                            self.claims.read(&claims);
                        }
                    }
                    MemberState::TerritoryInterface(town) => {
                        if let Some(governance) = &town.governance {
                            self.claims.read_governance(governance);
                        }
                    }
                    _ => {}
                }
                if let MemberState::GroupData(group) = &member.state {
                    self.social.read_group(entity, group);
                }
            }
        }
        Ok(())
    }

    /// Reads whether the bot lies at death's door and whether it died. Two states say the first
    /// (retail `12a_msq_20_collectcrown`: the incapacitated state goes with the death's door
    /// block): one of them is enough. Only the dead block says the second.
    fn read_own_end(&mut self, update: &SlotUpdate) {
        self.own_downed = vitals_downed(update).unwrap_or(self.own_downed);
        if let Some(on) = recorded(update, INCAPACITATED_COMPONENT, INCAPACITATED_TYPE_INDEX)
            .filter_map(incapacitated_in)
            .last()
        {
            self.own_incapacitated = on;
        }
        if let Some(dead) = vitals_blocks(update).map(VitalsData::is_dead).last() {
            self.own_deaths += u32::from(dead && !self.own_dead_block);
            self.own_dead_block = dead;
        }
    }

    /// Keeps the own objectives, their task states and their POIs (a full list replaces them;
    /// a change sets or removes one index) and the own team of `update`.
    fn read_own_goals(&mut self, update: &SlotUpdate) {
        for member in &update.members {
            match &member.state {
                MemberState::Objectives(state) => {
                    if let Some(active) = &state.active {
                        self.own_objectives.clone_from(&active.elements);
                    }
                    if let Some(tasks) = &state.tasks {
                        self.own_tasks.clone_from(&tasks.elements);
                    }
                    self.read_quest_pois(state.poi_entities.as_ref());
                }
                MemberState::ObjectiveInteractor(state) => {
                    if let Some(missions) = &state.missions {
                        missions.apply_to(&mut self.board_offers);
                    }
                }
                MemberState::GameModeParticipant(state) => {
                    self.own_team = state.last_team.or(self.own_team);
                    self.match_service.merge(state.service.clone());
                    if let Some(active) = &state.active {
                        let first = active.elements.first();
                        // the matchmaker asks for its sign-in before the mode shows up here
                        self.matched &= first.is_some() || self.running_mode.is_none();
                        self.running_mode = first.map(|active| active.mode);
                        self.running_entity = first.map(|active| ObjectRef {
                            id: active.raw_id,
                            entity: active.facet,
                            target: active.second,
                        });
                    }
                    if let Some(context) = &state.mutation_context {
                        self.mutation_difficulty = Some(context.difficulty);
                    }
                }
                _ => {}
            }
        }
    }

    /// Keeps the own objectives' POIs of `pois`.
    fn read_quest_pois(&mut self, pois: Option<&IndexedList<u64>>) {
        match pois {
            Some(IndexedList::Full(list)) => {
                self.quest_pois = (0..).zip(list.elements.iter().copied()).collect();
            }
            Some(IndexedList::Changes(changes)) => {
                for change in changes {
                    match change.value {
                        Some(poi) => self.quest_pois.insert(change.key.0, poi),
                        None => self.quest_pois.remove(&change.key.0),
                    };
                }
            }
            None => {}
        }
    }

    /// The missions of the board the bot opened last, in list order.
    pub fn board_offers(&self) -> &[MissionParams] {
        &self.board_offers
    }

    /// The own active objectives.
    pub fn own_objectives(&self) -> &[ObjectiveRecord] {
        &self.own_objectives
    }

    /// The states of the own objectives' tasks.
    pub fn own_tasks(&self) -> &[TaskEntry] {
        &self.own_tasks
    }

    /// A world of a player whose matchmaking service has the status and the id of `found`, in
    /// the game mode `running` with the match `match_view`.
    #[cfg(test)]
    pub(crate) fn with_match(
        found: Option<(u32, &str)>,
        running: Option<u32>,
        match_view: MatchView,
    ) -> Self {
        Self {
            match_service: MatchmakingService {
                status: found.map(|(status, _)| status),
                match_id: found.map(|(_, id)| id.to_owned()),
                ..MatchmakingService::default()
            },
            running_mode: running,
            match_view,
            ..Self::default()
        }
    }

    /// A world of a player in the run `run` that the matchmaker made.
    #[cfg(test)]
    pub(crate) fn in_matched_run(run: ObjectRef) -> Self {
        Self {
            running_entity: Some(run),
            matched: true,
            ..Self::default()
        }
    }

    /// A world of the player `own` of team `team` in a match with the match `match_view`, and an
    /// object of each slice asset of `objects` at its place.
    #[cfg(test)]
    pub(crate) fn in_match_with(
        (own, team): (u64, u8),
        match_view: MatchView,
        objects: &[([u8; RAW_ID_LEN], [f32; 2])],
    ) -> Self {
        let entities = (1_u8..)
            .zip(objects)
            .map(|(id, (asset, [x, y]))| {
                let seen = Seen {
                    place: WorldPosition::from_metres(*x, *y, 0.0),
                    id: Some([id; RAW_ID_LEN]),
                    asset: Some(*asset),
                    ..Seen::default()
                };
                (u64::from(id), seen)
            })
            .collect();
        Self {
            own_entity: Some(own),
            own_team: Some(team),
            match_view,
            entities,
            ..Self::default()
        }
    }

    /// A world of a player in a run of the made map `run_map`, with the match `match_view` and an
    /// object of each slice asset of `objects` at its place: a foe where it has no state.
    #[cfg(test)]
    pub(crate) fn in_made_run(
        run_map: RunMap,
        match_view: MatchView,
        objects: &[([u8; RAW_ID_LEN], Option<u8>, [f32; 2])],
    ) -> Self {
        let entities = (1_u8..)
            .zip(objects)
            .map(|(id, (asset, state, [x, y]))| {
                let seen = Seen {
                    place: WorldPosition::from_metres(*x, *y, 0.0),
                    id: Some([id; RAW_ID_LEN]),
                    asset: Some(*asset),
                    gatherable: *state,
                    mob: state.is_none(),
                    ..Seen::default()
                };
                (u64::from(id), seen)
            })
            .collect();
        Self {
            running_mode: Some(lowercase_crc32(MatchKind::Catacombs.mode())),
            run_map,
            match_view,
            entities,
            ..Self::default()
        }
    }

    /// A world of a player whose war has the news `war_news`.
    #[cfg(test)]
    pub(crate) fn in_war(war_news: WarNews) -> Self {
        Self {
            war_news,
            ..Self::default()
        }
    }

    /// A world of a player of faction `faction` whose board offers `offers`, with the own
    /// objectives `objectives`.
    #[cfg(test)]
    pub(crate) fn at_board(
        faction: u8,
        offers: Vec<MissionParams>,
        objectives: Vec<ObjectiveRecord>,
    ) -> Self {
        Self {
            faction,
            board_offers: offers,
            own_objectives: objectives,
            ..Self::default()
        }
    }

    /// A world whose own objectives are `objectives`, with the task states `tasks`.
    #[cfg(test)]
    pub(crate) fn with_objectives(objectives: Vec<ObjectiveRecord>, tasks: Vec<TaskEntry>) -> Self {
        Self {
            own_objectives: objectives,
            own_tasks: tasks,
            ..Self::default()
        }
    }

    /// A world with one downed player `entity` at `place`.
    #[cfg(test)]
    pub(crate) fn with_downed_fellow(entity: u64, place: [f32; 2]) -> Self {
        let seen = Seen {
            place: WorldPosition::from_metres(place[0], place[1], 0.0),
            id: Some([1; RAW_ID_LEN]),
            dead: true,
            downed: true,
            ..Seen::default()
        };
        Self {
            entities: [(entity, seen)].into_iter().collect(),
            ..Self::default()
        }
    }

    /// A world with one player card of the facet entity `facet` at `place`.
    #[cfg(test)]
    pub(crate) fn with_card(facet: u64, place: [f32; 2]) -> Self {
        let seen = Seen {
            place: WorldPosition::from_metres(place[0], place[1], 0.0),
            facet: Some(facet),
            ..Seen::default()
        };
        Self {
            entities: [(1, seen)].into_iter().collect(),
            ..Self::default()
        }
    }

    /// A world with an entity of the raw id `id` that a script spawned from the slice `asset`, or
    /// with nothing.
    #[cfg(test)]
    pub(crate) fn with_spawned(
        spawned: Option<([u8; RAW_ID_LEN], [u8; RAW_ID_LEN])>,
        [x, y, z]: [f32; 3],
        yaw: f32,
    ) -> Self {
        let seen = spawned.map(|(id, asset)| Seen {
            id: Some(id),
            facet: Some(facet_of_raw_id(&id)),
            asset: Some(asset),
            place: WorldPosition::from_metres(x, y, z),
            yaw: Some(yaw),
            ..Seen::default()
        });
        Self {
            entities: seen.map(|seen| (1, seen)).into_iter().collect(),
            ..Self::default()
        }
    }

    /// A world with one living entity of the raw id `id` at `place`, or that entity dead.
    #[cfg(test)]
    pub(crate) fn with_target(id: [u8; RAW_ID_LEN], [x, y, z]: [f32; 3], dead: bool) -> Self {
        let seen = Seen {
            id: Some(id),
            place: WorldPosition::from_metres(x, y, z),
            dead,
            ..Seen::default()
        };
        Self {
            entities: [(1, seen)].into_iter().collect(),
            ..Self::default()
        }
    }

    /// Every creature in view dies.
    #[cfg(test)]
    pub(crate) fn kill_all(&mut self) {
        for seen in self.entities.values_mut() {
            seen.dead = true;
        }
    }

    /// A world with one living creature of the slice `asset` and the raw id `id` at `place`.
    #[cfg(test)]
    pub(crate) fn with_creature(
        id: [u8; RAW_ID_LEN],
        asset: [u8; RAW_ID_LEN],
        place: [f32; 3],
    ) -> Self {
        let mut world = Self::with_target(id, place, false);
        for seen in world.entities.values_mut() {
            seen.asset = Some(asset);
            seen.mob = true;
        }
        world
    }

    /// This world with every creature in view of the level `level`.
    #[cfg(test)]
    pub(crate) fn of_level(mut self, level: u32) -> Self {
        for seen in self.entities.values_mut() {
            seen.level = Some(level);
        }
        self
    }

    /// A world whose own character is in the group `group` and stands at `place`.
    #[cfg(test)]
    pub(crate) fn in_group_at(group: [u8; RAW_ID_LEN], [x, y]: [f32; 2]) -> Self {
        Self {
            own_group: Some(group),
            own_state: Some(KeptState {
                place: Some(InputPosition { x, y, z_raw: 0 }),
                ..KeptState::default()
            }),
            ..Self::default()
        }
    }

    /// This world with the own body in the state `state` ([`crate::body_state`]).
    #[cfg(test)]
    pub(crate) fn in_body_state(self, state: u64) -> Self {
        Self {
            own_state: Some(crate::body_state::kept(state)),
            ..self
        }
    }

    /// This world with the bot at death's door.
    #[cfg(test)]
    pub(crate) fn at_deaths_door(self) -> Self {
        Self {
            own_downed: true,
            ..self
        }
    }

    /// This world with the share `share` of the own health left.
    #[cfg(test)]
    pub(crate) fn in_health(self, share: f32) -> Self {
        Self {
            own_health: Some(share),
            own_health_max: Some(1.0),
            ..self
        }
    }

    /// This world with the own feet `ground_distance` over the floor.
    #[cfg(test)]
    pub(crate) fn over_floor(self, ground_distance: u8) -> Self {
        Self {
            own_state: Some(KeptState {
                ground_distance: Some(ground_distance),
                ..KeptState::default()
            }),
            ..self
        }
    }

    /// A world of a member of the raid `raid` with a structure of it at `place`, at `health` of
    /// `most`.
    #[cfg(test)]
    pub(crate) fn with_structure(raid: u64, place: [f32; 2], health: f32, most: f32) -> Self {
        let mut world = Self::with_foundation(raid, place, &[]);
        for seen in world.entities.values_mut() {
            seen.health = Some(health);
            seen.health_max = Some(most);
        }
        world.group_raid = raid;
        world
    }

    /// A world with a foundation of the raid `raid` at `place` and `bag` (item index, count).
    #[cfg(test)]
    pub(crate) fn with_foundation(raid: u64, place: [f32; 2], bag: &[(u32, u32)]) -> Self {
        let foundation = Seen {
            place: WorldPosition::from_metres(place[0], place[1], 0.0),
            id: Some([1; RAW_ID_LEN]),
            build_state: Some(FOUNDATION_STATE),
            owner_raid: Some(raid),
            ..Seen::default()
        };
        Self {
            entities: [(1, foundation)].into_iter().collect(),
            bag: bag
                .iter()
                .map(|(item_index, quantity)| ItemRecord {
                    item_index: *item_index,
                    quantity: *quantity,
                    ..ItemRecord::EMPTY_SLOT
                })
                .collect(),
            ..Self::default()
        }
    }

    /// A world whose character has the rank `rank` of the skill `skill`, stands at the origin and
    /// holds `bag` (item index, count); `camped`: its camp takes resources at the origin.
    #[cfg(test)]
    pub(crate) fn of_camper(skill: &str, rank: u16, bag: &[(u32, u32)], camped: bool) -> Self {
        use nw_messages::categorical::{CategoricalProgressionState, MasteryEntry};
        use nw_messages::travel_states::{CampRef, CampingState};

        let mut world = Self::with_foundation(0, [0.0; 2], bag);
        world.own_state = Some(KeptState {
            place: InputPosition::from_metres(0.0, 0.0, 0.0),
            ..KeptState::default()
        });
        world.holdings.enter([2; RAW_ID_LEN]);
        let entry = MasteryEntry {
            progression_id: lowercase_crc32(skill),
            rank,
            points: 0,
        };
        let ranks = CategoricalProgressionState::full(1, &[entry]);
        let ranks = MemberState::CategoricalProgression(ranks);
        world.growth.read(&tests::own_update(vec![ranks]));
        if camped {
            world.holdings.read(&MemberState::Camping(CampingState {
                current_camp: Some(CampRef {
                    id: [1; RAW_ID_LEN],
                    facet: 1,
                }),
                ..CampingState::default()
            }));
        }
        world
    }

    /// A world with the card of the used plant of the level id `id`, as the server sends it: with
    /// no place.
    #[cfg(test)]
    pub(crate) fn with_used_plant(id: u64) -> Self {
        let mut raw = [0; RAW_ID_LEN];
        raw[..size_of::<u64>()].copy_from_slice(&id.to_le_bytes());
        let seen = Seen {
            id: Some(raw),
            gatherable: Some(nw_messages::DEPLETED_GATHERABLE),
            ..Seen::default()
        };
        Self {
            entities: [(id, seen)].into(),
            ..Self::default()
        }
    }

    /// A world with a gatherable of each state of `objects` at its place.
    #[cfg(test)]
    pub(crate) fn with_gatherables(objects: &[([f32; 3], u8)]) -> Self {
        let entities = (1_u8..)
            .zip(objects)
            .map(|(id, ([x, y, z], state))| {
                let seen = Seen {
                    place: WorldPosition::from_metres(*x, *y, *z),
                    id: Some([id; RAW_ID_LEN]),
                    gatherable: Some(*state),
                    ..Seen::default()
                };
                (u64::from(id), seen)
            })
            .collect();
        Self {
            entities,
            ..Self::default()
        }
    }

    /// Keeps what the build step reads of `update`: the bag, the point pools and spent points,
    /// the ability tables and the unspent attribute points.
    fn read_own_build(&mut self, update: &SlotUpdate) {
        for member in &update.members {
            self.holdings.read(&member.state);
            self.social.read_own(&member.state);
            match &member.state {
                MemberState::Container(container) if member.component == BAG_COMPONENT => {
                    if let Some(items) = &container.items {
                        items.apply_to(&mut self.bag);
                    }
                }
                MemberState::LootTracker(LootTrackerState {
                    loot: Some(loot), ..
                }) => self.own_loot.clone_from(&loot.elements),
                MemberState::ProgressionPoints(ProgressionPointState {
                    pool_ids,
                    pool_counts,
                    point_entries,
                    ..
                }) => {
                    if let Some(ids) = pool_ids {
                        ids.apply_to(&mut self.pool_ids);
                    }
                    if let Some(counts) = pool_counts {
                        counts.apply_to(&mut self.pool_counts);
                    }
                    if let Some(points) = point_entries {
                        points.apply_to(&mut self.points);
                    }
                }
                MemberState::Abilities(AbilityState {
                    persistent: Some(abilities),
                    ..
                }) => {
                    self.ability_tables.clone_from(&abilities.tables);
                }
                MemberState::Attributes(AttributeState {
                    persistent: Some(points),
                    ..
                }) => self.unspent_attributes = Some(points.unspent),
                MemberState::Achievement(state) => match &state.bits {
                    Some(AchievementBits::Full(full)) => {
                        self.achievements.clone_from(&full.elements);
                    }
                    Some(AchievementBits::Changes(changes)) => {
                        for change in changes {
                            let byte = change.byte as usize;
                            if byte >= self.achievements.len() {
                                self.achievements.resize(byte + 1, 0);
                            }
                            self.achievements[byte] = change.value;
                        }
                    }
                    None => {}
                },
                MemberState::Recorded {
                    class: FACTION_TYPE_INDEX,
                    body,
                } => {
                    if let Ok(Some(faction)) = FactionStateChange::faction_in(body) {
                        self.faction = faction;
                    }
                }
                MemberState::GameEvents(state) => {
                    if let Some(events) = &state.game_events {
                        events.apply_to(&mut self.game_events);
                    }
                }
                MemberState::Progression(progression) => {
                    self.own_level = progression.level.or(self.own_level);
                }
                MemberState::Currency(CurrencyState { coins }) => {
                    self.own_coins = coins.unwrap_or(self.own_coins);
                }
                MemberState::CategoricalProgression(state) => {
                    if let Some(ids) = &state.progression_ids {
                        ids.apply_to(&mut self.progression_ids);
                    }
                    if let Some(ranks) = &state.ranks {
                        ranks.apply_to(&mut self.progression_ranks);
                    }
                    if let Some(points) = &state.points {
                        points.apply_to(&mut self.progression_points);
                    }
                }
                MemberState::Fishing(state) => {
                    let last = state
                        .transitions
                        .as_ref()
                        .and_then(|steps| steps.elements.last())
                        .copied();
                    if last.is_some() && last != self.fishing {
                        self.fishing = last;
                        self.fishing_owed = true;
                    }
                }
                MemberState::Alc(state) => {
                    self.own_posture = state.posture().ok().flatten().or(self.own_posture);
                }
                MemberState::PerformancePlayer(state) => {
                    self.performance = state.performance.or(self.performance);
                }
                MemberState::StatusEffects(effects) => {
                    if let Some(local) = &effects.local {
                        local.apply_to(&mut self.own_effects);
                    }
                    if let Some(light) = &effects.lightweight {
                        light.apply_to(&mut self.own_light_effects);
                    }
                }
                MemberState::Mount(mount) => {
                    self.mounted = mount.mounted.unwrap_or(self.mounted);
                    self.mount_id = mount.mount_id.or(self.mount_id);
                    self.no_mount_here = mount.in_exclusion_volume.unwrap_or(self.no_mount_here);
                }
                MemberState::Vitals(vitals) => {
                    if let Some(slot) = &vitals.slot_0 {
                        self.own_health = slot.health_amount.or(self.own_health);
                        self.own_health_max = slot.health_max.or(self.own_health_max);
                    }
                }
                MemberState::Paperdoll(paperdoll) => {
                    if let Some(owner) = &paperdoll.owner {
                        if let Some(items) = &owner.visible_items {
                            items.apply_to(&mut self.worn_visible);
                        }
                        if let Some(items) = &owner.hidden_items {
                            items.apply_to(&mut self.worn_hidden);
                        }
                        if let Some(slots) = &owner.hidden_slots {
                            slots.apply_to(&mut self.worn_hidden_slots);
                        }
                        if let Some(durability) = &owner.visible_durability {
                            durability.apply_to(&mut self.worn_visible_durability);
                        }
                        if let Some(durability) = &owner.hidden_durability {
                            durability.apply_to(&mut self.worn_hidden_durability);
                        }
                        let ammo = [owner.main_hand_ammo_1, owner.main_hand_ammo_2];
                        for (shots, loaded) in self.loaded_shots.iter_mut().zip(ammo) {
                            *shots = loaded.map_or(*shots, |loaded| loaded.count);
                        }
                    }
                    if let Some(active) = paperdoll.public.as_ref().and_then(|public| public.active)
                    {
                        self.active_slots = active;
                    }
                    if let Some(slots) = paperdoll
                        .public
                        .as_ref()
                        .and_then(|public| public.visible_slots.as_ref())
                    {
                        slots.apply_to(&mut self.worn_visible_slots);
                    }
                }
                _ => {}
            }
        }
    }

    /// A world whose own loot tracker lists `loot` and whose bag holds `bag`.
    #[cfg(test)]
    pub(crate) fn with_loot(loot: Vec<TrackedLoot>, bag: Vec<ItemRecord>) -> Self {
        Self {
            own_loot: loot,
            bag,
            ..Self::default()
        }
    }

    /// A world whose own worn items are `worn` (by paperdoll slot) and whose bag holds `bag`.
    #[cfg(test)]
    pub(crate) fn with_items(
        worn: impl IntoIterator<Item = (u32, ItemRecord)>,
        bag: Vec<ItemRecord>,
    ) -> Self {
        let (worn_hidden_slots, worn_hidden) = worn.into_iter().unzip();
        Self {
            worn_hidden_slots,
            worn_hidden,
            bag,
            ..Self::default()
        }
    }

    /// This world with the own character at `place` in the level `folder`, a private instance of
    /// the phase `phase`.
    #[cfg(test)]
    pub(crate) fn in_instance(self, folder: &'static str, phase: u64, place: [f32; 3]) -> Self {
        let [x, y, z] = place;
        Self {
            level_folder: Some(folder),
            instance_phase: phase,
            own_state: Some(KeptState {
                place: InputPosition::from_metres(x, y, z),
                ..KeptState::default()
            }),
            ..self
        }
    }

    /// A world of the entity `own_id` whose holdings read the own states `states`.
    #[cfg(test)]
    pub(crate) fn with_own_states(own_id: [u8; RAW_ID_LEN], states: &[MemberState]) -> Self {
        let mut world = Self::default();
        world.holdings.enter(own_id);
        for state in states {
            world.holdings.read(state);
        }
        world
    }

    /// A world whose character is signed up for the war of `territory` as a defender.
    #[cfg(test)]
    pub(crate) fn signed_up_for(territory: u16, on_roster: u8) -> Self {
        use nw_messages::keyed_list::KeyedList;
        use nw_messages::war_roster::{SignupData, TerritoryInteractorState};
        use nw_messages::war_signup::SIDE_DEFENDER;

        let signup = SignupData {
            company: [1; RAW_ID_LEN],
            side: SIDE_DEFENDER,
            on_roster,
            flag: 0,
        };
        let state = MemberState::TerritoryInteractor(Box::new(TerritoryInteractorState {
            signups: Some(KeyedList::full(1, vec![(territory, signup)])),
            ..TerritoryInteractorState::default()
        }));
        Self::with_own_states([1; RAW_ID_LEN], &[state])
    }

    /// A world whose character has the access `access` to `territory`.
    #[cfg(test)]
    pub(crate) fn with_access(territory: u16, access: u32) -> Self {
        let mut world = Self::default();
        world.holdings.read_access(territory, access);
        world
    }

    /// A world of a player of faction `faction` and company `company` with `coins`, whose server
    /// told the claims `claims`.
    #[cfg(test)]
    pub(crate) fn with_claims(
        faction: u8,
        company: [u8; RAW_ID_LEN],
        coins: u64,
        claims: &LandClaimManagerState,
    ) -> Self {
        use nw_messages::social::states::GuildsState;

        let guild = MemberState::Guilds(Box::new(GuildsState {
            guild_id: Some(company),
            ..GuildsState::default()
        }));
        let mut world = Self::with_own_states([1; RAW_ID_LEN], &[guild]);
        world.faction = faction;
        world.own_coins = coins;
        world.claims.read(claims);
        world
    }

    /// A world of the character `own` with the holdings `holdings`.
    #[cfg(test)]
    pub(crate) fn of_character(own: &str, holdings: Holdings) -> Self {
        let mut world = Self {
            holdings,
            ..Self::default()
        };
        world.play_as(own.to_owned());
        world
    }

    /// What the own character holds besides its bag.
    pub const fn holdings(&self) -> &Holdings {
        &self.holdings
    }

    /// What the server tells of the territories.
    pub const fn claims(&self) -> &Claims {
        &self.claims
    }

    /// What the bot knows of the players it deals with.
    pub const fn social(&self) -> &Social {
        &self.social
    }

    /// The offers of the store the client read, or why it has none.
    pub fn store(&self) -> Result<&Catalog, &str> {
        let read = self
            .store
            .as_ref()
            .ok_or("the client did not read the store")?;
        read.as_ref().map_err(String::as_str)
    }

    /// The client read the store: `store` is its offers, or why it got none.
    pub fn read_store(&mut self, store: Result<Catalog, String>) {
        self.store = Some(store);
    }

    /// The bot plays the character `own` (its id as UUID text).
    pub fn play_as(&mut self, own: String) {
        self.social.play_as(own);
    }

    /// A world with the bag `bag` and the dealings `social`.
    #[cfg(test)]
    pub(crate) fn with_social(bag: Vec<ItemRecord>, social: Social) -> Self {
        Self {
            social,
            ..Self::with_items([], bag)
        }
    }

    /// The own mount (CRC-32 of its lowercase id); `None` with no mount.
    pub fn own_mount(&self) -> Option<u32> {
        self.mount_id.filter(|mount| *mount != NO_MOUNT)
    }

    /// Whether the own bag is known and has no empty slot.
    pub fn bag_full(&self) -> bool {
        !self.bag.is_empty() && self.bag.iter().all(|item| item.quantity > 0)
    }

    /// The bags of the own loot tracker that hold loot not taken yet.
    pub fn loot_bags(&self) -> impl Iterator<Item = &TrackedLoot> {
        self.own_loot.iter().filter(|bag| bag.state == LOOT_ROLLED)
    }

    /// The own bag, by bag slot (an empty slot has quantity 0).
    pub fn bag(&self) -> &[ItemRecord] {
        &self.bag
    }

    /// The worn item in paperdoll slot `slot`.
    pub fn worn(&self, slot: u32) -> Option<&ItemRecord> {
        let visible = self.worn_visible_slots.iter().zip(&self.worn_visible);
        let hidden = self.worn_hidden_slots.iter().zip(&self.worn_hidden);
        visible
            .chain(hidden)
            .find(|(at, record)| **at == slot && record.quantity > 0)
            .map(|(_, record)| record)
    }

    /// The durability the worn item in paperdoll slot `slot` has and its full one; `None` with
    /// no item there or for an item that has none.
    pub fn worn_durability(&self, slot: u32) -> Option<(u32, u32)> {
        let of = |slots: &[u32], items: &[ItemRecord], left: &[u32]| {
            let at = slots.iter().position(|worn| *worn == slot)?;
            let item = items.get(at)?;
            let now = left.get(at).copied().unwrap_or(item.durability);
            (item.quantity > 0 && item.max_durability > 0).then_some((now, item.max_durability))
        };
        of(
            &self.worn_visible_slots,
            &self.worn_visible,
            &self.worn_visible_durability,
        )
        .or_else(|| {
            of(
                &self.worn_hidden_slots,
                &self.worn_hidden,
                &self.worn_hidden_durability,
            )
        })
    }

    /// The durability all worn items lack.
    pub fn worn_damage(&self) -> u32 {
        self.worn_visible_slots
            .iter()
            .chain(&self.worn_hidden_slots)
            .filter_map(|slot| self.worn_durability(*slot))
            .map(|(now, full)| full.saturating_sub(now))
            .sum()
    }

    /// The durability all bag items lack.
    pub fn bag_damage(&self) -> u32 {
        self.bag
            .iter()
            .filter(|item| item.quantity > 0)
            .map(|item| item.max_durability.saturating_sub(item.durability))
            .sum()
    }

    /// The own repair parts: the rank and the points inside it of the progression
    /// [`REPAIR_PARTS`]; none until the character got its first ones.
    pub fn repair_parts(&self) -> (u16, u64) {
        self.progression(REPAIR_PARTS)
    }

    /// The rank and the points inside it of the own progression `name`; none until the character
    /// got its first ones.
    pub fn progression(&self, name: &str) -> (u16, u64) {
        let id = lowercase_crc32(name);
        self.progression_ids
            .iter()
            .position(|progression| *progression == id)
            .map_or((0, 0), |at| {
                let rank = self.progression_ranks.get(at).copied();
                let points = self.progression_points.get(at).copied();
                (rank.unwrap_or_default(), points.unwrap_or_default())
            })
    }

    /// The repair kits of the bag: each tier with how many kits of it the bag holds.
    pub fn repair_kits(&self) -> impl Iterator<Item = (u32, u32)> {
        REPAIR_KITS
            .into_iter()
            .map(|(kit, tier)| (tier, self.count_of(kit)))
            .filter(|(_, count)| *count > 0)
    }

    /// Whether paperdoll slot `slot` is in use: a weapon slot of the weapon in the hand.
    pub fn in_hand(&self, slot: u32) -> bool {
        self.active_slots.holds(slot)
    }

    /// The shots loaded in the weapon in the hand.
    pub fn loaded_shots(&self) -> u8 {
        WEAPON_SLOTS
            .into_iter()
            .zip(self.loaded_shots)
            .find(|(option, _)| self.in_hand(*option))
            .map_or(0, |(_, shots)| shots)
    }

    /// Whether the status effect of key `key` is on the own character.
    pub fn has_effect(&self, key: u16) -> bool {
        self.own_effects.contains_key(&key) || self.own_light_effects.contains_key(&key)
    }

    /// Whether the own character has the achievement of bit `bit`.
    pub fn has_achievement(&self, bit: u32) -> bool {
        self.achievements
            .get((bit / u8::BITS) as usize)
            .is_some_and(|byte| byte & (1 << (bit % u8::BITS)) != 0)
    }

    /// The own faction; 0: none.
    pub const fn faction(&self) -> u8 {
        self.faction
    }

    /// A world whose own reward track has `rewards` and the `taken` slots
    /// ([`Holdings::with_reward_track`]).
    #[cfg(test)]
    pub(crate) fn with_reward_track(rewards: &[(u32, u8)], taken: &[u8]) -> Self {
        Self {
            holdings: Holdings::with_reward_track(rewards, taken),
            ..Self::default()
        }
    }

    /// This world with the own character in team `team`.
    #[cfg(test)]
    pub(crate) fn on_team(mut self, team: u8) -> Self {
        self.own_team = Some(team);
        self
    }

    /// This world with one piece of the item `item` worn in the paperdoll slot `slot`.
    #[cfg(test)]
    pub(crate) fn wearing(mut self, slot: u32, item: u32) -> Self {
        self.worn_hidden_slots.push(slot);
        self.worn_hidden.push(ItemRecord {
            item_index: item,
            quantity: 1,
            ..ItemRecord::default()
        });
        self
    }

    /// A world whose own character has the shown level `level` and the achievements `bits`.
    #[cfg(test)]
    pub(crate) fn with_progress(level: u32, bits: &[u32]) -> Self {
        let len = bits.iter().max().map_or(0, |bit| bit / u8::BITS + 1);
        let mut achievements = vec![0; len as usize];
        for bit in bits {
            achievements[(bit / u8::BITS) as usize] |= 1 << (bit % u8::BITS);
        }
        Self {
            own_level: level.checked_sub(1),
            achievements,
            ..Self::default()
        }
    }

    /// The own character level as the client shows it. Retail sends the level only above the
    /// first one.
    pub fn level(&self) -> u32 {
        self.own_level.unwrap_or_default() + 1
    }

    /// The last step of the own fishing and its sequence.
    pub fn fishing(&self) -> Option<(u16, FishingState)> {
        self.fishing.map(|step| (step.sequence, step.state))
    }

    /// Whether the own character rides.
    pub const fn mounted(&self) -> bool {
        self.mounted
    }

    /// Whether the own character has a mount and stands where it may summon it.
    pub fn may_ride(&self) -> bool {
        !self.no_mount_here && self.mount_id.is_some_and(|id| id != NO_MOUNT)
    }

    /// The folder name of the level the character is in (`ftue_v2`), once the server named it.
    pub const fn level_folder(&self) -> Option<&'static str> {
        self.level_folder
    }

    /// How many of each item (client item index) the own bag holds.
    pub fn held_items(&self) -> BTreeMap<u32, u32> {
        social::counts(self.bag())
    }

    /// The bag ([`World::held_items`]) and the coins the bot has once both sides confirm the
    /// open trade.
    pub fn after_trade(&self) -> (BTreeMap<u32, u32>, u64) {
        let trade = self.social.trade();
        let mut items = self.held_items();
        for (item, count) in &trade.other.items {
            *items.entry(*item).or_default() += count;
        }
        for (item, count) in &trade.own.items {
            if let Some(held) = items.get_mut(item) {
                *held = held.saturating_sub(*count);
            }
        }
        items.retain(|_, count| *count > 0);
        let coins = (self.own_coins + trade.other.coins).saturating_sub(trade.own.coins);
        (items, coins)
    }

    /// The own coins, hundredths.
    pub const fn coins(&self) -> u64 {
        self.own_coins
    }

    /// The own health, once the vitals named it.
    pub const fn own_health(&self) -> Option<f32> {
        self.own_health
    }

    /// The own health as a share of its maximum, 0 to 1, once the vitals named both.
    pub fn health_share(&self) -> Option<f32> {
        let max = self.own_health_max.filter(|max| *max > 0.0)?;
        Some((self.own_health? / max).clamp(0.0, 1.0))
    }

    /// Whether the own point `point` of pool `pool` is bought.
    pub fn owns_point(&self, pool: u32, point: u32) -> bool {
        self.points
            .iter()
            .any(|entry| entry.pool == pool && entry.point == point && entry.level > 0)
    }

    /// Whether the bot wears an item of client item index `index`.
    pub fn wears(&self, index: u32) -> bool {
        self.worn_visible
            .iter()
            .chain(&self.worn_hidden)
            .any(|record| record.quantity > 0 && record.item_index == index)
    }

    /// Whether the bot owns an item of client item index `index`: in its bag or worn.
    pub fn owns(&self, index: u32) -> bool {
        self.wears(index)
            || self
                .bag
                .iter()
                .any(|record| record.quantity > 0 && record.item_index == index)
    }

    /// How many items of client item index `index` the own bag holds.
    pub fn count_of(&self, index: u32) -> u32 {
        self.bag
            .iter()
            .filter(|record| record.item_index == index)
            .map(|record| record.quantity)
            .sum()
    }

    /// The unspent points of the own pool `pool`, once its pool came.
    pub fn pool_points(&self, pool: u32) -> Option<u16> {
        let index = self.pool_ids.iter().position(|id| *id == pool)?;
        self.pool_counts.get(index).copied()
    }

    /// How many points of the own pool `pool` hold a point.
    pub fn spent_points(&self, pool: u32) -> usize {
        self.points
            .iter()
            .filter(|entry| entry.pool == pool && entry.level > 0)
            .count()
    }

    /// The place of the ability table `table` in the own ability state: the table of a 2701.
    pub fn ability_table(&self, table: u32) -> Option<u16> {
        let index = self
            .ability_tables
            .iter()
            .position(|known| known.table == table)?;
        u16::try_from(index).ok()
    }

    /// The first own ability table whose pool holds spent points: its id, which is the pool's, and
    /// its place in the own ability state, as a mastery respec names it.
    pub fn spent_ability_table(&self) -> Option<(u32, u16)> {
        self.ability_tables
            .iter()
            .find(|known| self.spent_points(known.table) > 0)
            .and_then(|known| Some((known.table, self.ability_table(known.table)?)))
    }

    /// The abilities mapped in the slots of the own ability table `table` (0: an empty slot).
    pub fn mapped(&self, table: u32) -> Vec<u32> {
        self.ability_tables
            .iter()
            .find(|known| known.table == table)
            .map(|known| known.slots.iter().map(|slot| slot.ability).collect())
            .unwrap_or_default()
    }

    /// The own unspent attribute points, once the attribute state came.
    pub const fn unspent_attributes(&self) -> Option<u32> {
        self.unspent_attributes
    }

    /// The living players in view, with a place, of another team of the own game mode than
    /// the own team (none while the bot is in no team): the duel opponent, the match enemies
    /// (retail duel: the own player team 0 and the opponent team 1, then the other way round).
    pub fn opponents(&self) -> impl Iterator<Item = (u64, &Seen)> {
        let own_team = self.own_team();
        self.entities
            .iter()
            .filter(move |(_, seen)| {
                let other_team = seen
                    .team
                    .zip(own_team)
                    .is_some_and(|(team, own)| team != NO_TEAM && team != own);
                other_team && !seen.dead && seen.place.is_some()
            })
            .map(|(entity, seen)| (*entity, seen))
    }

    /// Whether the player or creature of the facet entity `facet` is in view and lives.
    pub fn lives(&self, facet: u64) -> bool {
        self.entities
            .values()
            .any(|seen| seen.facet == Some(facet) && !seen.dead)
    }

    /// The entities in view that are no mobs, with a card and a place: the facet entity, the
    /// place (east and north) and what else is seen of it.
    pub fn cards(&self) -> impl Iterator<Item = (u64, [f32; 2], &Seen)> {
        self.entities
            .values()
            .filter(|seen| !seen.mob)
            .filter_map(|seen| {
                let place = seen.place?;
                Some((seen.facet?, [place.x, place.y], seen))
            })
    }

    /// The own visible gear: the item index in each paperdoll slot others see.
    pub fn visible_gear(&self) -> BTreeMap<u32, u32> {
        let items = self.worn_visible.iter().map(|item| item.item_index);
        self.worn_visible_slots.iter().copied().zip(items).collect()
    }

    /// The players in view at death's door, with a place, that are in no other team of the own
    /// game mode.
    pub fn downed_fellows(&self) -> impl Iterator<Item = (u64, &Seen)> {
        let own_team = self.own_team();
        self.entities
            .iter()
            .filter(move |(entity, seen)| {
                let other_team = seen
                    .team
                    .zip(own_team)
                    .is_some_and(|(team, own)| team != NO_TEAM && team != own);
                seen.downed
                    && !other_team
                    && seen.place.is_some()
                    && Some(**entity) != self.own_entity
            })
            .map(|(entity, seen)| (*entity, seen))
    }

    /// The other living players in view, with a place, that are no opponents
    /// ([`World::opponents`]): in an expedition, the own group.
    pub fn fellow_players(&self) -> impl Iterator<Item = (u64, &Seen)> {
        let own_entity = self.own_entity;
        let opponents: BTreeSet<u64> = self.opponents().map(|(entity, _)| entity).collect();
        self.entities
            .iter()
            .filter(move |(entity, seen)| {
                seen.team.is_some()
                    && !seen.dead
                    && seen.place.is_some()
                    && Some(**entity) != own_entity
                    && !opponents.contains(entity)
            })
            .map(|(entity, seen)| (*entity, seen))
    }

    /// The entities and places of the own objectives' POIs that are in view.
    pub fn quest_places(&self) -> Vec<(u64, WorldPosition)> {
        self.quest_pois
            .values()
            .filter_map(|poi| {
                self.entities
                    .iter()
                    .find(|(_, seen)| seen.facet == Some(*poi))
                    .and_then(|(entity, seen)| seen.place.map(|place| (*entity, place)))
            })
            .collect()
    }

    /// The gatherables in view that can be gathered and have a place: the spawned nodes (retail
    /// sends a node of the level's own plants as its id alone, with no place and no controller;
    /// the client takes those from its level data).
    pub fn gatherables(&self) -> impl Iterator<Item = (u64, &Seen)> {
        self.entities
            .iter()
            .filter(|(_, seen)| {
                !seen.mob && seen.gatherable == Some(HEALTHY_GATHERABLE) && seen.place.is_some()
            })
            .map(|(entity, seen)| (*entity, seen))
    }

    /// The places of the remains in view that can be skinned: a dead mob whose gatherable is
    /// whole.
    pub fn remains(&self) -> impl Iterator<Item = [f32; 3]> {
        self.entities
            .values()
            .filter(|seen| seen.mob && seen.dead && seen.gatherable == Some(HEALTHY_GATHERABLE))
            .filter_map(|seen| seen.place)
            .map(|place| [place.x, place.y, place.z()])
    }

    /// The object in view nearest to `place` within `within_m`: an entity that is no living mob
    /// and no player.
    fn nearest_object(&self, place: [f32; 3], within_m: f32) -> Option<&Seen> {
        self.entities
            .values()
            .filter(|seen| (!seen.mob || seen.dead) && seen.team.is_none() && seen.id.is_some())
            .filter_map(|seen| {
                let at = seen.place?;
                let away = (at.x - place[0])
                    .hypot(at.y - place[1])
                    .hypot(at.z() - place[2]);
                (away <= within_m).then_some((away, seen))
            })
            .min_by(|(a_away, a), (b_away, b)| {
                // An object that can be gathered comes before what stands next to it.
                (a.gatherable.is_none(), *a_away)
                    .partial_cmp(&(b.gatherable.is_none(), *b_away))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(_, seen)| seen)
    }

    /// The card id of the object in view at `place`, within `within_m`.
    pub fn object_at(&self, place: [f32; 3], within_m: f32) -> Option<[u8; RAW_ID_LEN]> {
        self.nearest_object(place, within_m)?.id
    }

    /// The card id of the object in view with the level id `gde_id`.
    pub fn card_of(&self, gde_id: u64) -> Option<[u8; RAW_ID_LEN]> {
        let prefix = gde_id.to_le_bytes();
        self.entities
            .values()
            .filter_map(|seen| seen.id)
            .find(|id| id.starts_with(&prefix))
    }

    /// The object in view nearest to `here` (east and north) whose card names the slice asset
    /// `asset`.
    pub fn nearest_of_asset(&self, asset: [u8; RAW_ID_LEN], here: [f32; 2]) -> Option<GuideObject> {
        self.nearest_where(here, |seen| seen.asset == Some(asset))
    }

    /// The object in view nearest to `here` (east and north) whose card id starts with the bytes
    /// of the level id `gde_id`.
    pub fn nearest_of_id(&self, gde_id: u64, here: [f32; 2]) -> Option<GuideObject> {
        let prefix = gde_id.to_le_bytes();
        self.nearest_where(here, |seen| {
            seen.id.is_some_and(|id| id.starts_with(&prefix))
        })
    }

    /// The structure of the raid `own_raid` in view nearest to `here` that takes resources: a
    /// foundation or a ruin.
    pub fn unbuilt_structure(&self, own_raid: u64, here: [f32; 2]) -> Option<GuideObject> {
        self.nearest_where(here, |seen| {
            seen.owner_raid == Some(own_raid) && seen.takes_resources()
        })
    }

    /// The own camp in view, while it takes resources.
    pub fn unbuilt_camp(&self, here: [f32; 2]) -> Option<GuideObject> {
        let camp = self.holdings.camp()?;
        self.nearest_where(here, |seen| seen.id == Some(camp) && seen.takes_resources())
    }

    /// The damaged structure of the raid `own_raid` in view nearest to `here`.
    pub fn damaged_structure(&self, own_raid: u64, here: [f32; 2]) -> Option<GuideObject> {
        self.nearest_where(here, |seen| {
            seen.owner_raid == Some(own_raid)
                && seen.build_state.is_some()
                && !seen.dead
                && seen
                    .health
                    .zip(seen.health_max)
                    .is_some_and(|(health, most)| health < most)
        })
    }

    /// The object in view nearest to `here` (east and north) that `fits`.
    fn nearest_where(&self, here: [f32; 2], fits: impl Fn(&Seen) -> bool) -> Option<GuideObject> {
        self.entities
            .values()
            .filter(|seen| fits(seen))
            .filter_map(|seen| {
                let (place, id) = (seen.place?, seen.id?);
                let (gde_id, _) = id.split_first_chunk()?;
                Some(GuideObject {
                    place: [place.x, place.y, place.z()],
                    id: Some(u64::from_le_bytes(*gde_id)),
                    tags: Vec::new(),
                })
            })
            .min_by(|a, b| distance(here, flat(a.place)).total_cmp(&distance(here, flat(b.place))))
    }

    /// Whether the gatherable in view at `place`, within `within_m`, is spent.
    pub fn spent_at(&self, place: [f32; 3], within_m: f32) -> bool {
        self.nearest_object(place, within_m)
            .and_then(|seen| seen.gatherable)
            .is_some_and(|state| state != HEALTHY_GATHERABLE)
    }

    /// Whether `object` is a gatherable in view that is spent. The card of a used plant or stone
    /// names no place, only the object's id.
    pub fn is_spent(&self, object: &GuideObject, within_m: f32) -> bool {
        let of_card = object.id.and_then(|id| {
            let prefix = id.to_le_bytes();
            let mut seen = self.entities.values();
            seen.find(|seen| seen.id.is_some_and(|id| id.starts_with(&prefix)))?
                .gatherable
        });
        of_card.is_some_and(|state| state != HEALTHY_GATHERABLE)
            || self.spent_at(object.place, within_m)
    }

    /// Whether the gatherable in view at `place`, within `within_m`, is whole: a plant to gather,
    /// a lever nobody used, a closed gate.
    pub fn whole_at(&self, place: [f32; 3], within_m: f32) -> bool {
        self.nearest_object(place, within_m)
            .and_then(|seen| seen.gatherable)
            .is_some_and(|state| state == HEALTHY_GATHERABLE)
    }

    /// The id of the card in view whose id starts with `prefix`.
    pub fn card_with_prefix(&self, prefix: &[u8]) -> Option<[u8; RAW_ID_LEN]> {
        self.entities
            .values()
            .filter_map(|seen| seen.id)
            .find(|id| id.starts_with(prefix))
    }

    /// The musical performance the own character plays in, once it is in view.
    pub fn own_performance(&self) -> Option<&Seen> {
        let id = self.performance.filter(|id| *id != NO_PERFORMANCE)?;
        self.entities
            .get(&id)
            .or_else(|| self.entities.values().find(|seen| seen.facet == Some(id)))
    }

    /// The living enemies in view that have a place: the mobs and the [`Self::opponents`].
    pub fn enemies(&self) -> impl Iterator<Item = (u64, &Seen)> {
        self.entities
            .iter()
            .filter(|(_, seen)| seen.mob && !seen.dead && seen.place.is_some())
            .map(|(entity, seen)| (*entity, seen))
            .chain(self.opponents())
    }

    /// Whether `entity` in view is more than [`OUTMATCH_LEVELS`] above the own character.
    pub fn outmatched_by(&self, entity: u64) -> bool {
        self.entities
            .get(&entity)
            .and_then(|seen| seen.level)
            .is_some_and(|level| level > self.level() + OUTMATCH_LEVELS)
    }

    /// Whether a mob lies dead within `within_m` of `place`.
    pub fn has_dead_mob(&self, place: [f32; 2], within_m: f32) -> bool {
        self.entities.values().any(|seen| {
            seen.mob
                && seen.dead
                && seen
                    .place
                    .is_some_and(|at| distance([at.x, at.y], place) <= within_m)
        })
    }

    /// Keeps the invites of the own groups state (a full list replaces the last one) and of the
    /// own generic invite state (all zero: none) of `update`.
    fn read_own_invites(&mut self, update: &SlotUpdate) {
        for member in &update.members {
            match &member.state {
                MemberState::Groups(GroupsState {
                    group_id,
                    raid_id,
                    inbound_invites,
                    next_abandon_vote_ns,
                    ..
                }) => {
                    if let Some(next_ns) = next_abandon_vote_ns {
                        self.vote_news.next_at(*next_ns);
                    }
                    self.group_raid = raid_id.unwrap_or(self.group_raid);
                    if let Some(invites) = inbound_invites {
                        self.group_invites =
                            invites.elements.iter().map(|data| data.invite).collect();
                    }
                    if let Some(group) = group_id {
                        self.own_group = (*group != [0; RAW_ID_LEN]).then_some(*group);
                    }
                }
                MemberState::GenericInvite(state) => {
                    if let Some(id) = state.invite_id {
                        self.generic_invite = id != [0; RAW_ID_LEN];
                    }
                }
                _ => {}
            }
        }
    }

    /// Keeps the points of the world map of `update`.
    fn read_map_points(&mut self, update: &SlotUpdate) -> Result<(), WorldError> {
        for body in recorded(
            update,
            GLOBAL_MAP_DATA_COMPONENT,
            GLOBAL_MAP_DATA_TYPE_INDEX,
        ) {
            let points =
                GlobalMapDataState::points_in(body).map_err(|source| WorldError::Message {
                    type_index: GLOBAL_MAP_DATA_TYPE_INDEX,
                    source,
                })?;
            if let Some(points) = points {
                points.apply_to(&mut self.map_points);
            }
        }
        Ok(())
    }

    /// Keeps the sections of the own quick courses of `update`.
    fn read_own_course(&mut self, update: &SlotUpdate) -> Result<(), WorldError> {
        for body in recorded(
            update,
            QUICK_COURSE_STATE_COMPONENT,
            QUICK_COURSE_STATE_TYPE_INDEX,
        ) {
            let sections =
                QuickCourseState::sections_in(body).map_err(|source| WorldError::Message {
                    type_index: QUICK_COURSE_STATE_TYPE_INDEX,
                    source,
                })?;
            if let Some(sections) = sections {
                sections.apply_to(&mut self.course_sections);
            }
        }
        Ok(())
    }

    /// The charge of the own heart rune, percent.
    pub const fn rune_charge(&self) -> u8 {
        self.rune_charge
    }

    /// The points of the world map, by their key.
    pub const fn map_points(&self) -> &BTreeMap<u64, MapPoint> {
        &self.map_points
    }

    /// The last game events of the own character: when (ns since 1970-01-01) and the id.
    pub fn game_events(&self) -> impl Iterator<Item = (u64, u32)> + '_ {
        self.game_events
            .iter()
            .map(|event| (event.time_ns, event.event))
    }

    /// The next section of the quick course `course` (CRC-32 of its lowercase id) while the own
    /// character runs it.
    pub fn course_section(&self, course: u32) -> Option<u8> {
        self.course_sections.get(&course).copied()
    }

    /// The object in view nearest to `here`, within `within_m` of `centre`, that is whole and
    /// that `gatherable_of` names a gatherable for, by its slice asset and its place, with that
    /// gatherable.
    pub fn whole_object_of<'g>(
        &self,
        here: [f32; 2],
        (centre, within_m): ([f32; 2], f32),
        gatherable_of: impl Fn(&[u8; RAW_ID_LEN], [f32; 3]) -> Option<&'g str>,
    ) -> Option<([f32; 3], &'g str)> {
        self.entities
            .values()
            .filter(|seen| seen.gatherable == Some(HEALTHY_GATHERABLE))
            .filter_map(|seen| {
                let place = seen.place?;
                let place = [place.x, place.y, place.z()];
                Some((place, gatherable_of(&seen.asset?, place)?))
            })
            .filter(|(place, _)| distance(flat(*place), centre) <= within_m)
            .min_by(|(a, _), (b, _)| distance(here, flat(*a)).total_cmp(&distance(here, flat(*b))))
    }

    /// A world whose map has `points`.
    #[cfg(test)]
    pub(crate) fn with_map_points(points: impl IntoIterator<Item = MapPoint>) -> Self {
        Self {
            map_points: points.into_iter().map(|point| (point.key, point)).collect(),
            ..Self::default()
        }
    }

    /// The own character runs the quick course `course`; `section` comes next.
    #[cfg(test)]
    pub(crate) fn run_course(&mut self, course: u32, section: u8) {
        self.course_sections.insert(course, section);
    }

    /// A game event `event` comes to the own character at `time_ns`.
    #[cfg(test)]
    pub(crate) fn add_game_event(&mut self, time_ns: u64, event: u32) {
        self.game_events.push(GameEventEntry {
            time_ns,
            event,
            ..GameEventEntry::default()
        });
    }

    /// Keeps the flags of the own arena state of `update`.
    fn read_own_arena(&mut self, update: &SlotUpdate) -> Result<(), WorldError> {
        for body in recorded(update, PLAYER_ARENA_COMPONENT, PLAYER_ARENA_TYPE_INDEX) {
            let state = PlayerArenaState::decode(body).map_err(|source| WorldError::Message {
                type_index: PLAYER_ARENA_TYPE_INDEX,
                source,
            })?;
            self.in_arena = state.in_arena.unwrap_or(self.in_arena);
            self.queued = state.queued.unwrap_or(self.queued);
        }
        Ok(())
    }

    /// Keeps what the game mode state of `update` tells of the bot's match.
    fn read_match(&mut self, update: &SlotUpdate) -> Result<(), WorldError> {
        for body in game_mode_bodies(update) {
            let (state, changes) = game_mode_state(body)?;
            self.run_ended |= sets_end_time(&state, &changes);
            if let Some(values) = state.values {
                self.match_view.values = values.elements.into_iter().collect();
            }
            for change in changes.values {
                match change.value {
                    Some(value) => self.match_view.values.insert(change.key, value),
                    None => self.match_view.values.remove(&change.key),
                };
            }
            if let Some(timers) = state.timers {
                self.match_view.timers = timers.elements.iter().map(|(name, _)| *name).collect();
            }
            for change in changes.timers {
                match change.value {
                    Some(_) => self.match_view.timers.insert(change.key),
                    None => self.match_view.timers.remove(&change.key),
                };
            }
            self.run_map.read(&state.level_map);
            if let Some(raids) = state.raids {
                raids.apply_to(&mut self.match_view.raids);
            }
            if let Some(participants) = state.participants {
                participants.apply_to(&mut self.participants);
            }
            if let Some(statuses) = state.statuses {
                statuses.apply_to(&mut self.statuses);
            }
        }
        Ok(())
    }

    /// Whether the match shows that the bot is ready.
    pub fn own_ready(&self) -> bool {
        self.participants
            .iter()
            .zip(&self.statuses)
            .any(|(player, status)| {
                Some(player.facet) == self.own_entity && status & READY_STATUS != 0
            })
    }

    /// The status of the matchmaking service and the id of the match it found for the bot.
    pub fn found_match(&self) -> Option<(u32, &str)> {
        let id = self.match_service.match_id.as_deref()?;
        (!id.is_empty()).then_some((self.match_service.status.unwrap_or_default(), id))
    }

    /// The own team of the bot's game mode.
    pub fn own_team(&self) -> Option<u8> {
        self.own_team.filter(|team| *team != NO_TEAM)
    }

    /// The game mode the bot is in (CRC-32 of its lowercase id).
    pub const fn running_mode(&self) -> Option<u32> {
        self.running_mode
    }

    /// The game mode entity of the own run, when the matchmaker made it: the client leaves such a
    /// run with 3309 and every other one with 926 (Observed: 5 of 5 and 0 of 34 kind 74 exits
    /// whose entry is in the capture came after a 5449).
    pub fn matched_run(&self) -> Option<ObjectRef> {
        self.running_entity.filter(|_| self.matched)
    }

    /// The mutation difficulty the server gave the own run; 0 for a normal one.
    pub const fn mutation_difficulty(&self) -> Option<u8> {
        self.mutation_difficulty
    }

    /// What the server told of a vote to leave the match.
    pub const fn vote_news(&self) -> &VoteNews {
        &self.vote_news
    }

    /// The bot goes into another match: the last vote is over.
    pub fn forget_vote(&mut self) {
        self.vote_news.forget();
    }

    /// What the server told of the bot's match.
    pub const fn match_view(&self) -> &MatchView {
        &self.match_view
    }

    /// The map of the run, when the server made its level.
    pub const fn run_map(&self) -> &RunMap {
        &self.run_map
    }

    /// The places (east and north, m) of the capture points in view that are not locked and that
    /// the raid `own` neither holds nor takes.
    pub fn open_capture_points(&self, own: Option<u64>) -> Vec<[f32; 2]> {
        self.entities
            .values()
            .filter(|seen| {
                seen.capture
                    .is_some_and(|(kind, side)| kind != CAPTURE_POINT_LOCKED && Some(side) != own)
            })
            .filter_map(|seen| seen.place)
            .map(|place| [place.x, place.y])
            .collect()
    }

    /// Keeps what a group message tells of the bot's war.
    const fn read_war(&mut self, push: &GroupPush) {
        match push {
            GroupPush::SiegeWarfareStarted { .. } => self.war_news.started = true,
            GroupPush::SiegeWarfareEnded { .. } => self.war_news.ended = true,
            GroupPush::SiegeWarfareCompleted { .. } => self.war_news.completed = true,
            _ => {}
        }
    }

    /// What the server told of the bot's war.
    pub const fn war_news(&self) -> WarNews {
        self.war_news
    }

    /// The raid of the own group.
    pub fn group_raid(&self) -> Option<u64> {
        Some(self.group_raid).filter(|raid| *raid > 0)
    }

    /// The own group, while the bot is in one.
    pub const fn own_group(&self) -> Option<[u8; RAW_ID_LEN]> {
        self.own_group
    }

    /// Whether the own arena state says the bot is in an instance.
    pub const fn in_arena(&self) -> bool {
        self.in_arena
    }

    /// Whether the own arena state says the bot's instance waits for its teleport.
    pub const fn queued(&self) -> bool {
        self.queued
    }

    /// The arena answers since the last take.
    pub fn take_arena_answers(&mut self) -> Vec<ArenaServerMsg> {
        std::mem::take(&mut self.arena_answers)
    }

    /// Whether a game mode state in view set its run's end time since the matchmaker's last
    /// sign-in or the last take.
    pub const fn run_has_ended(&self) -> bool {
        self.run_ended
    }

    /// Whether a game mode state in view set its run's end time since the last take.
    pub fn take_run_end(&mut self) -> bool {
        std::mem::take(&mut self.run_ended)
    }

    /// The first invite to the own player's group, from the own groups state.
    pub fn group_invite(&self) -> Option<[u8; RAW_ID_LEN]> {
        self.group_invites.first().copied()
    }

    /// Whether the own generic invite state names an invite (a duel challenge to the bot).
    pub const fn generic_invite(&self) -> bool {
        self.generic_invite
    }

    /// The own entity of the facet headers, once the entry named it.
    pub const fn own_entity(&self) -> Option<u64> {
        self.own_entity
    }

    /// The last system chat lines that came since the last take, oldest first.
    pub fn take_system_lines(&mut self) -> Vec<String> {
        self.system_lines.take()
    }

    /// Whether the player is in a match or a war with a score board.
    fn has_score_board(&self) -> bool {
        let in_match = MatchKind::WITH_BOARD
            .iter()
            .any(|kind| self.running_mode == Some(lowercase_crc32(kind.mode())));
        in_match || (self.war_news.started && !self.war_news.ended)
    }

    /// Whether the own spawn card came since the last entry: the client is in the game.
    pub const fn in_game(&self) -> bool {
        self.own_card_seen
    }

    /// How many entries (`ClientAddEntryMsg`) came: one per level.
    pub const fn entries(&self) -> u32 {
        self.entries
    }

    /// The own player's last state, by the kept-value rule.
    pub const fn own_state(&self) -> Option<&KeptState> {
        self.own_state.as_ref()
    }

    /// The phase of the private instance the character is in; 0 outside one.
    pub const fn instance_phase(&self) -> u64 {
        self.instance_phase
    }

    /// The phases of the sectors of the world.
    pub const fn sectors(&self) -> &SectorPhases {
        &self.sectors
    }

    /// The own player's place, as the server told it last.
    pub fn own_place(&self) -> Option<InputPosition> {
        self.own_state().and_then(|state| state.place)
    }

    /// Whether the own player swims.
    pub const fn swims(&self) -> bool {
        self.swims
    }

    /// The newest own state number the client received.
    pub fn own_state_number(&self) -> Option<u16> {
        self.own_state().and_then(|state| state.number)
    }

    /// Whether the server throttles the client's input.
    pub fn throttled(&self) -> bool {
        self.throttled == Some(true)
    }

    /// What the own vitals said last: `Some(true)` dead.
    pub const fn own_dead(&self) -> Option<bool> {
        self.own_dead
    }

    /// How the own body holds itself, as the server says.
    pub const fn own_posture(&self) -> Option<AlcPosture> {
        self.own_posture
    }

    /// What play brought the own character.
    pub const fn growth(&self) -> &Growth {
        &self.growth
    }

    /// Whether the bot lies at death's door: another player can raise it, and it cannot ask to
    /// respawn yet. A dead body does not, whatever the incapacitated state says.
    pub const fn own_downed(&self) -> bool {
        (self.own_downed || self.own_incapacitated) && !self.own_dead_block
    }

    /// How many deaths of the own character the server told: each one starts with a dead block,
    /// after death's door too.
    pub const fn own_deaths(&self) -> u32 {
        self.own_deaths
    }

    /// The entities in view, by entity number.
    pub const fn entities(&self) -> &BTreeMap<u64, Seen> {
        &self.entities
    }

    /// The interaction answers since the last take.
    pub fn take_interactions(&mut self) -> Vec<InteractionAnswer> {
        std::mem::take(&mut self.interactions)
    }
}

/// Whether the game mode state `state` or its changes `changes` set the run's end time
/// ([`END_TIME_VALUE`]).
fn sets_end_time(state: &GameModeState, changes: &GameModeChanges) -> bool {
    let end_time = lowercase_crc32(END_TIME_VALUE);
    let full = state.values.iter().flat_map(|values| &values.elements);
    let changed = changes
        .values
        .iter()
        .filter_map(|change| Some((change.key, change.value?)));
    full.copied()
        .chain(changed)
        .any(|(key, value)| key == end_time && value != 0)
}

/// The bodies of the states of class `class` in component `component` of `update`.
fn recorded(update: &SlotUpdate, component: u64, class: u64) -> impl Iterator<Item = &[u8]> {
    update
        .members
        .iter()
        .filter_map(move |member| match &member.state {
            MemberState::Recorded { class: own, body } if *own == class => {
                (member.component == component).then_some(body.as_slice())
            }
            _ => None,
        })
}

/// The bodies of the game mode states of `update`.
fn game_mode_bodies(update: &SlotUpdate) -> impl Iterator<Item = &[u8]> {
    update
        .members
        .iter()
        .filter_map(|member| match &member.state {
            MemberState::Recorded {
                class: GAME_MODE_TYPE_INDEX,
                body,
            } => Some(body.as_slice()),
            _ => None,
        })
}

/// The game mode state of the body `body` and its changed values and timers.
fn game_mode_state(body: &[u8]) -> Result<(GameModeState, GameModeChanges), WorldError> {
    let mut reader = Reader::new(body);
    GameModeState::read_changes(&mut reader)
        .and_then(|read| reader.finish().map(|()| read))
        .map_err(|source| WorldError::Message {
            type_index: GAME_MODE_TYPE_INDEX,
            source,
        })
}

/// The vitals id of the creature vitals of `update` (not the player's).
pub fn creature_vitals_id(update: &SlotUpdate) -> Option<u32> {
    update
        .members
        .iter()
        .find_map(|member| match &member.state {
            MemberState::Vitals(vitals) => vitals
                .slot_0
                .as_ref()
                .and_then(|slot| slot.vitals_id)
                .filter(|id| *id != PLAYER_VITALS_ID),
            _ => None,
        })
}

/// Whether `update` is the card of a mob: one with creature vitals, or one whose asset is its own
/// id (a mob with no slice: the client finds no asset for it).
pub fn is_mob_card(update: &SlotUpdate) -> bool {
    let Some(card) = update.card else {
        return false;
    };
    let self_named = card
        .asset
        .zip(card.gde_ref)
        .is_some_and(|(asset, raw_id)| asset.id == raw_id);
    creature_vitals_id(update).is_some() || self_named
}

/// Whether the vitals of `update` say that its player lies at death's door; `None` when they do
/// not say.
fn vitals_downed(update: &SlotUpdate) -> Option<bool> {
    vitals_blocks(update)
        .map(VitalsData::is_at_deaths_door)
        .last()
}

/// The life blocks of the vitals of `update`, in order.
fn vitals_blocks(update: &SlotUpdate) -> impl Iterator<Item = &VitalsData> {
    update
        .members
        .iter()
        .filter_map(|member| match &member.state {
            MemberState::Vitals(vitals) => vitals.slot_0.as_ref()?.vitals_data.as_ref(),
            _ => None,
        })
}

/// What the vitals of `update` say of its entity's life: dead with no health left or the dead
/// block, alive with health left; `None` when its vitals name neither.
pub fn vitals_dead(update: &SlotUpdate) -> Option<bool> {
    update
        .members
        .iter()
        .filter_map(|member| match &member.state {
            MemberState::Vitals(vitals) => {
                let slot = vitals.slot_0.as_ref()?;
                let dead_block = slot.vitals_data.as_ref().is_some_and(VitalsData::is_dead);
                match slot.health_amount {
                    Some(health) => Some(health <= 0.0 || dead_block),
                    None => dead_block.then_some(true),
                }
            }
            _ => None,
        })
        .reduce(|dead, also| dead || also)
}

/// Whether a player who `swam` or not before the own state `state` swims after it: from
/// [`SWIM_START_DISTANCE`] over the floor in deep enough water, until the floor or the end of the
/// water.
fn swims_after(swam: bool, state: &KeptState) -> bool {
    let least_distance = if swam { 1 } else { SWIM_START_DISTANCE };
    state
        .water_depth
        .is_some_and(|depth| depth >= SWIM_WATER_DEPTH)
        && state
            .ground_distance
            .is_some_and(|distance| distance >= least_distance)
}

#[cfg(test)]
pub(crate) mod tests {
    use nw_messages::facet::{INTERACTION_VALIDATED_TYPE_INDEX, InteractionValidatedMsg};
    use nw_messages::game_mode_participant::GameModeParticipantState;
    use nw_messages::generic_invite::GenericInviteState;
    use nw_messages::keyed_list::{ListIndex, MapChange};
    use nw_messages::music::MusicalPerformanceState;
    use nw_messages::objectives::ObjectivesState;
    use nw_messages::social::CharacterRef;
    use nw_messages::social::states::GroupInviteData;
    use nw_messages::territory_upkeep::{ACCESS_OF_A_MEMBER, TERRITORY_FACET_READY_TYPE_INDEX};
    use nw_messages::vitals::VitalsState;
    use nw_messages::{BodyCodec, BundleMember, FullList, ReplicatedList};
    use nw_reflect::{Envelope, TypeId};

    use super::*;
    use crate::holdings::Sign;

    const INVITE: [u8; RAW_ID_LEN] = [7; RAW_ID_LEN];

    #[test]
    fn a_player_swims_from_deep_water_to_the_floor() {
        const VERY_SHALLOW: u8 = 1;
        const DEEP: u8 = 3;
        const HIGH: u8 = 0xc1;
        let state = |ground_distance, water_depth| KeptState {
            ground_distance: Some(ground_distance),
            water_depth: Some(water_depth),
            ..KeptState::default()
        };
        assert!(!swims_after(false, &KeptState::default()), "not told");
        assert!(!swims_after(false, &state(HIGH, 0)), "it falls on land");
        assert!(!swims_after(false, &state(HIGH, VERY_SHALLOW)));
        assert!(
            !swims_after(false, &state(SWIM_START_DISTANCE - 1, SWIM_WATER_DEPTH)),
            "it stands in the water"
        );
        assert!(swims_after(false, &state(HIGH, SWIM_WATER_DEPTH)));
        assert!(swims_after(false, &state(HIGH, DEEP)));
        assert!(
            swims_after(true, &state(1, SWIM_WATER_DEPTH)),
            "near the floor"
        );
        assert!(
            !swims_after(true, &state(0, SWIM_WATER_DEPTH)),
            "on the floor"
        );
        assert!(
            !swims_after(true, &state(HIGH, VERY_SHALLOW)),
            "out of the water"
        );
    }

    pub(crate) fn own_update(states: Vec<MemberState>) -> SlotUpdate {
        SlotUpdate {
            interest: LOCAL_PLAYER_INTEREST,
            entity: None,
            card: None,
            position: None,
            members: states
                .into_iter()
                .map(|state| BundleMember {
                    component: 0,
                    state,
                })
                .collect(),
        }
    }

    #[test]
    fn a_fall_a_death_and_a_new_life_are_told_apart() {
        const SPAWNED_MS: u64 = 842_881_859_891;
        const DOOR_MS: u64 = 1_300;
        let vitals = |health, life| MemberState::Vitals(VitalsState::player_life(health, life));
        let incapacitated = |on: bool| {
            let mut update = own_update(vec![MemberState::Recorded {
                class: INCAPACITATED_TYPE_INDEX,
                body: vec![1, 1, u8::from(on)],
            }]);
            update.members[0].component = INCAPACITATED_COMPONENT;
            update
        };
        let life = |world: &World| (world.own_downed(), world.own_deaths());
        let mut world = World::default();
        let door = own_update(vec![vitals(
            0,
            VitalsData::player_at_deaths_door(SPAWNED_MS),
        )]);
        world.read_own_end(&door);
        assert_eq!(life(&world), (true, 0));
        let dead = VitalsData::player_dead_after_door(SPAWNED_MS, DOOR_MS);
        world.read_own_end(&own_update(vec![vitals(0, dead)]));
        assert_eq!(life(&world), (false, 1));
        world.read_own_end(&own_update(vec![vitals(0, dead)]));
        assert_eq!(life(&world), (false, 1), "the same death told twice");
        world.read_own_end(&own_update(vec![vitals(9, VitalsData::player_alive(1))]));
        world.read_own_end(&incapacitated(true));
        assert_eq!(life(&world), (true, 1), "the incapacitated state alone");
        world.read_own_end(&own_update(vec![vitals(0, dead)]));
        assert_eq!(life(&world), (false, 2), "dead with the state still on");
        world.read_own_end(&incapacitated(false));
        world.read_own_end(&own_update(vec![vitals(9, VitalsData::player_alive(1))]));
        assert_eq!(life(&world), (false, 2));
    }

    #[test]
    fn a_turret_in_view_tells_its_facing_its_user_and_its_facet() {
        use nw_messages::position::{PositionInTheWorldReplicatedState, RotationComponent};

        const ID: [u8; RAW_ID_LEN] = [3; RAW_ID_LEN];
        const OWN: [u8; RAW_ID_LEN] = [5; RAW_ID_LEN];
        const NUMBER: u64 = 9;
        const HALF_TURN: f32 = std::f32::consts::PI;
        const RAID: u64 = 11;
        let slice = crate::turret_slices::TURRET_SLICES[0];
        let entity = facet_of_raw_id(&ID);
        let mut seen = Seen {
            place: WorldPosition::from_metres(5950.0, 5409.0, 57.7),
            id: Some(ID),
            asset: Some(slice.asset),
            owner_raid: Some(RAID),
            facet: Some(entity),
            ..Seen::default()
        };
        let gde_ref = |id| nw_messages::turrets::gde_ref_of(id, facet_of_raw_id(&id));
        seen.read(&own_update(vec![
            MemberState::Position(PositionInTheWorldReplicatedState {
                rotation: Some(Rotation {
                    components: [
                        RotationComponent::Zero,
                        RotationComponent::Zero,
                        RotationComponent::One,
                    ],
                    w_negative: false,
                }),
                ..PositionInTheWorldReplicatedState::default()
            }),
            MemberState::Turret(TurretState {
                interactor: Some([0; nw_messages::turrets::TURRET_GDE_REF_LEN]),
                overheated: Some(false),
                blocked: Some(false),
                ..TurretState::default()
            }),
        ]));
        let mut world = World::default();
        world.holdings.enter(OWN);
        world.entities.insert(NUMBER, seen.clone());
        assert!(
            world.turrets(&[]).is_empty(),
            "a slice the bot does not know"
        );
        let turret = world.turrets(&[slice])[0];
        assert!((turret.yaw - HALF_TURN).abs() < 1e-3);
        assert_eq!(turret.user, TurretUser::Nobody);
        assert_eq!(turret.object.target, slice.facet_of(entity));
        assert_eq!(turret.raid, Some(RAID));
        for (user, is) in [(OWN, TurretUser::Own), (ID, TurretUser::Other)] {
            seen.read(&own_update(vec![MemberState::Turret(TurretState {
                interactor: Some(gde_ref(user)),
                ..TurretState::default()
            })]));
            world.entities.insert(NUMBER, seen.clone());
            let turret = world.turrets(&[slice])[0];
            assert_eq!((turret.user, turret.blocked), (is, false));
        }
    }

    #[test]
    fn only_the_system_chat_lines_are_kept_and_each_is_taken_once() {
        use nw_messages::social::{
            SocialFacet,
            chat::{ChatChannel, ChatMessage},
            push_envelope,
        };
        use nw_reflect::Envelope;

        const OWN: u64 = 3;
        let system = ChatMessage::system(ChatChannel::Area, "Done.".to_owned());
        let said = ChatMessage {
            sender_id: "a player".to_owned(),
            body: "hello".to_owned(),
            ..system.clone()
        };
        let push = SocialPush::Chat(ChatPush::Batch(vec![said, system]));
        let bytes = push_envelope(
            push.type_index(),
            SocialFacet::Chat.header(OWN),
            &push.encode_args().expect("the push encodes"),
        )
        .expect("the envelope encodes");
        let mut world = World::default();
        let answers = world
            .read(&Received {
                channel: 0,
                envelope: Envelope::decode(&bytes).expect("the envelope reads"),
            })
            .expect("the push reads");
        assert!(answers.is_empty());
        assert_eq!(world.take_system_lines(), ["Done."]);
        assert!(world.take_system_lines().is_empty());
    }

    #[test]
    fn the_dungeon_run_reads_the_own_group_the_arena_state_and_the_run_end() {
        const GROUP: [u8; RAW_ID_LEN] = [7; RAW_ID_LEN];
        const END_S: u64 = 1_790_000_000;
        let mut world = World::default();
        let groups = |group_id| {
            own_update(vec![MemberState::Groups(GroupsState {
                group_id: Some(group_id),
                ..GroupsState::default()
            })])
        };
        world.read_own_invites(&groups(GROUP));
        assert_eq!(world.own_group(), Some(GROUP));
        world.read_own_invites(&groups([0; RAW_ID_LEN]));
        assert_eq!(world.own_group(), None, "an all-zero group is none");
        let arena = |state: PlayerArenaState| SlotUpdate {
            members: vec![state.member().expect("the state encodes")],
            ..own_update(Vec::new())
        };
        world
            .read_own_arena(&arena(PlayerArenaState {
                queued: Some(true),
                ..PlayerArenaState::default()
            }))
            .expect("the state reads");
        assert!(world.queued() && !world.in_arena());
        world
            .read_own_arena(&arena(PlayerArenaState {
                in_arena: Some(true),
                ..PlayerArenaState::default()
            }))
            .expect("the state reads");
        assert!(
            world.queued() && world.in_arena(),
            "a child left out keeps its value"
        );
        let ends = |end_s| {
            let mut world = World::default();
            let key = lowercase_crc32(END_TIME_VALUE);
            let state = GameModeState {
                values: Some(FullList::first(vec![(key, end_s)])),
                ..GameModeState::default()
            };
            world
                .read_match(&match_update(&state, &GameModeChanges::default()))
                .expect("the state reads");
            world.run_ended
        };
        assert!(!ends(0), "no end time while the run goes on");
        assert!(ends(END_S));
    }

    /// The update of a game mode entity with the state `state` and the changes `changes`.
    fn match_update(state: &GameModeState, changes: &GameModeChanges) -> SlotUpdate {
        let mut writer = nw_messages::Writer::new();
        state
            .write_changes(changes, &mut writer)
            .expect("the state writes");
        SlotUpdate {
            members: vec![BundleMember {
                component: 1,
                state: MemberState::Recorded {
                    class: GAME_MODE_TYPE_INDEX,
                    body: writer.finish(),
                },
            }],
            ..own_update(Vec::new())
        }
    }

    #[test]
    fn a_change_of_the_match_values_goes_into_the_match_the_first_state_told() {
        const STATUS: u32 = 0xf5c0_e5d2;
        const OPEN: u32 = 0xa38b_c334;
        const OLD_TIMER: u32 = 1;
        const NEW_TIMER: u32 = 2;
        const SAFE: u64 = 3;
        const CARRIED: u64 = 1;
        let mut world = World::default();
        let first = GameModeState {
            values: Some(FullList::first(vec![(STATUS, SAFE), (OPEN, 1)])),
            timers: Some(FullList::first(vec![(OLD_TIMER, 9)])),
            ..GameModeState::default()
        };
        world
            .read_match(&match_update(&first, &GameModeChanges::default()))
            .expect("the first state reads");
        assert_eq!(world.match_view().values[&STATUS], SAFE);
        let change = |key, value| MapChange {
            key,
            version: Some(4),
            value,
        };
        let changes = GameModeChanges {
            values: vec![change(STATUS, Some(CARRIED)), change(OPEN, None)],
            timers: vec![change(OLD_TIMER, None), change(NEW_TIMER, Some(9))],
        };
        world
            .read_match(&match_update(&GameModeState::default(), &changes))
            .expect("the change reads");
        let view = world.match_view();
        assert_eq!(view.values, BTreeMap::from([(STATUS, CARRIED)]));
        assert_eq!(view.timers, BTreeSet::from([NEW_TIMER]));
    }

    #[test]
    fn the_ready_bit_is_read_at_the_place_of_the_own_player() {
        const OWN: u64 = 5;
        const OTHER: u64 = 6;
        const WAITS: u8 = 3;
        const READY: u8 = 35;
        let mut world = World {
            own_entity: Some(OWN),
            ..World::default()
        };
        for (statuses, is) in [
            ([WAITS, WAITS], false),
            ([READY, WAITS], false),
            ([READY, READY], true),
            ([READY, WAITS], false),
        ] {
            let state = GameModeState {
                participants: Some(ReplicatedList::Full(FullList::first(
                    [OTHER, OWN]
                        .map(|facet| ParticipantRef {
                            facet,
                            ..ParticipantRef::default()
                        })
                        .to_vec(),
                ))),
                statuses: Some(ReplicatedList::Full(FullList::first(statuses.to_vec()))),
                ..GameModeState::default()
            };
            world
                .read_match(&match_update(&state, &GameModeChanges::default()))
                .expect("the state reads");
            assert_eq!(world.own_ready(), is, "{statuses:?}");
        }
    }

    #[test]
    fn an_object_in_view_can_be_left_out_by_its_place() {
        const ASSET: [u8; RAW_ID_LEN] = [7; RAW_ID_LEN];
        let chest = |x| Seen {
            place: WorldPosition::from_metres(x, 0.0, 0.0),
            asset: Some(ASSET),
            gatherable: Some(HEALTHY_GATHERABLE),
            ..Seen::default()
        };
        let world = World {
            entities: [(1, chest(1.0)), (2, chest(2.0))].into_iter().collect(),
            ..World::default()
        };
        let room = ([0.0, 0.0], 10.0);
        let nearest = |without: Option<[f32; 3]>| {
            world
                .whole_object_of([0.0, 0.0], room, |asset, place| {
                    (*asset == ASSET && Some(place) != without).then_some("Chest")
                })
                .map(|(place, _)| place)
        };
        let first = nearest(None).expect("a chest is in view");
        assert_eq!(flat(first), [1.0, 0.0]);
        assert_eq!(nearest(Some(first)).map(flat), Some([2.0, 0.0]));
    }

    #[test]
    fn a_reward_of_a_performance_stays_until_another_one_comes() {
        const REWARD: u32 = 7;
        let mut seen = Seen::default();
        for selected_reward in [Some(REWARD), None] {
            seen.read(&own_update(vec![MemberState::MusicalPerformance(
                MusicalPerformanceState {
                    selected_reward,
                    ..MusicalPerformanceState::default()
                },
            )]));
            assert_eq!(seen.reward, Some(REWARD));
        }
    }

    /// The state `state` of an entity that is not the own one.
    fn other_state(state: MemberState) -> SlotRead {
        SlotRead {
            stops: Vec::new(),
            updates: vec![SlotUpdate {
                interest: LOCAL_PLAYER_INTEREST + 1,
                entity: Some(1),
                ..own_update(vec![state])
            }],
        }
    }

    #[test]
    fn a_state_of_an_encounter_counts_and_another_state_does_not() {
        let mut world = World::default();
        for (class, count) in [(ENCOUNTER_TYPE_INDEX, 1), (ENCOUNTER_TYPE_INDEX + 1, 1)] {
            let state = MemberState::Recorded {
                class,
                body: Vec::new(),
            };
            world
                .read_bundle(&mut other_state(state))
                .expect("the state reads");
            assert_eq!(world.holdings().signs(Sign::Encounter), count);
        }
    }

    #[test]
    fn a_match_and_a_running_war_have_a_score_board() {
        let shows = |world: World| world.has_score_board();
        let mode = |id: &str| World {
            running_mode: Some(lowercase_crc32(id)),
            ..World::default()
        };
        assert!(shows(mode("OutpostRush")));
        assert!(!shows(mode("Dungeon")));
        assert!(!shows(World::default()));
        let war = |ended| {
            shows(World::in_war(WarNews {
                started: true,
                ended,
                ..WarNews::default()
            }))
        };
        assert!(war(false));
        assert!(!war(true));
    }

    /// What a new world shows after the message `body` of the type `type_index`.
    fn after_message(type_index: u64, body: Vec<u8>) -> World {
        answered(type_index, body).0
    }

    /// A world that read one message, and what the client answers.
    fn answered(type_index: u64, body: Vec<u8>) -> (World, Vec<Answer>) {
        let mut world = World::default();
        let answers = world
            .read(&Received {
                channel: 0,
                envelope: Envelope::message(TypeId::FileSlot(type_index), body),
            })
            .expect("the message reads");
        (world, answers)
    }

    #[test]
    fn a_whisper_that_starts_is_told() {
        use nw_messages::BodyCodec;

        let whisper = StartWhisperMsg::to(7, 9);
        let body = whisper.encode().expect("encodes");
        let (_, answers) = answered(StartWhisperMsg::TYPE_INDEX, body);
        assert_eq!(answers, [Answer::Whisper(whisper)]);
    }

    #[test]
    fn a_storage_search_that_is_ready_is_asked_for() {
        use nw_messages::BodyCodec;
        use nw_messages::storage_search::{SEARCH_READY, StorageSearchReadyMsg};

        let header = FacetHeader {
            target: 9,
            entity: 7,
        };
        let ready = StorageSearchReadyMsg {
            header,
            search: [1; RAW_ID_LEN],
            ready: SEARCH_READY,
        };
        let body = ready.encode().expect("encodes");
        let (_, answers) = answered(StorageSearchReadyMsg::TYPE_INDEX, body);
        assert_eq!(answers, [Answer::SearchResults { header }]);
    }

    /// The 2722 of CAP-0089 1793943093613 ms, with a header of zeros.
    #[test]
    fn the_access_to_a_territory_is_that_of_the_retail_message() {
        const TERRITORY: u16 = 14;
        const ARGS: [u8; 6] = [0, 14, 0, 0, 0, 2];
        let mut body = vec![0; size_of::<FacetHeader>()];
        body.extend(ARGS);
        let world = after_message(TERRITORY_FACET_READY_TYPE_INDEX, body);
        let held = world.holdings();
        assert_eq!(held.access(TERRITORY), Some(ACCESS_OF_A_MEMBER));
        assert_eq!(
            held.signs(Sign::Message(TERRITORY_FACET_READY_TYPE_INDEX)),
            1
        );
    }

    #[test]
    fn a_taken_interaction_counts() {
        const TAKEN: u8 = 1;
        let answer = InteractionValidatedMsg {
            header: FacetHeader {
                target: 0,
                entity: 0,
            },
            target: [0; RAW_ID_LEN],
            target_entity: 0,
            interaction: 1,
            kind: 14,
            status: TAKEN,
            name: Vec::new(),
            extra: 0,
            id: [0; RAW_ID_LEN],
        };
        let body = answer.encode().expect("the answer encodes");
        let world = after_message(INTERACTION_VALIDATED_TYPE_INDEX, body);
        assert_eq!(world.holdings().signs(Sign::Interaction), 1);
    }

    #[test]
    fn a_game_mode_state_that_does_not_read_is_an_error() {
        let mut update = match_update(&GameModeState::default(), &GameModeChanges::default());
        update.members[0].state = MemberState::Recorded {
            class: GAME_MODE_TYPE_INDEX,
            body: vec![1],
        };
        assert!(World::default().read_match(&update).is_err());
    }

    #[test]
    fn the_own_invites_come_from_the_groups_and_generic_invite_states() {
        let mut world = World::default();
        let invite = GroupInviteData::plain(
            INVITE,
            [0; RAW_ID_LEN],
            CharacterRef(None),
            CharacterRef(None),
            0,
        );
        world.read_own_invites(&own_update(vec![
            MemberState::Groups(GroupsState {
                inbound_invites: Some(FullList::first(vec![invite])),
                ..GroupsState::default()
            }),
            MemberState::GenericInvite(GenericInviteState {
                invite_id: Some(INVITE),
                details: None,
            }),
        ]));
        assert_eq!(world.group_invite(), Some(INVITE));
        assert!(world.generic_invite());
        world.read_own_invites(&own_update(vec![
            MemberState::Groups(GroupsState {
                inbound_invites: Some(FullList::first(Vec::new())),
                ..GroupsState::default()
            }),
            MemberState::GenericInvite(GenericInviteState::cleared()),
        ]));
        assert_eq!(world.group_invite(), None);
        assert!(!world.generic_invite());
    }

    fn place(x: f32) -> WorldPosition {
        WorldPosition {
            x,
            y: 0.0,
            z_raw: 0,
        }
    }

    #[test]
    fn the_quest_places_are_the_places_of_the_own_pois_in_view() {
        const KEPT: u64 = 0xa;
        const REMOVED: u64 = 0xb;
        let mut world = World::default();
        let pois = |list| {
            own_update(vec![MemberState::Objectives(ObjectivesState {
                poi_entities: Some(list),
                ..ObjectivesState::default()
            })])
        };
        world.read_own_goals(&pois(IndexedList::Full(FullList::first(vec![
            KEPT, REMOVED,
        ]))));
        world.read_own_goals(&pois(IndexedList::Changes(vec![MapChange {
            key: ListIndex(1),
            version: Some(1),
            value: None,
        }])));
        for (entity, facet, x) in [(1, KEPT, 3.0), (2, REMOVED, 4.0)] {
            world.entities.insert(
                entity,
                Seen {
                    place: Some(place(x)),
                    facet: Some(facet),
                    ..Seen::default()
                },
            );
        }
        assert_eq!(world.quest_places(), vec![(1, place(3.0))]);
    }

    /// A loss of durability comes as a change of the durability list alone, and the repair parts
    /// are points of their progression.
    #[test]
    fn the_worn_damage_and_the_repair_parts_follow_their_lists() {
        use nw_messages::categorical::MasteryEntry;
        use nw_messages::{
            CategoricalProgressionState, ListChange, PaperdollOwner, PaperdollState, ReplicatedList,
        };

        const SLOT: u32 = 4;
        const FULL: u32 = 1_000;
        const LEFT: u32 = 990;
        const PARTS: u64 = 250;
        let worn = ItemRecord {
            quantity: 1,
            durability: FULL,
            max_durability: FULL,
            ..ItemRecord::EMPTY_SLOT
        };
        let mut world = World::with_items([(SLOT, worn)], Vec::new());
        assert_eq!(world.worn_damage(), 0);
        world.read_own_build(&own_update(vec![
            MemberState::Paperdoll(Box::new(PaperdollState {
                owner: Some(PaperdollOwner {
                    hidden_durability: Some(ReplicatedList::Changes(vec![ListChange {
                        index: 0,
                        version: 1,
                        value: LEFT,
                    }])),
                    ..PaperdollOwner::default()
                }),
                public: None,
            })),
            MemberState::CategoricalProgression(CategoricalProgressionState::full(
                1,
                &[MasteryEntry {
                    progression_id: lowercase_crc32(REPAIR_PARTS),
                    rank: 0,
                    points: PARTS,
                }],
            )),
        ]));
        assert_eq!(world.worn_durability(SLOT), Some((LEFT, FULL)));
        assert_eq!(world.worn_damage(), FULL - LEFT);
        assert_eq!(world.repair_parts(), (0, PARTS));
    }

    #[test]
    fn the_bot_owns_what_it_wears_and_what_its_bag_holds() {
        use nw_messages::{PaperdollOwner, PaperdollState, ReplicatedList};

        const WORN: u32 = 11;
        const HIDDEN: u32 = 12;
        const BAGGED: u32 = 13;
        let record = |item_index| ItemRecord {
            item_index,
            quantity: 1,
            ..ItemRecord::default()
        };
        let mut world = World {
            bag: vec![record(BAGGED)],
            ..World::default()
        };
        world.read_own_build(&own_update(vec![MemberState::Paperdoll(Box::new(
            PaperdollState {
                owner: Some(PaperdollOwner {
                    visible_items: Some(ReplicatedList::Full(FullList::first(vec![record(WORN)]))),
                    hidden_items: Some(ReplicatedList::Full(FullList::first(vec![record(HIDDEN)]))),
                    ..PaperdollOwner::default()
                }),
                public: None,
            },
        ))]));
        assert!(world.wears(WORN) && world.wears(HIDDEN));
        assert!(!world.wears(BAGGED), "a bag item is not worn");
        assert!(world.owns(WORN) && world.owns(BAGGED));
        assert!(!world.owns(BAGGED + 1));
    }

    #[test]
    fn the_loaded_shots_are_those_of_the_weapon_in_the_hand() {
        use nw_messages::paperdoll::{LoadedAmmo, PaperdollOwner, PaperdollState};

        let loaded = |count| Some(LoadedAmmo { count, time_ns: 0 });
        let mut world = World::default();
        assert_eq!(world.loaded_shots(), 0);
        world.read_own_build(&own_update(vec![MemberState::Paperdoll(Box::new(
            PaperdollState {
                owner: Some(PaperdollOwner {
                    main_hand_ammo_1: loaded(0),
                    main_hand_ammo_2: loaded(2),
                    ..PaperdollOwner::default()
                }),
                public: None,
            },
        ))]));
        world.active_slots = SlotBits::of([slot::MAIN_HAND_OPTION_2]);
        assert_eq!(world.loaded_shots(), 2);
        world.active_slots = SlotBits::of([slot::MAIN_HAND_OPTION_1]);
        assert_eq!(world.loaded_shots(), 0);
    }

    #[test]
    fn an_own_effect_is_on_until_a_change_takes_it_off() {
        use nw_messages::keyed_list::KeyedList;
        use nw_messages::status_effects::StatusEffectsState;

        const KEY: u16 = 7;
        let effects = |light| {
            MemberState::StatusEffects(StatusEffectsState {
                lightweight: Some(light),
                ..StatusEffectsState::default()
            })
        };
        let mut world = World::default();
        world.read_own_build(&own_update(vec![effects(KeyedList::full(
            1,
            vec![(KEY, 0)],
        ))]));
        assert!(world.has_effect(KEY) && !world.has_effect(KEY + 1));
        world.read_own_build(&own_update(vec![effects(KeyedList::full(2, vec![]))]));
        assert!(!world.has_effect(KEY));
    }

    #[test]
    fn the_opponents_are_the_players_of_another_team() {
        let mut world = World::default();
        let player = |team| Seen {
            place: Some(place(1.0)),
            team: Some(team),
            ..Seen::default()
        };
        world.entities.insert(1, player(1));
        world.entities.insert(2, player(0));
        world.entities.insert(3, player(NO_TEAM));
        world.entities.insert(
            4,
            Seen {
                place: Some(place(2.0)),
                mob: true,
                ..Seen::default()
            },
        );
        assert_eq!(world.opponents().count(), 0, "in no team, no opponent");
        world.read_own_goals(&own_update(vec![MemberState::GameModeParticipant(
            GameModeParticipantState {
                last_team: Some(0),
                ..GameModeParticipantState::default()
            },
        )]));
        let opponents: Vec<u64> = world.opponents().map(|(entity, _)| entity).collect();
        assert_eq!(opponents, vec![1]);
        let fellows: Vec<u64> = world.fellow_players().map(|(entity, _)| entity).collect();
        assert_eq!(fellows, vec![2, 3], "the players of no other team, no mob");
        let enemies: Vec<u64> = world.enemies().map(|(entity, _)| entity).collect();
        assert_eq!(enemies, vec![4, 1]);
    }
}
