// SPDX-License-Identifier: AGPL-3.0-or-later
//! The brain (plan step 5): what a bot does next.
//!
//! - [`ACTIONS`]: the player actions of plan step 3, in plan order; each one is played only from
//!   its built recipe.
//! - [`steer`]: keys toward a place. The view turns toward the place and the forward key is held;
//!   each frame reads the server's place back, so the keys correct themselves. Never a server
//!   path or walk map.
//! - [`Activity`]: the activities of plan step 5, in plan order. [`Activity::readiness`] names
//!   every recipe and every fact an activity still lacks; a bot plays only a ready activity and
//!   reports the others as not done with what is missing.
//! - [`Brain`]: one bot's course (recipes in order, the step 4 gate) and its walk to a place.
//!   A dead bot plays the respawn recipe first ([`Revival`]); the course waits until it lives.
//!   At an enemy the bot faces it and fights with its [`Fight`] brain. A bot with a dungeon
//!   [`Run`] plays the way in after its course, hunts inside and plays the way out.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

use nw_formats::hit_volumes::HitVolumes;
use nw_messages::client_input::{DOOR_PASS_KIND, INPUT_RATE_HZ};
use nw_messages::facet::INITIATE_SALVAGE_TYPE_INDEX;
use nw_messages::item_calls::USE_ITEM_TYPE_INDEX;
use nw_messages::spreadshot::SPREADSHOT_REQUEST_TYPE_INDEX;
use nw_messages::travel::{FAST_TRAVEL_LANDMARK_TYPE_INDEX, LandmarkRef};
use nw_messages::{ClientControls, ClientKey, InputDevice};
use serde::Deserialize;

use crate::body::{Body, BodyError, LOOK_AHEAD_PITCH, Steady};
use crate::camera::{aim_at, yaw_toward};
use crate::catacombs::Delve;
use crate::chests::ChestRun;
use crate::climb::Climb;
use crate::deaths_door::{DeathsDoor, GIVE_UP_RECIPE, help_near};
use crate::detour::Detour;
use crate::dress::{Dress, bag_place};
use crate::duet::Duet;
use crate::dungeon::{ROUTE_ARRIVE_M, Route, Run, RunNext, Stage, WayIn};
use crate::errand::{ObjectUse, Scene};
use crate::events::Events;
use crate::fight::{Fight, Hands, Press};
use crate::instance_chests::InstanceChests;
use crate::leave_vote;
use crate::loot::{self, LOOT_ASK_RECIPE, LOOT_REACH_M, LOOT_RECIPE, Looter};
use crate::matches::Match;
use crate::pairs::{Partner, Post};
use crate::quest::{ItemAct, KILL_AREA_M, QuestNext, Quester, flat};
use crate::recipe::Recipe;
use crate::rescue::Rescue;
use crate::sends::{Choices, Fill, Known, Need, PreparedSends};
use crate::spectator::Spectator;
use crate::spread::{SPREAD_SHOT_RECIPE, Shell, ShotPlan};
use crate::travel::{Travel, Traveller};
use crate::war::War;
use crate::wardrobe::{Drink, Wardrobe};
use crate::ways::{Goal, Heading, Way, WayFinder};
use crate::world::{Seen, World};

/// The player actions of plan step 3, in plan order: the `action` of each recipe.
pub const ACTIONS: [&str; 319] = [
    STAND,
    "walk_forward",
    "walk_forward_left",
    "walk_left",
    "walk_back_left",
    "walk_back",
    "walk_back_right",
    "walk_right",
    "walk_forward_right",
    SPRINT,
    JUMP,
    DODGE,
    "crouch",
    "turn_and_look",
    LIGHT_ATTACK,
    HEAVY_ATTACK,
    BLOCK,
    ABILITIES,
    WEAPON_SWAP,
    "sheathe_and_draw",
    INTERACT,
    USE_CONSUMABLE,
    MOUNT,
    FAST_TRAVEL,
    GROUP_INVITE_ACCEPT,
    ARENA_QUEUE,
    EXPEDITION_QUEUE,
    CATACOMB_QUEUE,
    WAR_JOIN,
    RESPAWN,
    DUEL,
    EQUIP_ITEM,
    SPEND_WEAPON_POINTS,
    SPEND_ATTRIBUTES,
    DUNGEON_ASK,
    DUNGEON_ACTIVATE,
    DUNGEON_TELEPORT,
    DUNGEON_LEAVE,
    LOOT,
    TALK,
    UNSTUCK,
    "add_to_journal",
    "armory_buy",
    "board_close",
    "camp",
    "camp_cancel",
    "camp_edit",
    "camp_skin",
    "charm",
    "charm_clear",
    "chat_line",
    "climb_ledge",
    GAP_JUMP,
    "company_answer",
    "company_create",
    "company_crest",
    "company_deposit",
    "company_invite",
    "company_kick",
    "company_leave",
    "company_limit",
    "company_list_claims",
    "company_list_members",
    "company_list_name",
    "company_message",
    "company_name_check",
    "company_rank",
    "company_refresh",
    "company_rename",
    "company_siege_window",
    "company_withdraw",
    "container_take_all",
    "craft",
    "ctf_queue",
    "dismount",
    "drop_class",
    "drop_items",
    "drop_worn",
    "emote",
    EXPEDITION_LEAVE,
    "faction_board_open",
    "faction_pick",
    "finder_accept",
    "finder_apply",
    "finder_confirm",
    "finder_convert",
    "finder_convert_confirm",
    "finder_create",
    "finder_decline",
    "finder_list",
    "finder_read",
    "finder_reject",
    "finder_remove",
    "finder_subscribe",
    "finder_update",
    "finder_withdraw",
    "finish_prompt",
    "fish_bait",
    "fish_cast",
    "fish_hook",
    "fish_pole",
    "fish_reel",
    "friend_accept",
    "friend_request",
    "furniture_storage",
    "furniture_use",
    "gather_tool",
    "give_resources",
    GIVE_UP_RECIPE,
    "governor_desk",
    "group_kick",
    "group_leave",
    "group_ping",
    "group_role",
    "horse_shop_buy",
    "house_abandon",
    "house_buy",
    "house_enter",
    "house_item_move",
    "house_item_place",
    "house_item_remove",
    "house_leave",
    "house_pay_taxes",
    "house_residents",
    "house_strip",
    "house_taxes_due",
    "house_travel",
    "house_travel_reset",
    "house_view",
    "invite_option",
    "item_lock",
    "leave_tutorial",
    "loadout_add",
    "barber",
    "gear_upgrade",
    "chatting",
    "deeds_category",
    "deeds_pending",
    "deeds_clear",
    "milestone",
    "deeds_summary",
    "mount_dismiss",
    "pronoun",
    "queue_leave_all",
    "titles_seen",
    "loadout_clear",
    "mount_dye",
    "quest_abandon",
    "quest_reset",
    "skin_hide",
    "skin_off",
    "skin_on",
    "skip_tutorial",
    "worn_dye",
    "loadout_remove",
    "loadout_remove_all",
    "loadout_rename",
    "loadout_save",
    "loadout_use",
    "market_deal",
    "market_lookup",
    "market_order",
    "market_own",
    "match_accept",
    "match_exit",
    "match_ready",
    "mission_hand_in",
    "mission_take",
    "mount",
    "mount_pick",
    "mount_rename",
    "open_container",
    "open_screen",
    "opr_queue",
    "pad_jump",
    "pass_door",
    "player_block",
    "player_unblock",
    "player_mute",
    "player_unmute",
    "player_search",
    "press_object",
    "project_take",
    "pvp_flag",
    "pvp_mission_take",
    "queue_leave",
    "queue_role_cancel",
    "queue_role",
    "raid_convert",
    "raid_move",
    "raid_permission",
    "raid_swap",
    "read_lore",
    "respec_attributes",
    "respec_mastery",
    "revive",
    "salvage",
    "salvage_class",
    "salvage_slots",
    "season_new_card",
    "season_reroll",
    "season_reward",
    "season_stamp",
    "shop_buy",
    "siege_item_use",
    "song_abort",
    "song_create",
    "song_end",
    "song_leave",
    "song_note_1",
    "song_note_2",
    "song_note_3",
    "song_note_4",
    "song_note_5",
    "song_note_6",
    "song_note_7",
    "song_pick",
    "song_reward",
    "song_sheet",
    "song_start",
    "spectate_stop",
    "spend_standing_point",
    "storage_close",
    "storage_open",
    "storage_open_other",
    "storage_put",
    "storage_put_class",
    "storage_take",
    "storage_take_class",
    "summoning_call",
    "summoning_circle",
    "summoning_close",
    "swim_dash",
    "trade_equip",
    "trade_unequip",
    "flag_touch",
    "repair_all",
    "repair_class",
    "repair_item",
    "repair_kit",
    "repeater_aim",
    "repeater_fire",
    SPREAD_SHOT_RECIPE,
    "repeater_leave",
    "repeater_use",
    "rune_ability",
    "siege_build",
    "siege_pick_up",
    "siege_place",
    "siege_repair",
    "swap_items",
    "swim",
    "swim_climb_out",
    "take_all",
    "target_lock",
    "target_next",
    "target_unlock",
    "territory_board",
    "territory_enter_fallback",
    "territory_exit",
    "title_set",
    "titles_ask",
    "town_board_open",
    "track_reward",
    "track_reset",
    "trade_accept",
    "trade_cancel",
    "trade_coins",
    "trade_confirm",
    "trade_ask_blocked",
    "trade_invite",
    "trade_items",
    "trade_lock",
    "trade_open",
    "trade_refuse",
    "trading_post_open",
    "trial_door",
    "trial_leave",
    "trigger_area",
    "turret_aim",
    "turret_fire",
    "turret_leave",
    "turret_use",
    "tutorial_lesson",
    "unequip_item",
    "use_device",
    "use_door",
    "use_inn",
    "use_item",
    "use_object",
    "use_storage",
    "use_town_board",
    "use_trading_post",
    "upkeep_pay",
    "war_board",
    "war_declare",
    "war_roster",
    "quest_from_recipe",
    "token_use",
    "store_open",
    leave_vote::START,
    leave_vote::AGREE,
    "finder_add",
    "store_buy",
    "store_close",
    "war_backfill",
    "war_kick",
    "war_move",
    "war_permission",
    "war_roster_add",
    "war_roster_fill",
    "war_roster_remove",
    "war_swap",
    "war_signup_leave",
    "war_signup_list",
    "watch_cinematic",
    "watch_cutscene",
    "watch_object_cinematic",
    "waypoint",
];

