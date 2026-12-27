// SPDX-License-Identifier: AGPL-3.0-or-later
//! What other players see of a player (replication note, 2026-09-18): its look, the items that
//! show on it, its health, its block, where it faces and its slayer state (its action or its
//! movement), on its own ALC clock and numbering.
//! Retail sends a remote player in every tick of a small fight: every state with its number and
//! time, the place, the facing, the look direction and the slayer state, and the changes of the
//! vitals (15), the paperdoll (3183) and the damage receiver (1528). Before, our remote players
//! were a position alone, with an empty look, gear and health: others saw no facing, weapon,
//! block, health or death.
//!
//! A player is built once per tick into a [`Replica`] that every viewer shares; what changed is
//! found against [`ReplicaMemory`], the last state the viewers were sent. A player near a border
//! goes to the other sim as a [`PlayerGhost`], which carries the same [`ReplicaSource`].
//!
//! Each viewer gets the remote players by priority ([`RemotePlan`]): one in combat or near every
//! tick, farther ones less often, at most [`REMOTE_GROUPS_PER_TICK`] per tick, the longest waiting
//! first; a new player's card and a change always go. The card goes once, when the player comes
//! into view, as on retail. Half a tick later each viewer gets a copy of the states it got at
//! the tick ([`super::remote_now`]).

use std::collections::HashMap;

use nw_bus::{
    GHOST_VISIBLE_ITEMS, GhostItem, GhostMount, GhostName, GhostPosture, GhostPresence,
    GhostPublicState, GhostPvpFlags, GhostRemoteEffect, GhostSlayer, GhostSlotChange,
    GhostUpperSlots, ItemLookState, KillerFacts, MAX_GHOST_REMOTE_EFFECTS, PlayerGhost,
};
use nw_messages::appearance::{
    LOOK_UNCHANGED, PLAYER_APPEARANCE_COMPONENT, PlayerAppearanceState, next_change_flag,
};
use nw_messages::faction_state::{FactionStateChange, PublicFaction};
use nw_messages::keyed_list::KeyedList;
use nw_messages::mount::riding_active_map;
use nw_messages::player_components::name_tag_member;
use nw_messages::progression::PROGRESSION_COMPONENT;
use nw_messages::public_states::PublicStates;
use nw_messages::wire::RAW_ID_LEN;
use nw_messages::{
    AlcPosture, AlcStamp, AlcState, Anchor, BundleGroup, BundleMember, CARRIED_SLAYER_LAYERS,
    CardPlace, DamageReceiverState, ENCUMBERED_QUANTIZATION, EffectMap, FirstTurn, Hands,
    HealthChange, InputPosition, ItemLook, KnownStamp, LookDir, MemberState, MessageError,
    NORMAL_QUANTIZATION, PaperdollPublic, PaperdollState, PlayerBlock, PlayerExtras, PlayerGear,
    PlayerIdentity, PlayerLook, PlayerStates, ProgressionState, RemoteEffect, RemoteMoveFlags,
    RemoteSequenceClock, RemoteStep, RemoteUpper, RemoteUpperClocks, SOCIAL_COMPONENT,
    SPAWN_MOVEMENT, SPAWN_STANCE_ACCURACY, SPAWN_TELEPORT, STATUS_EFFECTS_COMPONENT,
    SecondSlayerState, Shields, ShownItem, ShownSocial, SlayerState, SlotChange,
    StatusEffectsState, StepPlace, UPPER_SLOTS, UpperSlots, VitalsData, VitalsState,
    put_is_in_store, put_looking_through_loadout, put_member, put_player_connected,
};
use nw_sim_core::Position;

use super::members::{EntityKind, OwnClock, PLAYER_ALC_COMPONENT, StateNumber, entity_group};
use super::mount::remote_member;

/// The own player component of the vitals.
const VITALS_COMPONENT: u64 = nw_messages::PLAYER_VITALS_COMPONENT;
/// The player component of the damage receiver (`isBlockActive`; player component table).
pub(super) const DAMAGE_RECEIVER_COMPONENT: u64 = 14;
/// The player component of the paperdoll (player component table).
pub(super) const PAPERDOLL_COMPONENT: u64 = 62;
/// A remote player this near the viewer goes every tick (our choice: a melee and short-range
/// fight; retail sent the duel's remote player every 17 ms tick).
const NEAR_M: f32 = 30.0;
/// One this near goes every second tick; farther ones every [`FAR_PERIOD_TICKS`] (our choice:
/// retail's 45-vs-45 war sent remote players at a median 33 ms and a p90 135 ms).
const MID_M: f32 = 60.0;
const MID_PERIOD_TICKS: u64 = 2;
const FAR_PERIOD_TICKS: u64 = 4;
/// Most remote players one viewer gets in one tick besides cards and changes (our choice: about
/// 1 KB of 40-byte remote states, retail's p99 datagram of 1,028 bytes). The half tick's copies of
/// them ([`RemotePlan::take_copies`]) go in their own datagram.
pub(super) const REMOTE_GROUPS_PER_TICK: usize = 24;
/// The states of another player that carry its slayer state once it started (Observed: retail
/// sent other players' slayer state in runs of 1 to 8 states, 1 to 3 in 14 of the 22 runs, and
/// left it out of the 1,683 other states of general-other-01 and newchar-retail). A change of
/// its posture (child 43) goes in as many (our choice: retail sent it with the posture's
/// sequence, in the same states), and a change of its movement flags (child 41) too (Observed,
/// 1,195 ledgers: retail sent a change of another player's child 41 in its state and 1 to 3
/// more in 658,929 runs, alone in 52,382; 2 more is the median). A change of its stamina
/// (child 44), its accuracy (child 37) or its remote status effects goes in as many.
pub(super) const REMOTE_ACTION_ECHO_STATES: u8 = 3;
/// The states after a new `pos10` anchor that repeat the anchor alongside its offset
/// (`StepPlace::AnchorAgain`) so a single dropped unreliable datagram does not snap the remote
/// player back ~4 m to the old anchor.
pub(super) const REMOTE_ANCHOR_ECHO_STATES: u8 = 3;

/// What a player is now, for the players who see it: from its own sim, or from a ghost.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ReplicaSource {
    pub(super) character: [u8; RAW_ID_LEN],
    /// The character's name.
    pub(super) name: GhostName,
    /// Its zero-based level.
    pub(super) level: u32,
    /// The time into its slayer state's sequence ([`super::slayer::SlayerTrack::remote_sequence`]).
    pub(super) sequence: Option<f32>,
    /// The time into the sequence of each of its upper slots that plays
    /// ([`super::slayer::SlayerTrack::remote_upper_seconds`]).
    pub(super) upper_sequence: [Option<f32>; UPPER_SLOTS],
    /// The slayer state and sequence of its movement now
    /// ([`super::slayer::SlayerTrack::card_movement`]), for its card.
    pub(super) movement: (u64, u64),
    pub(super) look: Option<PlayerLook>,
    pub(super) health: u32,
    pub(super) max_health: u32,
    pub(super) view: Option<LookDir>,
    /// Where it faces ([`super::Player::facing`]).
    pub(super) facing: Option<f32>,
    /// The number of its ALC states from its client's input ([`StateNumber`]).
    pub(super) number: Option<StateNumber>,
    /// Its slayer state: the action it plays, from its client or the server's follow-up, or its
    /// movement, in the form the viewers get ([`super::slayer::SlayerTrack::remote_action`]).
    pub(super) action: Option<SlayerState>,
    /// Its slayer slots past the first and its marker, while its own states echo a change of
    /// them ([`super::slayer::SlayerTrack::remote_upper`]): its block, aim, aimed shot, reload
    /// and draw.
    pub(super) upper: Option<RemoteUpper>,
    /// How its body holds itself ([`super::slayer::SlayerTrack::remote_posture`]).
    pub(super) posture: AlcPosture,
    /// Its movement flags: whether its body stands on a floor ([`RemoteMoveFlags`]).
    pub(super) flags: RemoteMoveFlags,
    /// Its stamina in whole segments ([`nw_messages::stamina_segments`]).
    pub(super) stamina_segments: u8,
    /// The weapon accuracy of its movement
    /// ([`super::slayer::SlayerTrack::remote_movement_accuracy`]).
    pub(super) movement_accuracy: f32,
    /// Its state children that go only when they change, every one of them (its teleport
    /// number, stance accuracy, grit breaks, slayer layers and quantization; [`PlayerExtras`]).
    pub(super) extras: PlayerExtras,
    /// Its invulnerability sources ([`super::Player::shields`]).
    pub(super) shields: Shields,
    /// It is at death's door ([`super::attack::Vitals::downed`]).
    pub(super) downed: bool,
    /// How long its last death's door lasted, ms.
    pub(super) deaths_door_ms: u64,
    /// Its block and the weapon slot alias of it ([`PlayerBlock`]).
    pub(super) block: PlayerBlock,
    pub(super) spawned_ms: u64,
    pub(super) gear_version: u64,
    pub(super) items: Vec<ShownItem>,
    pub(super) hands: Hands,
    /// Its loadout swaps (3183 `loadoutSwapIncrement`, [`super::gear::Gear::loadout_swaps`]).
    pub(super) loadout_swaps: u8,
    pub(super) in_combat: bool,
    /// The entity it locks on or homes to.
    pub(super) target: Option<u64>,
    /// It has its inventory open (`lookingThroughLoadout`; retail sent others the change too,
    /// newchar 2026-09-18 at 1792696377099).
    pub(super) looking_through_loadout: bool,
    /// It opened its inventory since it came, so its card holds `lookingThroughLoadout`.
    pub(super) loadout_looked: bool,
    /// Its account's Steam id: its card's `platformAccountId` ([`nw_bus::Admit::steam_id`]).
    pub(super) steam_id: Option<u64>,
    /// Its client left while its body stays (`playerConnected` 0), and its store flag
    /// (`isInStore`, once set since its login: retail cards carry it only then, 627 of 42,636).
    pub(super) presence: GhostPresence,
    /// The public parts of its own states ([`PublicStates`]): its game mode team (the viewers
    /// tell friend from foe by it), group, company, interaction target, music, downed state and
    /// the rest.
    pub(super) public: PublicStates,
    /// The mount it rides as others see it (mount state slots 2 and 3; Observed: other players'
    /// cards carried the ridden mount, or 0 and the flags 0x04 for a player on foot).
    pub(super) mount: GhostMount,
    /// Its name tag's `replicatedHideLevel` ([`super::Player::name_tag`]); `None` before its
    /// first gather since its login, when its card holds no name tag (Inferred,
    /// [`nw_messages::player_components::NAME_TAG_IDLE`]). Retail sent other players the same
    /// changes as the gatherer (29 changes on 5 other players in 3 sessions, `Hivebushflint` 24
    /// of them).
    pub(super) name_tag: Option<u32>,
    /// The title and the pronoun type it shows (its social state for others).
    pub(super) social: ShownSocial,
    /// Its faction and PvP flags (the public slot of its faction state).
    pub(super) faction: PublicFaction,
    /// The non-lightweight status effects others see on it (`m_remoteEffectsMap`, component 44).
    pub(super) remote_effects: Vec<(u16, RemoteEffect)>,
    /// The claimed territory it stands in.
    pub(super) territory: Option<u16>,
    /// The running lifestyle buffs of that territory (`m_territoryStatusEffects`): CRC-32 of the
    /// buff, end in ns since 1970-01-01; `None` outside every claimed territory.
    pub(super) territory_effects: Option<Vec<(u32, u64)>>,
}

impl ReplicaSource {
    /// The ghost of this player, whom a recap shows with `killer`, for a sim next door.
    pub(super) fn ghost(&self, killer: KillerFacts) -> PlayerGhost {
        let mut items = [None; GHOST_VISIBLE_ITEMS];
        for (shown, worn) in items.iter_mut().zip(&self.items) {
            *shown = u8::try_from(worn.slot).ok().map(|slot| GhostItem {
                slot,
                item_index: worn.item_index,
                look: ItemLookState {
                    dye: worn.look.dye,
                    appearance: worn.look.appearance,
                    skin_dye: worn.look.skin_dye,
                },
            });
        }
        PlayerGhost {
            character: uuid::Uuid::from_bytes(self.character),
            name: self.name,
            level: self.level,
            sequence_s: self.sequence,
            upper_sequence_s: self.upper_sequence,
            movement: Some(self.movement),
            look: self.look.map(|look| look.choices()),
            health: self.health,
            max_health: self.max_health,
            facing: self.facing,
            look_yaw: self.view.map(|view| view.yaw),
            pitch: self.view.map(|view| view.pitch),
            target: self.target,
            state_number: self.number.map(|number| (number.number, number.since_ms)),
            blocking: self.block.active,
            block_alias: Some(self.block.alias),
            spawned_ms: self.spawned_ms,
            gear_version: self.gear_version,
            drawn: self.hands.drawn,
            active: self.hands.active,
            attached: self.hands.attached,
            off_hand: self.hands.off_hand,
            looking_through_loadout: self.looking_through_loadout,
            steam_id: self.steam_id,
            loadout_looked: self.loadout_looked,
            loadout_swaps: self.loadout_swaps,
            presence: self.presence,
            territory: self.territory,
            remote_effects: self
                .remote_effects
                .iter()
                .take(MAX_GHOST_REMOTE_EFFECTS)
                .map(|(key, effect)| GhostRemoteEffect {
                    key: *key,
                    stacks: effect.stacks,
                    potent: effect.potent,
                })
                .collect(),
            public_states: self
                .public
                .bodies()
                .into_iter()
                .map(|(component, class, body)| GhostPublicState {
                    component,
                    class,
                    body,
                })
                .collect(),
            name_tag: self.name_tag,
            title: self.social.title,
            pronoun: self.social.pronoun,
            chatting: self.social.chatting,
            chatted: self.social.chatted,
            faction: self.faction.faction,
            pvp_flags: GhostPvpFlags {
                pvp: self.faction.pvp_flag,
                sanctuary: self.faction.sanctuary,
                free_for_all: self.faction.ffa_flag,
                sanctuary_set: self.faction.sanctuary_set,
            },
            mount: self.mount,
            items,
            action: self.action.map(|action| GhostSlayer {
                state: action.state,
                started: action.started,
                sequence: action.sequence,
                second_started: action.second.map(|second| second.started),
                second_playing: action.second.and_then(|second| second.playing),
                second_stopped: action.second.is_some_and(|second| second.stopped),
            }),
            upper: self.upper.map(|upper| GhostUpperSlots {
                second: ghost_slot(upper.slots.second),
                third: ghost_slot(upper.slots.third),
                fourth: ghost_slot(upper.slots.fourth),
                marker: upper.slots.marker,
                after_state: upper.after_state,
            }),
            posture: ghost_posture(self.posture),
            airborne: !self.flags.grounded,
            dodging: self.flags.dodging,
            stamina_segments: self.stamina_segments,
            movement_accuracy: self.movement_accuracy,
            teleport_id: self.extras.teleport_id.unwrap_or(SPAWN_TELEPORT),
            stance_accuracy: self.extras.stance_accuracy.unwrap_or(SPAWN_STANCE_ACCURACY),
            grit_breaks: self.extras.grit_breaks.unwrap_or_default(),
            encumbered: self.extras.quantization == Some(ENCUMBERED_QUANTIZATION),
            shield_sources: self.shields.sources,
            shields_shown: self.shields.shown,
            downed: self.downed,
            deaths_door_ms: self.deaths_door_ms,
            killer,
        }
    }

