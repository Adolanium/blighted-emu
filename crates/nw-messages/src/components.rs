// SPDX-License-Identifier: AGPL-3.0-or-later
//! Small replicated states with slot 0 only (component tables note, sections 1 to 3,
//! player-appearance note, section 3, and mob-cards note, section 2):
//! `MB::StaminaComponentReplicatedState` (type 4297),
//! `MB::CombatStatusComponentReplicatedState` (type 2913),
//! `MB::DelayedEventComponentReplicatedState` (type 3139),
//! `MB::LookTargetingComponentReplicatedState` (type 2443), `MB::ManaComponentReplicatedState`
//! (type 1652), `MB::DamageReceiverComponentReplicatedState` (type 1528) and
//! `MB::GatherableControllerReplicatedState` (type 12), `MB::InteractReplicatedState`
//! (type 2930) and the player's currency (type 3786). Each table ends every reached captured
//! body of its class.

use crate::alc::{half_bits, half_value};
use crate::items::FullList;
use crate::slots::{SLOT_0, children_mask, read_slot_0, write_children, write_known};
use crate::wire::{MessageError, Reader, Writer};

/// Type index of `MB::StaminaComponentReplicatedState`.
pub const STAMINA_TYPE_INDEX: u64 = 4297;
/// Type index of `MB::CombatStatusComponentReplicatedState`.
pub const COMBAT_STATUS_TYPE_INDEX: u64 = 2913;
/// Type index of `MB::DelayedEventComponentReplicatedState`.
pub const DELAYED_EVENT_TYPE_INDEX: u64 = 3139;
/// Type index of `MB::ManaComponentReplicatedState`.
pub const MANA_TYPE_INDEX: u64 = 1652;
/// Type index of `MB::DamageReceiverComponentReplicatedState`.
pub const DAMAGE_RECEIVER_TYPE_INDEX: u64 = 1528;
/// Type index of `MB::GatherableControllerReplicatedState`.
pub const GATHERABLE_CONTROLLER_TYPE_INDEX: u64 = 12;
/// Type index of `MB::InteractReplicatedState`.
pub const INTERACT_TYPE_INDEX: u64 = 2930;
/// Type index of the player's currency state (own player component 60).
pub const CURRENCY_TYPE_INDEX: u64 = 3786;
/// The own player component of the currency.
pub const CURRENCY_COMPONENT: u64 = 60;
/// Type index of `MB::BossPhaseComponentReplicatedState`.
pub const BOSS_PHASE_TYPE_INDEX: u64 = 403;
/// The slot byte and child mask of a boss phase change: slot 0, child 0 (the phase) only.
const BOSS_PHASE_CHANGE_HEAD: [u8; 2] = [0x01, 0x01];

/// Type index of `MB::LookTargetingComponentReplicatedState`.
pub const LOOK_TARGETING_TYPE_INDEX: u64 = 2443;
/// Children of the look targeting state: `currentLookAtTarget` (packet catalog field note).
const LOOK_TARGETING_CHILDREN: u8 = 1;

/// The body of a `MB::BossPhaseComponentReplicatedState` change to boss phase `phase`: child 0
/// as a big-endian `u32` (retail Thorpe: `01 01 00000001` at his intermission, `01 01 00000003`
/// at his end; child 1, a byte, only comes with the card).
pub fn boss_phase_change(phase: u32) -> Vec<u8> {
    [&BOSS_PHASE_CHANGE_HEAD[..], &phase.to_be_bytes()].concat()
}
/// Full stamina and mana of a player: 100 on the captured first bodies (vitals row `Player`).
const PLAYER_POOL: f32 = 100.0;
/// A stamina or mana value of 0 on the captured first bodies (`winded`, `regen`, `regenDelay`).
const NONE_YET: f32 = 0.0;
/// A multiplier or rate of 1 on the captured first bodies (`multMax`, `multRegen`, `regenRate`).
const UNIT_RATE: f32 = 1.0;
const COMBAT_STATUS_CHILDREN: u8 = 4;
const DELAYED_EVENT_CHILDREN: u8 = 2;
/// Children of the damage receiver: `isBlockActive` (a flag), `blockWeaponSlotAlias` and
/// `debugCritChance` (names from the packet catalog field note; the last two are four bytes each per
/// the damage-events note).
const DAMAGE_RECEIVER_CHILDREN: u8 = 3;
/// The `blockWeaponSlotAlias` of a player's first damage receiver state (retail own card).
const PLAYER_BLOCK_WEAPON_SLOT_ALIAS: u32 = 0x20;
/// The sized child of the gatherable controller: `gatherableState` (a byte). The width of child 1
/// (`replenishTime`) is Unknown, so a body that sets it is not read.
const GATHERABLE_CONTROLLER_CHILDREN: u8 = 1;
/// Children of the interact state (names from `FUN_1435e3ce0`): `Enabled` (a byte; retail
/// `01 01 00` on a taken bag and a depleted node, `01 01 01` on a node that grew back),
/// `HasInteractors` (a `u32`; retail loot bag `01 02 00000001` while it is opened) and
/// `CooldownUpdates` (a replicated vector of [`InteractCooldown`]).
const INTERACT_CHILDREN: u8 = 3;
const INTERACT_ENABLED_CHILD: u8 = 0;
const INTERACT_INTERACTORS_CHILD: u8 = 1;
const INTERACT_COOLDOWNS_CHILD: u8 = 2;
/// The sized child of the currency: child 0, the coins (a `u64`; beach-quests note: retail
/// `01 01 0000000000000177`, 375 coins after two quest rewards). The other children are Unknown.
const CURRENCY_CHILDREN: u8 = 1;