/// Drink or eat what the first quick slot holds.
pub const USE_CONSUMABLE: &str = "use_consumable";
/// Stand still.
pub const STAND: &str = "stand";
/// Take the loot of the own kills ([`crate::loot`]).
pub const LOOT: &str = "loot";
/// Talk with an NPC: take, hand in or read a quest ([`crate::quest`]).
pub const TALK: &str = "talk";
/// Ask to be unstuck from the escape menu: a bot that fell off its dungeon path
/// ([`Run::asks_unstuck`]).
pub const UNSTUCK: &str = "unstuck";
/// Wear an item of the bag (the build step, [`crate::dress`]).
pub const EQUIP_ITEM: &str = "equip_item";
/// Buy the nodes of a weapon tree and map its abilities (the build step).
pub const SPEND_WEAPON_POINTS: &str = "spend_weapon_points";
/// Spend the attribute points (the build step).
pub const SPEND_ATTRIBUTES: &str = "spend_attributes";
/// Run forward (the walk the brain steers with).
pub const WALK_FORWARD: &str = "walk_forward";
/// Sprint.
pub const SPRINT: &str = "sprint";
/// Jump.
pub const JUMP: &str = "jump";
/// Dodge.
pub const DODGE: &str = "dodge";
/// Light attack.
pub const LIGHT_ATTACK: &str = "light_attack";
/// Heavy attack.
pub const HEAVY_ATTACK: &str = "heavy_attack";
/// Block.
pub const BLOCK: &str = "block";
/// The weapon abilities.
pub const ABILITIES: &str = "abilities";
/// Swap to the other weapon.
pub const WEAPON_SWAP: &str = "weapon_swap";
/// Interact: door, NPC, loot, gather.
pub const INTERACT: &str = "interact";
/// Mount and dismount.
pub const MOUNT: &str = "mount_and_dismount";
/// How near a bot with a weapon that shoots walks to an enemy, m, and how high above its feet it
/// aims, m (Inferred: a player shoots at the chest from out of reach).
const SHOT_M: f32 = 15.0;
const CHEST_M: f32 = 1.2;
/// How near a bot with a blunderbuss walks to an enemy, m: the distance the disc of its pellets is
/// made for (`m_discDistance`), inside its range of 14 m.
const SPREAD_SHOT_M: f32 = 10.0;
/// The summon of the mount alone, and the way off it alone.
pub const SUMMON: &str = "mount";
/// The action that gets off the mount.
pub const DISMOUNT: &str = "dismount";
/// The recipe that climbs an edge ahead: the jump key held with the forward key.
pub const CLIMB: &str = "climb_ledge";
/// The recipe that jumps off the pad under the bot.
pub const PAD_JUMP: &str = "pad_jump";
/// The recipe that jumps on the run: over a gap, the only leaps of a level made of tiles, or over
/// something low that holds the bot.
pub const GAP_JUMP: &str = "gap_jump";
/// Fast travel.
pub const FAST_TRAVEL: &str = "fast_travel";
/// Group invite and accept.
pub const GROUP_INVITE_ACCEPT: &str = "group_invite_and_accept";
/// Arena queue.
pub const ARENA_QUEUE: &str = "arena_queue";
/// Expedition queue.
pub const EXPEDITION_QUEUE: &str = "expedition_queue";
/// Catacombs queue.
pub const CATACOMB_QUEUE: &str = "catacomb_queue";
/// Leave a run that the matchmaker made (3309).
pub const EXPEDITION_LEAVE: &str = "expedition_leave";
/// War join.
pub const WAR_JOIN: &str = "war_join";
/// Respawn.
pub const RESPAWN: &str = "respawn";
/// Duel challenge and answer: the generic invite calls (3404 and 3406), the challenge to the
/// partner bot ([`crate::pairs`]).
pub const DUEL: &str = "duel";

/// Ask from afar whether the player may use a game mode (5039, [`crate::dungeon`]).
pub const DUNGEON_ASK: &str = "dungeon_ask";
/// Activate the instance of the game mode (5037).
pub const DUNGEON_ACTIVATE: &str = "dungeon_activate";
/// Teleport into the activated instance (5037 and 946).
pub const DUNGEON_TELEPORT: &str = "dungeon_teleport";
/// Leave the instance (926).
pub const DUNGEON_LEAVE: &str = "dungeon_leave";

/// A bot that walks at goals for this long and comes no farther than [`CHASE_PROGRESS_M`] gives
/// up on the goal it walks at, as a player gives up on a goal behind a wall or a ledge, ms.
pub const CHASE_GIVE_UP_MS: u64 = 10_000;
/// A bot that walks straight at a goal for this long and comes no farther than
/// [`CHASE_PROGRESS_M`] goes on by the way map, before it jumps at what is in its way, ms.
pub const CHASE_WAY_MS: u64 = 2_000;
/// How far a bot that walks at goals must come to count as progress, m (over the 4.7 m of rock
/// along which a bot slid to and fro for 3 minutes while an enemy 16 m away shot at it).
pub const CHASE_PROGRESS_M: f32 = 5.0;
/// A goal the bot gave up on is a goal again within this distance, m: a mob that comes round the
/// wall to the bot gets fought.
pub const CHASE_AGAIN_M: f32 = 6.0;
/// A foe more than this above or under the feet is out of the swing of a hand weapon once
/// [`SWING_GIVE_UP_MS`] of blows took no health from it (our choice; live 2026-12-26 02:55 to 03:17
/// UTC: a bot struck for 22 minutes under a thrower that stood 3.9 m above it).
pub const SWING_HEIGHT_M: f32 = 2.5;
/// How long a bot strikes at such a foe before it leaves it, ms.
pub const SWING_GIVE_UP_MS: u64 = 10_000;
/// A bot fights only the enemies within this height of its feet, m: a player fights what stands
/// on its own floor, not a mob on the floor of a hall far under a ledge.
pub const FIGHT_HEIGHT_M: f32 = 5.0;

/// Time from the death a bot sees, and from each respawn request, to its next request, ms. The
/// server refuses a request in its first `min_respawn_ms` (2 s) after the death.
pub const RESPAWN_PAUSE_MS: u64 = 3_000;

/// The recipe of the use of a bag item from the inventory screen.
const USE_ITEM_RECIPE: &str = "use_item";
/// The recipe of the salvage of a bag item.
const SALVAGE_RECIPE: &str = "salvage";
/// Milliseconds in a second.
const MS_PER_S: u64 = 1_000;

/// The fight actions every fighting activity needs.
const FIGHT: [&str; 7] = [
    LIGHT_ATTACK,
    HEAVY_ATTACK,
    BLOCK,
    DODGE,
    ABILITIES,
    WEAPON_SWAP,
    RESPAWN,
];
/// The move actions every activity needs.
const MOVE: [&str; 3] = [WALK_FORWARD, SPRINT, JUMP];

/// Where an activity's goals come from: each one is read from the bot's own world
/// ([`World`]), as retail sends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalSource {
    /// The POIs of the own objectives that are in view ([`World::quest_places`]).
    QuestPlaces,
    /// The healthy spawned gather nodes in view ([`World::gatherables`]).
    Gatherables,
    /// The players of another team ([`World::opponents`]): the duel opponent.
    Opponent,
    /// The living mobs and the players of another team ([`World::enemies`]): the server moves
    /// the bot into the match or the instance.
    Enemies,
    /// A dungeon run: the enemies in view; with none the bot walks its run's route
    /// ([`crate::dungeon::Route`]): retail sends no objective POI inside a dungeon.
    Dungeon,
}

impl GoalSource {
    /// The goals in `world`: each one's entity and place, east, north and height, m.
    pub fn goals(self, world: &World) -> Vec<(u64, [f32; 3])> {
        let seen_places = |(entity, seen): (u64, &Seen)| {
            seen.place
                .map(|place| (entity, [place.x, place.y, place.z()]))
        };
        match self {
            Self::QuestPlaces => world
                .quest_places()
                .into_iter()
                .map(|(entity, place)| (entity, [place.x, place.y, place.z()]))
                .collect(),
            Self::Gatherables => world.gatherables().filter_map(seen_places).collect(),
            Self::Opponent => world.opponents().filter_map(seen_places).collect(),
            Self::Enemies | Self::Dungeon => world.enemies().filter_map(seen_places).collect(),
        }
    }

    /// Whether the bot with its feet at height `feet_z` goes after a goal at height `goal_z`:
    /// an enemy only within [`FIGHT_HEIGHT_M`]; any other goal at any height.
    pub fn goes_after_at(self, goal_z: f32, feet_z: f32) -> bool {
        self.action() != LIGHT_ATTACK || (goal_z - feet_z).abs() <= FIGHT_HEIGHT_M
    }

    /// The action the bot plays at a goal.
    pub const fn action(self) -> &'static str {
        match self {
            Self::QuestPlaces | Self::Gatherables => INTERACT,
            Self::Opponent | Self::Enemies | Self::Dungeon => LIGHT_ATTACK,
        }
    }
}

/// The activities of plan step 5, in plan order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Activity {
    /// Main story quests.
    MainStory,
    /// Side quests.
    SideQuests,
    /// Gather and craft.
    GatherAndCraft,
    /// 1v1 duel.
    Duel,
    /// 3v3 arena.
    Arena,
    /// Outpost rush.
    OutpostRush,
    /// War.
    War,
    /// Expeditions, one group of 5.
    Expedition,
    /// Dungeon bosses.
    DungeonBosses,
}

/// Every activity, in plan order.
pub const ACTIVITIES: [Activity; 9] = [
    Activity::MainStory,
    Activity::SideQuests,
    Activity::GatherAndCraft,
    Activity::Duel,
    Activity::Arena,
    Activity::OutpostRush,
    Activity::War,
    Activity::Expedition,
    Activity::DungeonBosses,
];

/// What an activity still lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Readiness {
    /// The activity.
    pub activity: Activity,
    /// Actions with no built recipe.
    pub missing_recipes: Vec<&'static str>,
}

impl Readiness {
    /// Whether the activity can be played.
    pub fn ready(&self) -> bool {
        self.missing_recipes.is_empty()
    }

    /// One report line: done or not done, and what is missing.
    pub fn line(&self) -> String {
        if self.ready() {
            return format!("{}: ready", self.activity.name());
        }
        let missing: Vec<String> = self
            .missing_recipes
            .iter()
            .map(|action| format!("recipe {action}"))
            .collect();
        format!(
            "{}: not done; missing {}",
            self.activity.name(),
            missing.join("; ")
        )
    }
}