    /// The player of a ghost from a sim next door.
    pub(super) fn of_ghost(ghost: &PlayerGhost) -> Self {
        Self {
            character: *ghost.character.as_bytes(),
            name: ghost.name,
            level: ghost.level,
            sequence: ghost.sequence_s,
            upper_sequence: ghost.upper_sequence_s,
            movement: ghost.movement.unwrap_or(SPAWN_MOVEMENT),
            look: ghost.look.map(PlayerLook::of_choices),
            health: ghost.health,
            max_health: ghost.max_health,
            view: ghost.look_yaw.map(|yaw| LookDir {
                yaw,
                pitch: ghost.pitch.unwrap_or_default(),
            }),
            facing: ghost.facing,
            number: ghost
                .state_number
                .map(|(number, since_ms)| StateNumber { number, since_ms }),
            action: ghost.action.map(|action| SlayerState {
                state: action.state,
                started: action.started,
                sequence: action.sequence,
                second: action.second_started.map(|started| SecondSlayerState {
                    started,
                    playing: action.second_playing,
                    stopped: action.second_stopped,
                }),
            }),
            upper: ghost.upper.map(|upper| RemoteUpper {
                slots: UpperSlots {
                    second: slot_of_ghost(upper.second),
                    third: slot_of_ghost(upper.third),
                    fourth: slot_of_ghost(upper.fourth),
                    marker: upper.marker,
                    // A ghost keeps what the viewers were sent, not when: its slots go again
                    // with no time.
                    time: None,
                },
                after_state: upper.after_state,
            }),
            posture: posture_of_ghost(ghost.posture),
            flags: RemoteMoveFlags {
                grounded: !ghost.airborne,
                dodging: ghost.dodging,
            },
            stamina_segments: ghost.stamina_segments,
            movement_accuracy: ghost.movement_accuracy,
            extras: player_extras(
                ghost.teleport_id,
                ghost.stance_accuracy,
                ghost.grit_breaks,
                ghost.encumbered,
            ),
            shields: Shields {
                sources: ghost.shield_sources,
                shown: ghost.shields_shown,
            },
            downed: ghost.downed,
            deaths_door_ms: ghost.deaths_door_ms,
            block: ghost.block_alias.map_or_else(
                || PlayerBlock::default().next(ghost.blocking, false, false),
                |alias| PlayerBlock::of(ghost.blocking, alias),
            ),
            spawned_ms: ghost.spawned_ms,
            gear_version: ghost.gear_version,
            items: ghost
                .items
                .iter()
                .flatten()
                .map(|item| ShownItem {
                    slot: u32::from(item.slot),
                    item_index: item.item_index,
                    look: ItemLook {
                        dye: item.look.dye,
                        appearance: item.look.appearance,
                        skin_dye: item.look.skin_dye,
                    },
                })
                .collect(),
            hands: Hands {
                drawn: ghost.drawn,
                active: ghost.active,
                attached: ghost.attached,
                off_hand: ghost.off_hand,
                ammo: [None; 2],
            },
            // A ghost's fight is its own sim's: near, it goes every tick anyway.
            in_combat: false,
            target: ghost.target,
            looking_through_loadout: ghost.looking_through_loadout,
            steam_id: ghost.steam_id,
            loadout_looked: ghost.loadout_looked,
            loadout_swaps: ghost.loadout_swaps,
            presence: ghost.presence,
            public: public_of_ghost(ghost),
            mount: ghost.mount,
            name_tag: ghost.name_tag,
            social: ShownSocial {
                title: ghost.title,
                pronoun: ghost.pronoun,
                chatting: ghost.chatting,
                chatted: ghost.chatted,
            },
            faction: PublicFaction {
                faction: ghost.faction,
                pvp_flag: ghost.pvp_flags.pvp,
                sanctuary: ghost.pvp_flags.sanctuary,
                sanctuary_set: ghost.pvp_flags.sanctuary_set,
                ffa_flag: ghost.pvp_flags.free_for_all,
            },
            remote_effects: ghost
                .remote_effects
                .iter()
                .map(|effect| {
                    (
                        effect.key,
                        RemoteEffect {
                            stacks: effect.stacks,
                            potent: effect.potent,
                        },
                    )
                })
                .collect(),
            territory: ghost.territory,
            // The sim that takes the ghost fills in the buffs of its territory.
            territory_effects: None,
        }
    }

    /// Its gear as others see it: the public paperdoll of the items that show (its sheathe,
    /// attachment and active maps, slots and looks); the owner part (durability, instances, ammo,
    /// loadouts), its bag and other containers stay its own (Observed: retail sends other
    /// players paperdoll slot 2 alone).
    fn gear(&self) -> PlayerGear {
        PlayerGear {
            paperdoll: PaperdollState {
                owner: None,
                public: Some(PaperdollPublic {
                    active: Some(riding_active_map(self.hands, self.riding())),
                    loadout_swaps: nw_messages::loadout_swaps_sent(self.loadout_swaps),
                    ..PaperdollPublic::of(&self.items, self.gear_version, self.hands)
                }),
            },
            ..PlayerGear::default()
        }
    }

    /// Whether it rides a mount.
    const fn riding(&self) -> bool {
        self.mount.mount_id != 0
    }
}

/// One upper slayer slot of a player for its ghost.
const fn ghost_slot(slot: SlotChange) -> GhostSlotChange {
    GhostSlotChange {
        state: slot.state,
        started: slot.started,
        sequence: slot.sequence,
    }
}

/// The posture of a player for its ghost.
const fn ghost_posture(posture: AlcPosture) -> GhostPosture {
    match posture {
        AlcPosture::Stand => GhostPosture::Stand,
        AlcPosture::Crouch => GhostPosture::Crouch,
        AlcPosture::Prone => GhostPosture::Prone,
        AlcPosture::Riding => GhostPosture::Riding,
    }
}

/// The posture of a ghost's player.
const fn posture_of_ghost(posture: GhostPosture) -> AlcPosture {
    match posture {
        GhostPosture::Stand => AlcPosture::Stand,
        GhostPosture::Crouch => AlcPosture::Crouch,
        GhostPosture::Prone => AlcPosture::Prone,
        GhostPosture::Riding => AlcPosture::Riding,
    }
}

/// One upper slayer slot of a ghost's player.
const fn slot_of_ghost(slot: GhostSlotChange) -> SlotChange {
    SlotChange {
        state: slot.state,
        started: slot.started,
        sequence: slot.sequence,
    }
}

/// What the viewers were last sent of one player.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ReplicaMemory {
    level: u32,
    health: u32,
    max_health: u32,
    block: PlayerBlock,
    gear_version: u64,
    hands: Hands,
    loadout_swaps: u8,
    looking_through_loadout: bool,
    presence: GhostPresence,
    public: PublicStates,
    mount: GhostMount,
    name_tag: Option<u32>,
    social: ShownSocial,
    faction: PublicFaction,
    /// Its look, and the change flag of the look the viewers have (Inferred: the viewers get
    /// the owner's change with its own flag, 1, 0, 1, ... from the card's 0, as the owner does;
    /// no capture holds another player's barber change).
    look: Option<PlayerLook>,
    look_flag: u8,
    /// The start and sequence of its action.
    action: Option<(Option<u16>, u64)>,
    /// How many more states carry its action.
    action_echoes: u8,
    /// Its posture, and how many more states carry it.
    posture: AlcPosture,
    posture_echoes: u8,
    /// Its movement flags, and how many more states carry them.
    flags: RemoteMoveFlags,
    flags_echoes: u8,
    /// Its stamina segments, and how many more states carry them.
    stamina: u8,
    stamina_echoes: u8,
    /// The weapon accuracy of its movement, and how many more states carry it.
    accuracy: f32,
    accuracy_echoes: u8,
    /// Its state children that go only when they change, as the viewers have them.
    extras: ExtrasEcho,
    /// Its invulnerability counts as the viewers have them.
    shields: ShieldsEcho,
    /// The viewers see it at death's door.
    at_door: bool,
    /// Its remote status effects, their list version, and how many more states carry them.
    remote_effects: Vec<(u16, RemoteEffect)>,
    remote_effects_version: u64,
    remote_effects_echoes: u8,
    /// Its territory buffs and their list version.
    territory_effects: Option<Vec<(u32, u64)>>,
    territory_effects_version: u64,
    /// The `healthChangeFlags` of its last health change the viewers got.
    health_flags: u8,
    /// The server time of its last new life (ms since 2000-01-01).
    life_ms: u64,
    /// The anchor every viewer places it from: its states move it by offsets from it (Observed:
    /// the retail duel's remote player got a new `pos10` in 62 of its 453 placed states; the
    /// client drops a lock on a target that keeps getting a new one, Inferred, as for mobs in
    /// fadbf8b).
    anchor: Option<Anchor>,
    /// States left that repeat the new `pos10` anchor alongside its offset
    /// (`StepPlace::AnchorAgain`) so a dropped unreliable datagram does not leave a viewer on the
    /// old anchor.
    anchor_echoes: u8,
}

/// One player as every viewer gets it this tick.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Replica {
    source: ReplicaSource,
    gear: PlayerGear,
    stamp: AlcStamp,
    health_change: Option<HealthChange>,
    /// The change of its invulnerability counts ([`ShieldsEcho`]).
    shields_change: Option<VitalsState>,
    /// Its new level (a level up), which the viewers get as its level alone.
    level_change: Option<u32>,
    /// The change of its public paperdoll: the whole of it after a change of its items, the
    /// changed hand maps alone after a change of its hands ([`PaperdollPublic::hands_change`]).
    paperdoll_change: Option<PaperdollPublic>,
    /// The change of its `lookingThroughLoadout`.
    loadout_change: Option<bool>,
    /// The change of its `playerConnected`: false when its client left, true when it came
    /// back in time.
    connected_change: Option<bool>,
    /// The change of its `isInStore`.
    store_change: Option<bool>,
    /// The change of the public parts of its own states: the children that changed.
    public_changes: Vec<BundleMember>,
    /// The change of its mount state as others see it.
    mount_change: Option<BundleMember>,
    /// The change of its name tag ([`name_tag_member`]).
    name_tag_change: Option<BundleMember>,
    /// The change of the title, the pronoun type or the chatting state it shows: only what
    /// changed.
    social_change: Option<MemberState>,
    /// The change of its look (a barber change).
    look_change: Option<PlayerAppearanceState>,
    /// The change of its faction or PvP flags as others see them.
    faction_change: Option<FactionStateChange>,
    /// The change of its block: the block, and its alias when that changed.
    block_change: Option<DamageReceiverState>,
    /// It started an action: the others see it now.
    action_changed: bool,
    /// Its state of this tick carries its action ([`REMOTE_ACTION_ECHO_STATES`]).
    sends_action: bool,
    /// Its posture changed: the others see it now.
    posture_changed: bool,
    /// Its state of this tick carries its posture ([`REMOTE_ACTION_ECHO_STATES`]).
    sends_posture: bool,
    /// Its movement flags changed: the others see it now.
    flags_changed: bool,
    /// Its state of this tick carries its movement flags ([`REMOTE_ACTION_ECHO_STATES`]).
    sends_flags: bool,
    /// Its stamina segments changed: the others see it now.
    stamina_changed: bool,
    /// Its state of this tick carries its stamina segments ([`REMOTE_ACTION_ECHO_STATES`]).
    sends_stamina: bool,
    /// Its state of this tick carries the weapon accuracy of its movement
    /// ([`REMOTE_ACTION_ECHO_STATES`]).
    sends_accuracy: bool,
    /// The state children that go only when they change that its state of this tick carries
    /// ([`ExtrasEcho`]).
    extras_sent: PlayerExtras,
    /// One of them changed: the others see it now.
    extras_changed: bool,
    /// Its remote status effects changed: the others see them now.
    remote_effects_changed: bool,
    /// Its state of this tick carries its remote status effects ([`REMOTE_ACTION_ECHO_STATES`]).
    sends_remote_effects: bool,
    /// The version of its remote status effects map.
    remote_effects_version: u64,
    /// Its territory buffs changed: the others get them whole.
    territory_effects_changed: bool,
    /// The version of its territory buffs list.
    territory_effects_version: u64,
    /// Its own state echoes a change of its upper slots: the others see it now.
    upper_due: bool,
    /// Where its state of this tick puts it: an offset from its anchor, or a new anchor.
    place: Option<StepPlace>,
    /// Its anchor after this tick.
    anchor: Option<Anchor>,
    /// The server time of its last new life (ms since 2000-01-01): its card's life block.
    life_ms: u64,
    /// The `healthChangeFlags` of its last health change: its card's.
    health_flags: u8,
    /// It got a new anchor while the viewers had an older one: every viewer gets it now, so no
    /// viewer places its later offsets from the old one.
    anchor_moved: bool,
}

