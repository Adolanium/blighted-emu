// SPDX-License-Identifier: AGPL-3.0-or-later
//! The player's bus handlers that the script's ctx holds, answered from the server's state of
//! the player.
//!
//! The ctx constructor `FUN_144889e30` asks one bus for each of these fields for the handler of
//! the ALC's entity: a part of one of the player's components, with a function table of its own.
//! The class of each handler is the class whose constructor connects that part to the bus. The
//! server gives each handler a host object whose table's slots hold the client's own methods
//! ([`super::components::make_table`]).
//!
//! Only the slots that the script's calls of the ctx reach are here (tools repository
//! `slayer-ctx/slots.tsv`). Any other slot fails the read ([`MachineError::NoField`]).
//!
//! **Observed** (build 25810808) unless an item says otherwise.

use std::collections::BTreeMap;

use super::MachineError;
use super::extras::tell;
use super::library::name_crc;
use super::machine::{Arguments, Machine, Returned, Target};
use super::player::PlayerHost;
use super::steps::StepAction;
use super::value::{Address, BYTE, Code, QWORD, Value};
use nw_messages::abilities::{ABILITY_HOLD_KEYS, ABILITY_KEYS, MAX_MAPPED_SLOTS};
use nw_messages::game_mode_participant::PARTICIPANT_FLAGS_LEN;

/// The ctx's `AbilityComponent` handler (bus `FUN_142150380`; the component's constructor
/// `FUN_1466e9540` stores the table `0x14853df18` at its `+0x178`).
const CTX_ABILITIES: i64 = 0x80;
/// The key of the mapped ability at the second argument, -1 for none: the slot of the held
/// weapon's table that has the ability, when the player has learned it there. The component's
/// `m_specialAttack1` to `3` name the keys (reflection `FUN_1468daa40`).
const ABILITY_KEY: (i64, u64) = (0x8, 0x1_4680_2d60);
/// The key hold of the mapped ability (`m_specialAttackHold1` to `3`), and of [`RUNE_ABILITY`]
/// with no slot (`m_runeAttackHold`).
const ABILITY_HOLD_KEY: (i64, u64) = (0x10, 0x1_4680_2c90);
/// The rank of an ability in the held weapon's table (`+0x670`), 16 bits; the ctx's entry
/// `0x10f0` asks for more than 0.
const ABILITY_HELD_RANK: (i64, u64) = (0x250, 0x1_4683_0670);
/// The first rank above 0 of an ability over every table.
const ABILITY_RANK: (i64, u64) = (0x258, 0x1_4683_06b0);
/// Whether an ability is in the component's list of the abilities that are on (`+0x548`).
const ABILITY_ON: (i64, u64) = (0x260, 0x1_467e_ad10);
/// The hits in a row that an ability counts now: the count (`+0x40`) in the component's list at
/// its `+0xb0`, for each of its active abilities with the id. The ctx's entry `0x1120` asks it;
/// the script reloads a musket faster for more than 1 of
/// `Passive_Musket_Sharpshooter_3HeadshotReload`, whose text says 2 headshots (Inferred).
const ABILITY_HITS_IN_A_ROW: (i64, u64) = (0x1b0, 0x1_4682_5da0);
/// The player starts or leaves the action of a name CRC (the ctx's entry `0xfa0`,
/// `FUN_1448ab7c0`): for each ability that names it in its list at the row's `+0x3e8`, the
/// handler keeps the time the seconds at `+0x408` are over while a layer plays the action, and
/// drops it when none does. The script calls it for a dodge, a block and an aim only; retail lists
/// the abilities at the start of every such play, so the world goes by the starts of the layers.
/// The action goes on (`0xfa8`, `FUN_1448909f0`, each record): each such ability whose time came
/// activates, once. The columns are `InSequence` and `InSequenceTime` (Inferred from the seconds
/// and the columns' order).
const ABILITY_ACTION_CHANGES: (i64, u64) = (0x110, 0x1_4693_5600);
const ABILITY_ACTION_GOES_ON: (i64, u64) = (0x138, 0x1_4688_0e60);
/// The action of a name CRC is done (the ctx's entry `0xfb0`, `FUN_14488bb10`): `FUN_1467664f0`
/// activates each ability that names it in its list at the row's `+0x410`, which is the column
/// `AfterAction` (it comes right after `InActionTime`, `+0x408`; Inferred). No action (-1)
/// activates none.
const ABILITY_AFTER_ACTION: (i64, u64) = (0x148, 0x1_4676_64f0);
const NO_ACTION: u32 = u32::MAX;
/// The name of the heart rune's ability, which has no mapped slot, and the input action of its
/// hold (the client's input action list).
const RUNE_ABILITY: &str = "rune_ability";
const RUNE_ABILITY_HOLD: &str = "rune_ability_hold";
/// (handler, ability); the input of the let-go of the ability's key, or
/// [`NO_KEY`]: the inputs of these names.
const ABILITY_RELEASE_KEY: (i64, u64) = (0x18, 0x1_4680_2dd0);
const ABILITY_RELEASES: [&str; MAX_MAPPED_SLOTS] =
    ["ability1_release", "ability2_release", "ability3_release"];