impl Activity {
    /// The activity's name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::MainStory => "main_story",
            Self::SideQuests => "side_quests",
            Self::GatherAndCraft => "gather_and_craft",
            Self::Duel => "duel",
            Self::Arena => "arena",
            Self::OutpostRush => "outpost_rush",
            Self::War => "war",
            Self::Expedition => "expedition",
            Self::DungeonBosses => "dungeon_bosses",
        }
    }

    /// The activity named `name`.
    pub fn named(name: &str) -> Option<Self> {
        ACTIVITIES
            .into_iter()
            .find(|activity| activity.name() == name)
    }

    /// Where the activity's goals come from.
    pub const fn goals(self) -> GoalSource {
        match self {
            Self::MainStory | Self::SideQuests => GoalSource::QuestPlaces,
            Self::GatherAndCraft => GoalSource::Gatherables,
            Self::Duel => GoalSource::Opponent,
            Self::Arena | Self::OutpostRush | Self::War => GoalSource::Enemies,
            Self::Expedition | Self::DungeonBosses => GoalSource::Dungeon,
        }
    }

    /// The actions the activity plays.
    pub fn actions(self) -> Vec<&'static str> {
        let mut actions: Vec<&'static str> = MOVE.to_vec();
        let own: &[&'static str] = match self {
            Self::MainStory | Self::SideQuests => &[INTERACT, MOUNT, FAST_TRAVEL],
            Self::GatherAndCraft => &[INTERACT],
            Self::Duel => &[DUEL],
            Self::Arena => &[ARENA_QUEUE],
            Self::OutpostRush => &[ARENA_QUEUE],
            Self::War => &[WAR_JOIN],
            Self::Expedition | Self::DungeonBosses => &[
                GROUP_INVITE_ACCEPT,
                DUNGEON_ASK,
                DUNGEON_ACTIVATE,
                DUNGEON_TELEPORT,
                DUNGEON_LEAVE,
            ],
        };
        actions.extend_from_slice(own);
        if self != Self::GatherAndCraft {
            actions.extend_from_slice(&FIGHT);
        }
        actions
    }

    /// What the activity lacks with the recipes `recipes`.
    pub fn readiness(self, recipes: &[Recipe]) -> Readiness {
        let built: BTreeSet<&str> = recipes
            .iter()
            .filter(|recipe| recipe.status.plays())
            .map(|recipe| recipe.action.as_str())
            .collect();
        Readiness {
            activity: self,
            missing_recipes: self
                .actions()
                .into_iter()
                .filter(|action| !built.contains(action))
                .collect(),
        }
    }
}

/// Steers `body` from `here` toward `target` with forward held, or with the keys of `sidestep`
/// while it gets round an obstacle; an open-world walk also turns off its goal while its
/// `detour` goes round a wall. `false` once `here` is within `arrive_m`.
fn walk(
    sidestep: &mut Sidestep,
    detour: Option<&mut Detour>,
    here: [f32; 2],
    target: [f32; 2],
    arrive_m: f32,
    now_ms: u64,
    body: &mut Body,
) -> bool {
    let Some(mut steady) = steer(here, target, arrive_m, body) else {
        return false;
    };
    if let Some(detour) = detour {
        steady.view[0] += detour.turn(here, now_ms);
    }
    let controls = match sidestep.keys(here, now_ms) {
        Some(keys) => ClientControls::new(body.device()).with_keys(keys),
        None => steady.controls,
    };
    body.steer(Steady { controls, ..steady });
    true
}

/// The steady controls that walk from `place` toward `target` (east and north, m), or `None`
/// once the place is within `arrive_m`: the view turns toward the target and the forward key is
/// held.
pub fn steer(place: [f32; 2], target: [f32; 2], arrive_m: f32, body: &Body) -> Option<Steady> {
    if distance(place, target) <= arrive_m {
        return None;
    }
    Some(Steady {
        controls: ClientControls::new(body.device()).with_keys(&[ClientKey::Forward]),
        view: [yaw_toward(place, target), LOOK_AHEAD_PITCH],
    })
}

/// An expedition or a trial that a bot visits with no quest for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Visit {
    /// Its `GameModeID`.
    mode: String,
    /// Bots of the group that goes.
    group_size: usize,
    /// The report line of the run and whether it came to its end, once it is over.
    outcome: Option<(String, bool)>,
}

impl Visit {
    /// The visit of the game mode `mode`.
    pub fn new(mode: &str, group_size: usize) -> Self {
        Self {
            mode: mode.to_owned(),
            group_size,
            outcome: None,
        }
    }
}

/// A game mode that a bot plays after its course.
#[derive(Debug, Clone, PartialEq)]
pub enum Game {
    /// The play with the partner bot.
    Duet(Box<Duet>),
    /// A match from the queue.
    Match(Match),
    /// A war or an invasion.
    War(War),
    /// An expedition or a trial.
    Visit(Visit),
    /// The events of the world map.
    Events(Events),
    /// A run over elite chests.
    Chests(ChestRun),
}

impl Game {
    /// The next step; `quester` knows the bot's level.
    fn step(
        &mut self,
        quester: Option<&mut Quester>,
        world: &World,
        here: [f32; 2],
        now_ms: u64,
    ) -> QuestNext {
        match self {
            Self::Duet(duet) => duet.step(&Scene {
                world,
                here,
                now_ms,
                near: &[],
            }),
            Self::Match(game) => {
                if let Some(quester) = quester {
                    game.check(quester.guide(), quester.expedition(world), world);
                }
                game.step(world, here, now_ms)
            }
            Self::War(war) => war.step(world, here, now_ms),
            Self::Visit(visit) => QuestNext::Enter {
                mode: visit.mode.clone(),
                way_in: WayIn::Afar,
                group_size: visit.group_size,
            },
            Self::Events(events) => quester.map_or(QuestNext::Stand, |quester| {
                quester.outing_step(
                    |guide, errands, scene| events.step(guide, errands, scene),
                    world,
                    here,
                    now_ms,
                )
            }),
            Self::Chests(chests) => quester.map_or(QuestNext::Stand, |quester| {
                quester.outing_step(
                    |guide, errands, scene| chests.step(guide, errands, scene),
                    world,
                    here,
                    now_ms,
                )
            }),
        }
    }

    /// Whether the bot has nothing more to do in it.
    pub fn over(&self) -> bool {
        match self {
            Self::Duet(duet) => duet.over(),
            Self::Match(game) => game.over(),
            Self::War(war) => war.over(),
            Self::Visit(visit) => visit.outcome.is_some(),
            Self::Events(events) => events.over(),
            Self::Chests(chests) => chests.over(),
        }
    }

    /// Whether it was played to its end.
    fn played(&self) -> bool {
        self.over()
            && match self {
                Self::Duet(duet) => duet.played_all(),
                Self::Match(game) => game.refusal().is_none(),
                Self::War(war) => war.refusal().is_none(),
                Self::Visit(visit) => visit.outcome.as_ref().is_some_and(|(_, ended)| *ended),
                Self::Events(events) => events.won_all(),
                Self::Chests(chests) => chests.opened_all(),
            }
    }

    /// One report line.
    pub fn line(&self) -> String {
        match self {
            Self::Duet(duet) => duet.line(),
            Self::Match(game) => game.line(),
            Self::War(war) => war.line(),
            Self::Events(events) => events.line(),
            Self::Chests(chests) => chests.line(),
            Self::Visit(visit) => visit.outcome.as_ref().map_or_else(
                || format!("{}: not over", visit.mode),
                |(line, _)| line.clone(),
            ),
        }
    }
}

/// How near a foe a bot in a [`Game`] walks before it strikes, m.
const GAME_ARRIVE_M: f32 = 2.0;

/// One bot's plan: a course of recipes, then a walk to a place.
#[derive(Debug, Default)]
pub struct Brain {
    course: VecDeque<String>,
    played: Vec<String>,
    then: Option<Then>,
    arrived: bool,
    revival: Revival,
    deaths_door: DeathsDoor,
    fight: Fight,
    /// The hit volumes of the creatures: with none the bot fires no blunderbuss.
    hit_volumes: Option<Arc<HitVolumes>>,
    run: Option<Run>,
    /// The games the bot plays after its course, in order.
    games: Vec<Game>,
    partner_calls: usize,
    chase: Chase,
    sidestep: Sidestep,
    detour: Detour,
    /// The ways the bot finds, when the fleet has the way maps.
    way: Option<Way>,
    traveller: Traveller,
    looter: Looter,
    /// The chests of the expeditions the bot runs.
    chests: Option<InstanceChests>,
    /// The bot's run through the catacombs.
    delve: Option<Delve>,
    /// The fights it watches there.
    spectator: Option<Spectator>,
    rescue: Option<Rescue>,
    reconnects: Vec<String>,
    quester: Option<Quester>,
    /// Whether the run is one that a quest asked for: it ends with the run.
    quest_run: bool,
    wardrobe: Option<Wardrobe>,
    /// What the bot does on its inventory and weapon screens now.
    chore: Option<Dress>,
}

/// The recipe of the use of a door that puts the bot on its other side.
const PASS_DOOR_RECIPE: &str = "pass_door";
/// An enemy this near a bot on a quest walk is at it: the bot fights it before it walks on,
/// m (Observed 2026-12-14: a crawler stood 2 to 3 m in front of a walking bot and swung, and
/// the bot did not move on; whether its body or its hits held the bot is Unknown).
pub const DEFEND_M: f32 = 6.0;
/// A bot that walks and came no farther than this in [`STUCK_AFTER_MS`] stands at an
/// obstacle, m.
pub const STUCK_MOVE_M: f32 = 0.2;
/// How long a walking bot may come no farther than [`STUCK_MOVE_M`] before it steps aside,
/// ms.
pub const STUCK_AFTER_MS: u64 = 1_000;
/// How long a bot holds its side key to step round an obstacle, ms.
pub const SIDESTEP_MS: u64 = 500;
/// A walk with no step for longer than this had a break (a fight, a recipe): the watch for an
/// obstacle starts again, ms.
pub const WALK_BREAK_MS: u64 = 250;

/// How far a bot that slides along a wall must come before its next tries start with a side step
/// again, m (over the 3.2 m of rock along which a bot slid to and fro in the open world).
pub const FREE_AFTER_M: f32 = 4.0;
/// The keys a player tries in turn when the body stops coming on: round it on one side, on the
/// other, over it, and back from it.
pub const WAYS_FREE: [&[ClientKey]; 4] = [
    &[ClientKey::Forward, ClientKey::Left],
    &[ClientKey::Forward, ClientKey::Right],
    &[ClientKey::Forward, ClientKey::Jump],
    &[ClientKey::Back],
];

/// A player's way round a door post, a rock or a ledge on its way: it holds the next keys of
/// [`WAYS_FREE`] for a moment each time it stops coming on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sidestep {
    /// Where the bot stood when it last came on, and when, ms.
    anchor: Option<([f32; 2], u64)>,
    /// The keys held, and until when, ms.
    held: Option<(&'static [ClientKey], u64)>,
    /// Where the first try of the row was made, and how many were made.
    tries: Option<([f32; 2], usize)>,
    /// When the walk last took a step, ms.
    stepped_ms: Option<u64>,
}