impl Replica {
    /// The player of `source` at `position` at server time `server_ms`, with what changed since
    /// `seen` (none for a player first seen), and what the viewers saw then.
    pub(super) fn new(
        source: ReplicaSource,
        position: Position,
        seen: Option<&ReplicaMemory>,
        server_ms: u64,
    ) -> (Self, ReplicaMemory) {
        // Its teleport number, stance accuracy, grit breaks and quantization go from their
        // change on; the card carries them as they are.
        let (extras_echo, extras_sent) = seen.map_or(
            (ExtrasEcho::after_card(source.extras), PlayerExtras::NONE),
            |seen| seen.extras.send(source.extras),
        );
        let half_range = extras_echo.had.quantization.unwrap_or(NORMAL_QUANTIZATION);
        // The client reads an offset with the half range of its state: a new one needs a new
        // anchor.
        let seen_anchor = seen
            .and_then(|seen| seen.anchor)
            .filter(|anchor| anchor.half_range == half_range);
        let raw_place = InputPosition::from_metres(position.x, position.y, position.z)
            .map(|at| StepPlace::of(seen_anchor, at));
        let anchor = match raw_place {
            Some(StepPlace::Anchor(pos10)) => Some(Anchor { pos10, half_range }),
            _ => seen_anchor,
        };
        let anchor_moved = seen.is_some() && matches!(raw_place, Some(StepPlace::Anchor(_)));
        let (place, anchor_echoes) = match raw_place {
            Some(StepPlace::Anchor(at)) => (
                Some(StepPlace::Anchor(at)),
                if seen.is_some() {
                    REMOTE_ANCHOR_ECHO_STATES
                } else {
                    0
                },
            ),
            Some(StepPlace::Offset(offset)) => {
                let left = seen.map_or(0, |seen| seen.anchor_echoes);
                if left > 0
                    && let Some(anchor) = anchor
                {
                    (
                        Some(StepPlace::AnchorAgain {
                            anchor: anchor.pos10,
                            offset,
                        }),
                        left.saturating_sub(1),
                    )
                } else {
                    (Some(StepPlace::Offset(offset)), 0)
                }
            }
            other => (other, 0),
        };
        let clock = OwnClock::at(source.spawned_ms, server_ms, source.number);
        let health = source.health;
        let action = source
            .action
            .map(|action| (action.started, action.sequence));
        let action_changed = seen.is_some_and(|seen| seen.action != action);
        // Its slayer state goes in the first states after it starts, then no more: a state that
        // carries it again starts its animation over (live 2026-11-09: sent in every state, the
        // other players' legs jerked and their attacks did not show).
        let action_echoes_left = match seen {
            Some(seen) if !action_changed => seen.action_echoes,
            _ => REMOTE_ACTION_ECHO_STATES,
        };
        // Its posture and its movement flags go from their change on, as its slayer state; the
        // card carries them.
        let (posture_changed, posture_echoes_left) = echoes_from(
            seen.map(|seen| (seen.posture, seen.posture_echoes)),
            source.posture,
        );
        let (flags_changed, flags_echoes_left) = echoes_from(
            seen.map(|seen| (seen.flags, seen.flags_echoes)),
            source.flags,
        );
        // Its stamina goes from its change on too (Observed, `retail-2026-11-19-towns-duels`:
        // other players' child 44 in 4,379 changes, 3,846 up and 533 down, and 12,507 states
        // that sent the same value again; 443 of the 444 dodge starts carried it). Ours sent
        // none.
        let (stamina_changed, stamina_echoes_left) = echoes_from(
            seen.map(|seen| (seen.stamina, seen.stamina_echoes)),
            source.stamina_segments,
        );
        // The weapon accuracy of its movement goes with the change of its movement and the
        // next states, as its slayer state (Observed, `retail-2026-11-19-towns-duels`: child 37
        // in 1.5 % of the other players' states; ours sent none).
        let (_, accuracy_echoes_left) = echoes_from(
            seen.map(|seen| (seen.accuracy, seen.accuracy_echoes)),
            source.movement_accuracy,
        );
        let extras_changed = seen.is_some_and(|seen| seen.extras.had != extras_echo.had);
        let remote_effects_changed =
            seen.is_some_and(|seen| seen.remote_effects != source.remote_effects);
        let remote_effects_version = match seen {
            Some(seen) if remote_effects_changed => seen.remote_effects_version.saturating_add(1),
            Some(seen) => seen.remote_effects_version,
            None => 1,
        };
        let remote_effects_echoes_left = match seen {
            Some(_) if remote_effects_changed => REMOTE_ACTION_ECHO_STATES,
            Some(seen) => seen.remote_effects_echoes,
            None => 0,
        };
        let territory_effects_changed =
            seen.is_some_and(|seen| seen.territory_effects != source.territory_effects);
        let territory_effects_version = match seen {
            Some(seen) if territory_effects_changed => {
                seen.territory_effects_version.saturating_add(1)
            }
            Some(seen) => seen.territory_effects_version,
            None => 1,
        };
        let upper_due = seen.is_some() && source.upper.is_some();
        let gear = source.gear();
        let paperdoll_change = seen.and_then(|seen| {
            // A mount-up or a dismount changes the active map ([`riding_active_map`]).
            let riding_changed = (seen.mount.mount_id != 0) != source.riding();
            if seen.gear_version == source.gear_version {
                let mut change = PaperdollPublic::hands_change(seen.hands, source.hands);
                if riding_changed || change.active.is_some() {
                    change.active = Some(riding_active_map(source.hands, source.riding()));
                }
                if seen.loadout_swaps != source.loadout_swaps {
                    change.loadout_swaps = Some(source.loadout_swaps);
                }
                Some(change).filter(|change| *change != PaperdollPublic::default())
            } else {
                gear.paperdoll.public.clone()
            }
        });
        // Retail sends other players each level up as the level alone (`01 01 <level>`: 333
        // changes of other players over all retail ledgers, 2026-12-20).
        let level_change = seen
            .filter(|seen| seen.level != source.level)
            .map(|_| source.level);
        let loadout_change = seen
            .filter(|seen| seen.looking_through_loadout != source.looking_through_loadout)
            .map(|_| source.looking_through_loadout);
        let connected_change = seen
            .filter(|seen| seen.presence.disconnected != source.presence.disconnected)
            .map(|_| !source.presence.disconnected);
        let store_change = seen
            .filter(|seen| seen.presence.in_store != source.presence.in_store)
            .and(source.presence.in_store);
        let public_changes = seen
            .map(|seen| source.public.changes_from(&seen.public))
            .unwrap_or_default();
        let mount_change = seen.and_then(|seen| remote_member(Some(seen.mount), source.mount));
        let name_tag_change = seen
            .filter(|seen| seen.name_tag != source.name_tag)
            .and(source.name_tag)
            .map(name_tag_member);
        let social_change = seen.and_then(|seen| source.social.change_from(seen.social));
        let look_flag = seen.map_or(LOOK_UNCHANGED, |seen| seen.look_flag);
        let look_change = seen
            .filter(|seen| seen.look != source.look)
            .and_then(|seen| seen.look.zip(source.look))
            .map(|(before, after)| {
                PlayerAppearanceState::change(&before, &after, next_change_flag(look_flag))
            });
        let faction_change = seen.and_then(|seen| source.faction.change_from(&seen.faction));
        let (health_change, block_change, life_ms, at_door) = match seen {
            None => (None, None, source.spawned_ms, source.downed),
            Some(seen) => {
                let (life, at_door) = life_change(
                    LifeSeen {
                        health: seen.health,
                        at_door: seen.at_door,
                        life_ms: seen.life_ms,
                    },
                    LifeNow {
                        health,
                        downed: source.downed,
                        deaths_door_ms: source.deaths_door_ms,
                    },
                    server_ms,
                );
                let life_ms = if health > 0 && seen.health == 0 {
                    server_ms
                } else {
                    seen.life_ms
                };
                let max = (seen.max_health != source.max_health).then_some(source.max_health);
                let change = (seen.health != health || max.is_some() || life.is_some()).then_some(
                    HealthChange {
                        health,
                        first_damage: seen.health == source.max_health,
                        life,
                        max,
                        incapacitated: None,
                    },
                );
                (
                    change,
                    source.block.change_from(seen.block),
                    life_ms,
                    at_door,
                )
            }
        };
        let (shields_echo, shields_change) = seen
            .map_or((ShieldsEcho::after_card(source.shields), None), |seen| {
                seen.shields.send(source.shields, REMOTE_ACTION_ECHO_STATES)
            });
        // Our changes carry flags 3 on a first damage and on a death or a new life
        // ([`HealthChange::vitals`]); the flags stay until the next change with flags.
        let health_flags = match &health_change {
            Some(change) if change.first_damage || change.life.is_some() => {
                nw_messages::FIRST_DAMAGE_FLAGS
            }
            _ => seen.map_or(nw_messages::NO_HEALTH_CHANGE_FLAGS, |seen| {
                seen.health_flags
            }),
        };
        let memory = ReplicaMemory {
            level: source.level,
            health,
            max_health: source.max_health,
            block: source.block,
            gear_version: source.gear_version,
            hands: source.hands,
            loadout_swaps: source.loadout_swaps,
            looking_through_loadout: source.looking_through_loadout,
            presence: source.presence,
            public: source.public.clone(),
            mount: source.mount,
            name_tag: source.name_tag,
            social: source.social,
            faction: source.faction,
            look: source.look,
            look_flag: look_change
                .and_then(|change| change.change_flag)
                .unwrap_or(look_flag),
            action,
            // The card carries the spawn's state: the echoes start with the next state.
            action_echoes: if seen.is_some() {
                action_echoes_left.saturating_sub(1)
            } else {
                action_echoes_left
            },
            posture: source.posture,
            posture_echoes: posture_echoes_left.saturating_sub(1),
            flags: source.flags,
            flags_echoes: flags_echoes_left.saturating_sub(1),
            stamina: source.stamina_segments,
            stamina_echoes: stamina_echoes_left.saturating_sub(1),
            accuracy: source.movement_accuracy,
            accuracy_echoes: accuracy_echoes_left.saturating_sub(1),
            extras: extras_echo,
            shields: shields_echo,
            at_door,
            remote_effects: source.remote_effects.clone(),
            remote_effects_version,
            remote_effects_echoes: remote_effects_echoes_left.saturating_sub(1),
            territory_effects: source.territory_effects.clone(),
            territory_effects_version,
            life_ms,
            health_flags,
            anchor,
            anchor_echoes,
        };
        let replica = Self {
            gear,
            stamp: clock.stamp(),
            source,
            health_change,
            shields_change,
            level_change,
            paperdoll_change,
            loadout_change,
            connected_change,
            store_change,
            public_changes,
            mount_change,
            name_tag_change,
            social_change,
            look_change,
            faction_change,
            block_change,
            action_changed,
            sends_action: action_echoes_left > 0,
            posture_changed,
            sends_posture: posture_echoes_left > 0,
            flags_changed,
            sends_flags: flags_echoes_left > 0,
            stamina_changed,
            sends_stamina: stamina_echoes_left > 0,
            sends_accuracy: accuracy_echoes_left > 0,
            extras_sent,
            extras_changed,
            remote_effects_changed,
            sends_remote_effects: remote_effects_echoes_left > 0,
            remote_effects_version,
            territory_effects_changed,
            territory_effects_version,
            upper_due,
            place,
            anchor,
            anchor_moved,
            life_ms,
            health_flags,
        };
        (replica, memory)
    }

    /// Whether it changed this tick: it goes to every viewer now, whatever its priority.
    pub(super) const fn changed(&self) -> bool {
        self.health_change.is_some()
            || self.shields_change.is_some()
            || self.level_change.is_some()
            || self.paperdoll_change.is_some()
            || self.loadout_change.is_some()
            || self.connected_change.is_some()
            || self.store_change.is_some()
            || !self.public_changes.is_empty()
            || self.mount_change.is_some()
            || self.name_tag_change.is_some()
            || self.social_change.is_some()
            || self.look_change.is_some()
            || self.faction_change.is_some()
            || self.block_change.is_some()
            || self.action_changed
            || self.posture_changed
            || self.flags_changed
            || self.stamina_changed
            || self.extras_changed
            || self.remote_effects_changed
            || self.territory_effects_changed
            || self.anchor_moved
            || self.upper_due
    }

    /// Whether it is in combat: it goes first.
    pub(super) const fn in_combat(&self) -> bool {
        self.source.in_combat
    }

    /// Whether it fights the player `viewer` (of replica `viewer_replica`): one targets the
    /// other, or both are in combat. The viewer then never loses sight of it in a crowd.
    pub(super) fn fights(&self, number: u64, viewer: u64, viewer_replica: &Self) -> bool {
        self.source.target == Some(viewer)
            || viewer_replica.source.target == Some(number)
            || (self.source.in_combat && viewer_replica.source.in_combat)
    }

    /// Its group in slot `interest` for a viewer, at `position`: with its card when `carded`
    /// (its look, the items that show and its health, then its full first state on its clock),
    /// else its state of this tick and its changes. `None` for a position that is not finite.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when a state cannot be encoded.
    pub(super) fn group(
        &self,
        interest: u16,
        entity: u64,
        position: Position,
        carded: bool,
        home_world: [u8; RAW_ID_LEN],
        sight: &mut ViewerSight,
    ) -> Result<Option<BundleGroup>, MessageError> {
        let Some(pos) = InputPosition::from_metres(position.x, position.y, position.z) else {
            return Ok(None);
        };
        let source = &self.source;
        if carded {
            let life = match (source.health, source.downed) {
                (0, true) => VitalsData::player_at_deaths_door(self.life_ms),
                (0, false) => VitalsData::player_dead(self.life_ms),
                _ => VitalsData::player_alive(self.life_ms),
            };
            let states = PlayerStates {
                character_id: source.character,
                identity: Some(PlayerIdentity {
                    name: source.name.as_str(),
                    home_world,
                    steam_id: source.steam_id,
                    life,
                    social: source.social,
                }),
                look: source.look,
                health: Some((source.health, source.max_health)),
                gear: Some(&self.gear),
                achievements: None,
                objectives: None,
                // Retail sends other players the level alone (general-other-01: `01 01 <level>`
                // on every first card of another player).
                progression: Some(level_only(source.level)),
                categorical_progression: None,
                progression_points: None,
                currency: None,
                health_change: None,
                cooldowns: None,
                entitlements: None,
                stamina: None,
                combat_status: None,
                mana: None,
            };
            let Some(mut group) = entity_group(
                interest,
                entity,
                EntityKind::REMOTE_PLAYER,
                position,
                true,
                Some(states),
            ) else {
                return Ok(None);
            };
            for member in &mut group.members {
                match &mut member.state {
                    MemberState::Vitals(vitals) => {
                        *vitals = vitals
                            .clone()
                            .with_health_change_flags(self.health_flags)
                            .with_shields(source.shields);
                    }
                    // Retail cards of other players always hold the title and the pronoun type
                    // (`01 03 00000000 00` on 2,448 cards of players with neither).
                    MemberState::Social(_) => member.state = source.social.state(),
                    _ => {}
                }
            }
            // Retail sends `lookingThroughLoadout` on the cards of a player that opened its
            // inventory, false too (general-other-01: slot 2 child 4 `00`; 28,340 of 42,636
            // retail cards of other players held it).
            if source.looking_through_loadout || source.loadout_looked {
                put_looking_through_loadout(&mut group.members, source.looking_through_loadout);
            }
            // A new viewer of a player whose client left gets it as not connected (459 retail
            // cards), and the store flag once set (Observed, 627 retail cards).
            if source.presence.disconnected {
                put_player_connected(&mut group.members, false);
            }
            if let Some(in_store) = source.presence.in_store {
                put_is_in_store(&mut group.members, in_store);
            }
            put_member(&mut group.members, source.faction.card().member()?);
            // The card holds the block as it is now (retail: 4,296 cards of players that had
            // blocked carry 0x37, 230 carry 0x34).
            put_member(
                &mut group.members,
                BundleMember {
                    component: DAMAGE_RECEIVER_COMPONENT,
                    state: MemberState::DamageReceiver(source.block.state()),
                },
            );
            for member in source.public.card_members() {
                put_member(&mut group.members, member);
            }
            // Retail cards hold the remote map always, empty too (41,912 of 42,144), and the
            // territory buffs of a player in a claimed territory (35,098).
            put_member(
                &mut group.members,
                BundleMember {
                    component: STATUS_EFFECTS_COMPONENT,
                    state: MemberState::StatusEffects(StatusEffectsState {
                        territory: source
                            .territory_effects
                            .clone()
                            .map(|buffs| KeyedList::full(self.territory_effects_version, buffs)),
                        remote: Some(EffectMap::full(
                            self.remote_effects_version,
                            source.remote_effects.clone(),
                        )),
                        ..StatusEffectsState::default()
                    }),
                },
            );
            if let Some(mount) = remote_member(None, source.mount) {
                put_member(&mut group.members, mount);
            }
            if let Some(hide_level) = source.name_tag {
                put_member(&mut group.members, name_tag_member(hide_level));
            }
            if let Some(alc) = group.members.last_mut() {
                let place = CardPlace {
                    anchor: self.anchor,
                    at: pos,
                };
                let turn = FirstTurn::facing(source.facing);
                // The card carries its stamina (retail: 61 of the other players' first full
                // states in `retail-2026-11-19-towns-duels` carried child 44).
                alc.state = MemberState::Alc(
                    AlcState::remote_spawn(
                        place,
                        self.stamp,
                        (source.movement, source.posture),
                        FirstTurn {
                            look: source.view.unwrap_or(turn.look),
                            ..turn
                        },
                        source.flags,
                    )?
                    .with_stamina_segments(source.stamina_segments)
                    .with_movement_accuracy(source.movement_accuracy)
                    .with_card_extras(source.extras),
                );
            }
            // The first state carries the own spawn's sequence time and the whole clock: the
            // viewer's client has them from there.
            *sight = ViewerSight {
                sequence: RemoteSequenceClock::after_spawn(),
                upper: RemoteUpperClocks::after_spawn(),
                stamp: KnownStamp::default().after(self.stamp),
            };
            return Ok(Some(group));
        }
        let slayer = self.sent_action();
        let posture = self.sent_posture();
        let flags = self.sent_flags();
        if slayer.is_some() || self.upper_due || posture.is_some() || flags.is_some() {
            tracing::debug!(
                player = entity,
                interest,
                ?slayer,
                upper = ?source.upper.filter(|_| self.upper_due),
                ?posture,
                ?flags,
                "remote slayer state to a viewer"
            );
        }
        let mut members = vec![self.step_member(sight)?];
        let vitals = match (
            self.health_change.map(|change| change.vitals()),
            self.shields_change.clone(),
        ) {
            (Some(mut health), Some(shields)) => {
                health.merge(shields);
                Some(health)
            }
            (health, shields) => health.or(shields),
        };
        if let Some(vitals) = vitals {
            members.push(BundleMember {
                component: VITALS_COMPONENT,
                state: MemberState::Vitals(vitals),
            });
        }
        if let Some(level) = self.level_change {
            members.push(BundleMember {
                component: PROGRESSION_COMPONENT,
                state: MemberState::Progression(level_only(level)),
            });
        }
        if let Some(public) = &self.paperdoll_change {
            members.push(BundleMember {
                component: PAPERDOLL_COMPONENT,
                state: MemberState::Paperdoll(Box::new(PaperdollState {
                    owner: None,
                    public: Some(public.clone()),
                })),
            });
        }
        if let Some(looking) = self.loadout_change {
            put_looking_through_loadout(&mut members, looking);
        }
        if let Some(connected) = self.connected_change {
            put_player_connected(&mut members, connected);
        }
        if let Some(in_store) = self.store_change {
            put_is_in_store(&mut members, in_store);
        }
        members.extend(self.public_changes.iter().cloned());
        members.extend(self.mount_change.clone());
        members.extend(self.name_tag_change.clone());
        if let Some(social) = self.social_change.clone() {
            members.push(BundleMember {
                component: SOCIAL_COMPONENT,
                state: social,
            });
        }
        if let Some(change) = self.look_change {
            members.push(BundleMember {
                component: PLAYER_APPEARANCE_COMPONENT,
                state: MemberState::Appearance(change),
            });
        }
        if let Some(faction) = self.faction_change {
            members.push(faction.member()?);
        }
        if let Some(block) = self.block_change {
            members.push(BundleMember {
                component: DAMAGE_RECEIVER_COMPONENT,
                state: MemberState::DamageReceiver(block),
            });
        }
        // Out of every claimed territory the list goes empty, so no old buff stays shown.
        let territory_change = self
            .territory_effects_changed
            .then(|| source.territory_effects.clone().unwrap_or_default());
        if self.sends_remote_effects || territory_change.is_some() {
            members.push(BundleMember {
                component: STATUS_EFFECTS_COMPONENT,
                state: MemberState::StatusEffects(StatusEffectsState {
                    territory: territory_change
                        .map(|buffs| KeyedList::full(self.territory_effects_version, buffs)),
                    remote: self.sends_remote_effects.then(|| {
                        EffectMap::full(self.remote_effects_version, source.remote_effects.clone())
                    }),
                    ..StatusEffectsState::default()
                }),
            });
        }
        Ok(Some(BundleGroup {
            interest: u64::from(interest),
            members,
        }))
    }