/// `MB::StaminaComponentReplicatedState`: six big-endian `f32` children (`FUN_14671a230`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StaminaState {
    /// `cur`.
    pub cur: Option<f32>,
    /// `max`.
    pub max: Option<f32>,
    /// `winded`.
    pub winded: Option<f32>,
    /// `regen`.
    pub regen: Option<f32>,
    /// `multMax`.
    pub mult_max: Option<f32>,
    /// `multRegen`.
    pub mult_regen: Option<f32>,
}

impl StaminaState {
    /// The first stamina of a player, as the usual 26-byte captured first body: 100 of 100, not
    /// winded, rates 1.
    pub const fn player() -> Self {
        Self {
            cur: Some(PLAYER_POOL),
            max: Some(PLAYER_POOL),
            winded: Some(NONE_YET),
            regen: Some(NONE_YET),
            mult_max: Some(UNIT_RATE),
            mult_regen: Some(UNIT_RATE),
        }
    }

    /// Reads the state from the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early or has a slot or child the table has
    /// not.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let [cur, max, winded, regen, mult_max, mult_regen] = read_floats(reader, "stamina")?;
        Ok(Self {
            cur,
            max,
            winded,
            regen,
            mult_max,
            mult_regen,
        })
    }

    /// Writes the state for the bundle path.
    pub fn write(&self, writer: &mut Writer) {
        let values = [
            self.cur,
            self.max,
            self.winded,
            self.regen,
            self.mult_max,
            self.mult_regen,
        ];
        write_floats(writer, &values);
    }
}

/// `MB::CombatStatusComponentReplicatedState` (`FUN_1466f1f10`): two flags, two big-endian
/// `u64` time points.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CombatStatusState {
    /// `replicatedInCombatFlag`.
    pub in_combat: Option<bool>,
    /// `replicatedInPvpCombatFlag`.
    pub in_pvp_combat: Option<bool>,
    /// `replicatedCombatLoggedOutTimePoint`.
    pub logged_out_time: Option<u64>,
    /// `replicatedCombatConcludedTimePoint`.
    pub concluded_time: Option<u64>,
}

impl CombatStatusState {
    /// Reads the state from the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early, a flag is not 0 or 1, or a slot or
    /// child is not in the table.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let mut state = Self::default();
        read_slot_0(
            reader,
            "combat status",
            COMBAT_STATUS_CHILDREN,
            |reader, child| {
                match child {
                    0 => state.in_combat = Some(reader.boolean()?),
                    1 => state.in_pvp_combat = Some(reader.boolean()?),
                    2 => state.logged_out_time = Some(reader.u64()?),
                    _ => state.concluded_time = Some(reader.u64()?),
                }
                Ok(())
            },
        )?;
        Ok(state)
    }

    /// Writes the state for the bundle path.
    pub fn write(&self, writer: &mut Writer) {
        let present = [
            self.in_combat.is_some(),
            self.in_pvp_combat.is_some(),
            self.logged_out_time.is_some(),
            self.concluded_time.is_some(),
        ];
        write_known(
            writer,
            children_mask(&present),
            COMBAT_STATUS_CHILDREN,
            |writer, child| {
                match child {
                    0 => self.in_combat.map(|flag| writer.boolean(flag)),
                    1 => self.in_pvp_combat.map(|flag| writer.boolean(flag)),
                    2 => self.logged_out_time.map(|time| writer.u64(time)),
                    _ => self.concluded_time.map(|time| writer.u64(time)),
                };
            },
        );
    }
}

/// `MB::DelayedEventComponentReplicatedState` (`FUN_143066370`): a binary16 of seconds and a
/// flag. Observed (Dynasty Shipyard cave monolith, dungeon gates note 2026-11-11): `4300` (3.5)
/// and `2e66` (0.1) on two events triggered at 140.084, completed at 143.602 and 140.200, and
/// the loot bag's `59a0` (180 s) life.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DelayedEventState {
    /// `totalDelayDuration`, seconds.
    pub total_delay_s: Option<f32>,
    /// `delayedEventCompleted`.
    pub completed: Option<bool>,
}

impl DelayedEventState {
    /// Reads the state from the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early, the flag is not 0 or 1, or a slot or
    /// child is not in the table.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let mut state = Self::default();
        read_slot_0(
            reader,
            "delayed event",
            DELAYED_EVENT_CHILDREN,
            |reader, child| {
                if child == 0 {
                    state.total_delay_s = Some(half_value(reader.u16()?));
                } else {
                    state.completed = Some(reader.boolean()?);
                }
                Ok(())
            },
        )?;
        Ok(state)
    }

    /// Writes the state for the bundle path.
    pub fn write(&self, writer: &mut Writer) {
        let present = [self.total_delay_s.is_some(), self.completed.is_some()];
        write_known(
            writer,
            children_mask(&present),
            DELAYED_EVENT_CHILDREN,
            |writer, child| {
                match child {
                    0 => self.total_delay_s.map(|delay| writer.u16(half_bits(delay))),
                    _ => self.completed.map(|completed| writer.boolean(completed)),
                };
            },
        );
    }
}