impl Sidestep {
    /// The keys to hold instead of forward at `here` at `now_ms`, if any.
    pub fn keys(&mut self, here: [f32; 2], now_ms: u64) -> Option<&'static [ClientKey]> {
        if self
            .stepped_ms
            .is_some_and(|stepped_ms| now_ms.saturating_sub(stepped_ms) > WALK_BREAK_MS)
        {
            self.anchor = None;
            self.held = None;
        }
        self.stepped_ms = Some(now_ms);
        if let Some((keys, until_ms)) = self.held {
            if now_ms < until_ms {
                return Some(keys);
            }
            self.held = None;
            self.anchor = Some((here, now_ms));
        }
        match self.anchor {
            Some((from, since_ms)) if distance(from, here) < STUCK_MOVE_M => {
                if now_ms.saturating_sub(since_ms) < STUCK_AFTER_MS {
                    return None;
                }
                let (first, made) = self
                    .tries
                    .filter(|(first, _)| distance(*first, here) < FREE_AFTER_M)
                    .unwrap_or((here, 0));
                let keys = WAYS_FREE[made % WAYS_FREE.len()];
                self.tries = Some((first, made + 1));
                self.held = Some((keys, now_ms + SIDESTEP_MS));
                Some(keys)
            }
            _ => {
                self.anchor = Some((here, now_ms));
                None
            }
        }
    }
}

/// Where the bot last came on while it walked at goals, and the goals it gave up on.
#[derive(Debug, Clone, Default, PartialEq)]
struct Chase {
    /// Where the bot stood when it last came on, and when, ms.
    anchor: Option<([f32; 2], u64)>,
    /// The goal that no straight walk leads to.
    by_way: Option<u64>,
    given_up: BTreeSet<u64>,
    /// The foe far above or under the feet that the bot strikes at, its health, and since when, ms.
    swing: Option<(u64, Option<f32>, u64)>,
    /// The foes its blows did not reach.
    in_vain: BTreeSet<u64>,
}

impl Chase {
    /// Whether the blows of the bot do not reach `entity`, `rise_m` above or under its feet.
    fn is_out_of_swing(&self, entity: u64, rise_m: f32) -> bool {
        rise_m > SWING_HEIGHT_M && self.in_vain.contains(&entity)
    }

    /// The bot strikes at `entity`, `rise_m` above or under its feet and with `health` left.
    fn strikes_at(&mut self, entity: u64, rise_m: f32, health: Option<f32>, now_ms: u64) {
        if rise_m <= SWING_HEIGHT_M {
            self.swing = None;
            return;
        }
        match self.swing {
            Some((foe, before, since_ms)) if (foe, before) == (entity, health) => {
                if now_ms.saturating_sub(since_ms) >= SWING_GIVE_UP_MS {
                    self.in_vain.insert(entity);
                }
            }
            _ => self.swing = Some((entity, health, now_ms)),
        }
    }

    /// Whether the bot passes over `entity`, `distance_m` away: it gave up on it and it is
    /// farther than [`CHASE_AGAIN_M`].
    fn skips(&self, entity: u64, distance_m: f32) -> bool {
        distance_m > CHASE_AGAIN_M && self.given_up.contains(&entity)
    }

    /// The bot walks at `entity` from `here` at `now_ms`; it gives up on it once it came no
    /// farther than [`CHASE_PROGRESS_M`] in [`CHASE_GIVE_UP_MS`], whichever goals it walked at
    /// in that time.
    fn walk_at(&mut self, entity: u64, here: [f32; 2], now_ms: u64) {
        match self.anchor {
            Some((from, since_ms)) if distance(from, here) < CHASE_PROGRESS_M => {
                let held_ms = now_ms.saturating_sub(since_ms);
                if held_ms >= CHASE_WAY_MS {
                    self.by_way = Some(entity);
                }
                if held_ms >= CHASE_GIVE_UP_MS {
                    self.given_up.insert(entity);
                    self.anchor = Some((here, now_ms));
                }
            }
            _ => self.anchor = Some((here, now_ms)),
        }
    }

    /// The bot stands at its goal.
    const fn arrived(&mut self) {
        self.anchor = None;
        self.by_way = None;
    }
}

/// A place to walk to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    /// East and north, m.
    pub place: [f32; 2],
    /// How near counts as there, m.
    pub arrive_m: f32,
}

/// Goals to go after, one after the other, as long as the bot runs: at each one the bot plays
/// a built recipe of the goal source's action ([`built_recipe`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hunt {
    /// Where the goals come from.
    pub goals: GoalSource,
    /// How near a goal counts as there, m.
    pub arrive_m: f32,
}

/// Where a hunt has its goals, east and north, m.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Ground {
    /// Within [`DEFEND_M`] of a bot that walks on: it leaves a mob far above it alone.
    Way { here: [f32; 2] },
    /// Within [`KILL_AREA_M`] of the place of a fight.
    Fight { at: [f32; 2] },
}

impl Ground {
    /// Whether `entity` of `world` at `goal` is a goal here.
    fn has(self, world: &World, entity: u64, goal: [f32; 2]) -> bool {
        match self {
            Self::Way { here } => distance(here, goal) <= DEFEND_M && !world.outmatched_by(entity),
            Self::Fight { at } => distance(at, goal) <= KILL_AREA_M,
        }
    }
}

/// The first built recipe of `action` for the input device `device`.
pub fn built_recipe<'a>(
    recipes: &'a [Recipe],
    action: &str,
    device: InputDevice,
) -> Option<&'a Recipe> {
    recipes.iter().find(|recipe| {
        recipe.status.plays() && recipe.action == action && recipe.device() == device
    })
}

/// When a dead bot asks to live again: [`RESPAWN_PAUSE_MS`] after the last death it sees, then
/// again every [`RESPAWN_PAUSE_MS`] while it stays dead.
#[derive(Debug, Default)]
struct Revival {
    dead_since_ms: Option<u64>,
    /// How many deaths the server told by then ([`World::own_deaths`]).
    deaths: u32,
    asked_ms: Option<u64>,
    respawns: u32,
}

impl Revival {
    /// Whether `deaths` tells a death that [`Self::due`] did not read yet: a health of zero alone
    /// comes before death's door too.
    const fn is_new_death(&self, deaths: u32) -> bool {
        deaths != self.deaths
    }

    /// Reads the own life at `now_ms`; returns whether the bot asks to respawn now. A bot that
    /// asked and lives again counts one respawn. The wait starts again when the server tells a
    /// death (`deaths` changes): the health was gone before it, at death's door (live 2026-12-26
    /// 02:51:56 to 02:51:59 UTC: 3.2 s after the fall and 1.9 s after the death the ask came too
    /// soon).
    fn due(&mut self, dead: bool, deaths: u32, now_ms: u64) -> bool {
        if std::mem::replace(&mut self.deaths, deaths) != deaths && dead {
            self.dead_since_ms = Some(now_ms);
            self.asked_ms = None;
        }
        if !dead {
            if self.dead_since_ms.take().is_some() && self.asked_ms.take().is_some() {
                self.respawns += 1;
            }
            return false;
        }
        let since = *self.dead_since_ms.get_or_insert(now_ms);
        now_ms.saturating_sub(self.asked_ms.unwrap_or(since)) >= RESPAWN_PAUSE_MS
    }

    /// The bot asked at `now_ms`.
    fn asked(&mut self, now_ms: u64) {
        self.asked_ms = Some(now_ms);
    }
}

/// What a bot does once its course is played.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Then {
    /// Walk to a place and stand there.
    WalkTo(Target),
    /// Walk to the nearest goal and play the hunt's recipe there, again and again.
    Hunt(Hunt),
}