const RUNE_ABILITY_RELEASE: &str = "rune_ability_release";
/// (handler, ability); whether the ability's row has `SupportsSmartcast`.
const ABILITY_SMARTCAST: (i64, u64) = (0x2e0, 0x1_467d_e380);
/// `FUN_145c662e0`: (ability); whether the ability is in the client's list of turned off
/// abilities, which the ctx's ability entries ask first. The server turns off none (Inferred:
/// the list's source is Unknown).
pub(super) const ABILITY_DISABLED: u64 = 0x1_45c6_62e0;
/// The number of no input (-1).
const NO_KEY: u32 = u32::MAX;

/// The ctx's `PlayerHousingComponent` handler (bus `FUN_142884890`; the constructor
/// `FUN_143569b30` stores the table `0x1481f6000` at `+0x98`).
const CTX_HOUSING: i64 = 0xf8;
/// The client facet's flag `+0x1b2` (`FUN_14359ed60` sets it when a housing item's placement
/// starts).
const HOUSING_PLACING: (i64, u64) = (0x10, 0x1_4358_afd0);

/// The ctx's `TraversalComponent` handler (bus `FUN_142bf5b20`; the constructor
/// `FUN_144155a50` stores the table `0x148313ea0` at `+0x98`).
const CTX_TRAVERSAL: i64 = 0x100;
/// The auto traverse option (the same read as `ActionConditionIfAutoTraverse`,
/// `FUN_142bf5850`).
const TRAVERSAL_AUTO: (i64, u64) = (0x8, 0x1_406e_0970);

/// The ctx's `UnstuckComponent` handler (bus `FUN_142c5c650`; the constructor `FUN_14671c500`
/// stores the table `0x14855c308` at `+0x98`).
const CTX_UNSTUCK: i64 = 0x108;
/// Whether an unstuck waits for its teleport (the same read as
/// `ActionConditionIfUnstuckTeleporting`, `FUN_142c5be60`).
const UNSTUCK_WAITS: (i64, u64) = (0x10, 0x1_4684_f250);