/// `MB::LookTargetingComponentReplicatedState`: what a creature looks at. Retail: each of the 10
/// creatures of the tutorial, right after it first picked the player (2415), sent
/// `01 01 bfa96f3ea2e36a5a`, the player's facet entity as a big-endian `u64`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LookTargetingState {
    /// `currentLookAtTarget`: a facet entity.
    pub target: Option<u64>,
}

impl LookTargetingState {
    /// Reads the state from the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early or a slot or child is not in the table.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let mut state = Self::default();
        read_slot_0(
            reader,
            "look targeting",
            LOOK_TARGETING_CHILDREN,
            |reader, _| {
                state.target = Some(reader.u64()?);
                Ok(())
            },
        )?;
        Ok(state)
    }

    /// Writes the state for the bundle path.
    pub fn write(&self, writer: &mut Writer) {
        write_known(
            writer,
            children_mask(&[self.target.is_some()]),
            LOOK_TARGETING_CHILDREN,
            |writer, _| {
                self.target.map(|target| writer.u64(target));
            },
        );
    }
}

/// `Javelin::PaperdollSlotAlias` `ACTIVE_MAIN_HAND_WEAPON`: the main-hand weapon blocks
/// (client enum `FUN_145cac380`, Observed).
pub const ACTIVE_MAIN_HAND_WEAPON_ALIAS: u32 = 0x34;
/// `Javelin::PaperdollSlotAlias` `ACTIVE_OFF_HAND_WEAPON`: the shield blocks (client enum
/// `FUN_145cac380`, Observed).
pub const ACTIVE_OFF_HAND_WEAPON_ALIAS: u32 = 0x37;

/// A player's block as its client and the others get it (damage receiver slot 0), with the
/// retail rule of its weapon slot alias (all 1,267 retail ledgers, own and other players):
/// a block goes up with the shield's alias when a shield is drawn with the weapon, else the
/// main hand's (10,163 of 10,170); it goes down with the shield's alias unless it went up in an
/// attack or ability (8,555 of 8,694); the alias goes in a change only when it changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerBlock {
    /// `isBlockActive`.
    pub active: bool,
    /// `blockWeaponSlotAlias`.
    pub alias: u32,
    /// The block went up in an attack or ability.
    in_action: bool,
}

impl Default for PlayerBlock {
    /// A new player: no block, the card's alias.
    fn default() -> Self {
        Self {
            active: false,
            alias: PLAYER_BLOCK_WEAPON_SLOT_ALIAS,
            in_action: false,
        }
    }
}

impl PlayerBlock {
    /// The block `active` with the alias `alias`, as a sim next door sent it.
    pub const fn of(active: bool, alias: u32) -> Self {
        Self {
            active,
            alias,
            in_action: false,
        }
    }

    /// The block after a tick where it is `active`, with a shield drawn with the weapon
    /// (`shield`), in an attack or ability (`in_action`).
    #[must_use]
    pub const fn next(self, active: bool, shield: bool, in_action: bool) -> Self {
        match (self.active, active) {
            (false, true) => Self {
                active,
                alias: if shield {
                    ACTIVE_OFF_HAND_WEAPON_ALIAS
                } else {
                    ACTIVE_MAIN_HAND_WEAPON_ALIAS
                },
                in_action,
            },
            (true, false) => Self {
                active,
                alias: if self.in_action {
                    self.alias
                } else {
                    ACTIVE_OFF_HAND_WEAPON_ALIAS
                },
                in_action: false,
            },
            _ => self,
        }
    }

    /// The whole state, for a card.
    pub const fn state(self) -> DamageReceiverState {
        DamageReceiverState {
            is_block_active: Some(self.active),
            block_weapon_slot_alias: Some(self.alias),
            debug_crit_chance: None,
        }
    }

    /// The change from `seen`: the block, and the alias when it changed; `None` for none.
    pub fn change_from(self, seen: Self) -> Option<DamageReceiverState> {
        (self.active != seen.active).then_some(DamageReceiverState {
            is_block_active: Some(self.active),
            block_weapon_slot_alias: (self.alias != seen.alias).then_some(self.alias),
            debug_crit_chance: None,
        })
    }
}

/// `MB::DamageReceiverComponentReplicatedState`: whether a block is up and with which weapon slot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DamageReceiverState {
    /// `isBlockActive`.
    pub is_block_active: Option<bool>,
    /// `blockWeaponSlotAlias`.
    pub block_weapon_slot_alias: Option<u32>,
    /// `debugCritChance`, kept as its four raw big-endian bytes.
    pub debug_crit_chance: Option<u32>,
}

impl DamageReceiverState {
    /// The first state of a player (retail own card: `01 03 00 00000020`, not blocking, block
    /// weapon slot alias 0x20).
    pub const fn player() -> Self {
        Self {
            is_block_active: Some(false),
            block_weapon_slot_alias: Some(PLAYER_BLOCK_WEAPON_SLOT_ALIAS),
            debug_crit_chance: None,
        }
    }