impl Brain {
    /// A brain that plays the recipes named `course` in order.
    pub fn with_course(course: impl IntoIterator<Item = String>) -> Self {
        Self {
            course: course.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Fights, loots and raises downed players with the seed `seed` ([`Fight`], [`Looter`],
    /// [`InstanceChests`], [`Delve`], [`Spectator`], [`Rescue`]).
    pub fn fight_with(&mut self, seed: u64) {
        self.fight = Fight::new(seed);
        self.looter = Looter::new(seed);
        self.chests = Some(InstanceChests::new(seed));
        self.delve = Some(Delve::new(seed));
        self.spectator = Some(Spectator::new(seed));
        self.rescue = Some(Rescue::new(seed));
    }

    /// Plays the quests of `quester` after the course; their fights are `then`'s hunt.
    pub fn quest(&mut self, quester: Quester) {
        self.quester = Some(quester);
    }

    /// Finds the ways of the quests with `finder`; the ids of its door uses come from `seed`.
    pub fn find_ways(&mut self, finder: WayFinder, seed: u64) {
        self.way = Some(Way::new(finder, seed));
    }

    /// Where the bot's walks and the way map did not agree.
    pub fn way_leads(&self) -> Vec<String> {
        self.way
            .iter()
            .flat_map(Way::leads)
            .map(str::to_owned)
            .collect()
    }

    /// Fires the shots of a blunderbuss at the hit volumes `volumes`.
    pub fn shoot_at(&mut self, volumes: Arc<HitVolumes>) {
        self.hit_volumes = Some(volumes);
    }

    /// Keeps the bot's gear, potions and points up with `wardrobe`, between fights.
    pub fn keep(&mut self, wardrobe: Wardrobe) {
        self.wardrobe = Some(wardrobe);
    }

    /// The quests, when the bot plays some.
    pub const fn quests(&self) -> Option<&Quester> {
        self.quester.as_ref()
    }

    /// Plays `games` in order after the course, before the quests and the hunt.
    pub fn play_games(&mut self, games: Vec<Game>) {
        self.games = games;
    }

    /// The games of the bot, in order.
    pub fn games(&self) -> &[Game] {
        &self.games
    }

    /// Plays the dungeon run `run` after the course; its hunt is `then`'s.
    pub fn run(&mut self, run: Run) {
        self.run = Some(run);
    }

    /// The dungeon run, when the bot has one.
    pub const fn dungeon(&self) -> Option<&Run> {
        self.run.as_ref()
    }

    /// The report lines of the chests of the bot's expeditions and of its catacombs.
    pub fn chest_lines(&self) -> Vec<String> {
        self.chests
            .as_ref()
            .map(InstanceChests::lines)
            .into_iter()
            .flatten()
            .chain(self.delve.as_ref().map(Delve::lines).into_iter().flatten())
            .collect()
    }

    /// What the bot of `world` tells its partner of their play, when it has one.
    pub fn post(&self, world: &World) -> Option<Post> {
        self.games.iter().find_map(|game| match game {
            Game::Duet(duet) => Some(duet.post(world)),
            _ => None,
        })
    }

    /// How many played recipes named the partner: the group leader's `n`th invite names its
    /// `n`th member ([`crate::pairs::Pairs::partner`]).
    pub const fn partner_calls(&self) -> usize {
        self.partner_calls
    }

    /// Does `then` once the course is played.
    pub fn then(&mut self, then: Then) {
        self.then = Some(then);
        self.arrived = false;
    }

    /// The recipes played so far, in order.
    pub fn played(&self) -> &[String] {
        &self.played
    }

    /// The connection ended (`why`) and the bot logs in again: the walk and the chase start
    /// over; the course played, the run and the loot asked for stay.
    pub fn reconnecting(&mut self, why: &str) {
        self.reconnects.push(why.to_owned());
        self.arrived = false;
        self.chase = Chase::default();
        self.sidestep = Sidestep::default();
        self.detour = Detour::default();
        self.revival = Revival {
            respawns: self.revival.respawns,
            ..Revival::default()
        };
        self.deaths_door = DeathsDoor::default();
    }

    /// Why each connection ended before the bot logged in again, in order.
    pub fn reconnects(&self) -> &[String] {
        &self.reconnects
    }

    /// How many times the bot asked to respawn and lived again.
    pub const fn respawns(&self) -> u32 {
        self.revival.respawns
    }

    /// Whether the course is played and the run (if any) is over, or else the quests (if any)
    /// are played, or else the walk (if any) arrived; a hunt with neither never ends.
    pub fn done(&self) -> bool {
        self.course.is_empty()
            && self.games.iter().all(Game::played)
            && match (&self.run, self.then) {
                (Some(run), _) => run.over() && run.refusal().is_none(),
                (None, Some(Then::Hunt(_))) if self.quester.is_some() => {
                    self.quester.as_ref().is_some_and(Quester::done)
                }
                (None, None) => true,
                (None, Some(Then::WalkTo(_))) => self.arrived,
                (None, Some(Then::Hunt(_))) => false,
            }
    }

    /// Gives the body its next recipe when it is idle, or steers it toward the target or the
    /// nearest goal. A dead body stands and plays the respawn recipe when [`Revival`] says so.
    /// A recipe whose message names the other player waits until the bot knows that one: its
    /// partner's character id (of `partner`), or the invite in its own state. `now_ms`: time
    /// since the bot started.
    ///
    /// # Errors
    ///
    /// Returns [`BodyError`] for a recipe that is missing or cannot be played.
    pub fn think(
        &mut self,
        body: &mut Body,
        recipes: &[Recipe],
        sends: &PreparedSends,
        partner: Partner,
        now_ms: u64,
    ) -> Result<(), BodyError> {
        if !body.world().in_game() {
            return Ok(());
        }
        let dead = body.world().own_dead() == Some(true);
        if dead && let Some(spectator) = self.spectator.as_mut() {
            spectator.dies();
        }
        // At death's door there is no respawn to ask for: the bot is raised, or it dies there.
        let downed = dead && body.world().own_downed();
        let died = dead && !downed;
        let gives_up = self
            .deaths_door
            .due(downed, downed && help_near(body.world()), now_ms);
        if died && self.revival.is_new_death(body.world().own_deaths()) {
            if let (Some(way), Some(level), Some(place)) = (
                self.way.as_mut(),
                body.world().level_folder(),
                body.world().own_place(),
            ) {
                way.died_at(level, [place.x, place.y]);
            }
            // A run and its boss have their own rules.
            if self.run.is_none()
                && let Some(quester) = self.quester.as_mut()
            {
                quester.died(now_ms);
            }
        }
        let respawn_due = self.revival.due(died, body.world().own_deaths(), now_ms);
        if dead {
            stop(body);
        }
        if !body.idle() {
            return Ok(());
        }
        let known = Known {
            group_invite: body.world().group_invite(),
            generic_invite: body.world().generic_invite(),
            partner_character: partner.character.clone(),
        };
        if dead {
            if gives_up {
                let recipe = find(recipes, GIVE_UP_RECIPE)?;
                body.play(recipe, sends, &known, None, &Choices::default())?;
                self.played.push(recipe.name.clone());
                self.deaths_door.pressed(now_ms);
            }
            if respawn_due {
                let recipe = built_recipe(recipes, RESPAWN, body.device())
                    .ok_or_else(|| no_recipe_for_device(RESPAWN))?;
                if sends.ready(recipe, &known) {
                    body.play(recipe, sends, &known, None, &Choices::default())?;
                    self.played.push(recipe.name.clone());
                    self.revival.asked(now_ms);
                }
            }
            return Ok(());
        }
        if let Some(name) = self.course.front() {
            let recipe = find(recipes, name)?;
            // A player in a group gets no invite: the accept of a bot that is in one is done.
            if body.world().own_group().is_some() && sends.needs(recipe, Need::GroupInvite) {
                self.course.pop_front();
                return Ok(());
            }
            if sends.ready(recipe, &known) {
                body.play(recipe, sends, &known, None, &Choices::default())?;
                self.played.push(recipe.name.clone());
                self.partner_calls += usize::from(sends.needs(recipe, Need::PartnerCharacter));
                self.course.pop_front();
            }
            return Ok(());
        }
        if let Some(run) = self.run.as_mut()
            && run.step(body, recipes, sends, &known, now_ms)? == RunNext::Wait
        {
            stop(body);
            return Ok(());
        }
        if self.quest_run
            && let Some(run) = self.run.take_if(|run| run.over())
        {
            self.quest_run = false;
            match self.games.iter_mut().find(|game| !game.over()) {
                Some(Game::Visit(visit)) => {
                    visit.outcome = Some((run.line(), run.refusal().is_none()));
                }
                Some(Game::Match(game)) => game.ran(&run),
                _ => {
                    if let (Some(quester), Some(refusal)) = (self.quester.as_mut(), run.refusal()) {
                        quester.failed(refusal);
                    }
                }
            }
        }
        let drink = self
            .wardrobe
            .as_mut()
            .map_or(Drink::No, |wardrobe| wardrobe.drink(body.world(), now_ms));
        if drink == Drink::Hold {
            stop(body);
            return Ok(());
        }
        if drink == Drink::Now {
            let recipe = built_recipe(recipes, USE_CONSUMABLE, body.device())
                .ok_or_else(|| no_recipe_for_device(USE_CONSUMABLE))?;
            body.play(recipe, sends, &known, None, &Choices::default())?;
            self.played.push(recipe.name.clone());
            return Ok(());
        }
        if let Some(choices) = self.looter.ask(body.world()) {
            let recipe = find(recipes, LOOT_ASK_RECIPE)?;
            body.play(recipe, sends, &known, None, &choices)?;
            self.played.push(recipe.name.clone());
            return Ok(());
        }
        let Some(place) = body.world().own_place() else {
            return Ok(());
        };
        let here = [place.x, place.y];
        let feet = [place.x, place.y, place.z()];
        let fell = self
            .run
            .as_mut()
            .is_some_and(|run| run.asks_unstuck(feet, now_ms));
        if fell || self.detour.asks_unstuck(now_ms) {
            stop(body);
            let recipe = built_recipe(recipes, UNSTUCK, body.device())
                .ok_or_else(|| no_recipe_for_device(UNSTUCK))?;
            body.play(recipe, sends, &known, None, &Choices::default())?;
            self.played.push(recipe.name.clone());
            return Ok(());
        }
        let raise = self
            .rescue
            .as_mut()
            .and_then(|rescue| rescue.next(body.world(), here, now_ms));
        if let Some(raise) = raise {
            let moment = Moment {
                recipes,
                sends,
                known: &known,
                here,
                feet,
                now_ms,
            };
            let defence = Hunt {
                goals: GoalSource::Enemies,
                arrive_m: GAME_ARRIVE_M,
            };
            return self.quest_move(raise, defence, body, &moment);
        }
        let fights = body
            .world()
            .enemies()
            .filter_map(|(_, seen)| seen.place)
            .any(|enemy| distance(here, [enemy.x, enemy.y]) <= DEFEND_M);
        // What the two trade stays in the bag until they are through.
        let with_partner = self
            .games
            .iter()
            .any(|game| matches!(game, Game::Duet(duet) if !duet.over()));
        let tour_acts = self.chore.is_none()
            && self
                .quester
                .as_ref()
                .is_some_and(|quester| quester.tour_acts(now_ms));
        if !fights
            && !with_partner
            && !tour_acts
            && !body.world().mounted()
            && self.chores(body, recipes, sends, now_ms)?
        {
            return Ok(());
        }
        let inside = |run: &Run| matches!(run.stage(), Stage::Inside | Stage::Ended);
        if let Some((chests, spectator)) = self.chests.as_mut().zip(self.spectator.as_mut()) {
            let scene = Scene {
                world: body.world(),
                here,
                now_ms,
                near: &[],
            };
            if !self.run.as_ref().is_some_and(inside) {
                chests.leave();
                spectator.leave();
            } else if !fights
                && let Some(next) = chests.step(&scene).or_else(|| spectator.step(&scene))
            {
                let moment = Moment {
                    recipes,
                    sends,
                    known: &known,
                    here,
                    feet,
                    now_ms,
                };
                let defence = Hunt {
                    goals: GoalSource::Enemies,
                    arrive_m: GAME_ARRIVE_M,
                };
                return self.quest_move(next, defence, body, &moment);
            }
        }
        if self.run.is_none()
            && let Some(game) = self.games.iter_mut().find(|game| !game.over())
        {
            if let Game::Duet(duet) = game {
                duet.know(partner);
            }
            let mut next = game.step(self.quester.as_mut(), body.world(), here, now_ms);
            let work = self.quester.as_mut().and_then(|quester| match game {
                Game::Match(game) => game
                    .at_work()
                    .and_then(|work| quester.team_work(work, body.world(), here, now_ms)),
                Game::War(war) => war
                    .at_work()
                    .and_then(|gunner| quester.war_work(gunner, body.world(), here, now_ms)),
                _ => None,
            });
            if let Some(work) = work {
                next = work;
            }
            let delver = match game {
                Game::Match(game) if game.delves() => Some(game),
                _ => None,
            };
            if delver.is_none() && self.delve.as_ref().is_some_and(Delve::has_begun) {
                self.delve = self.delve.take().map(Delve::leave);
            }
            if let Some((game, delve)) = delver.zip(self.delve.as_mut()) {
                let scene = Scene {
                    world: body.world(),
                    here,
                    now_ms,
                    near: &[],
                };
                next = delve.step(&scene).unwrap_or_else(|why| {
                    game.give_up(why, now_ms);
                    QuestNext::Stand
                });
            }
            let moment = Moment {
                recipes,
                sends,
                known: &known,
                here,
                feet,
                now_ms,
            };
            let hunt = Hunt {
                goals: GoalSource::Enemies,
                arrive_m: GAME_ARRIVE_M,
            };
            return self.quest_move(next, hunt, body, &moment);
        }
        match self.then {
            None => {}
            Some(Then::WalkTo(target)) => {
                let walks = walk(
                    &mut self.sidestep,
                    Some(&mut self.detour),
                    here,
                    target.place,
                    target.arrive_m,
                    now_ms,
                    body,
                );
                if !walks {
                    stop(body);
                    self.arrived = true;
                }
            }
            Some(Then::Hunt(hunt)) => {
                let moment = Moment {
                    recipes,
                    sends,
                    known: &known,
                    here,
                    feet,
                    now_ms,
                };
                if let Some(quester) = self.quester.as_mut().filter(|quester| {
                    self.run.is_none() || (self.quest_run && quester.knows_instance(body.world()))
                }) {
                    let next = quester.step(body.world(), here, now_ms);
                    return self.quest_move(next, hunt, body, &moment);
                }
                if !self.hunt(hunt, None, body, &moment)? {
                    // No enemy in view: a run walks its route, else the bot stands.
                    // A run walks with its group: it waits for a member behind on the path.
                    let members: Vec<[f32; 3]> = body
                        .world()
                        .fellow_players()
                        .filter_map(|(_, seen)| seen.place)
                        .map(|place| [place.x, place.y, place.z()])
                        .collect();
                    if let Some(open) = self.open_gate(body, &moment) {
                        return self.quest_step(open, hunt, body, &moment);
                    }
                    let route = self.run.as_mut().and_then(|run| {
                        if run.waits_for_group(&members, now_ms) {
                            None
                        } else {
                            run.route_goal(here)
                        }
                    });
                    let walks = route.is_some_and(|place| {
                        walk(
                            &mut self.sidestep,
                            None,
                            here,
                            place,
                            ROUTE_ARRIVE_M,
                            now_ms,
                            body,
                        )
                    });
                    if !walks {
                        stop(body);
                    }
                }
            }
        }
        Ok(())
    }
}

/// What one step of the brain knows: the recipes, their messages, the other player, the own
/// place (east and north, and with its height) and the time since the bot started.
struct Moment<'a> {
    recipes: &'a [Recipe],
    sends: &'a PreparedSends,
    known: &'a Known,
    here: [f32; 2],
    feet: [f32; 3],
    now_ms: u64,
}

impl Brain {
    /// One step of `hunt`: the bot takes a bag of its own kills nearer than the next goal, walks
    /// toward the nearest goal or plays the hunt's recipe at it. `near`: only the goals of this
    /// ground. Returns `false` when no goal and no bag
    /// is there: the body is not steered.
    fn hunt(
        &mut self,
        hunt: Hunt,
        near: Option<Ground>,
        body: &mut Body,
        moment: &Moment<'_>,
    ) -> Result<bool, BodyError> {
        let Moment {
            recipes,
            sends,
            known,
            here,
            feet,
            now_ms,
        } = *moment;
        let hands = self.hands(body.world());
        // A bow or a staff hits from afar; the others need the enemy at hand.
        let reach_m = if hands.gun.is_some() {
            hunt.arrive_m.max(SPREAD_SHOT_M)
        } else if hands.ranged {
            hunt.arrive_m.max(SHOT_M)
        } else {
            hunt.arrive_m
        };
        let chase = &self.chase;
        let run = self.run.as_ref();
        let nearest = hunt
            .goals
            .goals(body.world())
            .into_iter()
            .filter(|(_, goal)| hunt.goals.goes_after_at(goal[2], feet[2]))
            .filter(|(entity, goal)| {
                near.is_none_or(|ground| ground.has(body.world(), *entity, flat(*goal)))
            })
            .filter_map(|(entity, goal)| {
                // A run fights from its path; any other hunt walks up to the goal.
                let flat_goal = [goal[0], goal[1]];
                let stand = if hunt.goals == GoalSource::Dungeon {
                    (run?.stand_for(goal, feet)?, ROUTE_ARRIVE_M)
                } else {
                    (flat_goal, reach_m)
                };
                Some((entity, goal, stand))
            })
            .filter(|(entity, goal, _)| !chase.skips(*entity, distance(here, flat(*goal))))
            .filter(|(entity, goal, _)| {
                hands.ranged || !chase.is_out_of_swing(*entity, (goal[2] - feet[2]).abs())
            })
            .min_by(|(_, a, _), (_, b, _)| {
                distance(here, flat(*a)).total_cmp(&distance(here, flat(*b)))
            });
        // A bag of the own kills nearer than the next enemy is taken first.
        if let Some(bag) = self.looter.nearest(body.world(), here)
            && nearest.is_none_or(|(_, goal, _)| {
                distance(here, loot::flat(&bag)) < distance(here, flat(goal))
            })
        {
            let at = loot::flat(&bag);
            if !walk(
                &mut self.sidestep,
                None,
                here,
                at,
                LOOT_REACH_M,
                now_ms,
                body,
            ) {
                face(here, at, body);
                let choices = self.looter.take(&bag);
                let recipe = find(recipes, LOOT_RECIPE)?;
                body.play(recipe, sends, known, None, &choices)?;
                self.played.push(recipe.name.clone());
            }
            return Ok(true);
        }
        let Some((entity, goal, (stand, stand_arrive_m))) = nearest else {
            return Ok(false);
        };
        let target = goal;
        let goal = flat(target);
        if distance(here, goal) > reach_m {
            // Out of reach: walk to the place to fight from, or wait there for the goal to
            // come; no progress gives up on it.
            if self.chase.by_way == Some(entity) && hunt.goals != GoalSource::Dungeon {
                let to = Goal {
                    place: stand,
                    height_m: Some(target[2]),
                };
                self.go_by(Travel::Go, to, body, moment)?;
            } else if !walk(
                &mut self.sidestep,
                None,
                here,
                stand,
                stand_arrive_m,
                now_ms,
                body,
            ) {
                face(here, goal, body);
            }
            self.chase.walk_at(entity, here, now_ms);
        } else {
            self.chase.arrived();
            if hands.ranged {
                let [x, y, z] = target;
                body.steer(Steady {
                    controls: ClientControls::new(body.device()),
                    view: aim_at(feet, [x, y, z + CHEST_M]),
                });
            } else {
                face(here, goal, body);
                if hunt.goals.action() == LIGHT_ATTACK {
                    let mut enemies = body.world().enemies();
                    let health = enemies
                        .find(|(foe, _)| *foe == entity)
                        .and_then(|(_, seen)| seen.health);
                    let rise_m = (target[2] - feet[2]).abs();
                    self.chase.strikes_at(entity, rise_m, health, now_ms);
                }
            }
            if hunt.goals.action() == LIGHT_ATTACK
                && let Some(id) = body.world().raw_id_of(entity)
                && let Some(name) = self.fight.lock_press(id, body.lock(), now_ms)
            {
                let choices = Choices {
                    lock: Some(id),
                    ..Choices::default()
                };
                self.play(name, &choices, body, moment)?;
                return Ok(true);
            }
            let press = match hunt.goals.action() {
                LIGHT_ATTACK => self.fight.next(hands, now_ms),
                action => Press::Action(action),
            };
            self.press(press, hands, body, moment)?;
        }
        Ok(true)
    }

    /// Plays the recipe of `press`. A loaded blunderbuss fires its own shot with it.
    fn press(
        &mut self,
        press: Press,
        hands: Hands,
        body: &mut Body,
        moment: &Moment<'_>,
    ) -> Result<(), BodyError> {
        let shell = hands
            .gun
            .and_then(|gun| gun.shell(press, &hands.abilities))
            .zip(self.hit_volumes.clone());
        let plan = shell.map(|(shell, volumes)| ShotPlan {
            volumes,
            shell,
            seed: self.fight.shot_seed(),
        });
        if let Some(plan) = &plan
            && matches!(plan.shell, Shell::Primary { .. })
        {
            let choices = Choices {
                fills: vec![(SPREADSHOT_REQUEST_TYPE_INDEX, Fill::ShotPlan(plan.clone()))],
                ..Choices::default()
            };
            return self.play(SPREAD_SHOT_RECIPE, &choices, body, moment);
        }
        let recipe = match press {
            Press::Named(name) => find(moment.recipes, name)?,
            Press::Action(action) => built_recipe(moment.recipes, action, body.device())
                .ok_or_else(|| no_recipe_for_device(action))?,
        };
        match plan {
            Some(
                plan @ ShotPlan {
                    shell: Shell::Blast(blast),
                    ..
                },
            ) => {
                let shot = find(moment.recipes, SPREAD_SHOT_RECIPE)?;
                body.play_blast(recipe, shot, moment.sends, moment.known, blast, plan)?;
            }
            _ => body.play(
                recipe,
                moment.sends,
                moment.known,
                None,
                &Choices::default(),
            )?,
        }
        self.played.push(recipe.name.clone());
        Ok(())
    }

    /// What the bot fights with now.
    fn hands(&self, world: &World) -> Hands {
        self.wardrobe
            .as_ref()
            .map_or(Hands::FULL, |wardrobe| wardrobe.hands(world))
    }

    /// One step of what the bot does on its inventory and weapon screens. Returns whether it does
    /// something: the body stands meanwhile.
    fn chores(
        &mut self,
        body: &mut Body,
        recipes: &[Recipe],
        sends: &PreparedSends,
        now_ms: u64,
    ) -> Result<bool, BodyError> {
        let Some(wardrobe) = self.wardrobe.as_mut() else {
            return Ok(false);
        };
        if self.chore.is_none() {
            let quester = self.quester.as_ref();
            let artifacts = || {
                quester.map_or_else(BTreeSet::new, |quester| {
                    quester.open_artifacts(body.world())
                })
            };
            self.chore = wardrobe
                .next(body.world(), artifacts, now_ms)
                .map(Dress::one);
        }
        let Some(chore) = self.chore.as_mut() else {
            return Ok(false);
        };
        stop(body);
        chore.step(body, recipes, sends, now_ms)?;
        if let Some(refusal) = chore.refusal() {
            wardrobe.refuse(refusal.line.clone(), now_ms);
        } else if !chore.done() {
            return Ok(true);
        }
        self.chore = None;
        Ok(true)
    }

    /// Plays the recipe `name` with `choices`.
    fn play(
        &mut self,
        name: &str,
        choices: &Choices,
        body: &mut Body,
        moment: &Moment<'_>,
    ) -> Result<(), BodyError> {
        let recipe = find(moment.recipes, name)?;
        body.play(recipe, moment.sends, moment.known, None, choices)?;
        self.played.push(recipe.name.clone());
        Ok(())
    }

    /// One step of the way to `to`: by fast travel and on the mount when it is far
    /// ([`Traveller`]), along the way the bot finds ([`Way`]), straight without one. Returns
    /// `false`, with the body standing, once the place is within `arrive_m`.
    fn go_to(
        &mut self,
        to: Goal,
        arrive_m: f32,
        body: &mut Body,
        moment: &Moment<'_>,
    ) -> Result<bool, BodyError> {
        let (here, now_ms) = (moment.here, moment.now_ms);
        if distance(here, to.place) <= arrive_m && to.is_on_floor(moment.feet[2]) {
            stop(body);
            return Ok(false);
        }
        let travel = self.quester.as_ref().map_or(Travel::Go, |quester| {
            self.traveller
                .step(quester.guide(), body.world(), here, to.place, now_ms)
        });
        self.go_by(travel, to, body, moment)
    }

    /// Does `travel`, and then walks or rides the way to `to`. Returns `true`: the bot is on
    /// its way.
    fn go_by(
        &mut self,
        travel: Travel,
        to: Goal,
        body: &mut Body,
        moment: &Moment<'_>,
    ) -> Result<bool, BodyError> {
        let (here, now_ms) = (moment.here, moment.now_ms);
        match travel {
            Travel::Go => {}
            Travel::Stand => {
                stop(body);
                return Ok(true);
            }
            Travel::To(landmark) => {
                stop(body);
                let [x, y, _] = landmark.place;
                let choices = Choices {
                    fills: vec![(
                        FAST_TRAVEL_LANDMARK_TYPE_INDEX,
                        Fill::Landmark(LandmarkRef {
                            territory: landmark.territory,
                            landmark_type: landmark.kind,
                            position: [x, y, 0.0],
                        }),
                    )],
                    ..Choices::default()
                };
                self.play(FAST_TRAVEL, &choices, body, moment)?;
                return Ok(true);
            }
            Travel::Mount => {
                stop(body);
                self.play(SUMMON, &Choices::default(), body, moment)?;
                return Ok(true);
            }
            Travel::Dismount => {
                stop(body);
                self.play(DISMOUNT, &Choices::default(), body, moment)?;
                return Ok(true);
            }
        }
        let heading = match (self.way.as_mut(), body.world().level_folder()) {
            (Some(way), Some(level)) => {
                way.lay(body.world().run_map());
                way.heading(level, moment.feet, to, now_ms)
            }
            _ => Heading::Toward(to.place),
        };
        match heading {
            Heading::Wait => stop(body),
            Heading::Pass(door, interaction) => {
                stop(body);
                if body.world().mounted() {
                    self.play(DISMOUNT, &Choices::default(), body, moment)?;
                } else if let Some(target) = body.world().card_of(door.id) {
                    face(here, flat(door.place), body);
                    let how = ObjectUse {
                        recipe: PASS_DOOR_RECIPE,
                        kind: DOOR_PASS_KIND,
                        name: door.name.text(),
                        gatherable: None,
                        hold_ms: 0,
                    };
                    let choices = how.choices(target, interaction, Vec::new());
                    self.play(how.recipe, &choices, body, moment)?;
                }
            }
            Heading::Climb(_) | Heading::Leap(_) if body.world().mounted() => {
                stop(body);
                self.play(DISMOUNT, &Choices::default(), body, moment)?;
            }
            Heading::Climb(top) => {
                let climb = Climb::onto(moment.feet, top);
                if climb.jumps() {
                    face(here, flat(top), body);
                    self.play(CLIMB, &Choices::default(), body, moment)?;
                } else if let Some(steady) = steer(here, flat(top), 0.0, body) {
                    body.steer(steady);
                }
                body.climb_to(top, climb.jumps());
            }
            Heading::Leap(landing) => {
                face(here, landing, body);
                let recipe = if body.world().run_map().is_empty() {
                    PAD_JUMP
                } else {
                    GAP_JUMP
                };
                self.play(recipe, &Choices::default(), body, moment)?;
            }
            Heading::Hop(place) if !body.world().mounted() && !body.world().swims() => {
                face(here, place, body);
                self.play(GAP_JUMP, &Choices::default(), body, moment)?;
            }
            Heading::Toward(place) | Heading::Hop(place) => {
                walk(
                    &mut self.sidestep,
                    Some(&mut self.detour),
                    here,
                    place,
                    0.0,
                    now_ms,
                    body,
                );
                if self.detour.hops() && !body.world().mounted() && !body.world().swims() {
                    self.play(GAP_JUMP, &Choices::default(), body, moment)?;
                }
            }
        }
        Ok(true)
    }

    /// The step that opens the closed gate on the bot's way in the game mode it plays; `None`
    /// when none bars it. The way is the run's route, or the way to the goal of the last step.
    fn open_gate(&mut self, body: &Body, moment: &Moment<'_>) -> Option<QuestNext> {
        let quester = self.quester.as_mut()?;
        let Some((mode, route)) = self.run.as_ref().and_then(Run::inside) else {
            quester.leave_gates();
            return None;
        };
        let ahead = match self.way.as_ref() {
            Some(way) if route.is_empty() || quester.gates().at_work() => way.ahead().collect(),
            _ => route,
        };
        quester.open_gate(body.world(), moment.here, moment.now_ms, mode, &ahead)
    }

    /// The step that opens the wall the bot's way stopped at; `None` when it stopped at none.
    fn open_wall(&mut self, body: &Body, moment: &Moment<'_>) -> Option<QuestNext> {
        let (quester, way) = (self.quester.as_mut()?, self.way.as_mut()?);
        quester.open_wall(body.world(), moment.here, moment.now_ms, way)
    }

    /// Carries out what the quests ask (`next`), after the gate or the wall that bars the way to it; a
    /// quest's fight is a step of `hunt` near the task's place.
    fn quest_move(
        &mut self,
        next: QuestNext,
        hunt: Hunt,
        body: &mut Body,
        moment: &Moment<'_>,
    ) -> Result<(), BodyError> {
        let moves = matches!(
            next,
            QuestNext::Walk { .. } | QuestNext::Fight { .. } | QuestNext::Strike { .. }
        );
        let open = if moves {
            self.open_gate(body, moment)
                .or_else(|| self.open_wall(body, moment))
        } else {
            None
        };
        self.quest_step(open.unwrap_or(next), hunt, body, moment)
    }

    /// One step of `next`; its fight is a step of `hunt`.
    fn quest_step(
        &mut self,
        next: QuestNext,
        hunt: Hunt,
        body: &mut Body,
        moment: &Moment<'_>,
    ) -> Result<(), BodyError> {
        let here = moment.here;
        let on_the_way = matches!(
            next,
            QuestNext::Walk { .. } | QuestNext::Race { .. } | QuestNext::Stand
        ) || matches!(next, QuestNext::Fight { at } if distance(here, at) > KILL_AREA_M);
        if body.world().mounted() && !on_the_way {
            stop(body);
            return self.play(DISMOUNT, &Choices::default(), body, moment);
        }
        match next {
            QuestNext::Walk { to, arrive_m } => {
                // A rider rides on past an enemy.
                if !body.world().mounted()
                    && self.hunt(hunt, Some(Ground::Way { here }), body, moment)?
                {
                    return Ok(());
                }
                self.go_to(to, arrive_m, body, moment)?;
            }
            QuestNext::Race { to, mounted } => {
                let travel = self.traveller.ride(body.world(), mounted, moment.now_ms);
                self.go_by(travel, to.into(), body, moment)?;
            }
            QuestNext::Fight { at } => {
                if body.world().mounted() && distance(here, at) > KILL_AREA_M
                    || !self.hunt(hunt, Some(Ground::Fight { at }), body, moment)?
                {
                    self.go_to(at.into(), hunt.arrive_m, body, moment)?;
                }
            }
            QuestNext::Play {
                recipe,
                choices,
                face: at,
                hold_ms,
            } => {
                face(here, at, body);
                let recipe = find(moment.recipes, recipe)?;
                let hold_frames = hold_ms.map(|hold_ms| {
                    let frames = hold_ms.saturating_mul(u64::from(INPUT_RATE_HZ));
                    u32::try_from(frames.div_ceil(MS_PER_S)).unwrap_or(u32::MAX)
                });
                body.play(recipe, moment.sends, moment.known, hold_frames, &choices)?;
                self.played.push(recipe.name.clone());
            }
            QuestNext::Strike { at } => {
                if !self.go_to(at.into(), hunt.arrive_m, body, moment)? {
                    face(here, at, body);
                    let hands = self.hands(body.world());
                    self.press(Press::Action(LIGHT_ATTACK), hands, body, moment)?;
                }
            }
            QuestNext::Enter {
                mode,
                way_in,
                group_size,
            } => {
                stop(body);
                self.run = Some(Run::new(&mode, group_size, Route::default()).by(way_in));
                self.quest_run = true;
            }
            QuestNext::Item {
                act: ItemAct::Wear,
                index,
            } => {
                stop(body);
                let task = self
                    .wardrobe
                    .as_ref()
                    .and_then(|wardrobe| wardrobe.wear(body.world(), index));
                match (task, self.quester.as_mut()) {
                    (Some(task), _) => self.chore = Some(Dress::one(task)),
                    (None, Some(quester)) => {
                        quester.failed("the build table does not know the item to wear");
                    }
                    (None, None) => {}
                }
            }
            QuestNext::Item {
                act: act @ (ItemAct::Use | ItemAct::Salvage),
                index,
            } => {
                stop(body);
                let Some((bag_slot, item)) = bag_place(body.world().bag(), index) else {
                    return Ok(());
                };
                let (recipe, type_index, fill) = if act == ItemAct::Use {
                    (
                        USE_ITEM_RECIPE,
                        USE_ITEM_TYPE_INDEX,
                        Fill::UseItem { bag_slot },
                    )
                } else {
                    (
                        SALVAGE_RECIPE,
                        INITIATE_SALVAGE_TYPE_INDEX,
                        Fill::Salvage {
                            bag_slot,
                            instance: item.instance,
                            quantity: 1,
                        },
                    )
                };
                let recipe = find(moment.recipes, recipe)?;
                let choices = Choices {
                    fills: vec![(type_index, fill)],
                    ..Choices::default()
                };
                body.play(recipe, moment.sends, moment.known, None, &choices)?;
                self.played.push(recipe.name.clone());
            }
            QuestNext::Stand | QuestNext::Done => stop(body),
        }
        Ok(())
    }
}

/// The recipe named `name`.
fn find<'a>(recipes: &'a [Recipe], name: &str) -> Result<&'a Recipe, BodyError> {
    recipes
        .iter()
        .find(|recipe| recipe.name == name)
        .ok_or_else(|| BodyError::Play {
            recipe: name.to_owned(),
            reason: "no recipe has this name".to_owned(),
        })
}