/// The ctx's `GameModeParticipantComponent` handler (bus `FUN_141029830`; the constructor
/// `FUN_143296fe0` stores the table `0x1481b6e88` at `+0x98`).
const CTX_GAME_MODES: i64 = 0x128;
/// Whether the player is in the game mode at the second argument (its name CRC): for
/// [`Warfare`] the state of its warfare, for any other the component's list of modes (the same
/// read as `ActionConditionIfInGameMode`, `FUN_142c29900`).
const GAME_MODE_IN: (i64, u64) = (0x18, 0x1_432b_b3f0);
/// Whether the participant flag at the second argument (its number) is on: the client asks the
/// 42 bits at the component's `+0x3b0` (`FUN_145d37830`). The ctx's entry `0x15c8` asks it.
const GAME_MODE_FLAG: (i64, u64) = (0x8, 0x1_432b_a310);
/// Whether the component's list of modes has one, or (the second argument set) the player is in
/// warfare. The ctx's entry `0x15b0` asks it for `Any`, with no warfare.
const GAME_MODE_ANY: (i64, u64) = (0x80, 0x1_432b_a6d0);
/// Whether the player is in an [`OUTPOST_RUSH`] mode. The ctx's entry `0x15b8` asks it.
const GAME_MODE_OUTPOST_RUSH: (i64, u64) = (0x20, 0x1_432b_b620);
/// The two names whose CRCs `FUN_1432bb620` looks for.
const OUTPOST_RUSH: [&str; 2] = ["OutpostRush", "OutpostRush_NoPerks"];
/// Whether the player's company fights the war (the second argument set) or the invasion (the
/// third) of the place it is in: the ctx's entry `0x1538` (`0x1448989a0`) finds the company and
/// the place's war by the client's own component buses, which the server does not run.
/// [`super::template`] puts the function of the action lists' same test there, `IfInWar`
/// (`FUN_142c299b0`, its `CheckPvpWar` and `CheckInvasion`), which the script's table does not
/// hold, and the host answers for it.
pub(super) const IN_WAR: u64 = 0x1_42c2_99b0;
const CHECK_PVP_WAR: usize = 1;
const CHECK_INVASION: usize = 2;

/// The ctx's `CharacterControllerComponent` handler (bus `FUN_141028850`; the constructor
/// `FUN_141611740` stores the table `0x1480374e0` at `+0x118`).
const CTX_CONTROLLER: i64 = 0x150;
/// Whether the body touched another character this step that its collision does not ignore. The
/// step `FUN_141108970` clears the flag, then asks the contact filter `FUN_141682ec0` about
/// each contact with a character's body (`FUN_1410f56f0`), which sets the flag for a contact it
/// keeps.
const CONTROLLER_TOUCHES_CHARACTER: (i64, u64) = (0xa8, 0x1_4168_7600);
/// Whether the body touches a structure: a thing with the tag `Structure`, which the contact
/// handler `0x14172f020` looks for (ctx `0x13c0` `0x144896c90`). The server's bodies have no
/// tags, so it never does.
const CONTROLLER_TOUCHES_STRUCTURE: (i64, u64) = (0xb0, 0x1_4168_7620);

/// The ctx's handler of the player's look (bus `FUN_141028c70`; the constructor `FUN_1466f5ed0`
/// stores the table `0x148536498` at `+0x48`).
const CTX_LOOK: i64 = 0x190;
/// The gender: 1 is female (`playerGender` of the retail looks). The ctx's entry `0xea8`
/// (`FUN_14489c8b0`) asks for 1, and a condition of the upper body's sequences asks the entry
/// (`FUN_141833690`).
const LOOK_GENDER: (i64, u64) = (0x8, 0x1_406c_88c0);

/// The argument that holds what a handler is asked for, after the handler.
const ASKED: usize = 1;