    /// The copy of its state of this tick for a viewer whose client has `sight` of it, in slot
    /// `interest`: the ALC state alone. The changes of the tick (health, gear, mount and the
    /// rest) went with the tick once; the copy's clock parts follow the viewer's sight, as each
    /// state's do (an outside capture read: the copy is the same but for its absolute resync
    /// parts).
    pub(super) fn copy_group(
        &self,
        interest: u16,
        sight: &mut ViewerSight,
    ) -> Result<BundleGroup, MessageError> {
        Ok(BundleGroup {
            interest: u64::from(interest),
            members: vec![self.step_member(sight)?],
        })
    }

    /// Its slayer state, when its states of this tick carry it ([`REMOTE_ACTION_ECHO_STATES`]).
    fn sent_action(&self) -> Option<SlayerState> {
        self.source.action.filter(|_| self.sends_action)
    }

    /// Its posture, when its states of this tick carry it ([`REMOTE_ACTION_ECHO_STATES`]).
    fn sent_posture(&self) -> Option<AlcPosture> {
        Some(self.source.posture).filter(|_| self.sends_posture)
    }

    /// Its movement flags, when its states of this tick carry them
    /// ([`REMOTE_ACTION_ECHO_STATES`]).
    fn sent_flags(&self) -> Option<RemoteMoveFlags> {
        Some(self.source.flags).filter(|_| self.sends_flags)
    }

    /// Its stamina segments, when its states of this tick carry them
    /// ([`REMOTE_ACTION_ECHO_STATES`]).
    fn sent_stamina(&self) -> Option<u8> {
        Some(self.source.stamina_segments).filter(|_| self.sends_stamina)
    }

    /// The weapon accuracy of its movement, when its states of this tick carry it
    /// ([`REMOTE_ACTION_ECHO_STATES`]).
    fn sent_accuracy(&self) -> Option<f32> {
        Some(self.source.movement_accuracy).filter(|_| self.sends_accuracy)
    }

    /// Its ALC state for a viewer whose client has `sight` of it, which then has its clock.
    fn step_member(&self, sight: &mut ViewerSight) -> Result<BundleMember, MessageError> {
        let source = &self.source;
        let member = BundleMember {
            component: PLAYER_ALC_COMPONENT,
            state: MemberState::Alc(AlcState::remote_step(&RemoteStep {
                stamp: self.stamp,
                known: sight.stamp,
                position: self.place,
                facing: source.facing,
                look: source.view,
                slayer: self.sent_action(),
                sequence_time: source.sequence.map(|seconds| sight.sequence.time(seconds)),
                upper: source.upper,
                upper_times: sight.upper.times(source.upper_sequence),
                posture: self.sent_posture(),
                flags: self.sent_flags(),
                stamina_segments: self.sent_stamina(),
                movement_accuracy: self.sent_accuracy(),
                extras: self.extras_sent,
            })?),
        };
        sight.stamp = sight.stamp.after(self.stamp);
        Ok(member)
    }
}

/// Whether a value the viewers last had as `seen` (with the states left that carry it) changed to
/// `now`, and how many states carry it from this tick on: [`REMOTE_ACTION_ECHO_STATES`] from a
/// change, none for a player first seen (its card carries the value).
fn echoes_from<T: PartialEq>(seen: Option<(T, u8)>, now: T) -> (bool, u8) {
    match seen {
        Some((before, _)) if before != now => (true, REMOTE_ACTION_ECHO_STATES),
        Some((_, left)) => (false, left),
        None => (false, 0),
    }
}

/// The [`PlayerExtras`] of a player with teleport number `teleport_id`, stance accuracy
/// `stance_accuracy`, `grit_breaks` grit breaks and its bag over its load (`encumbered`): every
/// one of them, its slayer layers carried.
pub(super) const fn player_extras(
    teleport_id: u8,
    stance_accuracy: f32,
    grit_breaks: u8,
    encumbered: bool,
) -> PlayerExtras {
    PlayerExtras {
        teleport_id: Some(teleport_id),
        stance_accuracy: Some(stance_accuracy),
        grit_breaks: Some(grit_breaks),
        slayer_layers: Some(CARRIED_SLAYER_LAYERS),
        quantization: Some(if encumbered {
            ENCUMBERED_QUANTIZATION
        } else {
            NORMAL_QUANTIZATION
        }),
    }
}

/// The [`PlayerExtras`] a client last got of a player, and how many more states send each again:
/// each that changes goes in the state of the change and the next ones
/// ([`REMOTE_ACTION_ECHO_STATES`] in all; Observed, 1,267 retail ledgers: a new value of 31, 36,
/// 45, 47 or 53 in a run of states 16 to 50 ms apart, median 2 to 4 states). One that a value
/// leaves out (`None`) is not sent.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct ExtrasEcho {
    had: PlayerExtras,
    echoes: [u8; EXTRAS],
}

/// The children of a [`PlayerExtras`].
const EXTRAS: usize = 5;

impl ExtrasEcho {
    /// What a client has after a first state that carried `had`.
    pub(super) const fn after_card(had: PlayerExtras) -> Self {
        Self {
            had,
            echoes: [0; EXTRAS],
        }
    }

    /// What a state with the values `now` sends, and what the client then has.
    pub(super) fn send(self, now: PlayerExtras) -> (Self, PlayerExtras) {
        let [teleport, stance, grit, layers, quantization] = self.echoes;
        const STATES: u8 = REMOTE_ACTION_ECHO_STATES;
        let (teleport_id, teleport) = echo(self.had.teleport_id, now.teleport_id, teleport, STATES);
        let (stance_accuracy, stance) = echo(
            self.had.stance_accuracy,
            now.stance_accuracy,
            stance,
            STATES,
        );
        let (grit_breaks, grit) = echo(self.had.grit_breaks, now.grit_breaks, grit, STATES);
        let (slayer_layers, layers) =
            echo(self.had.slayer_layers, now.slayer_layers, layers, STATES);
        let (sent_quantization, quantization) = echo(
            self.had.quantization,
            now.quantization,
            quantization,
            STATES,
        );
        let sent = PlayerExtras {
            teleport_id,
            stance_accuracy,
            grit_breaks,
            slayer_layers,
            quantization: sent_quantization,
        };
        let had = PlayerExtras {
            teleport_id: now.teleport_id.or(self.had.teleport_id),
            stance_accuracy: now.stance_accuracy.or(self.had.stance_accuracy),
            grit_breaks: now.grit_breaks.or(self.had.grit_breaks),
            slayer_layers: now.slayer_layers.or(self.had.slayer_layers),
            quantization: now.quantization.or(self.had.quantization),
        };
        (
            Self {
                had,
                echoes: [teleport, stance, grit, layers, quantization],
            },
            sent,
        )
    }
}

/// What a client was told of a player's life ([`life_change`]).
#[derive(Debug, Clone, Copy)]
pub(super) struct LifeSeen {
    /// The health it got.
    pub(super) health: u32,
    /// It got the death's door head.
    pub(super) at_door: bool,
    /// The server time of the life it got (ms since 2000-01-01).
    pub(super) life_ms: u64,
}

/// A player's life now ([`life_change`]).
#[derive(Debug, Clone, Copy)]
pub(super) struct LifeNow {
    pub(super) health: u32,
    /// At death's door ([`super::attack::Vitals::downed`]).
    pub(super) downed: bool,
    /// How long its last death's door lasted, ms.
    pub(super) deaths_door_ms: u64,
}

/// The `vitalsData` of the change from what a client was told, `seen`, to the life `now` at
/// `server_ms`, and whether the client then sees the player at death's door. Death's door goes
/// first with its own head, then its end with the dead head and the time spent in it, or a new
/// life (status effects note 2026-10-31). The own client and the players that see it get the
/// same (retail `The_Depths` 815,708 ms: another player's death's door head with its
/// invulnerability, then its dead block).
pub(super) const fn life_change(
    seen: LifeSeen,
    now: LifeNow,
    server_ms: u64,
) -> (Option<VitalsData>, bool) {
    match (seen.health, now.health) {
        (sent, 0) if sent > 0 => (
            Some(if now.downed {
                VitalsData::player_at_deaths_door(seen.life_ms)
            } else {
                VitalsData::player_dead(seen.life_ms)
            }),
            now.downed,
        ),
        (0, 0) if seen.at_door && !now.downed => (
            Some(VitalsData::player_dead_after_door(
                seen.life_ms,
                now.deaths_door_ms,
            )),
            false,
        ),
        (0, health) if health > 0 => (Some(VitalsData::player_alive(server_ms)), false),
        _ => (None, seen.at_door),
    }
}

/// The invulnerability counts a client has of a player ([`Shields`]): each count that changes
/// goes in the state of the change and the next ones, `states` in all (Observed, the 1,267
/// retail ledgers: a count change of the own player in 4 states in 36,314 of 63,946 changes;
/// another player's in 1 to 4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ShieldsEcho {
    had: Shields,
    echoes: [u8; 2],
}

impl ShieldsEcho {
    /// What a client has after a first state that carried `had`.
    pub(super) const fn after_card(had: Shields) -> Self {
        Self {
            had,
            echoes: [0; 2],
        }
    }

    /// What a state with the counts `now` sends ([`VitalsState::shields_change`]), each in
    /// `states` states from its change, and what the client then has.
    pub(super) fn send(self, now: Shields, states: u8) -> (Self, Option<VitalsState>) {
        let [sources_left, shown_left] = self.echoes;
        let (sources, sources_left) = echo(
            Some(self.had.sources),
            Some(now.sources),
            sources_left,
            states,
        );
        let (shown, shown_left) = echo(Some(self.had.shown), Some(now.shown), shown_left, states);
        (
            Self {
                had: now,
                echoes: [sources_left, shown_left],
            },
            VitalsState::shields_change(sources, shown),
        )
    }
}

/// One child of an echo ([`ExtrasEcho`], [`ShieldsEcho`]): the value `now` when it differs from
/// `had` (the first of its `states`) or while `echoes` more states carry it, and the echoes left
/// after this state.
fn echo<T: PartialEq + Copy>(
    had: Option<T>,
    now: Option<T>,
    echoes: u8,
    states: u8,
) -> (Option<T>, u8) {
    match now {
        Some(value) if had != now => (Some(value), states.saturating_sub(1)),
        Some(value) if echoes > 0 => (Some(value), echoes - 1),
        _ => (None, echoes),
    }
}

/// How long a viewer may wait for a remote player `distance_m` away (in ticks): every tick near
/// or in combat, then less often with distance.
const fn period_ticks(distance_m: f32, in_combat: bool) -> u64 {
    if in_combat || distance_m <= NEAR_M {
        1
    } else if distance_m <= MID_M {
        MID_PERIOD_TICKS
    } else {
        FAR_PERIOD_TICKS
    }
}

/// One remote player a viewer may get this tick.
#[derive(Debug, Clone, Copy)]
pub(super) struct RemoteCandidate<'a> {
    pub(super) number: u64,
    pub(super) distance_m: f32,
    pub(super) replica: &'a Replica,
    /// The viewer has no slot for it yet: its card goes now.
    pub(super) new: bool,
}