    /// Reads the state from the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early or a slot or child is not in the table.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let mut state = Self::default();
        read_slot_0(
            reader,
            "damage receiver",
            DAMAGE_RECEIVER_CHILDREN,
            |reader, child| {
                match child {
                    0 => state.is_block_active = Some(reader.boolean()?),
                    1 => state.block_weapon_slot_alias = Some(reader.u32()?),
                    _ => state.debug_crit_chance = Some(reader.u32()?),
                }
                Ok(())
            },
        )?;
        Ok(state)
    }

    /// Writes the state for the bundle path.
    pub fn write(&self, writer: &mut Writer) {
        let present = [
            self.is_block_active.is_some(),
            self.block_weapon_slot_alias.is_some(),
            self.debug_crit_chance.is_some(),
        ];
        write_known(
            writer,
            children_mask(&present),
            DAMAGE_RECEIVER_CHILDREN,
            |writer, child| {
                match child {
                    0 => self.is_block_active.map(|active| writer.boolean(active)),
                    1 => self.block_weapon_slot_alias.map(|alias| writer.u32(alias)),
                    _ => self.debug_crit_chance.map(|chance| writer.u32(chance)),
                };
            },
        );
    }
}

/// `gatherableState` Depleted (client enum): a skinned corpse, an open gate or door (Observed:
/// the Amrine boss door's `020c010108` at 356.931, dungeon gates note 2026-11-11).
pub const DEPLETED_GATHERABLE: u8 = 8;
/// `gatherableState` Healthy (client enum): a living mob's remains, a node that grew back, a
/// closed or sealed gate (Observed: the Amrine boss door's `020c010104` at 349.098).
pub const HEALTHY_GATHERABLE: u8 = 4;
/// `gatherableState` Locked (client enum, `FUN_143379db0`): a gate or plate nobody can use.
pub const LOCKED_GATHERABLE: u8 = 0x80;

/// `MB::GatherableControllerReplicatedState`: the state of a gatherable or of a creature's
/// gatherable remains (4 on every living mob of the captures).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GatherableControllerState {
    /// `gatherableState`.
    pub gatherable_state: Option<u8>,
}

impl GatherableControllerState {
    /// Reads the state from the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early or sets the unsized child 1.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let mut state = Self::default();
        read_slot_0(
            reader,
            "gatherable controller",
            GATHERABLE_CONTROLLER_CHILDREN,
            |reader, _| {
                state.gatherable_state = Some(reader.u8()?);
                Ok(())
            },
        )?;
        Ok(state)
    }

    /// Writes the state for the bundle path.
    pub fn write(&self, writer: &mut Writer) {
        write_known(
            writer,
            children_mask(&[self.gatherable_state.is_some()]),
            GATHERABLE_CONTROLLER_CHILDREN,
            |writer, _| {
                self.gatherable_state.map(|state| writer.u8(state));
            },
        );
    }
}

/// `MB::InteractReplicatedState`: whether an object can be interacted with now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InteractState {
    /// Child 0, `Enabled`.
    pub enabled: Option<bool>,
    /// Child 1, `HasInteractors`.
    pub has_interactors: Option<u32>,
}

impl InteractState {
    /// Reads the state from the bundle path, with the `CooldownUpdates` child when the body
    /// sets it.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early or its cooldown list is a delta.
    pub fn read(
        reader: &mut Reader<'_>,
    ) -> Result<(Self, Option<FullList<InteractCooldown>>), MessageError> {
        let mut state = Self::default();
        let mut cooldown_updates = None;
        read_slot_0(reader, "interact", INTERACT_CHILDREN, |reader, child| {
            match child {
                INTERACT_ENABLED_CHILD => state.enabled = Some(reader.u8()? != 0),
                INTERACT_INTERACTORS_CHILD => state.has_interactors = Some(reader.u32()?),
                _ => cooldown_updates = Some(FullList::read(reader, InteractCooldown::read)?),
            }
            Ok(())
        })?;
        Ok((state, cooldown_updates))
    }

    /// The child mask of the state, with child 2 when `cooldown_updates`.
    fn children(&self, cooldown_updates: bool) -> u16 {
        children_mask(&[
            self.enabled.is_some(),
            self.has_interactors.is_some(),
            cooldown_updates,
        ])
    }

    /// Writes child 0 or 1.
    fn write_child(&self, writer: &mut Writer, child: u8) {
        if child == INTERACT_ENABLED_CHILD {
            self.enabled.map(|enabled| writer.u8(u8::from(enabled)));
        } else {
            self.has_interactors.map(|count| writer.u32(count));
        }
    }

    /// Writes the state for the bundle path.
    pub fn write(&self, writer: &mut Writer) {
        write_known(
            writer,
            self.children(false),
            INTERACT_CHILDREN,
            |writer, child| self.write_child(writer, child),
        );
    }
}