/// The ctx's `InteractorComponent` handler (bus `FUN_1429fa820`; the constructor
/// `FUN_14490c8e0` stores the table `0x148399098` at `+0x98`).
const CTX_INTERACTOR: i64 = 0x110;
/// The address of the replicated state (`0x144912c00`: the handler's `+0x68` for the client).
const INTERACTOR_STATE: (i64, u64) = (0x8, 0x1_4491_2c00);
/// Whether the server let the interaction start, and it goes on: the handler's byte `+0x4b9`,
/// which `FUN_144918440` sets from the server's answer (message 3743) (ctx `0xe58`
/// `0x14489c640`).
const INTERACTOR_ACCEPTED: (i64, u64) = (0x68, 0x1_4491_4300);
/// The state in the handler, and in it the reference to the entity the player interacts with, a
/// `RemoteServerGDERef`: its id (`+0x10`), all zeros for none (`FUN_141721060`), and its name.
const INTERACTOR_STATE_AT: i64 = 0x68;
const INTERACTOR_TARGET: i64 = 0x10;
const INTERACTOR_TARGET_NAME: i64 = 0x20;
const VECTOR: u32 = 16;
/// `FUN_142c2f230`: (answer, entity, entry, target); asks the entity's storage handler (bus
/// `FUN_14289b3f0`, `GlobalStorageComponent`) its entry `0x180` about the interaction's target,
/// and says whether it has a handler. The ctx's entry `0x14d8` counts an interaction the player
/// asks for only while this is false, so it says that the target is open as a storage
/// (Inferred).
pub(super) const STORAGE_IS_OPEN: u64 = 0x1_42c2_f230;
/// The ctx's entry `0x12d0` (`FUN_1448a3d20`): (ctx, time step); looks for the target under the
/// aim mark and marks it on the client's own screen (`Hud.LocalPlayer.HasReticleTarget`). The
/// server has no screen, so it does nothing.
pub(super) const AIM_MARK: u64 = 0x1_448a_3d20;

/// The ctx's entries `0x908` (`FUN_1448ad540`: ctx, on, name, slot alias) and `0x1630`
/// (`FUN_14489f6c0`: ctx, name, slot alias): turn a glow of the weapon in the slot
/// (`power_charge`, `powder_charge`, `shot_charged`) on or off, and whether it is on. The script
/// asks the second only before it turns the glow on. The server draws nothing, so the first
/// does nothing and the second says no.
pub(super) const WEAPON_GLOW: u64 = 0x1_448a_d540;
pub(super) const WEAPON_GLOWS: u64 = 0x1_4489_f6c0;

/// The ctx's entry `0x1688` (`FUN_144897390`): (ctx); whether the player may ride a mount where
/// it is: not in a game mode the client's list bars mounts in (`FUN_145bf78e0`, the test of the
/// summon's own check `FUN_1438ed4a0`), nor in a war or an invasion while the console variables
/// for those are on.
pub(super) const MOUNT_ALLOWED: u64 = 0x1_4489_7390;

/// Where a component has the interface the ctx calls, and the `OwnershipMessageComponent`'s
/// (its constructor `FUN_143b3de80` stores the table `0x148281bc8`).
const COMPONENT_INTERFACE: i64 = 0x98;
/// Whether a message with the name CRC at the second argument came from a thing the player owns
/// (the pylon of the ice gauntlet: `pylon_spawn`) since the last step: the ALC's step
/// `FUN_144838490` clears the messages (`FUN_143b3faa0`). The ctx's entry `0x1440`
/// (`FUN_144899830`) asks it, the same read as `ActionConditionIfOwnershipMessageReceived`
/// (`FUN_142c411b0`).
const OWNERSHIP_MESSAGE_CAME: (i64, u64) = (0x8, 0x1_43b4_25b0);

/// What a player interacts with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Interaction {
    /// Nothing.
    #[default]
    None,
    /// An entity.
    Entity,
    /// An entity whose storage it has open.
    Storage,
}

/// A player's abilities, as the script asks for them. Each ability is the lowercase CRC-32 of
/// its id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerAbilities {
    /// The abilities learned in the held weapon's table.
    pub held: Vec<u32>,
    /// The abilities learned in any table.
    pub learned: Vec<u32>,
    /// The abilities that are on, whatever gives them.
    pub on: Vec<u32>,
    /// The hits in a row of each ability that counts them now.
    pub hits_in_a_row: BTreeMap<u32, u8>,
    /// The ability mapped to each ability key of the held weapon's table.
    pub mapped: [Option<u32>; MAX_MAPPED_SLOTS],
    /// A spell of the player lives that one of its abilities holds its condition for (the
    /// column `EnableHoldConditionIfTrackedSpellExistsOfType`: the pylon of `IceMagic_IcePylon`
    /// alone).
    pub tracked_spell_lives: bool,
}