/// The refusal of an action with no built recipe for the body's device.
pub fn no_recipe_for_device(action: &str) -> BodyError {
    BodyError::Play {
        recipe: action.to_owned(),
        reason: "no built recipe of this action for the device".to_owned(),
    }
}

/// Lets every key go and turns the view from `place` toward `target`: the body stands and faces
/// it, as a player aims before a press.
fn face(place: [f32; 2], target: [f32; 2], body: &mut Body) {
    body.steer(Steady {
        controls: ClientControls::new(body.device()),
        view: [yaw_toward(place, target), LOOK_AHEAD_PITCH],
    });
}

/// Lets every key go and keeps the view: the body stands.
fn stop(body: &mut Body) {
    let view = body.steady().view;
    body.steer(Steady {
        controls: ClientControls::new(body.device()),
        view,
    });
}

/// The distance from `from` to `to`, m.
pub fn distance(from: [f32; 2], to: [f32; 2]) -> f32 {
    (to[0] - from[0]).hypot(to[1] - from[1])
}

#[cfg(test)]
mod tests {
    use nw_messages::{InputDevice, InputHead, RAW_ID_LEN};

    use super::*;
    use crate::world::OUTMATCH_LEVELS;

    #[test]
    fn a_bot_fights_only_the_enemies_on_its_own_floor() {
        const FEET_Z: f32 = 150.0;
        const HALL_UNDER_Z: f32 = 80.0;
        assert!(GoalSource::Dungeon.goes_after_at(FEET_Z + FIGHT_HEIGHT_M, FEET_Z));
        assert!(!GoalSource::Dungeon.goes_after_at(HALL_UNDER_Z, FEET_Z));
        assert!(GoalSource::QuestPlaces.goes_after_at(HALL_UNDER_Z, FEET_Z));
    }