/// One entry of the interact state's `CooldownUpdates`: a big-endian `u32` and a big-endian
/// `u64` (the element writers `FUN_140876e70` and `FUN_140877280` of the vector's delta writer
/// `FUN_1435e7de0`).
///
/// Observed (every 2930 body of the capture index that sets child 2: 526 bodies of 12 ledgers,
/// each in the full form with one entry): the `u64` is the end of the cooldown in ns since
/// 1970-01-01, the use time plus 20 s on a fire barrel dropper and a vat (`OPR_TEST3` 1714.326 s,
/// `joining_defending_war_2` 124.741, 180.041, 1436.598 and 1458.199 s), plus 90 s on a horn
/// (`invasion-71657c7d8159622a` 95.691 s) and plus 1 s on the `AddAmmo` of the Isle of Night
/// ballista (`ION-a9280e800e2eccdc` 532.259 s). The `u32` is 0 on the dropper, the vat and the
/// horn and 1 on the ballista. Inferred: it is the index of the cooldown's option in the interact
/// component's `m_interactOptionEntities` (`DropFlameBarrel` is the first option of the dropper
/// and the vat, `RaidMonarchsBluffs00AddAmmo` the second of the ballista).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractCooldown {
    /// The index of the option on cooldown.
    pub option: u32,
    /// When the cooldown ends: ns since 1970-01-01.
    pub ends_unix_ns: u64,
}

impl InteractCooldown {
    fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        Ok(Self {
            option: reader.u32()?,
            ends_unix_ns: reader.u64()?,
        })
    }

    fn write(&self, writer: &mut Writer) {
        writer.u32(self.option).u64(self.ends_unix_ns);
    }
}

/// `MB::InteractReplicatedState` with its child 2, `CooldownUpdates`: a body of an object
/// whose option went on cooldown, and its cards after that (Observed: the entity cards of a used
/// dropper keep its last cooldown, `joining_defending_war_2` 165.349 s, 20.55 s after its end).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InteractCooldownState {
    /// Children 0 and 1.
    pub interact: InteractState,
    /// Child 2, in the full form (Observed: every retail body).
    pub cooldown_updates: FullList<InteractCooldown>,
}

impl InteractCooldownState {
    /// Writes the state for the bundle path.
    ///
    /// # Errors
    ///
    /// Never fails today; the list writer's form keeps the signature of the other lists.
    pub fn write(&self, writer: &mut Writer) -> Result<(), MessageError> {
        writer.u8(SLOT_0);
        let children = self.interact.children(true);
        write_children(writer, children, INTERACT_CHILDREN, |writer, child| {
            if child != INTERACT_COOLDOWNS_CHILD {
                self.interact.write_child(writer, child);
                return Ok(());
            }
            self.cooldown_updates.write(writer, |writer, cooldown| {
                cooldown.write(writer);
                Ok(())
            })
        })
    }
}

/// The player's currency: its coins.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CurrencyState {
    /// Child 0, the coins.
    pub coins: Option<u64>,
}

impl CurrencyState {
    /// The state of a player with `coins` coins.
    pub const fn of(coins: u64) -> Self {
        Self { coins: Some(coins) }
    }

    /// Reads the state from the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early or sets an unsized child.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let mut state = Self::default();
        read_slot_0(reader, "currency", CURRENCY_CHILDREN, |reader, _| {
            state.coins = Some(reader.u64()?);
            Ok(())
        })?;
        Ok(state)
    }

    /// Writes the state for the bundle path.
    pub fn write(&self, writer: &mut Writer) {
        write_known(
            writer,
            children_mask(&[self.coins.is_some()]),
            CURRENCY_CHILDREN,
            |writer, _| {
                self.coins.map(|coins| writer.u64(coins));
            },
        );
    }
}

/// `MB::ManaComponentReplicatedState` (`FUN_1467088c0`): four big-endian `f32` children. The
/// names of the first two are Unknown (short strings the decompiler does not show); both are 100
/// on the captured first bodies.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ManaState {
    /// Child 0 (name Unknown).
    pub first: Option<f32>,
    /// Child 1 (name Unknown).
    pub second: Option<f32>,
    /// `regenDelay`.
    pub regen_delay: Option<f32>,
    /// `regenRate`.
    pub regen_rate: Option<f32>,
}

impl ManaState {
    /// The first mana state of a player, as the usual 18-byte captured first body: 100, 100,
    /// delay 0, rate 1.
    pub const fn player() -> Self {
        Self {
            first: Some(PLAYER_POOL),
            second: Some(PLAYER_POOL),
            regen_delay: Some(NONE_YET),
            regen_rate: Some(UNIT_RATE),
        }
    }

    /// Reads the state from the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early or has a slot or child the table has
    /// not.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let [first, second, regen_delay, regen_rate] = read_floats(reader, "mana")?;
        Ok(Self {
            first,
            second,
            regen_delay,
            regen_rate,
        })
    }

    /// Writes the state for the bundle path.
    pub fn write(&self, writer: &mut Writer) {
        write_floats(
            writer,
            &[self.first, self.second, self.regen_delay, self.regen_rate],
        );
    }
}

/// Reads slot 0 of a class whose `N` children are all big-endian `f32`.
fn read_floats<const N: usize>(
    reader: &mut Reader<'_>,
    field: &'static str,
) -> Result<[Option<f32>; N], MessageError> {
    let mut values = [None; N];
    // The tables have at most 7 children.
    read_slot_0(reader, field, N as u8, |reader, child| {
        values[usize::from(child)] = Some(reader.f32()?);
        Ok(())
    })?;
    Ok(values)
}

