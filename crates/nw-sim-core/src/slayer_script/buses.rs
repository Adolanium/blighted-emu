// SPDX-License-Identifier: AGPL-3.0-or-later
//! The player's bus handlers that the script's ctx holds, answered from the server's state of
//! the player.
//!
//! The ctx constructor `FUN_144889e30` asks one bus for each of these fields for the handler of
//! the ALC's entity: a part of one of the player's components, with a function table of its own.
//! The class of each handler is the class whose constructor connects that part to the bus. The
//! server gives each handler a host object whose table's slots hold the client's own methods
//! ([`PlayerHost::interface`]), as [`super::components`] does.
//!
//! Only the slots that the script's calls of the ctx reach are here (tools repository
//! `slayer-ctx/slots.tsv`). Any other slot fails the read ([`MachineError::NoField`]).
//!
//! **Observed** (build 25810808) unless an item says otherwise.

use super::MachineError;
use super::library::name_crc;
use super::machine::{Arguments, Machine, Returned, Target};
use super::player::PlayerHost;
use super::value::{Address, Code, QWORD, Value};
use nw_messages::abilities::{ABILITY_HOLD_KEYS, ABILITY_KEYS, MAX_MAPPED_SLOTS};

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
/// The name of the heart rune's ability, which has no mapped slot, and the input action of its
/// hold (the client's input action list).
const RUNE_ABILITY: &str = "rune_ability";
const RUNE_ABILITY_HOLD: &str = "rune_ability_hold";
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
/// Whether the component's list of modes has one, or (the second argument set) the player is in
/// warfare. The ctx's entry `0x15b0` asks it for `Any`, with no warfare.
const GAME_MODE_ANY: (i64, u64) = (0x80, 0x1_432b_a6d0);

/// The ctx's `CharacterControllerComponent` handler (bus `FUN_141028850`; the constructor
/// `FUN_141611740` stores the table `0x1480374e0` at `+0x118`).
const CTX_CONTROLLER: i64 = 0x150;
/// Whether the body touched another character this step that its collision does not ignore. The
/// step `FUN_141108970` clears the flag, then asks the contact filter `FUN_141682ec0` about
/// each contact with a character's body (`FUN_1410f56f0`), which sets the flag for a contact it
/// keeps.
const CONTROLLER_TOUCHES_CHARACTER: (i64, u64) = (0xa8, 0x1_4168_7600);

/// The argument that holds what a handler is asked for, after the handler.
const ASKED: usize = 1;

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
    /// The ability mapped to each ability key of the held weapon's table.
    pub mapped: [Option<u32>; MAX_MAPPED_SLOTS],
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
}

/// The server's values of a player that the ctx's bus handlers answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerBuses {
    /// Its abilities.
    pub abilities: PlayerAbilities,
    /// It places a housing item.
    pub placing_housing: bool,
    /// Its auto traverse option is on.
    pub auto_traverse: bool,
    /// An accepted unstuck of it waits.
    pub unstuck: bool,
    /// Its game modes.
    pub game_modes: PlayerGameModes,
    /// Its body touches another character that its collision does not ignore.
    pub touches_character: bool,
}

/// Gives the ctx at `ctx` the handlers.
///
/// # Errors
///
/// Returns [`MachineError`] when the ctx cannot be written.
pub(super) fn make(host: &mut PlayerHost, ctx: Address) -> Result<(), MachineError> {
    let handlers: [(i64, &[(i64, u64)]); 6] = [
        (
            CTX_ABILITIES,
            &[
                ABILITY_KEY,
                ABILITY_HOLD_KEY,
                ABILITY_HELD_RANK,
                ABILITY_RANK,
                ABILITY_ON,
            ],
        ),
        (CTX_HOUSING, &[HOUSING_PLACING]),
        (CTX_TRAVERSAL, &[TRAVERSAL_AUTO]),
        (CTX_UNSTUCK, &[UNSTUCK_WAITS]),
        (CTX_GAME_MODES, &[GAME_MODE_IN, GAME_MODE_ANY]),
        (CTX_CONTROLLER, &[CONTROLLER_TOUCHES_CHARACTER]),
    ];
    for (field, methods) in handlers {
        let handler = host.object();
        host.interface(handler, methods)?;
        host.fill(ctx.at(field), QWORD, Value::Address(handler))?;
    }
    Ok(())
}

/// The answer to a call of a method [`make`] put in a table; `None` for any other call.
pub(super) fn answer(
    machine: &Machine<'_, PlayerHost>,
    target: Target,
    arguments: &Arguments,
) -> Option<Result<Returned, MachineError>> {
    let Target::Code(Code::Function(method)) = target else {
        return None;
    };
    let host = &machine.host;
    let buses = &host.buses;
    let abilities = &buses.abilities;
    let asked = || Ok((arguments.integers[ASKED].bits()? & u128::from(u32::MAX)) as u32);
    let flag = |holds: bool| Ok(u32::from(holds));
    let value = match method {
        ABILITY_DISABLED => flag(false),
        _ if method == ABILITY_KEY.1 => asked().map(|id| abilities.key(id, ABILITY_KEYS)),
        _ if method == ABILITY_HOLD_KEY.1 => asked().map(|id| {
            if id == name_crc(RUNE_ABILITY.as_bytes()) {
                host.input_number(name_crc(RUNE_ABILITY_HOLD.as_bytes()))
                    .unwrap_or(NO_KEY)
            } else {
                abilities.key(id, ABILITY_HOLD_KEYS)
            }
        }),
        _ if method == ABILITY_HELD_RANK.1 => {
            asked().and_then(|id| flag(abilities.held.contains(&id)))
        }
        _ if method == ABILITY_RANK.1 => {
            asked().and_then(|id| flag(abilities.learned.contains(&id)))
        }
        _ if method == ABILITY_ON.1 => asked().and_then(|id| flag(abilities.on.contains(&id))),
        _ if method == HOUSING_PLACING.1 => flag(buses.placing_housing),
        _ if method == TRAVERSAL_AUTO.1 => flag(buses.auto_traverse),
        _ if method == UNSTUCK_WAITS.1 => flag(buses.unstuck),
        _ if method == GAME_MODE_IN.1 => {
            asked().and_then(|mode| flag(in_game_mode(&buses.game_modes, mode)))
        }
        _ if method == GAME_MODE_ANY.1 => asked().and_then(|warfare| {
            let modes = &buses.game_modes;
            let counts_warfare = warfare & u32::from(u8::MAX) != 0;
            flag(!modes.modes.is_empty() || (counts_warfare && modes.warfare.is_some()))
        }),
        _ if method == CONTROLLER_TOUCHES_CHARACTER.1 => flag(buses.touches_character),
        _ => return None,
    };
    Some(value.map(|value| Returned::integer(Value::Bits(u128::from(value)))))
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