impl PlayerAbilities {
    /// The input of `keys` for the slot `ability` is mapped to, when it is learned in the held
    /// weapon's table.
    fn key(&self, ability: u32, keys: [u32; MAX_MAPPED_SLOTS]) -> u32 {
        if !self.held.contains(&ability) {
            return NO_KEY;
        }
        self.mapped
            .iter()
            .zip(keys)
            .find_map(|(mapped, key)| (*mapped == Some(ability)).then_some(key))
            .unwrap_or(NO_KEY)
    }
}

/// The warfare a player takes part in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Warfare {
    /// A war.
    War,
    /// An invasion.
    Invasion,
}

impl Warfare {
    /// Each, with the game mode name its CRC is of.
    const NAMES: [(Self, &str); 2] = [(Self::War, "War"), (Self::Invasion, "Invasion")];
}

/// The game modes a player takes part in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerGameModes {
    /// The names of the modes other than warfare (`OutpostRush`), any case.
    pub modes: Vec<String>,
    /// Its warfare.
    pub warfare: Option<Warfare>,
    /// Its participant flags, as the component sends them.
    pub flags: [u8; PARTICIPANT_FLAGS_LEN],
}

/// The server's values of a player that the ctx's bus handlers answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerBuses {
    /// Its abilities.
    pub abilities: PlayerAbilities,
    /// It places a housing item.
    pub placing_housing: bool,
    /// It is in a housing plot.
    pub in_housing_plot: bool,
    /// Its auto traverse option is on.
    pub auto_traverse: bool,
    /// An accepted unstuck of it waits.
    pub unstuck: bool,
    /// Its game modes.
    pub game_modes: PlayerGameModes,
    /// It may not ride a mount where it is.
    pub mount_barred: bool,
    /// The name CRCs of the messages that came since the last record from the things it owns.
    pub ownership_messages: Vec<u32>,
    /// What it interacts with.
    pub interaction: Interaction,
    /// Its body touches another character that its collision does not ignore.
    pub touches_character: bool,
    /// It is female.
    pub female: bool,
}

/// Gives the ctx at `ctx` the handlers, and the `OwnershipMessageComponent` `messages` its
/// interface.
///
/// # Errors
///
/// Returns [`MachineError`] when the ctx cannot be written.
pub(super) fn make(
    host: &mut PlayerHost,
    ctx: Address,
    messages: Address,
) -> Result<(), MachineError> {
    let handlers: [(i64, &[(i64, u64)]); 8] = [
        (
            CTX_ABILITIES,
            &[
                ABILITY_KEY,
                ABILITY_HOLD_KEY,
                ABILITY_RELEASE_KEY,
                ABILITY_SMARTCAST,
                ABILITY_HELD_RANK,
                ABILITY_RANK,
                ABILITY_ON,
                ABILITY_HITS_IN_A_ROW,
                ABILITY_ACTION_CHANGES,
                ABILITY_ACTION_GOES_ON,
                ABILITY_AFTER_ACTION,
            ],
        ),
        (CTX_HOUSING, &[HOUSING_PLACING]),
        (CTX_TRAVERSAL, &[TRAVERSAL_AUTO]),
        (CTX_UNSTUCK, &[UNSTUCK_WAITS]),
        (
            CTX_GAME_MODES,
            &[
                GAME_MODE_FLAG,
                GAME_MODE_IN,
                GAME_MODE_OUTPOST_RUSH,
                GAME_MODE_ANY,
            ],
        ),
        (
            CTX_CONTROLLER,
            &[CONTROLLER_TOUCHES_CHARACTER, CONTROLLER_TOUCHES_STRUCTURE],
        ),
        (CTX_INTERACTOR, &[INTERACTOR_STATE, INTERACTOR_ACCEPTED]),
        (CTX_LOOK, &[LOOK_GENDER]),
    ];
    for (field, methods) in handlers {
        let handler = host.object();
        super::components::make_table(host, handler, methods)?;
        host.fill(ctx.at(field), QWORD, Value::Address(handler))?;
        if field == CTX_INTERACTOR {
            host.interactor = Some(handler);
        }
    }
    super::components::make_table(
        host,
        messages.at(COMPONENT_INTERFACE),
        &[OWNERSHIP_MESSAGE_CAME],
    )?;
    let buses = std::mem::take(&mut host.buses);
    set(host, buses)
}