    #[test]
    fn a_walking_bot_leaves_a_mob_far_above_it_alone() {
        const AT: [f32; 3] = [1.0, 0.0, 0.0];
        let has = |ground: Ground, level: u32| {
            let world = World::with_creature([1; RAW_ID_LEN], [2; RAW_ID_LEN], AT).of_level(level);
            let (entity, _) = world.enemies().next().expect("the creature");
            ground.has(&world, entity, flat(AT))
        };
        let way = Ground::Way { here: [0.0, 0.0] };
        let most = World::default().level() + OUTMATCH_LEVELS;
        assert!(has(way, most));
        assert!(!has(way, most + 1));
        assert!(has(Ground::Fight { at: [0.0, 0.0] }, most + 1));
    }

    #[test]
    fn a_bot_leaves_a_foe_that_its_blows_do_not_reach() {
        const THROWER: u64 = 7;
        const RISE_M: f32 = 3.9;
        let blows = |rise_m: f32, healths: [f32; 2]| {
            let mut chase = Chase::default();
            for (health, now_ms) in healths.into_iter().zip([0, SWING_GIVE_UP_MS]) {
                chase.strikes_at(THROWER, rise_m, Some(health), now_ms);
            }
            chase
        };
        let in_vain = blows(RISE_M, [9.0, 9.0]);
        assert!(in_vain.is_out_of_swing(THROWER, RISE_M));
        assert!(!in_vain.is_out_of_swing(THROWER, 0.0), "it came down");
        assert!(!blows(RISE_M, [9.0, 8.0]).is_out_of_swing(THROWER, RISE_M));
        assert!(!blows(1.0, [9.0, 9.0]).is_out_of_swing(THROWER, RISE_M));
    }