/// Which remote players one viewer gets this tick.
#[derive(Debug, Default)]
pub(super) struct RemotePlan {
    /// The bundle step each remote player was last sent in, by entity number.
    last_sent: HashMap<u64, u64>,
    /// What this viewer's client has of each remote player's clocks.
    sights: HashMap<u64, ViewerSight>,
    /// The remote players whose state of the last tick it got: the half tick sends each again
    /// ([`Self::take_copies`]).
    copies: Vec<u64>,
}

/// What one viewer's client has of one remote player's clocks: its sequence time and its state
/// clock ([`KnownStamp`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct ViewerSight {
    pub(super) sequence: RemoteSequenceClock,
    /// Its sequence times of the slots past the first.
    pub(super) upper: RemoteUpperClocks,
    pub(super) stamp: KnownStamp,
}

impl RemotePlan {
    /// The remote players of `candidates` that the viewer gets in its bundle step `step`: every
    /// new one and every change, then the ones whose wait came, those in combat first, then the
    /// longest waiting, then the nearest, at most [`REMOTE_GROUPS_PER_TICK`].
    /// Players no longer seen are forgotten.
    pub(super) fn pick(&mut self, step: u64, candidates: &[RemoteCandidate<'_>]) -> Vec<u64> {
        let seen = |number: &u64| {
            candidates
                .iter()
                .any(|candidate| candidate.number == *number)
        };
        self.last_sent.retain(|number, _| seen(number));
        self.sights.retain(|number, _| seen(number));
        self.copies.clear();
        let mut picked: Vec<u64> = Vec::new();
        let mut waiting: Vec<(bool, u64, f32, u64)> = Vec::new();
        for candidate in candidates {
            let replica = candidate.replica;
            if candidate.new || replica.changed() {
                picked.push(candidate.number);
                continue;
            }
            let age = self
                .last_sent
                .get(&candidate.number)
                .map_or(u64::MAX, |sent| step.saturating_sub(*sent));
            if age >= period_ticks(candidate.distance_m, replica.in_combat()) {
                waiting.push((
                    !replica.in_combat(),
                    u64::MAX - age,
                    candidate.distance_m,
                    candidate.number,
                ));
            }
        }
        waiting.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then(a.1.cmp(&b.1))
                .then(a.2.total_cmp(&b.2))
                .then(a.3.cmp(&b.3))
        });
        picked.extend(
            waiting
                .into_iter()
                .take(REMOTE_GROUPS_PER_TICK)
                .map(|(.., number)| number),
        );
        for number in &picked {
            self.last_sent.insert(*number, step);
        }
        picked
    }

    /// The viewer got the state of remote player `number` this tick (not its card): the half
    /// tick sends it again.
    pub(super) fn copy_at_half_tick(&mut self, number: u64) {
        self.copies.push(number);
    }

    /// The remote players whose state of the last tick the half tick sends again, once.
    pub(super) fn take_copies(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.copies)
    }

    /// What this viewer's client has of remote player `number`'s clocks.
    pub(super) fn sight(&mut self, number: u64) -> &mut ViewerSight {
        self.sights.entry(number).or_default()
    }
}

/// The game mode participant state that tells the viewers a player's team.
/// The progression state of another player: its level alone.
const fn level_only(level: u32) -> ProgressionState {
    ProgressionState {
        level: Some(level),
        experience: None,
        rested: None,
    }
}

/// The public states of a ghost from a sim next door; none when its sim sent ones that do not
/// read (a sim of another build).
fn public_of_ghost(ghost: &PlayerGhost) -> PublicStates {
    let bodies: Vec<(u64, u64, Vec<u8>)> = ghost
        .public_states
        .iter()
        .map(|state| (state.component, state.class, state.body.clone()))
        .collect();
    PublicStates::of_bodies(&bodies).unwrap_or_else(|error| {
        tracing::warn!(%error, "public states of a ghost do not read");
        PublicStates::default()
    })
}

#[cfg(test)]
pub(super) mod tests {
    use nw_messages::game_mode_participant::{
        GAME_MODE_PARTICIPANT_COMPONENT, GameModeParticipantState,
    };
    use nw_messages::player_components::{NAME_TAG_COMPONENT, NAME_TAG_GATHERING, NAME_TAG_IDLE};

    use super::*;

    const SPAWNED_MS: u64 = 1_000_000;
    /// The stamina segments of a full stamina of 100 (retail `44=14`).
    const FULL_STAMINA_SEGMENTS: u8 = 20;
    const MAX_HEALTH: u32 = 856;
    const HOME_WORLD: [u8; RAW_ID_LEN] = [3; RAW_ID_LEN];
    pub(in crate::world) const NAME: &str = "Remote";
    /// A zero-based level: level 21.
    const LEVEL: u32 = 20;
    /// A remote aim of the retail arena capture (2026-09-13): `19=2e 20=0dea 21=9606 48=28`.
    const AIM_STATE: u64 = 0x2e;
    const AIM_STARTED: u16 = 0x0dea;
    const AIM_SEQUENCE: u64 = 406;
    const AIM_MARKER: u64 = 0x28;
    const AT: Position = Position {
        x: 7300.0,
        y: 3090.0,
        z: 45.0,
    };

    pub(in crate::world) fn source() -> ReplicaSource {
        ReplicaSource {
            character: [7; RAW_ID_LEN],
            name: GhostName::of(NAME),
            level: LEVEL,
            sequence: None,
            upper_sequence: [None; UPPER_SLOTS],
            movement: SPAWN_MOVEMENT,
            look: None,
            health: MAX_HEALTH,
            max_health: MAX_HEALTH,
            view: Some(LookDir {
                yaw: 1.0,
                pitch: 0.25,
            }),
            facing: Some(1.0),
            number: Some(StateNumber {
                number: 0x28c5,
                since_ms: SPAWNED_MS + 10,
            }),
            action: None,
            upper: None,
            posture: AlcPosture::Stand,
            flags: RemoteMoveFlags::default(),
            stamina_segments: FULL_STAMINA_SEGMENTS,
            movement_accuracy: 0.0,
            extras: player_extras(SPAWN_TELEPORT, SPAWN_STANCE_ACCURACY, 0, false),
            shields: Shields::NONE,
            downed: false,
            deaths_door_ms: 0,
            block: PlayerBlock::default(),
            spawned_ms: SPAWNED_MS,
            gear_version: 3,
            items: vec![ShownItem {
                slot: nw_messages::paperdoll::slot::MAIN_HAND_OPTION_1,
                item_index: 42,
                look: ItemLook {
                    dye: [4, 0, 0, 0],
                    appearance: 7,
                    skin_dye: [0; 4],
                },
            }],
            hands: Hands::default(),
            loadout_swaps: 0,
            in_combat: false,
            target: None,
            looking_through_loadout: false,
            loadout_looked: false,
            steam_id: None,
            presence: GhostPresence::default(),
            public: PublicStates::default(),
            mount: GhostMount::default(),
            name_tag: None,
            social: ShownSocial::default(),
            faction: PublicFaction::default(),
            remote_effects: Vec::new(),
            territory: None,
            territory_effects: None,
        }
    }

    #[test]
    fn others_get_the_public_paperdoll_only() {
        let gear = source().gear();
        assert_eq!(
            gear.paperdoll.owner, None,
            "no durability, instance or ammo"
        );
        let public = gear.paperdoll.public.expect("public");
        assert_eq!(
            public
                .visible_slots
                .and_then(|slots| slots.full().map(|list| list.elements.clone())),
            Some(vec![nw_messages::paperdoll::slot::MAIN_HAND_OPTION_1])
        );
    }

    #[test]
    fn the_half_tick_copies_each_state_of_the_tick_once() {
        const NEAR: f32 = 5.0;
        let (replica, _) = Replica::new(source(), AT, None, SPAWNED_MS);
        let candidates: Vec<RemoteCandidate<'_>> = [1, 2]
            .into_iter()
            .map(|number| RemoteCandidate {
                number,
                distance_m: NEAR,
                replica: &replica,
                new: false,
            })
            .collect();
        let mut plan = RemotePlan::default();
        for number in plan.pick(1, &candidates) {
            plan.copy_at_half_tick(number);
        }
        assert_eq!(plan.take_copies(), [1, 2], "the states of the tick");
        assert!(plan.take_copies().is_empty(), "each goes again once");
        plan.copy_at_half_tick(1);
        plan.pick(2, &candidates);
        assert!(
            plan.take_copies().is_empty(),
            "a new tick forgets the copies of the one before"
        );
    }