/// Writes slot 0 of a class whose children are all big-endian `f32`.
fn write_floats(writer: &mut Writer, values: &[Option<f32>]) {
    let present: Vec<bool> = values.iter().map(Option::is_some).collect();
    // The tables have at most 7 children.
    write_known(
        writer,
        children_mask(&present),
        values.len() as u8,
        |writer, child| {
            if let Some(value) = values[usize::from(child)] {
                writer.f32(value);
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_boss_phase_change_is_the_retail_body() {
        // Retail Thorpe (493283 and 546981 of the tutorial capture).
        assert_eq!(boss_phase_change(1), [0x01, 0x01, 0, 0, 0, 0x01]);
        assert_eq!(boss_phase_change(3), [0x01, 0x01, 0, 0, 0, 0x03]);
    }

    #[test]
    fn a_look_target_is_the_retail_body() {
        // Retail sailor 1 at 35050 of the tutorial capture: `0101bfa96f3ea2e36a5a`.
        const RETAIL: [u8; 10] = [0x01, 0x01, 0xbf, 0xa9, 0x6f, 0x3e, 0xa2, 0xe3, 0x6a, 0x5a];
        let state = LookTargetingState {
            target: Some(0xbfa9_6f3e_a2e3_6a5a),
        };
        assert_eq!(encoded(|writer| state.write(writer)), RETAIL);
        let mut reader = Reader::new(&RETAIL);
        assert_eq!(LookTargetingState::read(&mut reader).expect("read"), state);
        assert!(reader.is_empty());
    }

    const STAMINA: f32 = 120.5;
    const TIME_POINT: u64 = 0x0102_0304_0506_0708;

    fn encoded(write: impl FnOnce(&mut Writer)) -> Vec<u8> {
        let mut writer = Writer::new();
        write(&mut writer);
        writer.finish()
    }

    fn finite() -> impl Strategy<Value = Option<f32>> {
        proptest::option::of(-1.0e9_f32..1.0e9_f32)
    }

    proptest! {
        #[test]
        fn stamina_round_trips(
            (cur, max, winded) in (finite(), finite(), finite()),
            (regen, mult_max, mult_regen) in (finite(), finite(), finite()),
        ) {
            let state = StaminaState { cur, max, winded, regen, mult_max, mult_regen };
            let bytes = encoded(|writer| state.write(writer));
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(StaminaState::read(&mut reader).expect("read"), state);
            prop_assert!(reader.is_empty());
        }

        #[test]
        fn combat_status_round_trips(
            in_combat in proptest::option::of(any::<bool>()),
            in_pvp_combat in proptest::option::of(any::<bool>()),
            logged_out_time in proptest::option::of(any::<u64>()),
            concluded_time in proptest::option::of(any::<u64>()),
        ) {
            let state = CombatStatusState { in_combat, in_pvp_combat, logged_out_time, concluded_time };
            let bytes = encoded(|writer| state.write(writer));
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(CombatStatusState::read(&mut reader).expect("read"), state);
            prop_assert!(reader.is_empty());
        }

        #[test]
        fn delayed_event_round_trips(
            total_delay_s in proptest::option::of(
                any::<u16>().prop_map(half_value).prop_filter("a finite delay", |delay| delay.is_finite()),
            ),
            completed in proptest::option::of(any::<bool>()),
        ) {
            let state = DelayedEventState { total_delay_s, completed };
            let bytes = encoded(|writer| state.write(writer));
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(DelayedEventState::read(&mut reader).expect("read"), state);
            prop_assert!(reader.is_empty());
        }
    }

    #[test]
    fn stamina_children_are_floats_in_table_order() {
        let mut bytes = vec![0x01, 0b10_0010];
        bytes.extend(STAMINA.to_be_bytes());
        bytes.extend(STAMINA.to_be_bytes());
        let state = StaminaState::read(&mut Reader::new(&bytes)).expect("read");
        assert_eq!(
            (state.max, state.mult_regen),
            (Some(STAMINA), Some(STAMINA))
        );
        assert_eq!(state.cur, None);
    }

    #[test]
    fn combat_status_flags_then_time_points() {
        let mut bytes = vec![0x01, 0b1001, 1];
        bytes.extend(TIME_POINT.to_be_bytes());
        let state = CombatStatusState::read(&mut Reader::new(&bytes)).expect("read");
        assert_eq!(
            (state.in_combat, state.concluded_time),
            (Some(true), Some(TIME_POINT))
        );
    }

    #[test]
    fn a_combat_flag_above_one_is_refused() {
        assert!(CombatStatusState::read(&mut Reader::new(&[0x01, 0b01, 2])).is_err());
    }

    /// The bytes of the change of `block` from `seen`.
    fn block_change_bytes(block: PlayerBlock, seen: PlayerBlock) -> Option<Vec<u8>> {
        block.change_from(seen).map(|change| {
            let mut writer = Writer::new();
            change.write(&mut writer);
            writer.finish()
        })
    }

    /// Retail own and other players (all ledgers): a block without a shield goes up with
    /// `01 03 01 00000034` and down with `01 03 00 00000037`; the next one up sends the main
    /// hand again.
    #[test]
    fn a_block_without_a_shield_toggles_the_main_and_off_hand_aliases() {
        let card = PlayerBlock::default();
        let up = card.next(true, false, false);
        assert_eq!(
            block_change_bytes(up, card),
            Some(vec![0x01, 0x03, 0x01, 0x00, 0x00, 0x00, 0x34])
        );
        let down = up.next(false, false, false);
        assert_eq!(
            block_change_bytes(down, up),
            Some(vec![0x01, 0x03, 0x00, 0x00, 0x00, 0x00, 0x37])
        );
        let again = down.next(true, false, false);
        assert_eq!(again.alias, ACTIVE_MAIN_HAND_WEAPON_ALIAS);
        assert_eq!(block_change_bytes(down, down), None, "no change, nothing");
    }

    /// Retail: with a shield drawn the alias is the off hand's; once sent, the block goes alone
    /// (`01 01 01`, `01 01 00`).
    #[test]
    fn a_shield_block_sends_the_off_hand_alias_once() {
        let card = PlayerBlock::default();
        let up = card.next(true, true, false);
        assert_eq!(
            block_change_bytes(up, card),
            Some(vec![0x01, 0x03, 0x01, 0x00, 0x00, 0x00, 0x37])
        );
        let down = up.next(false, true, false);
        assert_eq!(block_change_bytes(down, up), Some(vec![0x01, 0x01, 0x00]));
        let again = down.next(true, true, false);
        assert_eq!(
            block_change_bytes(again, down),
            Some(vec![0x01, 0x01, 0x01])
        );
    }

    /// Retail: a block that went up in an attack or ability goes down with the block alone
    /// (1,879 + 420 of them).
    #[test]
    fn a_block_from_an_attack_keeps_its_alias() {
        let up = PlayerBlock::default().next(true, false, true);
        let down = up.next(false, false, false);
        assert_eq!(block_change_bytes(down, up), Some(vec![0x01, 0x01, 0x00]));
        assert_eq!(down.alias, ACTIVE_MAIN_HAND_WEAPON_ALIAS);
    }

    #[test]
    fn mob_damage_receiver_and_gatherable_are_the_retail_bodies() {
        // A retail sailor (mob-cards note, section 2.1).
        const RETAIL_DAMAGE_RECEIVER: [u8; 7] = [0x01, 0x03, 0x00, 0x00, 0x00, 0x00, 0x20];
        const RETAIL_GATHERABLE: [u8; 3] = [0x01, 0x01, 0x04];
        let receiver =
            DamageReceiverState::read(&mut Reader::new(&RETAIL_DAMAGE_RECEIVER)).expect("read");
        assert_eq!(
            receiver,
            DamageReceiverState {
                is_block_active: Some(false),
                block_weapon_slot_alias: Some(0x20),
                debug_crit_chance: None,
            }
        );
        let mut writer = Writer::new();
        receiver.write(&mut writer);
        assert_eq!(writer.finish(), RETAIL_DAMAGE_RECEIVER);
        let gatherable =
            GatherableControllerState::read(&mut Reader::new(&RETAIL_GATHERABLE)).expect("read");
        assert_eq!(gatherable.gatherable_state, Some(4));
        let mut writer = Writer::new();
        gatherable.write(&mut writer);
        assert_eq!(writer.finish(), RETAIL_GATHERABLE);
    }

    #[test]
    fn the_currency_is_its_coins() {
        // Retail after the second quest reward: 375 coins (beach-quests note).
        const RETAIL: [u8; 10] = [0x01, 0x01, 0, 0, 0, 0, 0, 0, 0x01, 0x77];
        const COINS: u64 = 375;
        let state = CurrencyState::read(&mut Reader::new(&RETAIL)).expect("read");
        assert_eq!(state, CurrencyState::of(COINS));
        let mut writer = Writer::new();
        state.write(&mut writer);
        assert_eq!(writer.finish(), RETAIL);
    }

    #[test]
    fn the_interact_state_is_its_enabled_flag() {
        // Retail: a taken bag and a depleted node, then a node that grew back.
        for (body, enabled) in [([0x01, 0x01, 0x00], false), ([0x01, 0x01, 0x01], true)] {
            let (state, cooldowns) = InteractState::read(&mut Reader::new(&body)).expect("read");
            assert_eq!(state.enabled, Some(enabled));
            assert_eq!(cooldowns, None);
            let mut writer = Writer::new();
            state.write(&mut writer);
            assert_eq!(writer.finish(), body);
        }
    }

    #[test]
    fn the_interact_state_counts_its_interactors() {
        // Retail loot bag of the kill at 1792696951908: opened (+4291 ms), then left (+4357 ms).
        for (body, count) in [
            ([0x01, 0x02, 0x00, 0x00, 0x00, 0x01], 1),
            ([0x01, 0x02, 0x00, 0x00, 0x00, 0x00], 0),
        ] {
            let (state, cooldowns) = InteractState::read(&mut Reader::new(&body)).expect("read");
            assert_eq!(
                state,
                InteractState {
                    enabled: None,
                    has_interactors: Some(count),
                }
            );
            assert_eq!(cooldowns, None);
            let mut writer = Writer::new();
            state.write(&mut writer);
            assert_eq!(writer.finish(), body);
        }
    }

    #[test]
    fn the_interact_state_carries_the_cooldown_of_a_used_option() {
        // Retail `OPR_TEST3` 1714.326 s, the vat of slot 123 at its use: one interactor and the
        // cooldown of option 0 (version 62) ending at 1789309125751282200 ns.
        const VAT_USE: [u8; 22] = [
            0x01, 0x06, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x3e, 0x01, 0x00, 0x00, 0x00, 0x00,
            0x18, 0xd4, 0xe7, 0x2b, 0x71, 0xc5, 0x1a, 0x18,
        ];
        const VAT_VERSION: u64 = 62;
        const VAT_COOLDOWN_END_NS: u64 = 0x18d4_e72b_71c5_1a18;
        // Retail `ION-a9280e800e2eccdc` 532.259 s, the ballista's `AddAmmo` (option 1).
        const BALLISTA_ADD_AMMO: [u8; 22] = [
            0x01, 0x06, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x08, 0x01, 0x00, 0x00, 0x00, 0x01,
            0x18, 0xd7, 0xb5, 0x4d, 0x82, 0x88, 0x85, 0x7c,
        ];
        const BALLISTA_OPTION: u32 = 1;
        let (interact, cooldowns) = InteractState::read(&mut Reader::new(&VAT_USE)).expect("read");
        let state = InteractCooldownState {
            interact,
            cooldown_updates: cooldowns.expect("child 2"),
        };
        assert_eq!(
            state,
            InteractCooldownState {
                interact: InteractState {
                    enabled: None,
                    has_interactors: Some(1),
                },
                cooldown_updates: FullList {
                    version: Some(VAT_VERSION),
                    elements: vec![InteractCooldown {
                        option: 0,
                        ends_unix_ns: VAT_COOLDOWN_END_NS,
                    }],
                },
            }
        );
        let mut writer = Writer::new();
        state.write(&mut writer).expect("writes");
        assert_eq!(writer.finish(), VAT_USE);
        let (_, ballista) =
            InteractState::read(&mut Reader::new(&BALLISTA_ADD_AMMO)).expect("read");
        assert_eq!(
            ballista.expect("child 2").elements[0].option,
            BALLISTA_OPTION
        );
        // A delta form of the list is not read.
        let delta = [0x01, 0x04, 0x01];
        assert!(InteractState::read(&mut Reader::new(&delta)).is_err());
    }

    #[test]
    fn delayed_event_is_a_binary16_of_seconds_then_a_flag() {
        // Retail Dynasty Shipyard cave monolith (dungeon gates note): the two `DeathEvent`
        // delays at 140.084 and their completions.
        const STARTED_3_5_S: [u8; 4] = [0x01, 0x01, 0x43, 0x00];
        const STARTED_0_1_S: [u8; 4] = [0x01, 0x01, 0x2e, 0x66];
        const COMPLETED: [u8; 5] = [0x01, 0x03, 0x00, 0x00, 0x01];
        const TENTH_S: f32 = 0.1;
        const HALF_STEP_AT_TENTH_S: f32 = 1.0e-4;
        for (bytes, delay_s, completed) in [
            (&STARTED_3_5_S[..], 3.5, None),
            (&STARTED_0_1_S[..], TENTH_S, None),
            (&COMPLETED[..], 0.0, Some(true)),
        ] {
            let state = DelayedEventState::read(&mut Reader::new(bytes)).expect("read");
            let read_s = state.total_delay_s.expect("delay");
            assert!((read_s - delay_s).abs() < HALF_STEP_AT_TENTH_S, "{read_s}");
            assert_eq!(state.completed, completed);
            assert_eq!(encoded(|writer| state.write(writer)), bytes);
            let written = DelayedEventState {
                total_delay_s: Some(delay_s),
                completed,
            };
            assert_eq!(encoded(|writer| written.write(writer)), bytes);
        }
    }

    #[test]
    fn a_player_start_stamina_is_all_six_floats() {
        let bytes = encoded(|writer| StaminaState::player().write(writer));
        let mut expected = vec![0x01, 0b11_1111];
        for value in [100.0_f32, 100.0, 0.0, 0.0, 1.0, 1.0] {
            expected.extend(value.to_be_bytes());
        }
        assert_eq!(bytes, expected, "the 26-byte retail first body");
    }

    #[test]
    fn a_player_start_mana_is_four_floats() {
        let bytes = encoded(|writer| ManaState::player().write(writer));
        let mut expected = vec![0x01, 0b1111];
        for value in [100.0_f32, 100.0, 0.0, 1.0] {
            expected.extend(value.to_be_bytes());
        }
        assert_eq!(bytes, expected, "the 18-byte retail first body");
        let mut reader = Reader::new(&bytes);
        assert_eq!(
            ManaState::read(&mut reader).expect("read"),
            ManaState::player()
        );
        assert!(reader.is_empty());
    }

    #[test]
    fn a_child_beyond_the_table_is_refused() {
        assert!(DelayedEventState::read(&mut Reader::new(&[0x01, 0b100])).is_err());
    }
}