/// Sets what the handlers say of the player.
///
/// # Errors
///
/// Returns [`MachineError`] when a handler cannot be written.
pub(super) fn set(host: &mut PlayerHost, buses: PlayerBuses) -> Result<(), MachineError> {
    if let Some(handler) = host.interactor {
        let state = handler.at(INTERACTOR_STATE_AT);
        let target = u128::from(buses.interaction != Interaction::None);
        host.fill(state.at(INTERACTOR_TARGET), VECTOR, Value::Bits(target))?;
        host.fill(state.at(INTERACTOR_TARGET_NAME), VECTOR, Value::Bits(0))?;
    }
    host.buses = buses;
    Ok(())
}

/// The answer to a call of a method [`make`] put in a table; `None` for any other call.
pub(super) fn answer(
    machine: &mut Machine<'_, PlayerHost>,
    target: Target,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    let Target::Code(Code::Function(method)) = target else {
        return None;
    };
    match method {
        AIM_MARK | WEAPON_GLOW | WEAPON_GLOWS => {
            return Some(Ok(Returned::integer(Value::Bits(0))));
        }
        _ if method == ABILITY_ACTION_CHANGES.1 => {
            return Some(Ok(Returned::integer(Value::Bits(0))));
        }
        STORAGE_IS_OPEN => return Some(storage_is_open(machine, arguments)),
        _ if method == ABILITY_ACTION_GOES_ON.1 => {
            let name = arguments.integers[ASKED].bits();
            return Some(name.map(|name| {
                let name = (name & u128::from(u32::MAX)) as u32;
                tell(machine, StepAction::ActionGoesOn(name))
            }));
        }
        _ if method == ABILITY_AFTER_ACTION.1 => {
            return Some(arguments.integers[ASKED].bits().map(|name| {
                match (name & u128::from(u32::MAX)) as u32 {
                    NO_ACTION => Returned::integer(Value::Bits(0)),
                    name => tell(machine, StepAction::AfterAction(name)),
                }
            }));
        }
        _ if method == INTERACTOR_STATE.1 => {
            let handler = arguments.integers[0].memory();
            let state = handler.map(|handler| Value::Address(handler.at(INTERACTOR_STATE_AT)));
            return Some(state.map(Returned::integer));
        }
        _ => {}
    }
    let host = &machine.host;
    let buses = &host.buses;
    let abilities = &buses.abilities;
    let asked = || Ok((arguments.integers[ASKED].bits()? & u128::from(u32::MAX)) as u32);
    let flag = |holds: bool| Ok(u32::from(holds));
    let input = |name: &str| {
        host.input_number(name_crc(name.as_bytes()))
            .unwrap_or(NO_KEY)
    };
    let value = match method {
        MOUNT_ALLOWED => flag(!buses.mount_barred),
        _ if method == ABILITY_KEY.1 => asked().map(|id| abilities.key(id, ABILITY_KEYS)),
        _ if method == ABILITY_HOLD_KEY.1 => asked().map(|id| {
            if id == name_crc(RUNE_ABILITY.as_bytes()) {
                input(RUNE_ABILITY_HOLD)
            } else {
                abilities.key(id, ABILITY_HOLD_KEYS)
            }
        }),
        _ if method == ABILITY_RELEASE_KEY.1 => asked().map(|id| {
            if id == name_crc(RUNE_ABILITY.as_bytes()) {
                input(RUNE_ABILITY_RELEASE)
            } else {
                abilities.key(id, ABILITY_RELEASES.map(input))
            }
        }),
        _ if method == ABILITY_SMARTCAST.1 => {
            let smartcast = &host.components.tables.smartcast_abilities;
            asked().and_then(|id| flag(smartcast.contains(&id)))
        }
        _ if method == ABILITY_HELD_RANK.1 => {
            asked().and_then(|id| flag(abilities.held.contains(&id)))
        }
        _ if method == ABILITY_RANK.1 => {
            asked().and_then(|id| flag(abilities.learned.contains(&id)))
        }
        _ if method == ABILITY_ON.1 => asked().and_then(|id| flag(abilities.on.contains(&id))),
        _ if method == ABILITY_HITS_IN_A_ROW.1 => asked().map(|id| {
            let hits = abilities.hits_in_a_row.get(&id);
            hits.copied().map_or(0, u32::from)
        }),
        _ if method == OWNERSHIP_MESSAGE_CAME.1 => {
            asked().and_then(|name| flag(buses.ownership_messages.contains(&name)))
        }
        _ if method == HOUSING_PLACING.1 => flag(buses.placing_housing),
        _ if method == TRAVERSAL_AUTO.1 => flag(buses.auto_traverse),
        _ if method == UNSTUCK_WAITS.1 => flag(buses.unstuck),
        _ if method == GAME_MODE_FLAG.1 => asked().and_then(|number| {
            let byte = buses.game_modes.flags.get((number / u8::BITS) as usize);
            flag(byte.is_some_and(|byte| byte >> (number % u8::BITS) & 1 == 1))
        }),
        _ if method == GAME_MODE_IN.1 => {
            asked().and_then(|mode| flag(in_game_mode(&buses.game_modes, mode)))
        }
        _ if method == GAME_MODE_OUTPOST_RUSH.1 => {
            let named = |name: &str| in_game_mode(&buses.game_modes, name_crc(name.as_bytes()));
            flag(OUTPOST_RUSH.into_iter().any(named))
        }
        IN_WAR => in_war(buses.game_modes.warfare, arguments).and_then(flag),
        _ if method == GAME_MODE_ANY.1 => asked().and_then(|warfare| {
            let modes = &buses.game_modes;
            let counts_warfare = warfare & u32::from(u8::MAX) != 0;
            flag(!modes.modes.is_empty() || (counts_warfare && modes.warfare.is_some()))
        }),
        _ if method == CONTROLLER_TOUCHES_CHARACTER.1 => flag(buses.touches_character),
        _ if method == CONTROLLER_TOUCHES_STRUCTURE.1 => flag(false),
        _ if method == LOOK_GENDER.1 => flag(buses.female),
        _ if method == INTERACTOR_ACCEPTED.1 => flag(buses.interaction != Interaction::None),
        _ => return None,
    };
    Some(value.map(|value| Returned::integer(Value::Bits(u128::from(value)))))
}