    /// The source of a player whose own state echoes the retail aim.
    #[test]
    fn another_players_states_carry_its_sequence_time_on_the_viewers_clock() {
        /// Seconds into the sequence: one step past a new absolute part.
        const SECONDS: f32 = 1.5;
        let source = ReplicaSource {
            sequence: Some(SECONDS),
            ..source()
        };
        let (replica, _) = Replica::new(source, AT, None, SPAWNED_MS);
        let mut sight = ViewerSight::default();
        let mut expected = sight.sequence;
        let group = replica
            .group(9, 1, AT, false, HOME_WORLD, &mut sight)
            .expect("group")
            .expect("state");
        let MemberState::Alc(alc) = &group.members[0].state else {
            panic!("the ALC first");
        };
        let time = expected.time(SECONDS);
        let children = alc.slot0_children().expect("children");
        let child = |index: usize| {
            children
                .iter()
                .find(|(child, _)| *child == index)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(
            child(2),
            Some(vec![time.rel]),
            "slayerSeqTimeRel (retail 1,750 of 1,751)"
        );
        assert_eq!(
            child(3),
            time.abs.map(|abs| abs.to_be_bytes().to_vec()),
            "a new absolute part for a viewer whose client has none"
        );
        assert_eq!(sight.sequence, expected, "the viewer's clock took it");
    }

    #[test]
    fn another_players_states_carry_its_upper_slot_times_without_a_slot_change() {
        // Retail interest 36 at 20:57:10.226 UTC: `0=df 1=8b 2=ac 4=8b 6=9f`, no slot change.
        const SECOND_S: f32 = 0.2;
        const THIRD_S: f32 = 0.4;
        let source = ReplicaSource {
            upper_sequence: [Some(SECOND_S), Some(THIRD_S), None],
            ..source()
        };
        let (replica, _) = Replica::new(source, AT, None, SPAWNED_MS);
        let mut sight = ViewerSight {
            upper: RemoteUpperClocks::after_spawn(),
            ..ViewerSight::default()
        };
        let mut expected = sight.upper;
        let group = replica
            .group(9, 1, AT, false, HOME_WORLD, &mut sight)
            .expect("group")
            .expect("state");
        let MemberState::Alc(alc) = &group.members[0].state else {
            panic!("the ALC first");
        };
        let times = expected.times([Some(SECOND_S), Some(THIRD_S), None]).0;
        let children = alc.slot0_children().expect("children");
        let child = |index: usize| {
            children
                .iter()
                .find(|(child, _)| *child == index)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(child(4), times[0].map(|time| vec![time.rel]));
        assert_eq!(child(6), times[1].map(|time| vec![time.rel]));
        assert!(child(4).is_some() && child(16).is_none(), "the time alone");
        assert_eq!(child(8), None, "the fourth slot plays nothing");
        assert_eq!(sight.upper, expected, "the viewer's clocks took them");
    }

    fn aiming() -> ReplicaSource {
        ReplicaSource {
            upper: Some(RemoteUpper {
                slots: UpperSlots {
                    third: SlotChange {
                        state: Some(AIM_STATE),
                        started: Some(AIM_STARTED),
                        sequence: Some(AIM_SEQUENCE),
                    },
                    marker: Some(AIM_MARKER),
                    ..UpperSlots::default()
                },
                after_state: true,
            }),
            ..source()
        }
    }

    #[test]
    fn a_ghost_carries_the_whole_replica() {
        let jumping = ReplicaSource {
            flags: RemoteMoveFlags {
                grounded: false,
                ..RemoteMoveFlags::default()
            },
            ..source()
        };
        let typing = ReplicaSource {
            social: ShownSocial {
                chatting: TYPING,
                ..ShownSocial::default()
            },
            ..source()
        };
        // A freeform runner runs toward its camera: its body faces half a turn off its look.
        let running_back = ReplicaSource {
            facing: source().view.map(|view| view.yaw - std::f32::consts::PI),
            ..source()
        };
        for source in [source(), aiming(), jumping, typing, running_back] {
            let back = ReplicaSource::of_ghost(&source.ghost(KillerFacts::default()));
            assert_eq!(back, source);
        }
    }

    /// The chat message type of every retail 2507.
    const TYPING: u32 = 1;

    #[test]
    fn viewers_get_the_chatting_state_alone_when_it_changes() {
        let quiet = source();
        let (_, seen) = Replica::new(quiet.clone(), AT, None, SPAWNED_MS + 10);
        let typing = ReplicaSource {
            social: ShownSocial {
                chatting: TYPING,
                ..quiet.social
            },
            ..quiet.clone()
        };
        let (first, seen) = Replica::new(typing.clone(), AT, Some(&seen), SPAWNED_MS + 20);
        assert!(first.changed(), "every viewer gets the change now");
        assert_eq!(
            first.social_change,
            Some(nw_messages::chatting_state(TYPING))
        );
        let (still, seen) = Replica::new(typing, AT, Some(&seen), SPAWNED_MS + 30);
        assert_eq!(still.social_change, None);
        let (ended, _) = Replica::new(quiet, AT, Some(&seen), SPAWNED_MS + 40);
        assert_eq!(
            ended.social_change,
            Some(nw_messages::chatting_state(nw_messages::NOT_CHATTING))
        );
    }

    #[test]
    fn others_see_the_block_and_aim_slots_while_they_echo() {
        let (_, seen) = Replica::new(source(), AT, None, SPAWNED_MS + 10);
        let (aim, seen) = Replica::new(aiming(), AT, Some(&seen), SPAWNED_MS + 20);
        assert!(aim.changed(), "every viewer gets the aim now");
        let group = aim
            .group(5, 9, AT, false, HOME_WORLD, &mut ViewerSight::default())
            .expect("encodes")
            .expect("a group");
        let MemberState::Alc(state) = &group.members[0].state else {
            panic!("the state first: {group:?}");
        };
        let children = state.slot0_children().expect("walks");
        let child = |index: usize| {
            children
                .iter()
                .find(|(child, _)| *child == index)
                .map(|(_, bytes)| bytes.clone())
        };
        assert_eq!(child(19), Some(vec![0x2e]), "the third slot's state");
        assert_eq!(child(20), Some(AIM_STARTED.to_be_bytes().to_vec()));
        assert_eq!(
            child(21),
            Some(vec![0x96, 0x06]),
            "the retail sequence bytes"
        );
        assert_eq!(child(48), Some(vec![0x28]), "the marker");
        let (quiet, _) = Replica::new(source(), AT, Some(&seen), SPAWNED_MS + 30);
        assert!(!quiet.changed(), "the echo is over");
        let group = quiet
            .group(5, 9, AT, false, HOME_WORLD, &mut ViewerSight::default())
            .expect("encodes")
            .expect("a group");
        let MemberState::Alc(state) = &group.members[0].state else {
            panic!("the state first: {group:?}");
        };
        assert!(
            state
                .slot0_children()
                .expect("walks")
                .iter()
                .all(|(child, _)| !(16..=24).contains(child) && *child != 48),
            "no upper slot after the echo"
        );
    }

    #[test]
    fn viewers_get_a_barber_change_with_its_own_flag() {
        let look = PlayerLook::of_choices([0, 30, 0, 0, 0, 26, 27, 0, 0, 0, 0, 4]);
        let styled = ReplicaSource {
            look: Some(look),
            ..source()
        };
        let (_, seen) = Replica::new(styled.clone(), AT, None, SPAWNED_MS + 10);
        let female = PlayerLook {
            gender: 1,
            race: 28,
            ..look
        };
        let changed = ReplicaSource {
            look: Some(female),
            ..styled.clone()
        };
        let (first, seen) = Replica::new(changed.clone(), AT, Some(&seen), SPAWNED_MS + 20);
        assert!(first.changed(), "every viewer gets the change now");
        assert_eq!(
            first.look_change,
            Some(PlayerAppearanceState::change(
                &look,
                &female,
                next_change_flag(LOOK_UNCHANGED)
            ))
        );
        let (quiet, seen) = Replica::new(changed, AT, Some(&seen), SPAWNED_MS + 30);
        assert_eq!(quiet.look_change, None);
        let (back, _) = Replica::new(styled, AT, Some(&seen), SPAWNED_MS + 40);
        assert_eq!(
            back.look_change.and_then(|change| change.change_flag),
            Some(LOOK_UNCHANGED),
            "the second change sets the flag back"
        );
    }

    /// The `healthChangeFlags` of the vitals of `group`.
    fn health_flags_of(group: &BundleGroup) -> Option<u8> {
        group.members.iter().find_map(|member| match &member.state {
            MemberState::Vitals(vitals) => vitals.slot_0.as_ref()?.health_change_flags,
            _ => None,
        })
    }

    /// Retail: a card of another player holds the flags of its last health change (3 on 14,639
    /// first cards), 0 before any.
    #[test]
    fn a_card_holds_the_flags_of_the_last_health_change() {
        let card_of = |replica: &Replica| {
            replica
                .group(9, 1, AT, true, HOME_WORLD, &mut ViewerSight::default())
                .expect("group")
                .expect("card")
        };
        let (first, seen) = Replica::new(source(), AT, None, SPAWNED_MS);
        assert_eq!(
            health_flags_of(&card_of(&first)),
            Some(nw_messages::NO_HEALTH_CHANGE_FLAGS)
        );
        let hit = ReplicaSource {
            health: 500,
            ..source()
        };
        let (_, seen) = Replica::new(hit.clone(), AT, Some(&seen), SPAWNED_MS + 33);
        let (later, _) = Replica::new(hit, AT, Some(&seen), SPAWNED_MS + 66);
        assert_eq!(
            health_flags_of(&card_of(&later)),
            Some(nw_messages::FIRST_DAMAGE_FLAGS)
        );
    }

    /// Retail sent others `loadoutSwapIncrement` on the cards after a first swap and as a
    /// change of its own at each swap.
    #[test]
    fn others_get_the_loadout_swaps_on_the_card_and_at_each_swap() {
        let (first, seen) = Replica::new(source(), AT, None, SPAWNED_MS);
        assert_eq!(
            first
                .source
                .gear()
                .paperdoll
                .public
                .and_then(|public| public.loadout_swaps),
            None,
            "no count before a swap"
        );
        let swapped = ReplicaSource {
            loadout_swaps: 1,
            ..source()
        };
        let (changed, _) = Replica::new(swapped.clone(), AT, Some(&seen), SPAWNED_MS + 33);
        assert_eq!(
            changed.paperdoll_change,
            Some(PaperdollPublic {
                loadout_swaps: Some(1),
                ..PaperdollPublic::default()
            })
        );
        assert_eq!(
            swapped
                .gear()
                .paperdoll
                .public
                .and_then(|public| public.loadout_swaps),
            Some(1)
        );
    }

    /// The parts of a card that retail sends once set: `lookingThroughLoadout` after a first
    /// open, the chatting state after a first 2507; the title and the pronoun type always.
    #[test]
    fn a_card_holds_the_once_set_states_and_always_the_title_and_pronoun() {
        let card_states = |source: ReplicaSource| {
            let (first, _) = Replica::new(source, AT, None, SPAWNED_MS);
            first
                .group(9, 1, AT, true, HOME_WORLD, &mut ViewerSight::default())
                .expect("group")
                .expect("card")
                .members
                .into_iter()
                .map(|member| member.state)
                .collect::<Vec<_>>()
        };
        let looking = |states: &[MemberState]| {
            states.iter().find_map(|state| match state {
                MemberState::PlayerComponent(player) => player.looking_through_loadout,
                _ => None,
            })
        };
        let social = |states: &[MemberState]| {
            states.iter().find_map(|state| match state {
                MemberState::Social(social) => {
                    Some((social.title, social.pronoun, social.chatting_state))
                }
                _ => None,
            })
        };
        let never = card_states(source());
        assert_eq!(looking(&never), None);
        assert_eq!(
            social(&never),
            Some((Some(0), Some(0), None)),
            "retail `01 03 00000000 00`"
        );
        let opened_and_typed = card_states(ReplicaSource {
            loadout_looked: true,
            social: ShownSocial {
                chatted: true,
                ..ShownSocial::default()
            },
            ..source()
        });
        assert_eq!(looking(&opened_and_typed), Some(false));
        assert_eq!(
            social(&opened_and_typed),
            Some((Some(0), Some(0), Some(nw_messages::NOT_CHATTING)))
        );
    }

    #[test]
    fn changes_are_found_against_what_viewers_saw() {
        let (first, seen) = Replica::new(source(), AT, None, SPAWNED_MS + 10);
        assert!(!first.changed(), "a first sight is its card");
        let hit = ReplicaSource {
            health: 500,
            block: PlayerBlock::default().next(true, false, false),
            gear_version: 4,
            ..source()
        };
        let (changed, seen) = Replica::new(hit.clone(), AT, Some(&seen), SPAWNED_MS + 20);
        assert_eq!(
            changed
                .health_change
                .map(|change| (change.health, change.first_damage)),
            Some((500, true)),
            "the first damage from full health"
        );
        assert!(changed.paperdoll_change.is_some() && changed.block_change.is_some());
        let (dead, seen) = Replica::new(
            ReplicaSource { health: 0, ..hit },
            AT,
            Some(&seen),
            SPAWNED_MS + 30,
        );
        assert!(
            dead.health_change
                .and_then(|change| change.life)
                .is_some_and(|life| life.is_dead())
        );
        let (again, _) = Replica::new(source(), AT, Some(&seen), SPAWNED_MS + 40);
        assert!(
            again
                .health_change
                .and_then(|change| change.life)
                .is_some_and(|life| !life.is_dead()),
            "a new life"
        );
    }

    /// Retail `retail-2026-11-19-towns-duels`: another player's dodge start carried its stamina
    /// segments (443 of 444), a change went in its state and the next ones (4,379 changes,
    /// 12,507 states with the same value again); ours sent none.
    #[test]
    fn others_get_a_change_of_the_stamina_in_its_first_states_only() {
        /// Retail `44=0b` after a dodge of 45 from full: 55 points, 11 segments.
        const AFTER_DODGE_SEGMENTS: u8 = 11;
        let segments = |replica: &Replica| {
            let group = replica
                .group(9, 1, AT, false, HOME_WORLD, &mut ViewerSight::default())
                .expect("group")
                .expect("state");
            let MemberState::Alc(alc) = &group.members[0].state else {
                panic!("the ALC first");
            };
            alc.slot0_children()
                .expect("children")
                .into_iter()
                .find(|(child, _)| *child == 44)
                .map(|(_, bytes)| bytes)
        };
        let dodged = ReplicaSource {
            stamina_segments: AFTER_DODGE_SEGMENTS,
            ..source()
        };
        let (_, mut seen) = Replica::new(source(), AT, None, SPAWNED_MS);
        let mut sent = Vec::new();
        for (tick, now) in [
            source(),
            dodged.clone(),
            dodged.clone(),
            dodged.clone(),
            dodged,
        ]
        .into_iter()
        .enumerate()
        {
            let at_ms = SPAWNED_MS + (u64::try_from(tick).expect("tick") + 1) * 33;
            let (replica, now_seen) = Replica::new(now, AT, Some(&seen), at_ms);
            sent.push((replica.changed(), segments(&replica)));
            seen = now_seen;
        }
        let after = Some(vec![AFTER_DODGE_SEGMENTS]);
        assert_eq!(
            sent,
            [
                (false, None),
                (true, after.clone()),
                (false, after.clone()),
                (false, after),
                (false, None),
            ]
        );
    }

    /// Each extra goes in the state of its change and the next ones, [`REMOTE_ACTION_ECHO_STATES`]
    /// in all, then no more; one a value leaves out is never sent. After the own state at a sim
    /// change ([`nw_messages::OWN_MIGRATION_EXTRAS`]: no layers, stance 0) the next own states
    /// send the four layers and the stance again (retail `Playthrough_Part_21`, 695,461 ms: 47
    /// at 4 and 36 at `4a20` in the four states after the change); ours sent no 47 after it.
    #[test]
    fn an_extra_goes_from_its_change_in_the_echo_states_then_no_more() {
        let now = player_extras(SPAWN_TELEPORT, SPAWN_STANCE_ACCURACY, 0, false);
        let own_now = PlayerExtras {
            teleport_id: None,
            ..now
        };
        let mut echo = ExtrasEcho::after_card(nw_messages::OWN_MIGRATION_EXTRAS);
        let mut sent = Vec::new();
        for _ in 0..=REMOTE_ACTION_ECHO_STATES {
            let (had, extras) = echo.send(own_now);
            echo = had;
            sent.push((
                extras.slayer_layers,
                extras.stance_accuracy,
                extras.teleport_id,
            ));
        }
        let again = (
            Some(CARRIED_SLAYER_LAYERS),
            Some(SPAWN_STANCE_ACCURACY),
            None,
        );
        assert_eq!(sent, [again, again, again, (None, None, None)]);
        let moved = player_extras(SPAWN_TELEPORT + 1, SPAWN_STANCE_ACCURACY, 0, true);
        let (_, extras) = ExtrasEcho::after_card(now).send(moved);
        assert_eq!(
            extras,
            PlayerExtras {
                teleport_id: Some(SPAWN_TELEPORT + 1),
                quantization: Some(ENCUMBERED_QUANTIZATION),
                ..PlayerExtras::NONE
            }
        );
    }

    /// Retail 1,267 ledgers: another player's teleport number (child 31, 3,613 low-nibble
    /// changes) and grit breaks (45) go in its states from the change on, and its card carries
    /// its quantization (53 at 0.25 in 77 first states); ours sent them in the card alone, at
    /// fixed values.
    #[test]
    fn others_get_the_teleport_number_grit_breaks_and_quantization() {
        const MOVED_TELEPORT: u8 = SPAWN_TELEPORT + 1;
        const GRIT_BREAKS: u8 = 2;
        let children = |replica: &Replica, carded: bool, sight: &mut ViewerSight| {
            let group = replica
                .group(9, 1, AT, carded, HOME_WORLD, sight)
                .expect("group")
                .expect("state");
            group
                .members
                .iter()
                .find_map(|member| match &member.state {
                    MemberState::Alc(alc) => Some(alc.slot0_children().expect("children")),
                    _ => None,
                })
                .expect("an ALC")
        };
        let child = |children: &[(usize, Vec<u8>)], index: usize| {
            children
                .iter()
                .find(|(child, _)| *child == index)
                .map(|(_, bytes)| bytes.clone())
        };
        let moved = ReplicaSource {
            extras: player_extras(MOVED_TELEPORT, SPAWN_STANCE_ACCURACY, GRIT_BREAKS, true),
            ..source()
        };
        let (card, _) = Replica::new(moved.clone(), AT, None, SPAWNED_MS);
        let card_children = children(&card, true, &mut ViewerSight::default());
        assert_eq!(
            child(&card_children, 53),
            Some(ENCUMBERED_QUANTIZATION.to_be_bytes().to_vec()),
            "the card's quantization"
        );
        assert_eq!(child(&card_children, 31), Some(vec![MOVED_TELEPORT]));
        assert_eq!(child(&card_children, 45), Some(vec![GRIT_BREAKS]));
        let (_, before) = Replica::new(source(), AT, None, SPAWNED_MS);
        let (step, _) = Replica::new(moved, AT, Some(&before), SPAWNED_MS + 33);
        assert!(step.changed(), "the others see it now");
        let mut sight = ViewerSight {
            stamp: KnownStamp::of(step.stamp),
            ..ViewerSight::default()
        };
        let step_children = children(&step, false, &mut sight);
        assert_eq!(child(&step_children, 31), Some(vec![MOVED_TELEPORT]));
        assert_eq!(child(&step_children, 45), Some(vec![GRIT_BREAKS]));
        assert_eq!(
            child(&step_children, 53),
            Some(ENCUMBERED_QUANTIZATION.to_be_bytes().to_vec())
        );
        assert_eq!(child(&step_children, 47), None, "the layers did not change");
    }

    /// Retail (`Tempests_Heart` 53,317 to 53,369 ms: another player's `01 80 30 01 01` in four
    /// states; `The_Depths` 815,708 ms: its death's door head with `invulnerability` 1): the
    /// others get the counts from their change in the echo states, the death's door head, and
    /// a card with the running counts. Ours sent them no count and the dead head at once.
    #[test]
    fn others_get_the_invulnerability_counts_and_death_s_door() {
        let vitals_of = |replica: &Replica, carded: bool| {
            let group = replica
                .group(9, 1, AT, carded, HOME_WORLD, &mut ViewerSight::default())
                .expect("group")
                .expect("state");
            group.members.iter().find_map(|member| match &member.state {
                MemberState::Vitals(vitals) => vitals.slot_0,
                _ => None,
            })
        };
        let counts = |slot: Option<nw_messages::VitalsSlot0>| {
            slot.map(|slot| (slot.invulnerability, slot.display_immune))
        };
        let dodging = ReplicaSource {
            shields: Shields::one(true),
            ..source()
        };
        let (card, _) = Replica::new(dodging.clone(), AT, None, SPAWNED_MS);
        assert_eq!(counts(vitals_of(&card, true)), Some((Some(1), Some(1))));
        let (_, mut seen) = Replica::new(source(), AT, None, SPAWNED_MS);
        let mut sent = Vec::new();
        for tick in 1..=u64::from(REMOTE_ACTION_ECHO_STATES) + 1 {
            let (replica, now_seen) =
                Replica::new(dodging.clone(), AT, Some(&seen), SPAWNED_MS + tick * 33);
            sent.push(counts(vitals_of(&replica, false)));
            seen = now_seen;
        }
        let dodge = Some((Some(1), Some(1)));
        assert_eq!(sent, [dodge, dodge, dodge, None]);
        let door = ReplicaSource {
            health: 0,
            downed: true,
            shields: Shields::one(false),
            ..source()
        };
        let (_, alive) = Replica::new(source(), AT, None, SPAWNED_MS);
        let (at_door, _) = Replica::new(door, AT, Some(&alive), SPAWNED_MS + 33);
        let slot = vitals_of(&at_door, false).expect("vitals");
        assert!(
            slot.vitals_data.expect("life").is_at_deaths_door(),
            "the death's door head"
        );
        assert_eq!(
            (slot.invulnerability, slot.display_immune),
            (Some(1), None),
            "only the changed count, as retail's mask `0805`"
        );
    }

    /// Retail other players (1,195 ledgers): child 41 goes in the state of a change and in 1 to
    /// 3 more (658,929 runs); a jump clears its floor bit (`f3` to `e3`), the landing sets it.
    #[test]
    fn others_get_a_change_of_the_floor_bit_in_its_first_states_only() {
        /// The `dataBits` byte of a player in the air (retail `e3`).
        const AIRBORNE_BITS: u8 = 0xe3;
        /// The `dataBits` byte of a player on a floor (retail `f3`).
        const GROUNDED_BITS: u8 = 0xf3;
        let data_bits = |replica: &Replica| {
            let group = replica
                .group(9, 1, AT, false, HOME_WORLD, &mut ViewerSight::default())
                .expect("group")
                .expect("state");
            let MemberState::Alc(alc) = &group.members[0].state else {
                panic!("the ALC first");
            };
            alc.slot0_children()
                .expect("children")
                .into_iter()
                .find(|(child, _)| *child == 41)
                .map(|(_, bytes)| bytes)
        };
        let jumping = ReplicaSource {
            flags: RemoteMoveFlags {
                grounded: false,
                ..RemoteMoveFlags::default()
            },
            ..source()
        };
        let (card, mut seen) = Replica::new(source(), AT, None, SPAWNED_MS);
        assert_eq!(data_bits(&card), None, "the card carries the flags itself");
        let mut sent = Vec::new();
        for (tick, now) in [
            jumping.clone(),
            jumping.clone(),
            jumping.clone(),
            jumping,
            source(),
            source(),
            source(),
            source(),
        ]
        .into_iter()
        .enumerate()
        {
            let at_ms = SPAWNED_MS + (u64::try_from(tick).expect("tick") + 1) * 33;
            let (replica, now_seen) = Replica::new(now, AT, Some(&seen), at_ms);
            sent.push((replica.changed(), data_bits(&replica)));
            seen = now_seen;
        }
        let air = Some(vec![AIRBORNE_BITS]);
        let floor = Some(vec![GROUNDED_BITS]);
        assert_eq!(
            sent,
            [
                (true, air.clone()),
                (false, air.clone()),
                (false, air),
                (false, None),
                (true, floor.clone()),
                (false, floor.clone()),
                (false, floor),
                (false, None),
            ],
            "each change at once to every viewer, in {REMOTE_ACTION_ECHO_STATES} states"
        );
    }

    #[test]
    fn others_get_an_action_in_its_first_states_only() {
        /// A retail attack state (any value: only its change counts here).
        const ATTACK: SlayerState = SlayerState {
            state: Some(0x2e),
            started: Some(0x0dea),
            sequence: 406,
            second: None,
        };
        let carried = |replica: &Replica| {
            let group = replica
                .group(9, 1, AT, false, HOME_WORLD, &mut ViewerSight::default())
                .expect("group")
                .expect("state");
            let MemberState::Alc(alc) = &group.members[0].state else {
                panic!("the ALC first");
            };
            alc.slot0_children()
                .expect("children")
                .iter()
                .any(|(child, _)| *child == 13)
        };
        let attacking = ReplicaSource {
            action: Some(ATTACK),
            ..source()
        };
        let (_, mut seen) = Replica::new(attacking.clone(), AT, None, SPAWNED_MS);
        let mut sent = Vec::new();
        for tick in 1..=6 {
            let (replica, now_seen) =
                Replica::new(attacking.clone(), AT, Some(&seen), SPAWNED_MS + tick * 33);
            sent.push(carried(&replica));
            seen = now_seen;
        }
        assert_eq!(
            sent,
            [true, true, true, false, false, false],
            "after the card: its action in {REMOTE_ACTION_ECHO_STATES} states, then no more"
        );
        let next = SlayerState {
            started: Some(0x0e00),
            ..ATTACK
        };
        let (replica, _) = Replica::new(
            ReplicaSource {
                action: Some(next),
                ..attacking
            },
            AT,
            Some(&seen),
            SPAWNED_MS + 7 * 33,
        );
        assert!(
            replica.changed() && carried(&replica),
            "a new action goes at once"
        );
    }

    #[test]
    fn others_get_a_change_of_the_hands_as_the_changed_maps_alone() {
        let (_, seen) = Replica::new(source(), AT, None, SPAWNED_MS);
        let drawn = ReplicaSource {
            hands: Hands {
                drawn: Some(nw_messages::paperdoll::slot::MAIN_HAND_OPTION_1),
                attached: true,
                ..Hands::default()
            },
            ..source()
        };
        let (draw, seen) = Replica::new(drawn.clone(), AT, Some(&seen), SPAWNED_MS + 33);
        assert!(draw.changed(), "every viewer sees the draw now");
        let public = draw.paperdoll_change.clone().expect("a paperdoll change");
        assert!(public.sheathed.is_some() && public.attached.is_some());
        assert_eq!(
            (public.visible_slots, public.visuals),
            (None, None),
            "no slot or look list (retail newchar 2026-09-18)"
        );
        let group = draw
            .group(9, 1, AT, false, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("state");
        assert!(group.members.iter().any(|member| matches!(
            &member.state,
            MemberState::Paperdoll(paperdoll) if paperdoll.owner.is_none()
        )));
        let (same, seen) = Replica::new(drawn.clone(), AT, Some(&seen), SPAWNED_MS + 66);
        assert_eq!(same.paperdoll_change, None, "nothing new");
        // The inventory open goes to the viewers as `lookingThroughLoadout`.
        let looking = ReplicaSource {
            looking_through_loadout: true,
            ..drawn.clone()
        };
        let (open, _) = Replica::new(looking, AT, Some(&seen), SPAWNED_MS + 99);
        assert_eq!(open.loadout_change, Some(true));
        // A duel team goes to the viewers as the public part of the own participant state.
        let team = BundleMember {
            component: GAME_MODE_PARTICIPANT_COMPONENT,
            state: MemberState::GameModeParticipant(GameModeParticipantState {
                last_team: Some(1),
                ..GameModeParticipantState::default()
            }),
        };
        let mut public = PublicStates::default();
        public.note(&team, false).expect("team");
        let dueling = ReplicaSource {
            public,
            ..drawn.clone()
        };
        let (joined, _) = Replica::new(dueling, AT, Some(&seen), SPAWNED_MS + 99);
        assert!(joined.changed());
        let team_group = joined
            .group(9, 1, AT, false, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("state");
        let team_bytes = team.encode().expect("team");
        assert!(
            team_group
                .members
                .iter()
                .any(|member| member.encode().expect("member") == team_bytes)
        );
        let group = open
            .group(9, 1, AT, false, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("state");
        assert!(group.members.iter().any(|member| {
            member.component == nw_messages::PLAYER_COMPONENT_COMPONENT
                && member.state
                    == MemberState::PlayerComponent(
                        nw_messages::PlayerComponentState::looking_through_loadout(true),
                    )
        }));
    }

    /// The damage receiver state of `group`.
    fn block_of(group: &BundleGroup) -> Option<DamageReceiverState> {
        group.members.iter().find_map(|member| match member.state {
            MemberState::DamageReceiver(state) if member.component == DAMAGE_RECEIVER_COMPONENT => {
                Some(state)
            }
            _ => None,
        })
    }

    /// Retail: the viewers get the block with its weapon slot alias when that changed, and a new
    /// viewer's card holds the alias as it is now (4,296 cards with 0x37 after a block).
    #[test]
    fn viewers_get_the_block_alias_and_a_new_card_holds_it() {
        let (_, seen) = Replica::new(source(), AT, None, SPAWNED_MS);
        let up = ReplicaSource {
            block: PlayerBlock::default().next(true, false, false),
            ..source()
        };
        let (blocking, seen) = Replica::new(up.clone(), AT, Some(&seen), SPAWNED_MS + 33);
        let group = blocking
            .group(9, 1, AT, false, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("state");
        assert_eq!(
            block_of(&group).and_then(|block| block.block_weapon_slot_alias),
            Some(nw_messages::ACTIVE_MAIN_HAND_WEAPON_ALIAS)
        );
        let down = ReplicaSource {
            block: up.block.next(false, false, false),
            ..source()
        };
        let (lowered, _) = Replica::new(down, AT, Some(&seen), SPAWNED_MS + 66);
        let card = lowered
            .group(9, 2, AT, true, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("card");
        assert_eq!(
            block_of(&card),
            Some(DamageReceiverState {
                is_block_active: Some(false),
                block_weapon_slot_alias: Some(nw_messages::ACTIVE_OFF_HAND_WEAPON_ALIAS),
                debug_crit_chance: None,
            })
        );
    }

    /// The player component of `group`, merged.
    fn player_component_of(group: &BundleGroup) -> nw_messages::PlayerComponentState {
        group
            .members
            .iter()
            .find_map(|member| match &member.state {
                MemberState::PlayerComponent(state)
                    if member.component == nw_messages::PLAYER_COMPONENT_COMPONENT =>
                {
                    Some(state.clone())
                }
                _ => None,
            })
            .expect("player component")
    }

    /// Retail: every viewer gets `04 40 xx` when a player opens or closes the store (349
    /// changes of other players) and `04 08 00` when its client leaves while its body stays
    /// (2,442), `04 08 01` when it comes back (489); a new viewer's card carries both (627 and
    /// 459 cards).
    #[test]
    fn viewers_get_the_store_flag_and_the_connection_when_they_change() {
        let (first, seen) = Replica::new(source(), AT, None, SPAWNED_MS);
        let card = first
            .group(9, 1, AT, true, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("card");
        let carded = player_component_of(&card);
        assert_eq!(carded.player_connected, Some(true));
        assert_eq!(carded.is_in_store, None, "no store flag before the first");
        let shopping = ReplicaSource {
            presence: GhostPresence {
                disconnected: false,
                in_store: Some(true),
            },
            ..source()
        };
        let (store, seen) = Replica::new(shopping.clone(), AT, Some(&seen), SPAWNED_MS + 33);
        assert_eq!(store.store_change, Some(true));
        let changed = store
            .group(9, 1, AT, false, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("state");
        assert_eq!(player_component_of(&changed).is_in_store, Some(true));
        let gone = ReplicaSource {
            presence: GhostPresence {
                disconnected: true,
                in_store: Some(true),
            },
            ..shopping.clone()
        };
        let (left, seen) = Replica::new(gone.clone(), AT, Some(&seen), SPAWNED_MS + 66);
        assert_eq!(left.connected_change, Some(false));
        assert_eq!(left.store_change, None);
        let late = left
            .group(9, 2, AT, true, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("card");
        let late_card = player_component_of(&late);
        assert_eq!(late_card.player_connected, Some(false));
        assert_eq!(late_card.is_in_store, Some(true));
        let (back, _) = Replica::new(shopping, AT, Some(&seen), SPAWNED_MS + 99);
        assert_eq!(back.connected_change, Some(true));
    }

    /// Retail (29 changes on 5 other players in 3 sessions, `Hivebushflint` 24 of them): other
    /// players near a gatherer get its name tag changes 1 and 0 as the gatherer does. Its card
    /// holds no name tag before its first gather, then 0, or 1 mid-gather (Inferred,
    /// [`NAME_TAG_IDLE`]).
    #[test]
    fn others_see_the_name_tag_change_of_a_gatherer() {
        const INTEREST: u16 = 9;
        const ENTITY: u64 = 1;
        const TICK_MS: u64 = 33;
        let name_tag = |replica: &Replica, carded: bool| {
            replica
                .group(
                    INTEREST,
                    ENTITY,
                    AT,
                    carded,
                    HOME_WORLD,
                    &mut ViewerSight::default(),
                )
                .expect("group")
                .expect("state")
                .members
                .into_iter()
                .find(|member| member.component == NAME_TAG_COMPONENT)
        };
        let with_name_tag = |hide_level| ReplicaSource {
            name_tag: Some(hide_level),
            ..source()
        };
        let (first, seen) = Replica::new(source(), AT, None, SPAWNED_MS);
        assert_eq!(name_tag(&first, true), None, "no name tag before a gather");
        let gathering = with_name_tag(NAME_TAG_GATHERING);
        let (start, seen) = Replica::new(gathering.clone(), AT, Some(&seen), SPAWNED_MS + TICK_MS);
        assert!(start.changed(), "every viewer sees the start now");
        assert_eq!(
            name_tag(&start, false),
            Some(name_tag_member(NAME_TAG_GATHERING))
        );
        let (same, seen) =
            Replica::new(gathering.clone(), AT, Some(&seen), SPAWNED_MS + 2 * TICK_MS);
        assert_eq!(name_tag(&same, false), None, "nothing new");
        let gathered = with_name_tag(NAME_TAG_IDLE);
        let (end, _) = Replica::new(gathered.clone(), AT, Some(&seen), SPAWNED_MS + 3 * TICK_MS);
        assert!(end.changed());
        assert_eq!(name_tag(&end, false), Some(name_tag_member(NAME_TAG_IDLE)));
        let (after_gather, _) = Replica::new(gathered, AT, None, SPAWNED_MS);
        assert_eq!(
            name_tag(&after_gather, true),
            Some(name_tag_member(NAME_TAG_IDLE)),
            "a card after a gather carries 0"
        );
        let (mid_gather, _) = Replica::new(gathering.clone(), AT, None, SPAWNED_MS);
        assert_eq!(
            name_tag(&mid_gather, true),
            Some(name_tag_member(NAME_TAG_GATHERING)),
            "a card mid-gather carries 1"
        );
        assert_eq!(
            ReplicaSource::of_ghost(&gathering.ghost(KillerFacts::default())).name_tag,
            Some(NAME_TAG_GATHERING),
            "a sim next door sees it too"
        );
    }

    #[test]
    fn others_see_the_mount_with_the_card_and_after_each_change() {
        /// `Mount_MTX_5_lion_basic`.
        const LION_BASIC: u32 = 0x0c13_84ae;
        let mount_member = |group: &BundleGroup| {
            group
                .members
                .iter()
                .find(|member| member.component == nw_messages::MOUNT_COMPONENT)
                .cloned()
        };
        let (first, seen) = Replica::new(source(), AT, None, SPAWNED_MS);
        let card = first
            .group(9, 1, AT, true, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("card");
        assert_eq!(
            mount_member(&card),
            remote_member(None, GhostMount::default()),
            "a card names no mount"
        );
        let riding = ReplicaSource {
            mount: GhostMount {
                mount_id: LION_BASIC,
                flags: nw_messages::RemoteFlags::STAMINA_FULL,
                dye: [0; nw_bus::MOUNT_DYE_LEN],
            },
            ..source()
        };
        let (up, seen) = Replica::new(riding.clone(), AT, Some(&seen), SPAWNED_MS + 33);
        assert!(up.changed(), "a mount-up goes to every viewer now");
        let group = up
            .group(9, 1, AT, false, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("state");
        assert_eq!(
            mount_member(&group),
            remote_member(Some(GhostMount::default()), riding.mount)
        );
        let (same, _) = Replica::new(riding, AT, Some(&seen), SPAWNED_MS + 66);
        assert_eq!(same.mount_change, None, "nothing new");
    }

    #[test]
    fn a_player_moves_by_offsets_from_an_anchor_every_viewer_shares() {
        let east = |metres: f32| Position {
            x: AT.x + metres,
            ..AT
        };
        let (first, seen) = Replica::new(source(), AT, None, SPAWNED_MS);
        assert!(
            matches!(first.place, Some(StepPlace::Anchor(_))),
            "a first anchor"
        );
        assert!(!first.changed());
        // A step within reach is an offset, and nothing forces it to every viewer.
        let (near, seen) = Replica::new(source(), east(1.0), Some(&seen), SPAWNED_MS + 33);
        assert!(matches!(near.place, Some(StepPlace::Offset(_))));
        assert!(!near.changed());
        assert_eq!(near.anchor, first.anchor, "the anchor stays");
        // Out of reach: a new anchor, which every viewer gets now.
        let (far, seen) = Replica::new(source(), east(3.0), Some(&seen), SPAWNED_MS + 66);
        assert!(matches!(far.place, Some(StepPlace::Anchor(_))));
        assert!(far.changed(), "a new anchor goes to every viewer");
        // A viewer that sees it from now on gets the shared anchor with the offset.
        let (late, _) = Replica::new(source(), east(3.5), Some(&seen), SPAWNED_MS + 99);
        assert_eq!(late.anchor, far.anchor);
        let group = late
            .group(
                9,
                1,
                east(3.5),
                true,
                HOME_WORLD,
                &mut ViewerSight::default(),
            )
            .expect("group")
            .expect("card");
        let MemberState::Alc(card) = &group.members.last().expect("alc").state else {
            panic!("the card ends with its ALC");
        };
        assert_eq!(
            card.anchor(None),
            far.anchor,
            "the card is on the shared anchor"
        );
    }

    #[test]
    fn near_and_fighting_players_go_first_and_far_ones_wait() {
        let (calm, _) = Replica::new(source(), AT, None, SPAWNED_MS);
        let (fighting, _) = Replica::new(
            ReplicaSource {
                in_combat: true,
                ..source()
            },
            AT,
            None,
            SPAWNED_MS,
        );
        let candidate = |number, distance_m, replica| RemoteCandidate {
            number,
            distance_m,
            replica,
            new: false,
        };
        let mut plan = RemotePlan::default();
        let far = MID_M + 1.0;
        let candidates = [candidate(1, far, &calm), candidate(2, far, &fighting)];
        assert_eq!(plan.pick(0, &candidates), [2, 1], "a fight first");
        assert_eq!(plan.pick(1, &candidates), [2], "the far one waits");
        assert_eq!(plan.pick(FAR_PERIOD_TICKS, &candidates), [2, 1]);
        let many: Vec<RemoteCandidate<'_>> = (0..100_u64)
            .map(|number| candidate(number, 1.0, &calm))
            .collect();
        let mut plan = RemotePlan::default();
        let first = plan.pick(0, &many);
        assert_eq!(first.len(), REMOTE_GROUPS_PER_TICK, "the budget holds");
        let second = plan.pick(1, &many);
        assert!(
            second.iter().all(|number| !first.contains(number)),
            "the ones that waited go next"
        );
    }

    #[test]
    fn a_new_remote_anchor_repeats_for_echo_states() {
        let east = |metres: f32| Position {
            x: AT.x + metres,
            ..AT
        };
        let (_, seen) = Replica::new(source(), AT, None, SPAWNED_MS);
        let (far, mut seen) = Replica::new(source(), east(3.0), Some(&seen), SPAWNED_MS + 33);
        assert!(matches!(far.place, Some(StepPlace::Anchor(_))));
        for step in 1..=u64::from(REMOTE_ANCHOR_ECHO_STATES) {
            let (echo, next) = Replica::new(
                source(),
                east(3.0 + step as f32 * 0.1),
                Some(&seen),
                SPAWNED_MS + (step + 1) * 33,
            );
            assert!(
                matches!(echo.place, Some(StepPlace::AnchorAgain { anchor, .. }) if Some(anchor) == far.anchor.map(|far| far.pos10)),
                "echo {step} repeats the new anchor with the offset"
            );
            seen = next;
        }
        let (plain, _) = Replica::new(source(), east(3.5), Some(&seen), SPAWNED_MS + 200);
        assert!(
            matches!(plain.place, Some(StepPlace::Offset(_))),
            "after the echoes, plain offset alone"
        );
    }

    #[test]
    fn viewers_follow_a_player_whose_half_range_changes() {
        const STATES: u8 = 12;
        const CHANGE: u8 = 4;
        const STEP_M: f32 = 0.07;
        let alc_of = |group: &BundleGroup| {
            group.members.iter().find_map(|member| match &member.state {
                MemberState::Alc(alc) => Some(alc.clone()),
                _ => None,
            })
        };
        for encumbered_first in [false, true] {
            let mut sight = ViewerSight::default();
            let mut seen: Option<ReplicaMemory> = None;
            let mut client = None;
            for state in 0..=STATES {
                let encumbered = encumbered_first != (state >= CHANGE);
                let now = ReplicaSource {
                    extras: player_extras(SPAWN_TELEPORT, SPAWN_STANCE_ACCURACY, 0, encumbered),
                    ..source()
                };
                let at = Position {
                    x: AT.x + f32::from(state) * STEP_M,
                    ..AT
                };
                let server_ms = SPAWNED_MS + u64::from(state) * 33;
                let (replica, memory) = Replica::new(now, at, seen.as_ref(), server_ms);
                if state == CHANGE {
                    assert!(matches!(replica.place, Some(StepPlace::Anchor(_))));
                    assert!(replica.changed(), "every viewer gets the new anchor");
                }
                // a viewer from before, and one that sees it from now on
                let later = replica
                    .group(9, 1, at, state == 0, HOME_WORLD, &mut sight)
                    .expect("group")
                    .expect("state");
                let card = replica
                    .group(9, 1, at, true, HOME_WORLD, &mut ViewerSight::default())
                    .expect("group")
                    .expect("card");
                let later = alc_of(&later).expect("alc");
                let card = alc_of(&card).expect("alc");
                for (alc, before) in [(&later, client), (&card, None)] {
                    let place = alc.place(before).expect("a place");
                    assert!((place.x - at.x).abs() < 0.01, "state {state}");
                    assert_eq!(alc.anchor(before), replica.anchor, "state {state}");
                }
                client = later.anchor(client);
                seen = Some(memory);
            }
        }
    }

    /// The status effects state of `group`.
    fn effects_of(group: &BundleGroup) -> Option<StatusEffectsState> {
        group.members.iter().find_map(|member| match &member.state {
            MemberState::StatusEffects(state) if member.component == STATUS_EFFECTS_COMPONENT => {
                Some(state.clone())
            }
            _ => None,
        })
    }

    /// Retail: every card of another player holds its remote map, empty too (`08 02 0001b90d00`,
    /// 41,912 of 42,144 cards), and its territory buffs in a claimed territory (35,098 cards);
    /// a buff change sends the buffs whole (9,790 changes).
    #[test]
    fn others_see_the_territory_effects_on_the_card_and_after_a_change() {
        /// Two retail territory buffs (CRC, end in ns since 1970) of `Open World` 963,741 ms.
        const CHEF: (u32, u64) = (0x337b_4bc8, 0x18d5_42ec_6a9d_11ec);
        const FORGE: (u32, u64) = (0x4b81_b031, 0x18d4_a42e_655f_46e4);
        let in_town = ReplicaSource {
            territory: Some(2),
            territory_effects: Some(vec![CHEF]),
            ..source()
        };
        let (card_replica, seen) = Replica::new(in_town.clone(), AT, None, SPAWNED_MS);
        let card = card_replica
            .group(9, 1, AT, true, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("card");
        assert_eq!(
            effects_of(&card),
            Some(StatusEffectsState {
                territory: Some(KeyedList::full(1, vec![CHEF])),
                remote: Some(EffectMap::full(1, Vec::new())),
                ..StatusEffectsState::default()
            })
        );
        let (still, seen) = Replica::new(in_town.clone(), AT, Some(&seen), SPAWNED_MS + 33);
        assert!(!still.changed());
        let two = ReplicaSource {
            territory_effects: Some(vec![CHEF, FORGE]),
            ..in_town
        };
        let (change, seen) = Replica::new(two.clone(), AT, Some(&seen), SPAWNED_MS + 66);
        assert!(change.changed());
        let group = change
            .group(9, 1, AT, false, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("state");
        assert_eq!(
            effects_of(&group).and_then(|state| state.territory),
            Some(KeyedList::full(2, vec![CHEF, FORGE]))
        );
        let out = ReplicaSource {
            territory: None,
            territory_effects: None,
            ..two
        };
        let (left, _) = Replica::new(out, AT, Some(&seen), SPAWNED_MS + 99);
        let group = left
            .group(9, 1, AT, false, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("state");
        assert_eq!(
            effects_of(&group).and_then(|state| state.territory),
            Some(KeyedList::full(3, Vec::new())),
            "out of the territory: no buff stays shown"
        );
    }

    /// The ghost carries the territory and the remote effects to the sim next door.
    #[test]
    fn a_ghost_carries_the_territory_and_the_remote_effects() {
        let burn = vec![(17_u16, RemoteEffect::of(2, 1.0))];
        let shown = ReplicaSource {
            territory: Some(2),
            remote_effects: burn.clone(),
            ..source()
        };
        let back = ReplicaSource::of_ghost(&shown.ghost(KillerFacts::default()));
        assert_eq!(back.territory, Some(2));
        assert_eq!(back.remote_effects, burn);
    }

    #[test]
    fn others_see_remote_status_effects_on_card_and_change() {
        let burn = vec![(17_u16, RemoteEffect::of(2, 1.0))];
        let with_burn = ReplicaSource {
            remote_effects: burn.clone(),
            ..source()
        };
        let (card_replica, seen) = Replica::new(with_burn.clone(), AT, None, SPAWNED_MS);
        let card = card_replica
            .group(9, 1, AT, true, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("card");
        assert!(
            card.members.iter().any(|member| {
                member.component == STATUS_EFFECTS_COMPONENT
                    && matches!(
                        &member.state,
                        MemberState::StatusEffects(state)
                            if state.remote == Some(EffectMap::full(1, burn.clone()))
                    )
            }),
            "card carries active remote status effects"
        );
        let cleared = ReplicaSource {
            remote_effects: Vec::new(),
            ..with_burn
        };
        let (change, mut seen) = Replica::new(cleared.clone(), AT, Some(&seen), SPAWNED_MS + 33);
        assert!(change.changed(), "effect change wakes viewers");
        let has_effects = |replica: &Replica| {
            let group = replica
                .group(9, 1, AT, false, HOME_WORLD, &mut ViewerSight::default())
                .expect("group")
                .expect("state");
            group
                .members
                .iter()
                .any(|member| member.component == STATUS_EFFECTS_COMPONENT)
        };
        assert!(has_effects(&change), "first state carries the cleared map");
        for step in 1..u64::from(REMOTE_ACTION_ECHO_STATES) {
            let (echo, next) = Replica::new(
                cleared.clone(),
                AT,
                Some(&seen),
                SPAWNED_MS + (step + 1) * 33,
            );
            assert!(has_effects(&echo), "echo {step} carries the map");
            seen = next;
        }
        let (quiet, _) = Replica::new(cleared, AT, Some(&seen), SPAWNED_MS + 300);
        assert!(
            !has_effects(&quiet),
            "after echoes, no status effect member"
        );
    }

    /// A retail state as a member.
    fn recorded(component: u64, class: u64, body: &str) -> BundleMember {
        BundleMember {
            component,
            state: MemberState::Recorded {
                class,
                body: hex::decode(body).expect("hex"),
            },
        }
    }

    #[test]
    fn others_see_the_public_parts_of_the_own_states() {
        const INTERACTOR: u64 = 3752;
        const INTERACTOR_COMPONENT: u64 = 26;
        const DOWNED: u64 = 670;
        const DOWNED_COMPONENT: u64 = 64;
        // Retail other-player bodies (all retail ledgers): the gather target of
        // `EXP-The-Ennead` and the downed state on.
        let target = recorded(INTERACTOR_COMPONENT, INTERACTOR, "01014dde000ad4d148ca");
        let downed = recorded(DOWNED_COMPONENT, DOWNED, "010101");
        let mut public = PublicStates::default();
        // The own card's downed state stays off the card for others until it changes (retail:
        // in 3,492 of 42,636 cards of other players).
        public
            .note(&recorded(DOWNED_COMPONENT, DOWNED, "010100"), true)
            .expect("own card");
        let quiet = ReplicaSource {
            public: public.clone(),
            ..source()
        };
        let card_of = |replica: &Replica| {
            replica
                .group(9, 1, AT, true, HOME_WORLD, &mut ViewerSight::default())
                .expect("group")
                .expect("card")
        };
        let (first, seen) = Replica::new(quiet.clone(), AT, None, SPAWNED_MS);
        assert!(
            !card_of(&first)
                .members
                .iter()
                .any(|member| member.state.type_index() == DOWNED)
        );
        public.note(&target, false).expect("target");
        public.note(&downed, false).expect("downed");
        let busy = ReplicaSource { public, ..quiet };
        let (change, seen) = Replica::new(busy.clone(), AT, Some(&seen), SPAWNED_MS + 33);
        assert!(change.changed(), "a public change wakes the viewers");
        let state = change
            .group(9, 1, AT, false, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("state");
        assert!(state.members.contains(&target));
        assert!(state.members.contains(&downed));
        let (same, _) = Replica::new(busy, AT, Some(&seen), SPAWNED_MS + 66);
        let quiet_state = same
            .group(9, 1, AT, false, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("state");
        assert!(!quiet_state.members.contains(&target), "sent once");
        let card = card_of(&same);
        assert!(card.members.contains(&target) && card.members.contains(&downed));
    }

    #[test]
    fn others_get_a_level_up_as_the_level_alone() {
        let (_, seen) = Replica::new(source(), AT, None, SPAWNED_MS);
        let up = ReplicaSource {
            level: source().level + 1,
            ..source()
        };
        let (change, _) = Replica::new(up.clone(), AT, Some(&seen), SPAWNED_MS + 33);
        assert!(change.changed());
        let state = change
            .group(9, 1, AT, false, HOME_WORLD, &mut ViewerSight::default())
            .expect("group")
            .expect("state");
        let level = BundleMember {
            component: PROGRESSION_COMPONENT,
            state: MemberState::Progression(level_only(up.level)),
        };
        let mut body = nw_messages::Writer::new();
        body.u8(0x01).u8(0x01).u32(up.level);
        assert!(
            level.encode().expect("level").ends_with(&body.finish()),
            "retail: `01 01 <level>`"
        );
        assert!(state.members.contains(&level));
    }
}