    #[test]
    fn a_bot_gives_up_on_a_goal_when_it_comes_no_farther() {
        const MOB: u64 = 7;
        const OTHER: u64 = 8;
        const FAR_M: f32 = 30.0;
        const HERE: [f32; 2] = [0.0, 0.0];
        const ON: [f32; 2] = [0.0, CHASE_PROGRESS_M * 2.0];
        let mut chase = Chase::default();
        chase.walk_at(MOB, HERE, 0);
        chase.walk_at(MOB, ON, CHASE_GIVE_UP_MS - 1);
        chase.walk_at(OTHER, ON, CHASE_GIVE_UP_MS * 2 - 2);
        assert!(!chase.skips(MOB, FAR_M), "coming on starts the wait again");
        chase.walk_at(MOB, ON, CHASE_GIVE_UP_MS * 2);
        assert!(
            chase.by_way == Some(MOB),
            "a goal behind a wall is walked round to"
        );
        assert!(
            chase.skips(MOB, FAR_M) && !chase.skips(OTHER, FAR_M),
            "no way on for the whole wait, though the goal changed"
        );
        assert!(
            !chase.skips(MOB, CHASE_AGAIN_M),
            "a mob that comes near is fought"
        );
    }

    #[test]
    fn a_bot_that_slides_to_and_fro_at_a_rock_goes_round_it() {
        const MOB: u64 = 7;
        const SLIDE_MS: usize = 1_000;
        const ENDS: [[f32; 2]; 2] = [[7718.3, 3757.0], [7721.4, 3760.5]];
        let mut chase = Chase::default();
        for (at, now_ms) in ENDS
            .iter()
            .cycle()
            .zip((0..=CHASE_WAY_MS).step_by(SLIDE_MS))
        {
            assert_eq!(chase.by_way, None);
            chase.walk_at(MOB, *at, now_ms);
        }
        assert_eq!(chase.by_way, Some(MOB));
    }

    #[test]
    fn a_bot_that_stops_coming_on_tries_each_side_a_jump_and_a_step_back() {
        const FRAME_MS: u64 = 33;
        const ON: [f32; 2] = [5.0, 6.0];
        const FREE: [f32; 2] = [ON[0] + FREE_AFTER_M, ON[1]];
        let mut sidestep = Sidestep::default();
        // The keys of a walk that stands at `place` every frame from `from_ms` to `to_ms`.
        let mut stand = |place: [f32; 2], from_ms: u64, to_ms: u64| {
            (from_ms..=to_ms)
                .step_by(usize::try_from(FRAME_MS).expect("small"))
                .map(|now_ms| sidestep.keys(place, now_ms))
                .collect::<Vec<_>>()
        };
        let mut from_ms = 0;
        for keys in WAYS_FREE.into_iter().chain([WAYS_FREE[0], WAYS_FREE[1]]) {
            let watch = stand(ON, from_ms, from_ms + STUCK_AFTER_MS - FRAME_MS);
            assert!(watch.iter().all(Option::is_none), "it may still come on");
            from_ms += STUCK_AFTER_MS;
            let step = stand(ON, from_ms, from_ms + SIDESTEP_MS - FRAME_MS);
            assert!(
                step.iter().all(|held| *held == Some(keys)),
                "held for the step: {step:?}"
            );
            from_ms += SIDESTEP_MS;
        }
        stand(FREE, from_ms, from_ms + STUCK_AFTER_MS - FRAME_MS);
        from_ms += STUCK_AFTER_MS;
        assert_eq!(
            stand(FREE, from_ms, from_ms),
            [Some(WAYS_FREE[0])],
            "it came on, so the row starts again"
        );
        let after_fight_ms = from_ms + STUCK_AFTER_MS * 10;
        assert_eq!(
            stand(FREE, after_fight_ms, after_fight_ms),
            [None],
            "a break in the walk starts the watch again"
        );
    }

    #[test]
    fn a_bot_that_slides_to_and_fro_along_a_rock_gets_to_the_jump() {
        /// Where a live bot stopped at one rock, in turn.
        const STOPS: [[f32; 2]; 3] = [[7142.11, 3262.90], [7141.13, 3262.13], [7143.82, 3263.92]];
        const FRAME_MS: u64 = 100;
        let mut sidestep = Sidestep::default();
        let mut held = Vec::new();
        for (stop, at) in (0u64..).zip(STOPS) {
            let from_ms = stop * (STUCK_AFTER_MS + SIDESTEP_MS);
            for now_ms in
                (from_ms..from_ms + STUCK_AFTER_MS + SIDESTEP_MS).step_by(FRAME_MS as usize)
            {
                held.extend(sidestep.keys(at, now_ms));
            }
        }
        held.dedup();
        assert_eq!(held, WAYS_FREE[..STOPS.len()]);
    }

    #[test]
    fn the_actions_are_unique() {
        let unique: BTreeSet<&str> = ACTIONS.into_iter().collect();
        assert_eq!(unique.len(), ACTIONS.len());
        for activity in ACTIVITIES {
            for action in activity.actions() {
                assert!(ACTIONS.contains(&action), "{action} of {}", activity.name());
            }
            assert_eq!(Activity::named(activity.name()), Some(activity));
        }
    }

    #[test]
    fn an_activity_with_no_recipes_names_each_one() {
        let readiness = Activity::Duel.readiness(&[]);
        assert!(!readiness.ready());
        assert_eq!(readiness.missing_recipes, Activity::Duel.actions());
        let line = Activity::MainStory.readiness(&[]).line();
        assert!(
            line.starts_with("main_story: not done; missing recipe walk_forward"),
            "{line}"
        );
    }

    #[test]
    fn steering_turns_toward_the_place_and_stops_there() {
        let body = Body::new(InputDevice::Keys, InputHead::default());
        let north = steer([0.0, 0.0], [0.0, 10.0], 1.0, &body).expect("far");
        assert!(
            north.view[0].abs() < 1e-6,
            "north is yaw 0: {:?}",
            north.view
        );
        assert_eq!(
            north.controls,
            ClientControls::new(InputDevice::Keys).with_keys(&[ClientKey::Forward])
        );
        let west = steer([0.0, 0.0], [-10.0, 0.0], 1.0, &body).expect("far");
        assert!(west.view[0] > 0.0, "west turns positive: {:?}", west.view);
        assert_eq!(steer([0.0, 0.0], [0.5, 0.5], 1.0, &body), None);
    }

    #[test]
    fn a_course_waits_for_the_game() {
        let mut body = Body::new(InputDevice::Keys, InputHead::default());
        let mut brain = Brain::with_course([STAND.to_owned()]);
        brain
            .think(
                &mut body,
                &[],
                &PreparedSends::default(),
                Partner::default(),
                0,
            )
            .expect("no recipe is looked up before the game");
        assert!(brain.played().is_empty());
        assert!(!brain.done());
    }

    #[test]
    fn a_dead_bot_asks_after_the_pause_and_again_while_it_stays_dead() {
        const DIED_MS: u64 = 10_000;
        let mut revival = Revival::default();
        assert!(!revival.due(false, 0, 0), "a living bot never asks");
        assert!(!revival.due(true, 1, DIED_MS), "not at the death");
        assert!(!revival.due(true, 1, DIED_MS + RESPAWN_PAUSE_MS - 1));
        assert!(revival.due(true, 1, DIED_MS + RESPAWN_PAUSE_MS));
        revival.asked(DIED_MS + RESPAWN_PAUSE_MS);
        assert!(
            !revival.due(true, 1, DIED_MS + RESPAWN_PAUSE_MS + 1),
            "one ask per pause"
        );
        assert!(
            revival.due(true, 1, DIED_MS + 2 * RESPAWN_PAUSE_MS),
            "still dead: ask again"
        );
        assert_eq!(revival.respawns, 0);
        assert!(!revival.due(false, 1, DIED_MS + 2 * RESPAWN_PAUSE_MS + 1));
        assert_eq!(revival.respawns, 1, "asked and lives again");
        assert!(
            !revival.due(true, 2, DIED_MS * 3),
            "a second death waits again"
        );
        assert!(revival.due(true, 2, DIED_MS * 3 + RESPAWN_PAUSE_MS));
    }

    #[test]
    fn the_wait_of_a_dead_bot_starts_at_the_death_and_not_at_deaths_door() {
        const FELL_MS: u64 = 10_000;
        const DOOR_MS: u64 = 1_300;
        const DIED_MS: u64 = FELL_MS + DOOR_MS;
        let mut revival = Revival::default();
        assert!(!revival.is_new_death(0));
        assert!(!revival.due(true, 0, FELL_MS), "its health is gone");
        assert!(revival.is_new_death(1));
        assert!(!revival.due(true, 1, DIED_MS), "the dead block came");
        assert!(!revival.is_new_death(1), "one death counts once");
        assert!(!revival.due(true, 1, FELL_MS + RESPAWN_PAUSE_MS));
        assert!(revival.due(true, 1, DIED_MS + RESPAWN_PAUSE_MS));
    }

    #[test]
    fn a_bot_that_lives_again_without_asking_counts_no_respawn() {
        let mut revival = Revival::default();
        assert!(!revival.due(true, 1, 0));
        assert!(!revival.due(false, 1, 1));
        assert_eq!(revival.respawns, 0);
    }
}