/// Runs [`STORAGE_IS_OPEN`].
fn storage_is_open(
    machine: &mut Machine<'_, PlayerHost>,
    arguments: &Arguments,
) -> Result<Returned, MachineError> {
    let open = machine.host.buses.interaction == Interaction::Storage;
    let answer = arguments.integers[0].memory()?;
    machine.write(answer, BYTE, Value::Bits(u128::from(open)))?;
    Ok(Returned::integer(Value::Bits(1)))
}

/// Answers [`IN_WAR`] for a player that takes part in `warfare`.
fn in_war(warfare: Option<Warfare>, arguments: &Arguments) -> Result<bool, MachineError> {
    let asked = match warfare {
        None => return Ok(false),
        Some(Warfare::War) => CHECK_PVP_WAR,
        Some(Warfare::Invasion) => CHECK_INVASION,
    };
    Ok(arguments.integers[asked].bits()? & u128::from(u8::MAX) != 0)
}

/// Whether a player in `modes` is in the game mode whose name CRC is `asked`.
fn in_game_mode(modes: &PlayerGameModes, asked: u32) -> bool {
    let warfare = Warfare::NAMES
        .into_iter()
        .find(|(_, name)| name_crc(name.as_bytes()) == asked);
    match warfare {
        Some((warfare, _)) => modes.warfare == Some(warfare),
        None => modes
            .modes
            .iter()
            .any(|mode| name_crc(mode.as_bytes()) == asked),
    }
}
