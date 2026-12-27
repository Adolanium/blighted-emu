// SPDX-License-Identifier: AGPL-3.0-or-later
//! Spell areas of player abilities (abilities design note, 2026-10-31; the `SpellData` rows of
//! build 25810808). An area spell stays where it was cast while its `Duration` lasts (Sacred
//! Ground 12 s, Ice Storm 10 s, Meteor Storm 6 s); a `Duration` of -1 or 0 is one pass. Each tick
//! the targets in its radius hold its status effects: with `ClearOnExit` a target that leaves
//! loses them, with `ClearOnEnd` every target in it loses them when it ends. Its damage row hits
//! each enemy once, when it first stands in it (Inferred: a lasting area's repeated damage is its
//! status effects' own ticks, as `Status_FireStaff_MeteorShower_Damage` on Meteor Storm).
//!
//! When it opens, an area whose spell has a slice ([`nw_content::spell_slices`]) spawns its
//! spell entity: the card of the slice, the spell state (the spell, the area's centre, the
//! caster's turn and id), the caster's ownership and the entity's position when the slice holds
//! them, and the slice's other states, each on the slice's own component number. Every player
//! near sees it (Sacred Ground's circle). It goes when the area ends; with no `Duration`, when
//! its slice removes itself; with neither, after [`ONE_PASS_ENTITY_MS`]. A slice with a state the
//! server cannot fill spawns no entity.
//!
//! A creature's `CAGE-CastSpell` clip casts its spell row the same way
//! ([`SimWorld::cast_mob_spells`]): its enemies are the players, its friends the mobs (its self
//! heals and buffs). An area opens on the creature, at the offset of its row, and a ranged one
//! (a `RangedAttackProfile`) with `AIAimAtTarget` on its target
//! ([`nw_content::combat::SpellPlace`]). One that it throws flies there on its own ([`thrown`]).
//! Its damage row is a row of the creature's damage table, and it hits each
//! player once, as a hit of the creature.
//!
//! The areas of a mob's elite buffs run by their own rules ([`mob_buff_areas`]), and the things
//! that a tree makes are areas of its mob ([`tree_things`]).

mod chains;
mod effect_casts;
mod effect_volumes;
mod meals;
mod mob_buff_areas;
mod own_casts;
mod player_casts;
mod pulses;
mod rain;
mod thrown;
mod trail;
mod tree_things;

use bevy_ecs::entity::Entity;
use nw_bus::ConnectionRef;
use nw_content::combat::MobSpell;
use nw_content::player_abilities::{SpellBlast, SpellRow};
use nw_content::spell_slices::{SliceHealth, SpellSlice, SpellSlices};
use nw_content::town_props::ASSET_ID_LEN;
use nw_content::tree_things::tree_thing;
use nw_formats::objectstream::lowercase_crc32;
use nw_formats::rigid::{Quat, Rigid};
use nw_messages::buildables::{NO_OWNER_KIND, OwnerIdentification};
use nw_messages::spell_state::{NO_ATTACHMENT, SPELL_REF_LEN, SpellState};
use nw_messages::vitals::short_health;
use nw_messages::wire::RAW_ID_LEN;
use nw_messages::{
    AssetId, BundleMember, CombatEffectMsg, DYNAMIC_SLICE_SUB_ID, FacetHeader,
    GdeMetadataReplicatedState, MemberState, PositionInTheWorldReplicatedState, Rotation,
    ServerMessage, VitalsData, VitalsSlot0, VitalsState, WorldPosition, facet_entity,
    facet_of_raw_id, raw_id_of_entity,
};
use nw_sim_core::Position;
use nw_sim_core::character::yaw_axes;

use self::chains::Links;
use super::abilities::{Caster, ENEMY_TARGETS, FRIEND_TARGETS, GROUP_TARGET, SELF_TARGET};
use super::attack::{Pace, amount_of};
use super::crafting::{CARD_COMPONENT, Station, dynamic_ref, unowned};
use super::mob_shot::RowHit;
use super::spell_walkers::born_walk;
use super::status_effects::SpellGiver;
use super::tutorial_view::cast_gde_ref;
use super::{Body, Player, SimWorld, Vitals};
use crate::combat::{AttackOutcome, AttackRefusal};
use crate::mob_ai::SpellCast;
use crate::mobs::Mobs;
use mob_buff_areas::BuffArea;
use pulses::Inside;
use rain::Rain;
pub(super) use thrown::ThrownSpell;

/// The radius of a spell row without one: its target only (Inferred: a point spell hits what is
/// on the point).
const POINT_RADIUS_M: f32 = 1.0;
/// The entity of a one-pass spell that nothing times stays this long, so that it shows
/// (Inferred: when retail takes it away is Unknown).
const ONE_PASS_ENTITY_MS: u64 = 1_000;
/// Names the ids this server makes for spell entities.
pub(super) const SPELL_ENTITY_NAMESPACE: u64 = 0x7370_656c_6c65_6e74;
/// The slices of the siphon spells: the tethers (`VoidGauntlet_DrainingTether` and
/// `Blunderbuss_ClawShot_Tether` on the first, a spell of CRC 2430201633 on the second).
/// Observed (1,267 retail ledgers): each of the 1,419 2909s whose spell entity's card came was
/// on an entity of one of these two slices, one 2909 per entity.
const SIPHON_SLICES: [[u8; ASSET_ID_LEN]; 2] = [
    [
        0x57, 0x20, 0xf3, 0x10, 0x7c, 0x61, 0x4f, 0x0d, 0xbd, 0x68, 0xb3, 0x41, 0xea, 0xb5, 0x08,
        0xb2,
    ],
    [
        0x07, 0xc3, 0x6f, 0x01, 0x3d, 0x5d, 0x5e, 0x11, 0x84, 0x5e, 0x89, 0x27, 0xff, 0xb9, 0xbb,
        0xc6,
    ],
];
/// `SpellComponent`: a call on a spell entity's spell names the entity plus this (Observed:
/// the header of each of the 1,462 retail 2909s).
const SPELL_COMPONENT: u64 = 0xe325_5d37_32b3_dce2;
/// Retail: `m_aoeRadiusScaling` 1 and permission rule 1 in the spell groups read.
const RADIUS_SCALE: f32 = 1.0;
pub(super) const PERMISSION_RULE: u8 = 1;
/// The heal base of a mob's spell is its plain hit, before any armor (Inferred: a player's is
/// its weapon's damage, [`SimWorld::spell_heal_base`]).
pub(super) const NO_ARMOR_SHARE: f64 = 0.0;
/// Milliseconds per second of a flight.
pub(super) const MS_PER_S: f32 = 1_000.0;
/// `slices/items/weapons/trap_bear_dmg.dynamicslice` asset id (retail `tempest_cardsurvey.txt`
/// and `ability-instances.json`, `instance_type = 0`, max 2 per player).
const TRAP_BEAR_DMG_ASSET: [u8; ASSET_ID_LEN] = [
    0x59, 0xf0, 0x91, 0x5c, 0xb2, 0x2f, 0x52, 0x4e, 0x99, 0xeb, 0x01, 0x49, 0x9c, 0x1d, 0xab, 0x6c,
];
/// Component index of `Ownership` on `trap_bear_dmg.dynamicslice` (retail `3:3217`).
const TRAP_OWNERSHIP_COMPONENT: u64 = 3;
/// Component index of `PositionInTheWorld` on `trap_bear_dmg.dynamicslice` (retail `4:13`).
const TRAP_POSITION_COMPONENT: u64 = 4;
/// Static component states of `trap_bear_dmg.dynamicslice` from retail `tempest_cardsurvey.txt`:
/// `2:1528` (`DamageReceiver`), `8:3139` (`0.1 s` arm), `10:3139` & `11:3139` (`30.0 s` life),
/// `12:1647` & `13:1647` (`Timeline`).
const TRAP_STATIC_MEMBERS: &[&[u8]] = &[
    &[0x02, 0xb8, 0x17, 0x01, 0x03, 0x00, 0x00, 0x00, 0x00, 0x20],
    &[0x08, 0x83, 0x31, 0x01, 0x03, 0x2e, 0x66, 0x00],
    &[0x0a, 0x83, 0x31, 0x01, 0x03, 0x4f, 0x80, 0x00],
    &[0x0b, 0x83, 0x31, 0x01, 0x03, 0x4f, 0x80, 0x00],
    &[
        0x0c, 0xaf, 0x19, 0x01, 0x03, 0x00, 0x01, 0x02, 0x01, 0x00, 0x00, 0x01, 0x02, 0x01, 0x00,
        0x00, 0x00, 0x00,
    ],
    &[
        0x0d, 0xaf, 0x19, 0x01, 0x03, 0x00, 0x01, 0x02, 0x01, 0x00, 0x00, 0x01, 0x02, 0x01, 0x00,
        0x00, 0x00, 0x00,
    ],
];
/// the ice around a player (Entomb)
const TOMB_SPELL: &str = "IceMagic_Spell_Entomb";
/// what the script tells the ice as the player leaves it (`FUN_141a6be60`, `FUN_142153810`) or
/// bursts it (`FUN_141a67860`)
const TOMB_ENDS: [&str; 2] = ["Cancel_Entomb", "Burst_Entomb"];
/// How long a landed Musket bear trap stays armed on the ground (retail `inv_cards.txt`: 30.5 s).
const TRAP_LIFETIME_MS: u64 = 30_000;
/// Brief arming delay after the trap hits the ground before it can snap on an enemy.
const TRAP_ARM_MS: u64 = 300;
/// Brief delay after snapping shut before despawning the trap entity (retail `inv_cards.txt`: 0.6 s).
const TRAP_SNAP_DESPAWN_MS: u64 = 600;
/// Horizontal trigger radius of a landed Musket bear trap, metres.
const TRAP_TRIGGER_RADIUS_M: f32 = 1.2;
/// The upgrade whose trap also rends (`playeractions_ability_musket`: `Musket_Spell_Trap` casts
/// `Musket_Trap_Toss_DMG` with `IfAbilityActive Upgrade_Musket_TrapRend`, else
/// `Musket_Trap_Toss`).
const TRAP_REND_UPGRADE: &str = "Upgrade_Musket_TrapRend";
/// The row of a trap that roots (`StatusEffect` `Musket_Trap_Root`).
const TRAP_ROW: &str = "Musket_Trap";
/// The row of a trap that roots and rends (`Musket_Trap_Root,Musket_Trap_Rend`).
const TRAP_REND_ROW: &str = "Musket_Trap_DMG";

/// A landed Musket bear trap armed on the ground ([`SimWorld::place_musket_trap`]).
#[derive(Debug, Clone)]
pub(super) struct PlacedTrap {
    /// Its station slot key in `self.stations` and `self.spell_entities`.
    number: u64,
    /// Connection of the player who threw it.
    attacker: ConnectionRef,
    /// ECS entity of the caster.
    caster: Entity,
    /// World position where the trap landed.
    at: Position,
    /// Earliest tick at which an enemy can trigger it.
    armed_ms: u64,
    /// Expiration tick.
    ends_ms: u64,
    /// Already triggered by an enemy.
    triggered: bool,
    /// Damage row dealt on trigger; its `StatusEffect`s go on the one it hits.
    pub(super) damage_row: &'static str,
}

/// A spawned spell entity.
pub(super) struct SpawnedEntity {
    /// Its slot key.
    pub(super) number: u64,
    /// Its raw id.
    pub(super) raw_id: [u8; RAW_ID_LEN],
    /// The spell entity of the ability instance that its own instance put out of its slot.
    pub(super) evicted: Option<u64>,
}

/// the retail health state `bytes` of a spell's thing born at `server_ms`, with `health` in place
/// of its own. Its most health goes out rounded up (Observed: 118 of 118 retail cards of the
/// pylons and the ice, as 2021.121 with 2022).
pub(super) fn born_vitals(
    bytes: &[u8],
    health: Option<f32>,
    server_ms: u64,
) -> Option<BundleMember> {
    let (mut member, _) = BundleMember::read_from(bytes).ok()?;
    let MemberState::Vitals(VitalsState {
        slot_0: Some(slot), ..
    }) = &mut member.state
    else {
        return None;
    };
    if let Some(health) = health {
        set_most_health(slot, health);
    }
    slot.vitals_data = Some(VitalsData::alive_since(server_ms));
    Some(member)
}

/// a thing's full `health` in its first state
fn set_most_health(slot: &mut VitalsSlot0, health: f32) {
    slot.health_amount = Some(health);
    slot.health_max = Some(health);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let most = health.ceil() as u32;
    slot.max_health = Some(short_health(most));
}

/// Who cast a spell area.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum AreaCaster {
    /// A player of this sim.
    Player {
        connection: ConnectionRef,
        entity: Entity,
    },
    /// A mob; `table` is the unique id of its damage table.
    Mob { table: Option<String> },
    /// The game mode of the instance (a mutation curse's zone, [`super::expedition_mode`]): its
    /// spell takes the players only, as a mob's takes them, and gives no mob its effects
    /// (Observed: no creature held `Mut_Curse2_Minor_SlowRend` in the Fiendish run
    /// `20261002-184508-050`).
    GameMode,
}

impl AreaCaster {
    /// the player that cast it; `None` for a mob and for a game mode
    pub(super) const fn player(&self) -> Option<Entity> {
        match self {
            Self::Player { entity, .. } => Some(*entity),
            Self::Mob { .. } | Self::GameMode => None,
        }
    }
}

/// What an `AttachToOwner` area ([`SpellRow::attach_to_owner`]) moves with: the owner of its
/// slice. Observed (retail `20261010-122623-479`, 18 Sticky Bombs, whose blast
/// `Musket_StickyBomb_Explosion` sets `AttachToOwner`): the 9 blasts of bombs stuck to the
/// ground (projectile flags 1) spawned 0.0 m from where the bomb stuck, the 8 of bombs stuck to
/// a body (flags 3, with its id) 0.0 to 7.7 m away, as the body moved in the 2.9 s fuse.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum AreaHolder {
    /// Its caster: an area cast where the caster stands.
    Caster,
    /// The mob or PvP foe (by number, [`SimWorld::target_at`]) that its shot stuck to.
    Target(u64),
    /// The friendly player (by entity bits) that its shot stuck to.
    Friend(u64),
    /// The level: its shot stuck to a solid or flew to its end, and it stays there.
    Level,
}

/// A spell area of a player or a mob.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SpellArea {
    caster: AreaCaster,
    /// What it moves with when its spell is `AttachToOwner`.
    holder: AreaHolder,
    /// how far from there it hangs, m along the axes of the world
    held_off_m: [f32; 3],
    /// The caster's number, the source of the effects.
    source: u64,
    pub(super) spell: SpellRow,
    /// The spell data id of the spell that casts its spell, for an inner one.
    parent: Option<u32>,
    centre: Position,
    /// When it opens: at the cast, or when the projectile that casts it gets there.
    starts_ms: u64,
    /// When it ends; its start for one pass.
    ends_ms: u64,
    /// The base of the heals of its effects ([`SimWorld::spell_heal_base`]).
    hit_amount: f64,
    /// The mobs (of a player's area) or the players (of a mob's) its damage row hit.
    hit: Vec<u64>,
    /// The mobs that hold its effects.
    mobs_in: Vec<u64>,
    /// The players that hold its effects.
    players_in: Vec<Entity>,
    /// The PvP foes of a player's area that hold its effects.
    foes_in: Vec<Entity>,
    /// The yaw of the caster's look at the cast: the turn of its entity.
    yaw: f32,
    /// its whole turn when it lies on a slope
    turn: Option<Quat>,
    /// what is left of its rain
    rain: Option<Rain>,
    /// Its spell entity is in the world.
    shown: bool,
    /// The slot key of its spell entity, once spawned.
    entity: Option<u64>,
    /// The damage volumes ([`SpellBlast`], by index in its spell's) and the targets each took.
    blast_hits: Vec<(usize, u64)>,
    /// Its last pass ran: only its damage volumes still hit.
    ended: bool,
    /// It is a blast where a shot landed ([`SpellRow::impacts`]): it hits in one pass.
    impact: bool,
    /// What it is when a buff of its mob casts it; it runs by [`mob_buff_areas`] then.
    buff: Option<BuffArea>,
    /// The targets in its volumes with a beat.
    inside: Vec<Inside>,
    /// The last pass of those volumes: when, and where the area was and how it was turned.
    pulsed: Option<(u64, Rigid)>,
    /// It goes as its mob dies ([`nw_content::combat::SpellPlace::ends_with_caster`]).
    pub(super) ends_with_caster: bool,
    /// it goes as the reset of its mob ends: one that a move cast, and what comes out of that. One
    /// of a buff or a mutation stays.
    ///
    /// Observed (retail): five thorns of Typhon, whose row is 7.0 s, went in the instant its card
    /// went for a new fight (954 at 1265.35 s, 1018 at 309.998 s). Unknown: what a small mob that
    /// walks home leaves; no recording marks that moment
    ends_with_reset: bool,
    /// the mob or object whose tree made it ([`tree_things`])
    made_by: Option<u64>,
    /// the one mob that it takes ([`nw_content::combat::SpellPlace::one_friend`])
    friend: Option<u64>,
    /// how far it went from target to target ([`chains`])
    links: Option<Links>,
    /// the player whose entity it is, when that is not who cast it ([`player_casts`])
    owned_by: Option<u64>,
    /// it stands while this player holds this effect ([`player_casts`])
    while_held: Option<(Entity, u32)>,
    /// its number for the effect areas of its slice; 0 before it has one
    ground: u64,
    /// the mob and its effect that it goes with ([`effect_casts`])
    while_effect: Option<(u64, u32)>,
    /// who stands in its volumes that give effects
    given: effect_volumes::GiftRuns,
    /// how far its trail is
    trailing: trail::Trailing,
    /// when each of [`SpellRow::casts`] is due, ms after its start; empty until the first pass
    casts_due_ms: Vec<u64>,
    /// when its thing goes by itself, once it came ([`SimWorld::thing_ends_ms`]); 0 before
    thing_ends_ms: u64,
}

impl SpellArea {
    /// gives it the next number after `given`, unless it has one
    pub(super) const fn number_ground(&mut self, given: &mut u64) {
        if self.ground == 0 {
            *given += 1;
            self.ground = *given;
        }
    }

    /// its number, which no other area of this sim has
    pub(super) const fn ground(&self) -> u64 {
        self.ground
    }

    /// The area of `spell` of `caster` at `centre`, from `starts_ms`; `hit_amount` is the hit
    /// of the spell.
    pub(super) fn new(
        caster: &Caster,
        spell: &SpellRow,
        centre: Position,
        starts_ms: u64,
        hit_amount: f64,
    ) -> Self {
        Self::of(
            AreaCaster::Player {
                connection: caster.connection.clone(),
                entity: caster.entity,
            },
            caster.number,
            spell,
            (centre, caster.yaw()),
            starts_ms,
            hit_amount,
        )
    }

    /// The area of `spell` of mob `mob`, whose damage table is `table`, at `place` (centre and
    /// yaw), from `starts_ms`; `hit_amount` is the mob's plain hit.
    pub(super) fn of_mob(
        mob: u64,
        table: Option<String>,
        spell: &SpellRow,
        place: (Position, f32),
        starts_ms: u64,
        hit_amount: f64,
    ) -> Self {
        let area = Self::of(
            AreaCaster::Mob { table },
            mob,
            spell,
            place,
            starts_ms,
            hit_amount,
        );
        let buff = BuffArea::of(&spell.id, starts_ms);
        let ends_ms = match &buff {
            // The end of the fight ends it.
            Some(buff) if buff.stands_in_fight() => u64::MAX,
            _ => area.ends_ms,
        };
        Self {
            buff,
            ends_ms,
            ..area
        }
        .with_rain()
    }

    /// The area of `spell` that the game mode casts at `centre` for `source` (the player it is
    /// cast on: `TargetOwnsSpell`) from `starts_ms`, lasting `lasting_ms` (a spell of
    /// `UseStatusEffectDuration` lasts its cast effect's `BaseDuration`).
    pub(super) fn of_game_mode(
        source: u64,
        spell: &SpellRow,
        centre: Position,
        starts_ms: u64,
        lasting_ms: u64,
    ) -> Self {
        let mut area = Self::of(
            AreaCaster::GameMode,
            source,
            spell,
            (centre, 0.0),
            starts_ms,
            0.0,
        );
        area.ends_ms = starts_ms.saturating_add(lasting_ms);
        area
    }

    fn of(
        caster: AreaCaster,
        source: u64,
        spell: &SpellRow,
        (centre, yaw): (Position, f32),
        starts_ms: u64,
        hit_amount: f64,
    ) -> Self {
        let mut own = spell.clone();
        if matches!(caster, AreaCaster::Player { .. }) {
            // a player's spell gives by its row and the areas of `effect_areas`
            own.gifts.clear();
            own.areas_from_ms = None;
            own.trail = None;
            own.casts.clear();
        }
        Self {
            caster,
            holder: AreaHolder::Caster,
            held_off_m: [0.0; 3],
            source,
            spell: own,
            parent: None,
            centre,
            starts_ms,
            ends_ms: starts_ms.saturating_add(spell.lasting_ms().unwrap_or_default()),
            hit_amount,
            hit: Vec::new(),
            mobs_in: Vec::new(),
            players_in: Vec::new(),
            foes_in: Vec::new(),
            yaw,
            turn: None,
            rain: None,
            shown: false,
            entity: None,
            blast_hits: Vec::new(),
            ended: false,
            impact: false,
            buff: None,
            inside: Vec::new(),
            pulsed: None,
            ends_with_caster: false,
            ends_with_reset: false,
            made_by: None,
            friend: None,
            links: None,
            owned_by: None,
            while_held: None,
            ground: 0,
            while_effect: None,
            given: effect_volumes::GiftRuns::default(),
            trailing: trail::Trailing::default(),
            casts_due_ms: Vec::new(),
            thing_ends_ms: 0,
        }
    }

    /// The area of a blast where a shot landed. The entity of the shot's spell shows it, so it
    /// spawns none.
    pub(super) fn of_impact(self) -> Self {
        Self {
            impact: true,
            shown: true,
            spell: SpellRow {
                pulses: Vec::new(),
                ..self.spell
            },
            ..self
        }
    }

    /// whether its spell entity stands until the area ends it: its volumes or its trail do
    fn stands_open(&self) -> bool {
        self.spell.has_volumes() || self.spell.trail.is_some()
    }

    /// whether it leaves a trail and has no end of its own
    fn trails_on(&self) -> bool {
        self.spell.trail.is_some() && self.ends_ms == u64::MAX
    }

    /// whether its volumes stand for as long as its caster lives
    fn beats_without_end(&self) -> bool {
        self.spell.has_volumes() && self.pulses_end_ms().is_none()
    }

    /// whether it is a rain that has no end of its own
    fn rains_on(&self) -> bool {
        self.rain.is_some() && self.ends_ms == u64::MAX
    }

    /// whether a mob has one of it at a time: a rain without an end, or a beat without one that
    /// hangs on its caster
    fn goes_on_once(&self) -> bool {
        self.rains_on() || (self.spell.attach_to_owner && self.beats_without_end())
    }

    /// until when it stands: its own end, or that of the thing of a mob
    fn stands_until_ms(&self) -> u64 {
        match self.caster {
            AreaCaster::Player { .. } => self.ends_ms,
            AreaCaster::Mob { .. } | AreaCaster::GameMode => self.ends_ms.max(self.thing_ends_ms),
        }
    }

    /// whether it goes in the instant that its mob dies.
    ///
    /// Observed (retail): the things of 45 spells with `EndOnCasterDeath` went in that instant, and
    /// 7 of 7 without it stood to their own end. The pool of a shot that lies on the ground hurts to
    /// its own end after the death of its mob (956 at 891.45 s, 918 at 188.47 s, 910 at 462.5 s), and
    /// its hits go with it alone. Unknown: the pool of the sulfur elemental, the blade of the heiress
    /// at a wipe, the thorns of Typhon at its death
    fn goes_with_its_mob(&self) -> bool {
        self.ends_with_caster || (self.made_by.is_none() && self.beats_without_end())
    }

    /// The area opened by a shot that stuck to `holder`.
    pub(super) fn held_by(self, holder: AreaHolder) -> Self {
        Self { holder, ..self }
    }

    /// Whether it can take the target of `number`: a siphon ([`SpellRow::siphon`]) that a shot
    /// opened takes only the target that the shot met.
    fn ties(&self, number: u64) -> bool {
        !self.spell.siphon
            || match self.holder {
                AreaHolder::Caster => true,
                AreaHolder::Target(tied) => tied == number,
                AreaHolder::Friend(_) | AreaHolder::Level => false,
            }
    }

    /// The area of an inner spell that the spell `parent` casts.
    pub(super) fn cast_by(self, parent: &SpellRow) -> Self {
        Self {
            parent: Some(lowercase_crc32(&parent.id)),
            ..self
        }
    }

    /// When damage volume `blast` of its spell stops: its own end, else the area's. One without
    /// an own end that starts after the area ended stays as long as the area did. Observed in
    /// the client data: `Blunderbuss_SplittingGrenade_Mini` has a `Duration` of 0.1 s, and its
    /// slice explodes 1 s after it starts. Before, that area was gone by then, and no small
    /// grenade hurt a mob (live 2026-12-26).
    fn blast_until_ms(&self, blast: &SpellBlast) -> u64 {
        blast.until_ms.map_or_else(
            || {
                let lasting_ms = self.ends_ms.saturating_sub(self.starts_ms);
                self.ends_ms.max(
                    self.starts_ms
                        .saturating_add(blast.after_ms)
                        .saturating_add(lasting_ms),
                )
            },
            |until_ms| self.starts_ms.saturating_add(until_ms),
        )
    }

    /// When the last of its damage volumes stops; its end when it has none. Observed in the
    /// client data: Gravity Well's `Burst` hits from 3.0 s, at the end of the vortex's area, to
    /// the slice's removal at 3.5 s.
    fn blasts_end_ms(&self) -> u64 {
        self.spell
            .blasts
            .iter()
            .map(|blast| self.blast_until_ms(blast))
            .fold(self.ends_ms, u64::max)
    }
}

impl SpellArea {
    /// How far it goes around its centre.
    pub(super) fn radius_m(&self) -> f32 {
        self.spell.radius_m.unwrap_or(POINT_RADIUS_M)
    }

    /// Whether `at` is in the area of an effect on friends: in its box
    /// ([`nw_content::player_abilities::AheadBox`]), else no farther from its centre than its
    /// radius, on the ground plane.
    fn holds_friend(&self, at: Position) -> bool {
        let Some(shape) = self.spell.ahead_box else {
            return at.horizontal_distance(self.centre) <= self.radius_m();
        };
        let (forward, right) = yaw_axes(self.yaw);
        let away = [at.x - self.centre.x, at.y - self.centre.y];
        let along = |way: [f32; 2]| (away[0] * way[0] + away[1] * way[1]).abs();
        along(forward) <= shape.half_length_m && along(right) <= shape.half_width_m
    }

    /// the player that cast it; `None` for one of a mob or of a game mode
    pub(super) const fn player_caster(&self) -> Option<Entity> {
        self.caster.player()
    }

    /// The open area's caster number, spell, start and centre at `now_ms`, for the effect
    /// areas of its slice ([`super::effect_areas`]), which give their effects to players; `None`
    /// before its start and once it and its volumes are over.
    pub(super) fn open_slice(&self, now_ms: u64) -> Option<(u64, &str, u64, Position)> {
        let by_player = matches!(self.caster, AreaCaster::Player { .. });
        let stands = now_ms < self.stands_until_ms() || !(by_player || self.pulses_over(now_ms));
        (self.starts_ms <= now_ms && stands).then_some((
            self.source,
            self.spell.id.as_str(),
            self.starts_ms,
            self.centre,
        ))
    }

    /// the hit that the effects of its slice take their share of: that of its caster, which only a
    /// slice with a `SpellComponent` knows; 0 without. Observed (retail 3601): seven slices with one
    /// give the hit and take armor (two flame trails, a naga's pool, a green cloud, the elephant's
    /// ground, the broodmother's ooze and infection), the sandworm's storm without one does neither
    pub(super) fn slice_hit_amount(&self, slices: &SpellSlices) -> f64 {
        slices
            .of(self.parent, lowercase_crc32(&self.spell.id))
            .and_then(|slice| slice.spell_component)
            .map_or(0.0, |_| self.hit_amount)
    }
}

/// The turn of an entity that faces `yaw` (about the up axis).
pub(super) fn yaw_rotation(yaw: f32) -> Rotation {
    let half = yaw / 2.0;
    Rotation::of_quaternion([0.0, 0.0, half.sin(), half.cos()])
}

/// `offset_m` (right, along the look, up) from `at` for a look along `yaw`.
fn beside(at: Position, yaw: f32, [right_m, ahead_m, up_m]: [f32; 3]) -> Position {
    let (forward, right) = yaw_axes(yaw);
    Position {
        x: at.x + right[0] * right_m + forward[0] * ahead_m,
        y: at.y + right[1] * right_m + forward[1] * ahead_m,
        z: at.z + up_m,
    }
}

/// Where the spell `cast` of a mob at `at` that looks along `yaw` opens: on
/// the mob ([`nw_content::combat::SpellPlace::on_caster`]), or with `AIAimAtTarget` on its target,
/// each with the offset of the spell: a ranged one however far, any other no farther than its
/// `CastDistance`. Observed (retail, about 3,900 casts of 63 spells with a ranged attack and no
/// flight): each opens at once, 0 ms later for each metre.
fn mob_spell_place((at, yaw): (Position, f32), cast: &SpellCast, spell: &MobSpell) -> Position {
    let place = |from: Position| beside(from, yaw, spell.place.offset_m);
    let aimed = cast.target.filter(|_| {
        cast.aim && !spell.place.on_caster && spell.row.target_types.as_deref() != Some(SELF_TARGET)
    });
    let Some((_, target_at)) = aimed else {
        return place(at);
    };
    let distance = at.horizontal_distance(target_at);
    if spell.ranged {
        return place(target_at);
    }
    let reach = spell
        .row
        .cast_distance_m
        .filter(|reach| *reach > 0.0)
        .map_or(distance, |reach| reach.min(distance));
    let centre = if distance > reach {
        let share = reach / distance;
        Position {
            x: at.x + (target_at.x - at.x) * share,
            y: at.y + (target_at.y - at.y) * share,
            z: target_at.z,
        }
    } else {
        target_at
    };
    place(centre)
}

/// The caster id of a spell state: that of entity `number` ([`spell_ref`]).
pub(super) fn caster_ref(number: u64) -> [u8; SPELL_REF_LEN] {
    spell_ref(raw_id_of_entity(number))
}

/// An entity in a spell state: its raw id `raw`, then its entity id, the raw id's first half,
/// big-endian (Observed: retail `c86f8015f81f3a19 ... 193a1ff815806fc8`).
fn spell_ref(raw: [u8; RAW_ID_LEN]) -> [u8; SPELL_REF_LEN] {
    let mut caster = [0; SPELL_REF_LEN];
    caster[..RAW_ID_LEN].copy_from_slice(&raw);
    let (entity, _) = raw.split_at(SPELL_REF_LEN - RAW_ID_LEN);
    for (to, from) in caster[RAW_ID_LEN..].iter_mut().zip(entity.iter().rev()) {
        *to = *from;
    }
    caster
}

/// The card of a spell entity of `slice` with `GdeRef` `gde_ref`.
const fn spell_card(slice: &SpellSlice, gde_ref: [u8; RAW_ID_LEN]) -> GdeMetadataReplicatedState {
    GdeMetadataReplicatedState {
        asset: Some(AssetId {
            id: slice.asset,
            sub_id: DYNAMIC_SLICE_SUB_ID,
        }),
        gde_ref: Some(gde_ref),
    }
}

/// The state of spell `spell` that `caster` casts at `start`, turned `turn`.
fn spell_state(spell: u32, (start, turn): (WorldPosition, Rotation), caster: u64) -> SpellState {
    SpellState {
        spell: Some(spell),
        start: Some(start),
        start_rotation: Some(turn),
        attachment: Some(NO_ATTACHMENT),
        caster: Some(caster_ref(caster)),
        radius_scale: Some(RADIUS_SCALE),
        ..SpellState::default()
    }
}

/// The live states of a spell entity of `slice`: the spell's, and its place and the ownership of
/// `owner` when the slice has them. Retail: the same place and turn as the spell state's start (the
/// upgraded Flail Slam, 59 of 59 groups of the survey), and nobody's ownership on the things of a
/// mob (10,345 of 10,345 cards that hold one).
fn spell_members(
    slice: &SpellSlice,
    state: SpellState,
    owner: Option<OwnerIdentification>,
) -> Vec<BundleMember> {
    let place = PositionInTheWorldReplicatedState {
        position: state.start,
        rotation: state.start_rotation,
        scale: None,
    };
    let mut ownership = unowned(PERMISSION_RULE, "");
    ownership.owner = owner.or(ownership.owner);
    let of = |component: Option<u64>, state: Option<MemberState>| {
        component
            .zip(state)
            .map(|(component, state)| BundleMember { component, state })
    };
    [
        of(slice.spell_component, Some(MemberState::Spell(state))),
        of(slice.position_component, Some(MemberState::Position(place))),
        of(
            slice.ownership_component,
            Some(MemberState::Ownership(ownership)),
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The other states of `slice`, as it has them; `None` when one does not read.
fn rest_states(slice: &SpellSlice) -> Option<Vec<BundleMember>> {
    let members = slice.members.iter();
    members
        .map(|bytes| BundleMember::read_from(bytes).map(|(member, _)| member))
        .collect::<Result<_, _>>()
        .ok()
}

impl SimWorld {
    /// Shows the tutorial player `entity` the spell `spell` that mob `mob` casts at its place, as
    /// cast `cast`. It only shows: the mob is the player's own, its script moves the player, and
    /// the other players of the tutorial do not see it.
    pub(super) fn show_tutorial_cast(
        &mut self,
        entity: Entity,
        (mob, spell): (u64, &str),
        cast: u32,
    ) {
        let crc = lowercase_crc32(spell);
        let slice = self.content.spell_slices.of(None, crc);
        let Some((slice, rest)) = slice.and_then(|slice| Some((slice, rest_states(slice)?))) else {
            tracing::warn!(spell, "tutorial spell without a slice");
            return;
        };
        let yaw = self.mobs.facing(mob).unwrap_or_default();
        let at = self.world.get::<Body>(entity).and_then(|body| {
            let at = body.motion.position();
            WorldPosition::from_metres(at.x, at.y, at.z)
        });
        let (Some(at), Some(mut player)) = (at, self.world.get_mut::<Player>(entity)) else {
            return;
        };
        let mut states = spell_members(slice, spell_state(crc, (at, yaw_rotation(yaw)), mob), None);
        states.extend(rest);
        let card = spell_card(slice, cast_gde_ref(player.number, cast));
        player.tutorial_view.show_cast(cast, card, states);
    }

    /// Casts the spells the mobs' `CAGE-CastSpell` clips cast this tick: each opens its area
    /// ([`mob_spell_place`]), which hits with the table of
    /// [`nw_content::combat::CombatData::mob_spell_table`]. A spell name without a row is left
    /// out (Observed: 21 of the 765 names of the creature clips have none). A spell that opens on
    /// the mob opens once, however many targets the cast has.
    pub(super) fn cast_mob_spells(&mut self, now_ms: u64) {
        // before the casts: the next fight's stay
        self.end_reset_fights(now_ms);
        let casts = self.mobs.take_casts();
        self.open_mob_casts(casts, now_ms);
    }

    /// what the fights of the mobs whose reset ended left goes: the things of their trees and
    /// the areas that their moves cast, with their beams and effects, those of the mobs and things
    /// they made too. their own things are whole again
    fn end_reset_fights(&mut self, now_ms: u64) {
        for mob in self.mobs.take_reset() {
            self.renew_own_things(mob);
            let of_fight = |mobs: &Mobs, area: &SpellArea| {
                (area.made_by.is_some() || area.ends_with_reset)
                    && mobs.comes_from(area.source, mob)
            };
            self.end_mob_areas(of_fight, now_ms);
            self.end_thrown_of(mob, now_ms);
            self.end_signals_of(mob, now_ms);
        }
    }

    /// Opens the areas of `casts` (mob, cast) of one tick.
    fn open_mob_casts(&mut self, casts: Vec<(u64, SpellCast)>, now_ms: u64) {
        let mut on_caster = Vec::new();
        for (mob, cast) in casts {
            let Some(spell) = self.combat.data.spell_by_id(&cast.spell).cloned() else {
                tracing::debug!(mob, spell = %cast.spell, "mob spell without a row");
                continue;
            };
            let Some(state) = self.mobs.get(mob) else {
                continue;
            };
            let at = state.position;
            if spell.place.on_caster {
                let own = (mob, spell.row.id.clone());
                if on_caster.contains(&own) {
                    continue;
                }
                on_caster.push(own);
            }
            let yaw = self.mobs.facing(mob).unwrap_or_default();
            if spell.row.thrown.is_some() {
                self.throw_mob_spell((mob, at, yaw), &spell, &cast, now_ms);
                continue;
            }
            let place = (mob_spell_place((at, yaw), &cast, &spell), now_ms);
            let Some(area) = self.mob_spell_area(mob, &spell, cast.table.as_deref(), place) else {
                continue;
            };
            let area = SpellArea {
                trailing: trail::Trailing {
                    of_move: self.mobs.move_start_of(mob).filter(|_| area.trails_on()),
                    ..trail::Trailing::default()
                },
                ..area
            };
            let aimed = cast.target.map(|(target, _)| target);
            let area = area.with_aim(aimed);
            let friend = if spell.place.one_friend {
                let Some(friend) = aimed.and_then(|target| self.mob_aimed_at(target)) else {
                    tracing::debug!(mob, spell = %cast.spell, "mob spell without its friend");
                    continue;
                };
                Some(friend)
            } else {
                None
            };
            let area = SpellArea {
                friend,
                ends_with_reset: true,
                ..area
            };
            if area.goes_on_once() {
                // a tree casts it again for its next target: a rain and a beat area on the caster
                // itself (`AI_GraveDigger_Siphon`) go on once. A beat area at its own place stays,
                // its first hit may not have come yet
                let before = |_: &Mobs, old: &SpellArea| {
                    old.ends_with_reset
                        && old.goes_on_once()
                        && old.source == mob
                        && old.spell.id == area.spell.id
                        && old.starts_ms < now_ms
                };
                self.end_mob_areas(before, now_ms);
            }
            self.open_spell_area(match aimed.filter(|_| spell.place.on_target) {
                Some(target) => area.held_by(AreaHolder::Target(friend.unwrap_or(target))),
                None => area,
            });
        }
    }

    /// The living mob that a cast at `target` means: itself, or the one that the spell entity
    /// `target` goes with (`TaggedMeatbag` of a called meatbag).
    fn mob_aimed_at(&self, target: u64) -> Option<u64> {
        let goes_with = |area: &&SpellArea| area.entity == Some(target);
        let owner = self.spell_areas.iter().find(goes_with);
        let mob = owner.map_or(target, |area| area.source);
        self.mob_lives(mob).then_some(mob)
    }

    /// Opens the area of `spell` of mob `mob` at `centre` from `starts_ms`: it hits with the
    /// table of [`nw_content::combat::CombatData::mob_spell_table`] (`table` the cast's own) and
    /// the mob's attack.
    pub(super) fn cast_mob_spell(
        &mut self,
        mob: u64,
        spell: &MobSpell,
        table: Option<&str>,
        place: (Position, u64),
    ) {
        let Some(area) = self.mob_spell_area(mob, spell, table, place) else {
            return;
        };
        let stands = |open: &SpellArea| {
            open.trails_on() && open.source == mob && open.spell.id == area.spell.id
        };
        if !self.spell_areas.iter().any(stands) {
            self.open_spell_area(area);
        }
    }

    /// The area that [`SimWorld::cast_mob_spell`] opens; `None` for a mob that is not here.
    fn mob_spell_area(
        &self,
        mob: u64,
        spell: &MobSpell,
        table: Option<&str>,
        (centre, starts_ms): (Position, u64),
    ) -> Option<SpellArea> {
        let hit_amount = self.mob_plain_hit(mob)?;
        let yaw = self.mobs.facing(mob).unwrap_or_default();
        let table = self
            .combat
            .data
            .mob_spell_table(table, spell)
            .map(str::to_owned);
        let area = SpellArea::of_mob(mob, table, &spell.row, (centre, yaw), starts_ms, hit_amount);
        // one that its death casts stays
        let ends = spell.place.ends_with_caster && self.mob_lives(mob);
        // a trail without an end goes as far as its mob
        let endless = spell.row.trail.is_some() && spell.row.lasting_ms().is_none();
        Some(
            SpellArea {
                ends_with_caster: ends || endless || area.ends_with_caster,
                ends_ms: if endless { u64::MAX } else { area.ends_ms },
                ..area
            }
            .with_links(spell.place.chain),
        )
    }

    /// Where the owner of `area` stands now: the body its shot stuck to ([`AreaHolder`]), else
    /// its player, its mob, or the player a game mode cast it on; `None` when it stays. An
    /// `AttachToOwner` area moves with it (`Rune_SpinningSwords_AttachedToPlayer`,
    /// `VoidGauntlet_SiphonAura_AoE`, the Sticky Bomb's blast).
    fn area_owner_at(&mut self, area: &SpellArea) -> Option<Position> {
        match area.holder {
            AreaHolder::Caster => {}
            AreaHolder::Target(target) => {
                let walker = self.spell_walker_at(target);
                return self.target_at(target).or(walker.map(|(at, _)| at));
            }
            AreaHolder::Friend(bits) => {
                return Some(
                    self.world
                        .get::<Body>(Entity::from_bits(bits))?
                        .motion
                        .position(),
                );
            }
            AreaHolder::Level => return None,
        }
        let entity = match &area.caster {
            AreaCaster::Player { entity, .. } => *entity,
            AreaCaster::Mob { .. } => return self.mobs.get(area.source).map(|mob| mob.position),
            AreaCaster::GameMode => self.player_by_number(area.source)?,
        };
        Some(self.world.get::<Body>(entity)?.motion.position())
    }

    /// The entity that `area` hangs on, by number. Observed (retail spell states): 7,798 of the 7,824
    /// areas of mobs with `AttachToOwner` name theirs, and 129,345 of the 130,145 of players.
    fn area_owner(&self, area: &SpellArea) -> Option<u64> {
        if area.buff.as_ref().is_some_and(BuffArea::hangs_on_mob) {
            return Some(area.source);
        }
        if !area.spell.attach_to_owner {
            return None;
        }
        match area.holder {
            AreaHolder::Caster => Some(area.source),
            AreaHolder::Target(target) => Some(target),
            AreaHolder::Friend(bits) => {
                let friend = self.world.get::<Player>(Entity::from_bits(bits))?;
                Some(friend.number)
            }
            AreaHolder::Level => None,
        }
    }

    /// the centre of the area whose spell entity is `number`
    pub(super) fn area_centre_of(&self, number: u64) -> Option<Position> {
        let area = |area: &&SpellArea| area.entity == Some(number);
        self.spell_areas.iter().find(area).map(|area| area.centre)
    }

    /// Opens `area`; it takes effect from its start ([`SimWorld::tick_spell_areas`]).
    pub(super) fn open_spell_area(&mut self, area: SpellArea) {
        tracing::debug!(
            source = area.source,
            spell = %area.spell.id,
            x = area.centre.x,
            y = area.centre.y,
            starts_ms = area.starts_ms,
            ends_ms = area.ends_ms,
            hit_amount = area.hit_amount,
            "spell area"
        );
        self.spell_areas.push(area);
    }

    /// Runs the spell areas open at `now_ms` and closes the ones that end; gives their hits.
    pub(super) fn tick_spell_areas(
        &mut self,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let mut results = Vec::new();
        let mut open = Vec::new();
        let mut evicted = Vec::new();
        self.step_spell_walkers(now_ms);
        self.throw_rains(now_ms);
        self.tick_thrown_spells(now_ms);
        for mut area in std::mem::take(&mut self.spell_areas) {
            if now_ms < area.starts_ms {
                open.push(area);
                continue;
            }
            if area.entity.is_some_and(|number| self.thing_broke(number)) {
                self.end_gifts(&area, now_ms);
                self.clear_area(&area, &area.mobs_in, &area.players_in);
                continue;
            }
            if area
                .while_effect
                .is_some_and(|held_by| !self.mob_holds(held_by))
            {
                self.end_mob_area(&area, now_ms);
                continue;
            }
            if area.buff.is_some() {
                if self.tick_buff_area(&mut area, now_ms, &mut open) {
                    open.push(area);
                }
                continue;
            }
            let mob_gone = matches!(area.caster, AreaCaster::Mob { .. })
                && !self.mob_or_thing_stands(area.source);
            if (mob_gone && area.goes_with_its_mob()) || self.lost_its_effect(&area) {
                self.end_mob_area(&area, now_ms);
                continue;
            }
            if !area.shown {
                area.shown = true;
                area.thing_ends_ms = self.thing_ends_ms(&area, now_ms);
                if let Some(spawned) = self.spawn_spell_entity(&area, now_ms) {
                    area.entity = Some(spawned.number);
                    evicted.extend(spawned.evicted);
                }
            }
            if area.spell.attach_to_owner
                && let Some(at) = self.area_owner_at(&area)
            {
                let [east_m, north_m, up_m] = area.held_off_m;
                area.centre = Position {
                    x: at.x + east_m,
                    y: at.y + north_m,
                    z: at.z + up_m,
                };
            }
            if let Some((at, yaw)) = area.entity.and_then(|number| self.spell_walker_at(number)) {
                (area.centre, area.yaw) = (at, yaw);
            }
            if let Some(number) = area.entity {
                self.mobs.move_object(number, area.centre);
            }
            if !area.ended {
                results.extend(self.area_pass(&mut area, now_ms));
            }
            results.extend(self.blast_pass(&mut area, now_ms));
            self.touch_pass(&mut area, now_ms);
            results.extend(self.pulse_pass(&mut area, now_ms));
            self.gift_pass(&mut area, now_ms);
            self.trail_pass(&mut area, now_ms);
            self.own_cast_pass(&mut area, now_ms);
            if !area.ended && now_ms >= area.ends_ms {
                area.ended = true;
                if area.spell.lasting_ms().is_some() && area.spell.clear_on_end {
                    self.clear_area(&area, &area.mobs_in, &area.players_in);
                    self.clear_area(&area, &[], &area.foes_in);
                }
            }
            if !area.ended
                || now_ms < area.stands_until_ms()
                || now_ms < area.blasts_end_ms()
                || !area.pulses_over(now_ms)
            {
                open.push(area);
                continue;
            }
            self.end_gifts(&area, now_ms);
            if let Some(number) = area.entity.filter(|_| area.stands_open()) {
                self.keep_spell_entity(number, now_ms);
            }
        }
        // the trails and the things opened some
        open.append(&mut self.spell_areas);
        self.spell_areas = open;
        results.extend(self.tick_placed_traps(now_ms));
        results.extend(self.tick_pylons(now_ms));
        self.tick_spell_things(now_ms);
        self.end_evicted_instances(&evicted, now_ms);
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.spell_entities)
            .into_iter()
            .partition(|(_, until_ms)| now_ms >= *until_ms);
        self.spell_entities = kept;
        for (number, _) in gone {
            self.stations.remove_camp(number);
            self.spell_things.retain(|thing| thing.number() != number);
            self.drop_spell_walker(number);
            self.end_areas_by(number, now_ms);
            let mut players = self.world.query::<&mut Player>();
            for mut player in players.iter_mut(&mut self.world) {
                player.abilities.instances.gone(number);
            }
        }
        results
    }

    /// the areas of mobs that `ends` picks go
    fn end_mob_areas(&mut self, ends: impl Fn(&Mobs, &SpellArea) -> bool, now_ms: u64) {
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.spell_areas)
            .into_iter()
            .partition(|area| ends(&self.mobs, area));
        self.spell_areas = kept;
        for area in &gone {
            self.end_mob_area(area, now_ms);
        }
    }

    /// The mob of `area` is dead or its fight is over: the area and its effects go.
    fn end_mob_area(&mut self, area: &SpellArea, now_ms: u64) {
        self.end_gifts(area, now_ms);
        self.clear_area(area, &area.mobs_in, &area.players_in);
        if let Some(number) = area.entity {
            self.keep_spell_entity(number, now_ms);
        }
    }

    /// Ends now the areas and the spell entities in `evicted`: the oldest ability instances of
    /// full rows ([`super::ability_instances::AbilityInstances`]), or the ice a player leaves
    /// ([`SimWorld::tell_tomb`]).
    pub(super) fn end_evicted_instances(&mut self, evicted: &[u64], now_ms: u64) {
        for area in &mut self.spell_areas {
            if area.entity.is_some_and(|entity| evicted.contains(&entity)) {
                area.ends_ms = area.ends_ms.min(now_ms);
                area.thing_ends_ms = area.thing_ends_ms.min(now_ms);
            }
        }
        for (number, until_ms) in &mut self.spell_entities {
            if evicted.contains(number) {
                *until_ms = now_ms;
            }
        }
        for trap in &mut self.placed_traps {
            if evicted.contains(&trap.number) {
                trap.ends_ms = trap.ends_ms.min(now_ms);
            }
        }
    }

    /// Places a landed Musket bear trap (`trap_bear_dmg.dynamicslice`) at `at` for `attacker`,
    /// tracking it as ability instance type `0` (max 2 per player; a 3rd evicts the oldest).
    pub(super) fn place_musket_trap(
        &mut self,
        attacker: &ConnectionRef,
        at: Position,
        now_ms: u64,
    ) {
        let Some(&entity) = self.by_connection.get(attacker) else {
            return;
        };
        let Some((caster_number, owner, yaw)) = self.world.get::<Player>(entity).map(|player| {
            (
                player.number,
                OwnerIdentification {
                    first: player.character.to_string().into_bytes(),
                    second: player.name.clone().into_bytes(),
                    kind: NO_OWNER_KIND,
                },
                player.view.map_or(0.0, |view| view.yaw),
            )
        }) else {
            return;
        };
        let Some(start) = WorldPosition::from_metres(at.x, at.y, at.z) else {
            return;
        };
        let Ok(static_states) = TRAP_STATIC_MEMBERS
            .iter()
            .map(|bytes| BundleMember::read_from(bytes).map(|(member, _)| member))
            .collect::<Result<Vec<_>, _>>()
        else {
            return;
        };
        let rotation = yaw_rotation(yaw);
        let namespace = SPELL_ENTITY_NAMESPACE ^ self.me.generation;
        let mut raw_id = [0; RAW_ID_LEN];
        let number = self.stations.place_camp(|number| {
            let gde_ref = dynamic_ref(namespace, number as usize);
            raw_id = gde_ref;
            let member = |component, state| BundleMember { component, state };
            let mut ownership = unowned(PERMISSION_RULE, "");
            ownership.owner = Some(owner.clone());
            let mut members = vec![
                member(
                    CARD_COMPONENT,
                    MemberState::GdeMetadata(GdeMetadataReplicatedState {
                        asset: Some(AssetId {
                            id: TRAP_BEAR_DMG_ASSET,
                            sub_id: DYNAMIC_SLICE_SUB_ID,
                        }),
                        gde_ref: Some(gde_ref),
                    }),
                ),
                member(TRAP_OWNERSHIP_COMPONENT, MemberState::Ownership(ownership)),
                member(
                    TRAP_POSITION_COMPONENT,
                    MemberState::Position(PositionInTheWorldReplicatedState {
                        position: Some(start),
                        rotation: Some(rotation),
                        scale: None,
                    }),
                ),
            ];
            members.extend(static_states);
            Station {
                gde_ref,
                position: at,
                station_type: String::new(),
                name: Vec::new(),
                members,
            }
        });
        let ends_ms = now_ms.saturating_add(TRAP_LIFETIME_MS);
        self.spell_entities.push((number, ends_ms));
        let caster = AreaCaster::Player {
            connection: attacker.clone(),
            entity,
        };
        if let Some(evicted) =
            self.track_ability_instance(&caster, &TRAP_BEAR_DMG_ASSET, (number, raw_id))
        {
            self.end_evicted_instances(&[evicted], now_ms);
        }
        let rends = self.ability_on(entity, TRAP_REND_UPGRADE);
        let damage_row = if rends { TRAP_REND_ROW } else { TRAP_ROW };
        self.placed_traps.push(PlacedTrap {
            number,
            attacker: attacker.clone(),
            caster: entity,
            at,
            armed_ms: now_ms.saturating_add(TRAP_ARM_MS),
            ends_ms,
            triggered: false,
            damage_row,
        });
        tracing::debug!(
            player = caster_number,
            station = number,
            ?at,
            "placed musket bear trap"
        );
    }

    /// Ticks armed Musket bear traps: when a living mob or PvP foe steps within
    /// [`TRAP_TRIGGER_RADIUS_M`], deals the trap's row (the hit puts its `StatusEffect`s on), and
    /// schedules despawn.
    fn tick_placed_traps(&mut self, now_ms: u64) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let mut results = Vec::new();
        let mut kept = Vec::with_capacity(self.placed_traps.len());
        let traps = std::mem::take(&mut self.placed_traps);
        for mut trap in traps {
            if now_ms >= trap.ends_ms {
                continue;
            }
            if !trap.triggered && now_ms >= trap.armed_ms {
                // A mob steps on it first; else a PvP foe of the trap's player.
                let target = self
                    .living_mobs_within(trap.at, TRAP_TRIGGER_RADIUS_M)
                    .into_iter()
                    .next()
                    .or_else(|| {
                        self.foe_places(trap.caster)
                            .into_iter()
                            .find(|(_, at, _)| {
                                at.horizontal_distance(trap.at) <= TRAP_TRIGGER_RADIUS_M
                            })
                            .map(|(number, _, _)| number)
                    });
                if let Some(number) = target {
                    trap.triggered = true;
                    let despawn_ms = now_ms.saturating_add(TRAP_SNAP_DESPAWN_MS);
                    trap.ends_ms = trap.ends_ms.min(despawn_ms);
                    for (entity_number, until_ms) in &mut self.spell_entities {
                        if *entity_number == trap.number {
                            *until_ms = (*until_ms).min(despawn_ms);
                        }
                    }
                    results.push(self.hit_paced(
                        &trap.attacker,
                        number,
                        trap.damage_row,
                        None,
                        Pace::area(trap.at),
                        now_ms,
                    ));
                }
            }
            kept.push(trap);
        }
        self.placed_traps = kept;
        results
    }

    /// Tracks the spell entity `number` (raw id `raw_id`) of slice `asset` as an ability
    /// instance of the player that cast `caster`, when the slice has an instance type
    /// ([`nw_content::ability_instances`]); the spell entity it put out of its slot, if any.
    fn track_ability_instance(
        &mut self,
        caster: &AreaCaster,
        asset: &[u8; ASSET_ID_LEN],
        (number, raw_id): (u64, [u8; RAW_ID_LEN]),
    ) -> Option<u64> {
        let AreaCaster::Player { entity, .. } = caster else {
            return None;
        };
        let instance_type = self.content.ability_instances.type_of(asset)?;
        let slots = self.content.ability_instances.slots_for(instance_type);
        let server_ms = self.server_ms;
        let mut player = self.world.get_mut::<Player>(*entity)?;
        player
            .abilities
            .instances
            .track(instance_type, slots, (number, raw_id), server_ms)?
            .evicted
    }

    /// the live states of `slice`; `None` when one of them is not known
    fn live_states(&self, area: &SpellArea, slice: &SpellSlice) -> Option<Vec<BundleMember>> {
        if !slice.unfilled.is_empty() {
            return None;
        }
        let health = match &slice.health {
            Some(health) => Some(self.born_health(area, health)?),
            None => None,
        };
        let walk = born_walk(slice, area.centre, area.yaw);
        Some(health.into_iter().chain(walk).collect())
    }

    /// the first `health` of the thing of `area`: a share of its caster's most health, or that of
    /// its row at its level. Observed (1,150 retail cards of mobs' things): it has the level of its
    /// row, and its caster's when that one stands above the level of its own row
    /// (`AI_Evil_Knight_Fire_Champion_Eruption`: 481,440 at 66, 652,110 at 75). A mutated run does
    /// not change it (two retail runs: a naga of twice its health, all its cores of the plain
    /// 36,344)
    fn born_health(&self, area: &SpellArea, health: &SliceHealth) -> Option<BundleMember> {
        let most = match &area.caster {
            AreaCaster::Player { entity, .. } => self.world.get::<Vitals>(*entity)?.health.max(),
            AreaCaster::Mob { .. } => self.mobs.get(area.source)?.health.max(),
            AreaCaster::GameMode => 0,
        };
        let share = health.owner_share.filter(|_| most > 0);
        let own = share.map(|share| amount_of(most) * share);
        let mut member = born_vitals(&health.state, own, self.server_ms)?;
        if let MemberState::Vitals(VitalsState {
            slot_0: Some(slot), ..
        }) = &mut member.state
            && share.is_none()
            && let (Some(row), Some(level)) = (slot.vitals_id, slot.vitals_level)
        {
            let level = self.thing_level(area, level);
            slot.vitals_level = Some(level);
            if let Some(full) = self.mobs.full_health_of(row, level) {
                set_most_health(slot, amount_of(full));
            }
        }
        Some(member)
    }

    /// the level of the thing of `area`, whose row says `own`
    fn thing_level(&self, area: &SpellArea, own: u32) -> u32 {
        self.mobs
            .raised_level(area.source)
            .map_or(own, |raised| raised.max(own))
    }

    /// the base damage of the vitals row of the thing of `area`
    fn thing_damage(&self, area: &SpellArea) -> Option<u32> {
        let spell = lowercase_crc32(&area.spell.id);
        let slice = self.content.spell_slices.of(area.parent, spell)?;
        let born = born_vitals(&slice.health.as_ref()?.state, None, self.server_ms)?;
        let MemberState::Vitals(vitals) = born.state else {
            return None;
        };
        let slot = vitals.slot_0?;
        let level = self.thing_level(area, slot.vitals_level?);
        let attack = self.mobs.attack_of(slot.vitals_id?, level)?;
        // whole points
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Some(attack.base_damage as u32)
    }

    /// the script of `owner` tells the ice around it the message of CRC-32 `message`: the ice
    /// goes at once. Observed: 13 of 13 own casts of three captures (`Playthrough_Part_10`, `12`
    /// and `14`), gone within 0.03 s of the start of the clip that leaves it
    pub(super) fn tell_tomb(&mut self, owner: Entity, message: u32, now_ms: u64) {
        if !TOMB_ENDS.map(lowercase_crc32).contains(&message) {
            return;
        }
        let tombs: Vec<u64> = self
            .spell_areas
            .iter()
            .filter(|area| {
                area.spell.id == TOMB_SPELL
                    && matches!(area.caster, AreaCaster::Player { entity, .. } if entity == owner)
            })
            .filter_map(|area| area.entity)
            .collect();
        self.end_evicted_instances(&tombs, now_ms);
    }

    /// when the thing of `area`, which comes at `now_ms`, goes by itself: at the end of its area
    /// ([`SpellRow::lasting_ms`]), else when its slice says so, else with its mob (`u64::MAX`). The
    /// area of a mob stands as long: the spells, the beams and the things that come out of it have
    /// their place from that.
    ///
    /// Observed (retail, the things of 60 spells of mobs): of those with `Duration` -1 the ball of
    /// the siren went at the 23.0 s of its slice, and what no timer ends stood with its caster: the
    /// disk of Horus up to 161 s, the summoner of Thorpe's ogres 30.6 s (943, 950).
    ///
    /// Inferred: a thing that hangs on somebody and has no end goes with its first pass, as before
    fn thing_ends_ms(&self, area: &SpellArea, now_ms: u64) -> u64 {
        let row = &area.spell;
        let slice = self
            .content
            .spell_slices
            .of(area.parent, lowercase_crc32(&row.id));
        let Some(slice) = slice else {
            return area.ends_ms;
        };
        let loads = &slice.signals.loads;
        let is_timed = row.timed_ms().is_some();
        let endless = matches!(area.caster, AreaCaster::Mob { .. })
            && row.has_no_time()
            && row.slice_life_ms.is_none()
            && loads.gone_ms.is_none()
            && area.ends_with_caster
            && !row.attach_to_owner;
        if endless {
            return u64::MAX;
        }
        // its spawners bring on their own clock, and what does not stay goes with it
        let brings_ms = if is_timed {
            loads.brings_until_ms()
        } else {
            loads.held_ms()
        };
        let brings_ms = Some(brings_ms).filter(|brings_ms| *brings_ms > 0);
        let brings = brings_ms.map(|brings_ms| now_ms.saturating_add(brings_ms));
        // with no `Duration` it goes when its slice removes itself, after its area too
        let own_ms = row
            .slice_life_ms
            .filter(|_| !is_timed && !row.keeps_old_life);
        let own = own_ms.map(|own_ms| area.starts_ms.saturating_add(own_ms));
        area.ends_ms.max(brings.max(own).unwrap_or_default())
    }

    /// Spawns the spell entity of `area`, when its spell has a slice that the server can fill
    /// and its caster is here; a player's entity of a typed slice is tracked as an ability
    /// instance ([`SimWorld::track_ability_instance`]).
    fn spawn_spell_entity(&mut self, area: &SpellArea, now_ms: u64) -> Option<SpawnedEntity> {
        let spell = lowercase_crc32(&area.spell.id);
        let slice = self.content.spell_slices.of(area.parent, spell).cloned()?;
        let Some(mut states) = self.live_states(area, &slice) else {
            tracing::debug!(
                spell = %area.spell.id,
                unfilled = ?slice.unfilled,
                "spell entity not spawned: states without bytes"
            );
            return None;
        };
        let born = states.first().cloned();
        states.extend(rest_states(&slice)?);
        let gone_ms = area.ends_ms.max(area.thing_ends_ms);
        let until_ms = if area.spell.keeps_old_life || gone_ms <= area.starts_ms {
            gone_ms.max(area.starts_ms.saturating_add(ONE_PASS_ENTITY_MS))
        } else {
            gone_ms
        };
        // the end of its volumes or its trail takes it down
        let until_ms = if area.stands_open() {
            u64::MAX
        } else {
            until_ms
        };
        let spawned = self.place_spell_entity(area, &slice, states, until_ms)?;
        if let Some(health) = &slice.health {
            let caster = (area.caster.clone(), area.centre);
            self.add_spell_thing(caster, &spawned, (health, born));
        }
        let walks = tree_thing(&slice.asset).is_some_and(|thing| thing.walks);
        let maker = area.made_by.filter(|_| !walks);
        let shoots =
            matches!(area.caster, AreaCaster::Mob { .. }) && self.mobs.shoots_beams(&slice.asset);
        if let Some(by) = maker.or_else(|| shoots.then_some(area.source)) {
            self.tree_thing_joins(spawned.number, by, area, &slice);
        }
        if maker.is_none() && !area.spell.attach_to_owner {
            let place = (area.centre, area.yaw);
            self.add_spell_walker(spawned.number, &slice, place, now_ms);
            self.cast_start_effects(spawned.number, area, &slice, now_ms);
        }
        if SIPHON_SLICES.contains(&slice.asset) {
            self.spawn_siphon(area, facet_of_raw_id(&spawned.raw_id));
        }
        let (own, place) = ((spawned.number, &slice.signals), (area.centre, area.yaw));
        self.spell_thing_starts(own, place, area.source, now_ms);
        Some(spawned)
    }

    /// Whether the spell entity of slot key `number` is in the world.
    pub(super) fn has_spell_entity(&self, number: u64) -> bool {
        self.spell_entities
            .iter()
            .any(|(entity, _)| *entity == number)
    }

    /// The spell entity of slot key `number` goes at `until_ms`.
    pub(super) fn keep_spell_entity(&mut self, number: u64, until_ms: u64) {
        for (entity, ends_ms) in &mut self.spell_entities {
            if *entity == number {
                *ends_ms = until_ms;
            }
        }
    }

    /// Places the entity of `area` with the components of `slice` and its other `states`, until
    /// `until_ms`; `None` when its caster is not here.
    pub(super) fn place_spell_entity(
        &mut self,
        area: &SpellArea,
        slice: &SpellSlice,
        states: Vec<BundleMember>,
        until_ms: u64,
    ) -> Option<SpawnedEntity> {
        let spell = lowercase_crc32(&area.spell.id);
        let start = WorldPosition::from_metres(area.centre.x, area.centre.y, area.centre.z)?;
        let owner = match &area.caster {
            AreaCaster::Player { entity, .. } => {
                let owner =
                    self.world
                        .get::<Player>(*entity)
                        .map(|player| OwnerIdentification {
                            first: player.character.to_string().into_bytes(),
                            second: player.name.clone().into_bytes(),
                            kind: NO_OWNER_KIND,
                        })?;
                Some(owner)
            }
            AreaCaster::Mob { .. } | AreaCaster::GameMode => None,
        };
        let turn = area
            .turn
            .map_or_else(|| yaw_rotation(area.yaw), Rotation::of_quaternion);
        let owned_by = area.owned_by.unwrap_or(area.source);
        let mut spell_state = spell_state(spell, (start, turn), owned_by);
        if let Some(owner) = self.area_owner(area) {
            spell_state.attachment = Some(caster_ref(owner));
        }
        let namespace = SPELL_ENTITY_NAMESPACE ^ self.me.generation;
        let position = area.centre;
        let mut raw_id = [0; RAW_ID_LEN];
        let number = self.stations.place_camp(|number| {
            // A slot key is far below `usize::MAX` on the 64-bit targets the server runs on.
            let gde_ref = dynamic_ref(namespace, number as usize);
            raw_id = gde_ref;
            let mut members = vec![BundleMember {
                component: CARD_COMPONENT,
                state: MemberState::GdeMetadata(spell_card(slice, gde_ref)),
            }];
            members.extend(spell_members(slice, spell_state, owner));
            members.extend(states);
            Station {
                gde_ref,
                position,
                station_type: String::new(),
                name: Vec::new(),
                members,
            }
        });
        self.spell_entities.push((number, until_ms));
        self.mobs
            .add_tagged_thing(number, (area.centre, area.yaw), &slice.nw_tags);
        let evicted = self.track_ability_instance(&area.caster, &slice.asset, (number, raw_id));
        Some(SpawnedEntity {
            number,
            raw_id,
            evicted,
        })
    }

    /// Tells each player near the siphon entity (facet entity `facet`) of `area` that it ties
    /// what its shot stuck to and its caster (2909, after the entity's card). Observed (1,267
    /// retail ledgers): the second `GdeRef` was the caster of the entity's spell state in each
    /// of the 996 calls whose card was read, the first the player or mob it was tied to; the
    /// call came a median 85 ms after the card (p10 55, p90 117). An area that is not held by
    /// what its shot hit ties nothing and sends none.
    fn spawn_siphon(&mut self, area: &SpellArea, facet: u64) {
        let tied = match area.holder {
            AreaHolder::Target(number) => Some(number),
            AreaHolder::Friend(bits) => self
                .world
                .get::<Player>(Entity::from_bits(bits))
                .map(|player| player.number),
            AreaHolder::Caster | AreaHolder::Level => None,
        };
        let Some(tied) = tied else {
            return;
        };
        let siphon = ServerMessage::CombatEffect(CombatEffectMsg::ClientSpawnSiphon {
            header: FacetHeader {
                target: facet.wrapping_add(SPELL_COMPONENT),
                entity: facet,
            },
            first_id: raw_id_of_entity(tied),
            first: facet_entity(tied),
            second_id: raw_id_of_entity(area.source),
            second: facet_entity(area.source),
        });
        for seer in self.players_within(area.centre, self.settings.interest_radius_m) {
            if let Some(connection) = self.world.get::<Player>(seer).map(|p| p.connection.clone()) {
                super::send_now(
                    &mut self.after_bundles,
                    &connection,
                    std::slice::from_ref(&siphon),
                );
            }
        }
    }

    /// One pass of `area` at `now_ms`: the enemies first in it take its damage row; the targets
    /// in it hold its effects, and with `ClearOnExit` the ones that left lose them. The hits of
    /// a mob's area on players go to [`SimWorld::take_spell_area_mob_hits`].
    fn area_pass(
        &mut self,
        area: &mut SpellArea,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        match area.caster.clone() {
            AreaCaster::Player { connection, entity } => {
                self.player_area_pass(area, (&connection, entity), now_ms)
            }
            AreaCaster::Mob { table } => {
                self.mob_area_pass(area, table.as_deref(), true, now_ms);
                Vec::new()
            }
            AreaCaster::GameMode => {
                self.mob_area_pass(area, None, false, now_ms);
                Vec::new()
            }
        }
    }

    /// A pass of the damage volumes of the area of a player ([`SpellBlast`]): each volume active
    /// at `now_ms` hits each of the player's enemies inside it (the mobs, its PvP foes and the
    /// start objects that take the players' hits) once, and its pull takes a mob toward the
    /// area's centre. The game mode's area has none, and a mob's has its own pass
    /// ([`mob_buff_areas`]).
    fn blast_pass(
        &mut self,
        area: &mut SpellArea,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let AreaCaster::Player { connection, entity } = area.caster.clone() else {
            return Vec::new();
        };
        let mut results = Vec::new();
        for (index, blast) in area.spell.blasts.clone().iter().enumerate() {
            if blast.on_impact != area.impact {
                continue;
            }
            let from_ms = area.starts_ms.saturating_add(blast.after_ms);
            if now_ms < from_ms || (!area.impact && now_ms >= area.blast_until_ms(blast)) {
                continue;
            }
            let foes: Vec<u64> = self
                .foe_places(entity)
                .into_iter()
                .filter(|(_, at, _)| at.horizontal_distance(area.centre) <= blast.radius_m)
                .map(|(number, _, _)| number)
                .collect();
            let targets: Vec<u64> = self
                .living_mobs_within(area.centre, blast.radius_m)
                .into_iter()
                .chain(foes)
                .chain(self.objects_within(area.centre, blast.radius_m))
                .chain(self.gates_within(area.centre, blast.radius_m))
                .chain(self.quest_objects_within(entity, area.centre, blast.radius_m))
                .chain(self.things_within(entity, area.centre, blast.radius_m))
                .collect();
            for target in targets {
                if area.blast_hits.contains(&(index, target)) {
                    continue;
                }
                area.blast_hits.push((index, target));
                results.push(self.hit_paced(
                    &connection,
                    target,
                    &blast.damage_row,
                    None,
                    Pace::area(area.centre).toward(area.centre),
                    now_ms,
                ));
            }
        }
        results
    }

    /// A pass of the area of the player `caster` (its connection and entity): the mobs and its
    /// PvP foes ([`SimWorld::pvp_foes`]) are its enemies, the other players its friends.
    fn player_area_pass(
        &mut self,
        area: &mut SpellArea,
        (connection, caster): (&ConnectionRef, Entity),
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let radius = area.spell.radius_m.unwrap_or(POINT_RADIUS_M);
        let targets = area.spell.target_types.clone().unwrap_or_default();
        let effects = area.spell.status_effects.clone();
        let own_row = area
            .spell
            .damage_row
            .clone()
            .filter(|_| !area.pulses_own_row());
        let mut results = Vec::new();
        if ENEMY_TARGETS.contains(&targets.as_str()) {
            let damage_base = self.spell_damage_base(caster);
            results.extend(self.foe_area_pass(area, (connection, caster), damage_base, now_ms));
            let mut inside = self.living_mobs_within(area.centre, radius);
            inside.retain(|mob| area.ties(*mob));
            for mob in &inside {
                let first = !area.hit.contains(mob);
                if first {
                    area.hit.push(*mob);
                    let hurt = match own_row.as_deref() {
                        Some(row) => {
                            let result = self.hit_paced(
                                connection,
                                *mob,
                                row,
                                None,
                                Pace::area(area.centre),
                                now_ms,
                            );
                            let hurt = matches!(result, Ok(AttackOutcome::Hit { .. }));
                            results.push(result);
                            hurt
                        }
                        None => true,
                    };
                    if hurt && !effects.is_empty() {
                        area.mobs_in.push(*mob);
                    }
                }
                if area.mobs_in.contains(mob) {
                    self.spell_effects_on_mob(*mob, &effects, (area.source, damage_base), !first);
                }
            }
            if area.spell.clear_on_exit {
                self.clear_area(area, &left(&area.mobs_in, &inside), &[]);
                area.mobs_in.retain(|mob| inside.contains(mob));
            }
            // A start object that takes the players' hits (an explosive barrel) takes the
            // damage row once, and holds no effect.
            if let Some(row) = area.spell.damage_row.clone() {
                let mut objects = self.objects_within(area.centre, radius);
                objects.extend(self.gates_within(area.centre, radius));
                objects.extend(self.things_within(caster, area.centre, radius));
                objects.extend(self.quest_objects_within(caster, area.centre, radius));
                for object in objects {
                    if !area.hit.contains(&object) {
                        area.hit.push(object);
                        results.push(self.hit_paced(
                            connection,
                            object,
                            &row,
                            None,
                            Pace::area(area.centre),
                            now_ms,
                        ));
                    }
                }
            }
        }
        if !effects.is_empty() && FRIEND_TARGETS.contains(&targets.as_str()) {
            let inside = if targets == SELF_TARGET {
                vec![caster]
            } else {
                let reach_m = area.spell.ahead_box.map_or(radius, |shape| {
                    shape.half_length_m.hypot(shape.half_width_m)
                });
                let mut inside = self.players_within(area.centre, reach_m);
                inside.retain(|player| {
                    let body = self.world.get::<Body>(*player);
                    body.is_some_and(|body| area.holds_friend(body.motion.position()))
                        && !self.pvp_foes(caster, *player)
                });
                if targets == GROUP_TARGET {
                    inside.retain(|player| self.group_mates(caster, *player));
                }
                inside
            };
            let cast = self.cast_of(area.spell.damage_row.as_deref(), area.starts_ms);
            for player in &inside {
                let held = area.players_in.contains(player);
                if !held {
                    area.players_in.push(*player);
                }
                let giver = SpellGiver {
                    source: area.source,
                    hit_amount: area.hit_amount,
                    cast: Some(cast),
                };
                self.spell_effects_on_player(*player, &effects, giver, held);
            }
            if area.spell.clear_on_exit {
                self.clear_area(area, &[], &left(&area.players_in, &inside));
                area.players_in.retain(|player| inside.contains(player));
            }
        }
        results
    }

    /// The part of a pass of the area of the player `caster` on its PvP foes inside it: each
    /// takes the damage row once, and holds the effects while it stands in the area, as a mob
    /// does, with the caster's damage base `damage_base` ([`SimWorld::spell_damage_base`]).
    fn foe_area_pass(
        &mut self,
        area: &mut SpellArea,
        (connection, caster): (&ConnectionRef, Entity),
        damage_base: f64,
        now_ms: u64,
    ) -> Vec<Result<AttackOutcome, AttackRefusal>> {
        let radius = area.spell.radius_m.unwrap_or(POINT_RADIUS_M);
        let effects = area.spell.status_effects.clone();
        let inside: Vec<(u64, Entity)> = self
            .foe_places(caster)
            .into_iter()
            .filter(|(number, at, _)| {
                at.horizontal_distance(area.centre) <= radius && area.ties(*number)
            })
            .filter_map(|(number, _, _)| Some((number, self.player_by_number(number)?)))
            .collect();
        let own_row = area
            .spell
            .damage_row
            .clone()
            .filter(|_| !area.pulses_own_row());
        let mut results = Vec::new();
        for (number, foe) in &inside {
            let first = !area.hit.contains(number);
            if first {
                area.hit.push(*number);
                let hurt = match own_row.as_deref() {
                    Some(row) => {
                        let result = self.hit_paced(
                            connection,
                            *number,
                            row,
                            None,
                            Pace::area(area.centre),
                            now_ms,
                        );
                        let hurt = matches!(result, Ok(AttackOutcome::Hit { .. }));
                        results.push(result);
                        hurt
                    }
                    None => true,
                };
                if hurt && !effects.is_empty() {
                    area.foes_in.push(*foe);
                }
            }
            if area.foes_in.contains(foe) {
                let giver = SpellGiver::plain(area.source, damage_base);
                self.spell_effects_on_player(*foe, &effects, giver, !first);
            }
        }
        if area.spell.clear_on_exit {
            let here: Vec<Entity> = inside.iter().map(|(_, foe)| *foe).collect();
            self.clear_area(area, &[], &left(&area.foes_in, &here));
            area.foes_in.retain(|foe| here.contains(foe));
        }
        results
    }

    /// A pass of the area of a mob, whose damage table is `table`: the players are its
    /// enemies, the mobs its friends (a self heal or buff holds on the mob alone) when
    /// `with_friends` (the game mode's area has no friends).
    fn mob_area_pass(
        &mut self,
        area: &mut SpellArea,
        table: Option<&str>,
        with_friends: bool,
        now_ms: u64,
    ) {
        if let Some(friend) = area.friend {
            self.mob_area_on_friend(area, table, friend, now_ms);
            return;
        }
        if let Some(links) = area.links.take() {
            self.chain_pass(area, links, (table, with_friends), now_ms);
            return;
        }
        let radius = area.spell.radius_m.unwrap_or(POINT_RADIUS_M);
        let targets = area.spell.target_types.clone().unwrap_or_default();
        if ENEMY_TARGETS.contains(&targets.as_str()) {
            self.mob_area_on_structures(area, table, radius);
            let inside = self.players_within(area.centre, radius);
            self.mob_area_on_players(area, table, &inside, now_ms);
        }
        if with_friends
            && !area.spell.status_effects.is_empty()
            && FRIEND_TARGETS.contains(&targets.as_str())
        {
            let inside = if targets == SELF_TARGET {
                vec![area.source]
            } else {
                self.living_mobs_within(area.centre, radius)
            };
            self.mob_area_on_mobs(area, &inside);
        }
    }

    /// the mobs `inside` the area `area` of a mob, its friends: each holds its effects while it is in
    /// it
    fn mob_area_on_mobs(&mut self, area: &mut SpellArea, inside: &[u64]) {
        let effects = area.spell.status_effects.clone();
        for mob in inside {
            let held = area.mobs_in.contains(mob);
            if !held {
                area.mobs_in.push(*mob);
            }
            self.spell_effects_on_mob(*mob, &effects, (area.source, area.hit_amount), held);
        }
        if area.spell.clear_on_exit {
            self.clear_area(area, &left(&area.mobs_in, inside), &[]);
            area.mobs_in.retain(|mob| inside.contains(mob));
        }
    }

    /// The area `area` of a mob, whose damage table is `table`, takes its one friend `friend`: once,
    /// with its damage row and its effects.
    fn mob_area_on_friend(
        &mut self,
        area: &mut SpellArea,
        table: Option<&str>,
        friend: u64,
        now_ms: u64,
    ) {
        if area.mobs_in.contains(&friend) {
            return;
        }
        area.mobs_in.push(friend);
        if let Some((row, table)) = area.spell.damage_row.as_deref().zip(table) {
            let place = (friend, area.centre);
            let row = RowHit::of(table, row);
            let outcome = self.mob_area_hit_on_mob(area.source, place, row, now_ms);
            self.spell_area_mob_hits.extend(outcome);
        }
        let effects = area.spell.status_effects.clone();
        self.spell_effects_on_mob(friend, &effects, (area.source, area.hit_amount), false);
    }

    /// the players `inside` the area `area` of a mob, whose damage table is `table`: each takes its
    /// damage row once, and holds its effects while it is in it
    fn mob_area_on_players(
        &mut self,
        area: &mut SpellArea,
        table: Option<&str>,
        inside: &[Entity],
        now_ms: u64,
    ) {
        let effects = area.spell.status_effects.clone();
        let own_row_beats = area.pulses_own_row()
            || area
                .entity
                .is_some_and(|thing| !self.mobs.beams(thing).is_empty());
        for player in inside {
            let Some(number) = self
                .world
                .get::<Player>(*player)
                .map(|player| player.number)
            else {
                continue;
            };
            let first = !area.hit.contains(&number);
            if first {
                area.hit.push(number);
                // a volume with a beat gives that hit, or the beam of its thing
                let row = area.spell.damage_row.as_deref().filter(|_| !own_row_beats);
                let hurt = match row.zip(table) {
                    Some((row, table)) => {
                        let row = RowHit {
                            spares_downed: area.spell.spares_downed,
                            ..RowHit::of(table, row)
                        };
                        let place = (number, area.centre);
                        let outcome = self.mob_row_hit(area.source, place, row, now_ms);
                        let hurt = matches!(outcome, Some(AttackOutcome::Hit { .. }));
                        self.spell_area_mob_hits.extend(outcome);
                        hurt
                    }
                    None => row.is_none(),
                };
                if hurt && !effects.is_empty() {
                    area.players_in.push(*player);
                }
            }
            if area.players_in.contains(player) {
                self.spell_effects_on_player(
                    *player,
                    &effects,
                    SpellGiver::plain(area.source, area.hit_amount),
                    !first,
                );
            }
        }
        if area.spell.clear_on_exit {
            self.clear_area(area, &[], &left(&area.players_in, inside));
            area.players_in.retain(|player| inside.contains(player));
        }
    }

    /// the damage row of the mob area `area` on each fort structure within `radius_m` that it did
    /// not hit yet, when its volume meets them. Retail: a bomber's blast took 21,907 of a siege
    /// weapon's health 1.8 to 2.1 s after its clip began, in 32 of 43 such hits
    fn mob_area_on_structures(&mut self, area: &mut SpellArea, table: Option<&str>, radius_m: f32) {
        let row = area.spell.damage_row.clone().zip(table);
        let Some((row, table)) = row.filter(|_| area.spell.structures) else {
            return;
        };
        for held in self.fort_structures_within(area.centre, radius_m) {
            if !area.hit.contains(&held.0) {
                area.hit.push(held.0);
                let place = (held, area.centre);
                self.mob_row_on_structure(area.source, place, RowHit::of(table, &row));
            }
        }
    }

    /// The hits of the mobs' spell areas on players since the last call.
    pub(super) fn take_spell_area_mob_hits(&mut self) -> Vec<AttackOutcome> {
        std::mem::take(&mut self.spell_area_mob_hits)
    }

    /// The living mobs within `radius` of `centre` (a damageable structure: its hit box,
    /// [`crate::mobs::Mobs::distance_from`]).
    pub(super) fn living_mobs_within(&self, centre: Position, radius: f32) -> Vec<u64> {
        self.mob_states()
            .filter(|(mob, at, state)| {
                state.health > 0 && self.mobs.distance_from(*mob, *at, centre) <= radius
            })
            .map(|(mob, _, _)| mob)
            .collect()
    }

    /// Takes the status effects of `area` off `mobs` and `players`.
    fn clear_area(&mut self, area: &SpellArea, mobs: &[u64], players: &[Entity]) {
        for mob in mobs {
            self.clear_spell_effects_on_mob(*mob, &area.spell.status_effects);
        }
        for player in players {
            self.clear_spell_effects_on_player(*player, &area.spell.status_effects);
        }
    }
}

/// The holders of `held` that are not `inside`: the ones that left an area.
fn left<T: Copy + PartialEq>(held: &[T], inside: &[T]) -> Vec<T> {
    held.iter()
        .copied()
        .filter(|holder| !inside.contains(holder))
        .collect()
}

#[cfg(test)]
pub(super) mod tests {
    use nw_content::combat::{CombatSource, SpellPlace};
    use nw_content::status_effects::StatusEffectRules;
    use nw_world::effect_areas::{AreaPlay, AreaTargets};

    use super::*;
    use crate::mob_ai::ThrowAim;
    use crate::mobs::VitalsSpawn;

    pub(in crate::world) const MOB_AT: Position = Position {
        x: 0.0,
        y: 0.0,
        z: 10.0,
    };
    const TARGET_X: f32 = 20.0;
    const REACH_M: f32 = 12.0;
    const NOW: u64 = 5_000;
    const TARGET: u64 = 7;

    /// a clip of the tree of `mob` casts `spell` at `now_ms`
    pub(in crate::world) fn tree_cast(world: &mut SimWorld, mob: u64, spell: &str, now_ms: u64) {
        let cast = SpellCast {
            spell: spell.to_owned(),
            target: None,
            aim: false,
            throw: ThrowAim::default(),
            weapon: None,
            table: None,
        };
        world.open_mob_casts(vec![(mob, cast)], now_ms);
    }

    fn cast(aim: bool) -> SpellCast {
        SpellCast {
            spell: "Dryad_Bomb".to_owned(),
            target: Some((
                TARGET,
                Position {
                    x: TARGET_X,
                    y: 0.0,
                    z: 11.0,
                },
            )),
            aim,
            throw: ThrowAim::default(),
            weapon: None,
            table: None,
        }
    }

    pub(in crate::world) fn bomb(targets: &str) -> SpellRow {
        SpellRow {
            id: "Dryad_Bomb".to_owned(),
            types: None,
            shape: None,
            radius_m: Some(3.0),
            cast_distance_m: Some(REACH_M),
            duration_ms: Some(25_000),
            damage_row: None,
            status_effects: Vec::new(),
            target_types: Some(targets.to_owned()),
            mana_cost: None,
            projectile: None,
            clear_on_exit: false,
            clear_on_end: false,
            secondary: None,
            tertiary: None,
            slice_lasting_ms: None,
            attach_to_owner: false,
            siphon: false,
            blasts: Vec::new(),
            ahead_box: None,
            slice_life_ms: None,
            areas_from_ms: None,
            keeps_old_life: false,
            split: None,
            pulses: Vec::new(),
            structures: false,
            spares_downed: false,
            rain: None,
            touch: None,
            thrown: None,
            gifts: Vec::new(),
            trail: None,
            casts: Vec::new(),
        }
    }

    /// A world with the tables `source` and the mob of `spawn`, awake.
    pub(in crate::world) fn world_of(source: CombatSource, spawn: VitalsSpawn) -> SimWorld {
        world_with_ai(source, spawn, crate::combat::tests::test_mob_ai())
    }

    /// [`world_of`] whose mob thinks with `ai`.
    pub(in crate::world) fn world_with_ai(
        source: CombatSource,
        spawn: VitalsSpawn,
        ai: std::sync::Arc<crate::mob_ai::MobAi>,
    ) -> SimWorld {
        use std::sync::Arc;

        use crate::combat::test_support::{test_data_of, test_scripts};
        use crate::world::tests::{MANY, MAX_PLAYERS, settings, table, world_with_combat};
        let combat = crate::config::tests::committed().combat_settings(
            Arc::new(test_data_of(source)),
            Arc::from([spawn]),
            ai,
            test_scripts(),
        );
        let mut world = world_with_combat(settings(MANY, MAX_PLAYERS), combat);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        world.mobs.wake(crate::mobs::mob_entity(0));
        world
    }

    /// Retail: one round of a mob's clip opened one area on the mob, one on each target
    /// otherwise; 7,798 of 7,824 `AttachToOwner` areas named an owner, the target with
    /// `UseDirectTargetAsAttachOwner`.
    #[test]
    fn a_mob_spell_opens_once_on_its_mob_and_hangs_on_its_owner() {
        use crate::combat::test_support::test_source;
        use crate::mobs::mob_entity;
        use crate::world::tests::{join, test_spawn};
        const OTHER: u64 = 8;
        let mob = mob_entity(0);
        let opened = |attached: bool, place: SpellPlace| {
            let row = SpellRow {
                attach_to_owner: attached,
                ..bomb("Enemy")
            };
            let mut source = test_source();
            source.mob_spells.push(mob_spell(row, false, place));
            let mut world = world_of(source, test_spawn(MOB_AT.x));
            for player in [TARGET, OTHER] {
                join(&mut world, player, TARGET_X);
            }
            let at = |player: u64| {
                let mut own = cast(true);
                own.target = own.target.map(|(_, at)| (player, at));
                (mob, own)
            };
            world.open_mob_casts(vec![at(TARGET), at(OTHER)], NOW);
            let areas = &world.spell_areas;
            areas
                .iter()
                .map(|area| world.area_owner(area))
                .collect::<Vec<_>>()
        };
        let on_mob = SpellPlace {
            on_caster: true,
            ..SpellPlace::default()
        };
        let on_target = SpellPlace {
            on_target: true,
            ..SpellPlace::default()
        };
        assert_eq!(opened(false, on_mob), [None]);
        assert_eq!(opened(true, on_mob), [Some(mob)]);
        assert_eq!(opened(false, SpellPlace::default()), [None, None]);
        assert_eq!(opened(true, on_target), [Some(TARGET), Some(OTHER)]);
    }

    /// Retail (1,150 cards of mobs' things): the health of the row at the level of the row, and
    /// at its caster's level when that one stands above its own; its damage goes the same way.
    #[test]
    fn a_thing_of_a_mob_has_the_health_and_damage_of_its_row_at_its_level() {
        use std::sync::Arc;

        use nw_content::combat::LevelRow;

        use crate::combat::test_support::{TEST_LEVEL, TEST_MOB, test_source};
        use crate::mobs::mob_entity;
        use crate::world::tests::test_spawn;
        const RAISED: u32 = TEST_LEVEL + 9;
        const RAISED_BY: f64 = 3.0;
        const VITALS_COMPONENT: u64 = 1;
        /// the first state of a retail thing (`Playthrough_Part_12` 219.129)
        const STATE: &str = "010f01ff45dc1161000000000000000000000000000000000000000000ff0045dc1161\
            00003f8000004b0000b267e85f0000003c1b83";
        let mut state = born_vitals(&hex::decode(STATE).expect("hex"), None, 0).expect("state");
        let MemberState::Vitals(VitalsState {
            slot_0: Some(slot), ..
        }) = &mut state.state
        else {
            panic!("a vitals state");
        };
        slot.vitals_id = Some(lowercase_crc32(TEST_MOB));
        slot.vitals_level = Some(TEST_LEVEL);
        let slices = serde_json::json!({ "spells": [{
            "spell": lowercase_crc32("Dryad_Bomb"),
            "asset": "936323a80c2d52a4b3676921668fd72b",
            "spell_component": 4,
            "ownership_component": null,
            "position_component": null,
            "members": [],
            "health": { "state": hex::encode(state.encode().expect("bytes")) },
            "unfilled": [],
            "cards": 1
        }]});
        let slices = nw_content::spell_slices::SpellSlices::parse(&slices.to_string());
        let slices = slices.expect("slices");
        let mut source = test_source();
        source.own_levels.push((TEST_MOB.to_owned(), TEST_LEVEL));
        let (_, base) = source.levels[0];
        let raised = LevelRow {
            base_max_health: base.base_max_health * RAISED_BY,
            base_damage: base.base_damage * RAISED_BY,
            ..base
        };
        source.levels.push((RAISED, raised));
        for level in [TEST_LEVEL, RAISED] {
            let spawn = VitalsSpawn {
                level,
                ..test_spawn(MOB_AT.x)
            };
            let mut world = world_of(source.clone(), spawn);
            Arc::make_mut(&mut world.content).spell_slices = slices.clone();
            // a mutated run gives its mob more health and leaves the thing alone
            world.mobs.mutate(mob_entity(0), 1.0, 1.0);
            let spell = mob_spell(bomb("Enemy"), false, SpellPlace::default());
            world.cast_mob_spell(mob_entity(0), &spell, None, (MOB_AT, NOW));
            world.tick_spell_areas(NOW);
            let (number, _) = *world.spell_entities.first().expect("the thing");
            let members = world.stations.members(number).expect("its states");
            let born = members
                .iter()
                .find(|member| member.component == VITALS_COMPONENT)
                .expect("its health");
            let MemberState::Vitals(VitalsState {
                slot_0: Some(slot), ..
            }) = &born.state
            else {
                panic!("a vitals state");
            };
            let full = world
                .mobs
                .full_health_of(lowercase_crc32(TEST_MOB), level)
                .expect("rows");
            assert_eq!(slot.vitals_level, Some(level));
            assert_eq!(slot.health_max, Some(amount_of(full)));
            assert_eq!(slot.health_amount, slot.health_max);
            let damage = base.base_damage * if level == RAISED { RAISED_BY } else { 1.0 };
            let area = world.spell_areas.first().expect("its area");
            assert_eq!(world.thing_damage(area).map(f64::from), Some(damage));
        }
    }

    /// Client data: `Rune_SpinningSwords_AttachedToPlayer` and `VoidGauntlet_SiphonAura_AoE`
    /// hold `AttachToOwner` 1. The area of such a spell moves with its player; another stays
    /// where it opened.
    #[test]
    fn an_attached_area_moves_with_its_player() {
        use nw_formats::mannequin::CastKind;
        use nw_sim_core::Motion;

        use crate::world::tests::{join, world_with_spawns};
        const PLAYER: u64 = 1;
        const MOVED_X: f32 = 30.0;
        let mut world = world_with_spawns(Vec::new());
        join(&mut world, PLAYER, 0.0);
        let entity = world.player_by_number(PLAYER).expect("player");
        let swords = SpellRow {
            cast_distance_m: Some(0.0),
            duration_ms: Some(i64::try_from(10 * NOW).expect("ms")),
            ..bomb("Enemy")
        };
        let attached = SpellRow {
            attach_to_owner: true,
            ..swords.clone()
        };
        for spell in [&swords, &attached] {
            world.cast_ability_spell(entity, "Test", spell, CastKind::Plain, NOW);
        }
        let limits = world.settings.limits;
        let z = world
            .world
            .get::<Body>(entity)
            .expect("body")
            .motion
            .position()
            .z;
        world.world.get_mut::<Body>(entity).expect("body").motion = Motion::new(
            Position {
                x: MOVED_X,
                y: 0.0,
                z,
            },
            NOW,
            &limits,
        );
        world.tick_spell_areas(NOW + 1);
        let xs: Vec<(bool, f32)> = world
            .spell_areas
            .iter()
            .map(|area| (area.spell.attach_to_owner, area.centre.x))
            .collect();
        assert_eq!(xs, [(false, 0.0), (true, MOVED_X)], "{xs:?}");
    }

    /// Retail `20261010-122623-479`: the Sticky Bomb's blast (`AttachToOwner`) spawned where
    /// the body the bomb stuck to had moved (0.0 to 7.7 m from the stick, 8 bombs), and on the
    /// stick itself for a bomb stuck to the ground (9 bombs). Ours, before: it moved with the
    /// thrower.
    #[test]
    fn a_shot_s_attached_area_moves_with_what_the_shot_stuck_to() {
        use crate::mobs::mob_entity;
        use crate::world::tests::{join, table, test_spawn, world_with_spawns};
        const PLAYER: u64 = 1;
        const PLAYER_X: f32 = 5.0;
        const MOVED_X: f32 = 30.0;
        let mut world = world_with_spawns(vec![test_spawn(MOB_AT.x)]);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, PLAYER, PLAYER_X);
        let mob = mob_entity(0);
        world.mobs.wake(mob);
        let stick = world.mobs.get(mob).expect("mob").position;
        let blast = SpellRow {
            attach_to_owner: true,
            duration_ms: Some(i64::try_from(10 * NOW).expect("ms")),
            ..bomb("Enemy")
        };
        for holder in [AreaHolder::Target(mob), AreaHolder::Level] {
            world.open_spell_area(
                SpellArea::of(AreaCaster::GameMode, PLAYER, &blast, (stick, 0.0), NOW, 0.0)
                    .held_by(holder),
            );
        }
        world.mobs.get_mut(mob).expect("mob").position = Position {
            x: MOVED_X,
            ..stick
        };
        world.tick_spell_areas(NOW + 1);
        let xs: Vec<f32> = world.spell_areas.iter().map(|area| area.centre.x).collect();
        assert_eq!(xs, [MOVED_X, stick.x], "{xs:?}");
    }

    #[test]
    fn a_spell_entity_goes_at_its_duration_else_with_its_slice_else_after_a_moment() {
        use std::sync::Arc;

        use crate::world::tests::{join, table, test_spawn, world_with_spawns};
        const PLAYER: u64 = 1;
        const SHORT_MS: u64 = 100;
        const LIFE_MS: u64 = 4_000;
        const SLICES: &str = r#"{"spells": [{
            "spell": 1053025101,
            "asset": "5720f3107c614f0dbd68b341eab508b2",
            "spell_component": 1,
            "ownership_component": null,
            "position_component": null,
            "members": [],
            "unfilled": [],
            "cards": 1
        }]}"#;
        let mut world = world_with_spawns(vec![test_spawn(MOB_AT.x)]);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, PLAYER, MOB_AT.x);
        Arc::make_mut(&mut world.content).spell_slices =
            nw_content::spell_slices::SpellSlices::parse(SLICES).expect("slices");
        let short_ms = i64::try_from(SHORT_MS).expect("ms");
        for (duration_ms, slice_life_ms, keeps_old_life, goes_ms) in [
            (short_ms, None, false, SHORT_MS),
            (-1, Some(LIFE_MS), false, LIFE_MS),
            (-1, None, false, ONE_PASS_ENTITY_MS),
            (short_ms, None, true, ONE_PASS_ENTITY_MS),
        ] {
            let spell = SpellRow {
                id: "VoidGauntlet_DrainingTether".to_owned(),
                duration_ms: Some(duration_ms),
                slice_life_ms,
                keeps_old_life,
                ..bomb("Enemy")
            };
            world.spell_entities.clear();
            let area = SpellArea::of(
                AreaCaster::GameMode,
                PLAYER,
                &spell,
                (MOB_AT, 0.0),
                NOW,
                0.0,
            );
            world.open_spell_area(area);
            world.tick_spell_areas(NOW);
            let until: Vec<u64> = world.spell_entities.iter().map(|(_, at)| *at).collect();
            assert_eq!(until, [NOW + goes_ms], "{duration_ms} {slice_life_ms:?}");
        }
    }

    /// Retail (1,267 ledgers, 1,462 2909s): a tether's entity (`VoidGauntlet_DrainingTether`)
    /// comes with a 2909 to each player near that ties what its shot stuck to (first) and its
    /// caster (second). Before, the server sent none and others saw no tether.
    #[test]
    fn a_tether_held_by_what_its_shot_hit_ties_it_to_its_caster() {
        use std::sync::Arc;

        use crate::mobs::mob_entity;
        use crate::world::tests::{join, messages_to, table, test_spawn, world_with_spawns};
        const PLAYER: u64 = 1;
        const PLAYER_X: f32 = 5.0;
        const TETHER: &str = "VoidGauntlet_DrainingTether";
        const SLICES: &str = r#"{"spells": [{
            "spell": 1053025101,
            "asset": "5720f3107c614f0dbd68b341eab508b2",
            "spell_component": 1,
            "ownership_component": null,
            "position_component": null,
            "members": [],
            "unfilled": [],
            "cards": 1
        }]}"#;
        let mut world = world_with_spawns(vec![test_spawn(MOB_AT.x)]);
        world.set_table(&table(&["sim-a", "sim-b"])).expect("table");
        join(&mut world, PLAYER, PLAYER_X);
        Arc::make_mut(&mut world.content).spell_slices =
            nw_content::spell_slices::SpellSlices::parse(SLICES).expect("slices");
        let mob = mob_entity(0);
        world.mobs.wake(mob);
        let stick = world.mobs.get(mob).expect("mob").position;
        let tether = SpellRow {
            id: TETHER.to_owned(),
            duration_ms: Some(i64::try_from(10 * NOW).expect("ms")),
            ..bomb("Enemy")
        };
        for holder in [AreaHolder::Target(mob), AreaHolder::Level] {
            world.open_spell_area(
                SpellArea::of(
                    AreaCaster::GameMode,
                    PLAYER,
                    &tether,
                    (stick, 0.0),
                    NOW,
                    0.0,
                )
                .held_by(holder),
            );
        }
        world.after_bundles.clear();
        world.tick_spell_areas(NOW);
        assert_eq!(world.spell_entities.len(), 2, "both entities");
        // After the bundle that carries the entity's card.
        let sent = std::mem::take(&mut world.after_bundles);
        let siphons: Vec<ServerMessage> = messages_to(&sent, PLAYER)
            .into_iter()
            .filter(|message| {
                matches!(
                    message,
                    ServerMessage::CombatEffect(CombatEffectMsg::ClientSpawnSiphon { .. })
                )
            })
            .collect();
        let [
            ServerMessage::CombatEffect(CombatEffectMsg::ClientSpawnSiphon {
                header,
                first_id,
                first,
                second_id,
                second,
            }),
        ] = siphons.as_slice()
        else {
            panic!("one 2909, for the held tether only: {siphons:?}");
        };
        assert_eq!(header.target.wrapping_sub(header.entity), SPELL_COMPONENT);
        assert_eq!(
            (*first_id, *first),
            (raw_id_of_entity(mob), facet_entity(mob)),
            "what its shot hit"
        );
        assert_eq!(
            (*second_id, *second),
            (raw_id_of_entity(PLAYER), facet_entity(PLAYER)),
            "its caster"
        );
    }

    /// Client data (`greataxe_gravitywell_vortex`): Gravity Well's vortex pulls each mob in its
    /// 4 m to its centre as it opens (`GreatAxe_GravityWell_Vortex`, a pull of 7 m) and bursts
    /// at 3.0 s; the area stays past its own end (3.1 s) to the slice's removal (3.5 s), and
    /// each volume takes a mob once. Before, live 2026-12-13: the vortex pulled and hurt
    /// nothing.
    #[test]
    fn a_vortex_pulls_its_mobs_to_its_centre_and_bursts_once() {
        use nw_formats::mannequin::CastKind;

        use crate::combat::test_support::test_source;
        use crate::mobs::mob_entity;
        use crate::world::tests::{join, test_spawn};
        const PLAYER: u64 = 1;
        const PULL_ROW: &str = "Test_Vortex";
        const BURST_ROW: &str = "Test_Burst";
        const PULL_M: f64 = 7.0;
        const VORTEX_RADIUS_M: f32 = 4.0;
        const PLAYER_GAP_M: f32 = 3.0;
        const AREA_MS: u64 = 3_100;
        const BURST_MS: u64 = 3_000;
        const REMOVED_MS: u64 = 3_500;
        const ROOT_OFF_MS: u64 = 1_000;
        let mut source = test_source();
        let plain = source.attacks[0].clone();
        source.attacks.push(nw_content::combat::AttackRow {
            damage_id: PULL_ROW.to_owned(),
            can_crit: false,
            impact: crate::combat::test_support::pulling(PULL_M),
            ..plain.clone()
        });
        source.attacks.push(nw_content::combat::AttackRow {
            damage_id: BURST_ROW.to_owned(),
            can_crit: false,
            ..plain
        });
        let mut world = world_of(source, test_spawn(MOB_AT.x));
        join(&mut world, PLAYER, MOB_AT.x + PLAYER_GAP_M);
        let entity = world.player_by_number(PLAYER).expect("player");
        let blast = |after_ms: u64, damage_row: &str| SpellBlast {
            after_ms,
            until_ms: Some(REMOVED_MS),
            radius_m: VORTEX_RADIUS_M,
            damage_row: damage_row.to_owned(),
            on_impact: false,
            spares_downed: false,
        };
        let vortex = SpellRow {
            radius_m: Some(VORTEX_RADIUS_M),
            cast_distance_m: Some(0.0),
            duration_ms: Some(-1),
            slice_lasting_ms: Some(AREA_MS),
            blasts: vec![blast(BURST_MS, BURST_ROW), blast(0, PULL_ROW)],
            ..bomb("Enemy")
        };
        world.cast_ability_spell(entity, "Test", &vortex, CastKind::Plain, NOW);
        let hits = |results: &[Result<AttackOutcome, AttackRefusal>]| {
            results
                .iter()
                .filter(|result| matches!(result, Ok(AttackOutcome::Hit { .. })))
                .count()
        };
        let opened = world.tick_spell_areas(NOW);
        assert_eq!(hits(&opened), 1, "the pull hits as it opens: {opened:?}");
        let centre = world.spell_areas[0].centre;
        let at = world.mobs.get(mob_entity(0)).expect("mob").position;
        assert!(
            at.horizontal_distance(centre) < 1e-3,
            "pulled to the centre, not to the player's body: {at:?} {centre:?}"
        );
        let later = world.tick_spell_areas(NOW + ROOT_OFF_MS);
        assert_eq!(hits(&later), 0, "each volume takes a mob once: {later:?}");
        let burst = world.tick_spell_areas(NOW + BURST_MS);
        assert_eq!(hits(&burst), 1, "the burst at 3.0 s: {burst:?}");
        let _ = world.tick_spell_areas(NOW + AREA_MS);
        assert_eq!(world.spell_areas.len(), 1, "it stays for its volumes");
        let _ = world.tick_spell_areas(NOW + REMOVED_MS);
        assert!(world.spell_areas.is_empty(), "gone with its slice");
    }

    /// A game mode's area of a one-pass spell (`Duration` -1, `UseStatusEffectDuration`) lasts
    /// the cast effect's time and belongs to the player it is cast on.
    #[test]
    fn a_game_mode_area_lasts_its_cast_effects_time() {
        const LASTING_MS: u64 = 10_000;
        let mut weary = bomb("All");
        weary.duration_ms = Some(-1);
        let area = SpellArea::of_game_mode(TARGET, &weary, MOB_AT, NOW, LASTING_MS);
        assert_eq!(area.caster, AreaCaster::GameMode);
        assert_eq!(area.source, TARGET);
        assert_eq!((area.starts_ms, area.ends_ms), (NOW, NOW + LASTING_MS));
        assert_eq!(
            area.open_slice(NOW + LASTING_MS),
            None,
            "it ends after the cast's time"
        );
        weary.areas_from_ms = Some(500);
        let mut pool = SpellArea::of_game_mode(TARGET, &weary, MOB_AT, NOW, LASTING_MS);
        pool.caster = AreaCaster::Mob { table: None };
        assert!(pool.open_slice(NOW + LASTING_MS).is_some(), "its volumes");
    }

    /// The spell `row` of a mob.
    pub(in crate::world) fn mob_spell(row: SpellRow, ranged: bool, place: SpellPlace) -> MobSpell {
        MobSpell {
            row,
            ranged,
            table: None,
            channel_s: None,
            place,
        }
    }

    /// Retail: 4,000 casts with a `RangedAttackProfile` stood on their target, past their
    /// `CastDistance` too (`Werewolf_Lord_Rock_Meteor_Player`: 1.25 m, a median 10.7 m away), and
    /// at once (`Acolyte_Summon_Mine_R`, 229 casts at 1 to 43 m).
    #[test]
    fn a_ranged_mob_spell_opens_on_its_target_at_once() {
        use crate::combat::test_support::test_source;
        use crate::mobs::mob_entity;
        use crate::world::tests::test_spawn;
        for ranged in [true, false] {
            let mut source = test_source();
            let spell = mob_spell(bomb("Enemy"), ranged, SpellPlace::default());
            source.mob_spells.push(spell);
            let mut world = world_of(source, test_spawn(MOB_AT.x));
            let mob_at = world.mobs.get(mob_entity(0)).expect("a mob").position;
            world.open_mob_casts(vec![(mob_entity(0), cast(true))], NOW);
            let [area] = &world.spell_areas[..] else {
                panic!("one area");
            };
            assert_eq!(area.starts_ms, NOW);
            let (_, target_at) = cast(true).target.expect("a target");
            let away_m = mob_at.horizontal_distance(target_at);
            assert!(away_m > REACH_M, "out of its reach");
            let wanted_m = if ranged { away_m } else { REACH_M };
            let placed_m = mob_at.horizontal_distance(area.centre);
            assert!((placed_m - wanted_m).abs() < 1e-3, "{placed_m} m");
        }
    }

    #[test]
    fn a_self_spell_or_an_unaimed_one_opens_on_the_mob() {
        for (row, aim) in [(bomb(SELF_TARGET), true), (bomb("Enemy"), false)] {
            let spell = mob_spell(row, true, SpellPlace::default());
            let centre = mob_spell_place((MOB_AT, 0.0), &cast(aim), &spell);
            assert_eq!(centre, MOB_AT);
        }
    }

    /// Retail: `AI_Evil_Knight_Fire_Champion_Execution` (`CharRelPosOffsetY` 3.25) stood 3.3 m
    /// ahead of its caster, 87 of 87, wherever its target was; `Acolyte_Summon_Mine_R` (-2, -3)
    /// stood 0.9 m from its target and the offset turned as the caster looks.
    #[test]
    fn a_mob_spell_takes_the_offset_of_its_row_as_its_caster_looks() {
        const WEST: f32 = std::f32::consts::FRAC_PI_2;
        let slam = SpellPlace {
            on_caster: true,
            offset_m: [0.0, 3.25, 0.0],
            ..SpellPlace::default()
        };
        let slam = mob_spell(bomb("Enemy"), false, slam);
        let near = |at: Position, x: f32, y: f32| {
            assert!((at.x - x).hypot(at.y - y) < 1e-4, "{at:?} for {x} {y}");
        };
        let place = |spell: &MobSpell, yaw| mob_spell_place((MOB_AT, yaw), &cast(true), spell);
        near(place(&slam, 0.0), 0.0, 3.25);
        near(place(&slam, WEST), -3.25, 0.0);
        let mine = SpellPlace {
            offset_m: [-2.0, -3.0, 0.0],
            ..SpellPlace::default()
        };
        let mine = mob_spell(bomb("Enemy"), true, mine);
        near(place(&mine, 0.0), TARGET_X - 2.0, -3.0);
        near(place(&mine, WEST), TARGET_X + 3.0, -2.0);
    }

    /// two flagged players of two factions: the caster at 0 m, its foe at 3 m
    fn two_foes() -> (SimWorld, [Entity; 2]) {
        use crate::world::tests::{join, world_with_spawns};
        const FACTIONS: [u8; 2] = [1, 2];
        let mut world = world_with_spawns(Vec::new());
        let foes = [(1, 0.0), (2, 3.0)].map(|(number, x)| {
            join(&mut world, number, x);
            world.player_by_number(number).expect("player")
        });
        for (entity, faction) in foes.into_iter().zip(FACTIONS) {
            let mut player = world.world.get_mut::<Player>(entity).expect("player");
            player.pvp_flagged = true;
            player.faction.faction = faction;
        }
        (world, foes)
    }

    /// The effect area of the slice of spell `spell`: a ball at `ahead_m` before the slice's
    /// middle that gives [`GROUND_EFFECT`].
    pub(in crate::world) fn with_ground(
        world: &mut SimWorld,
        (spell, ahead_m): (&str, f32),
        targets: AreaTargets,
        plays: AreaPlay,
    ) {
        use nw_world::collision::{Geometry, IDENTITY_AFFINE};
        use nw_world::dungeon_scripts::Detector;
        use nw_world::effect_areas::{AreaRules, EffectArea};

        use crate::world::afflictions::tests::effect_row;
        const RADIUS_M: f32 = 1.0;
        let mut place = IDENTITY_AFFINE;
        place[1][3] = ahead_m;
        let content = std::sync::Arc::make_mut(&mut world.content);
        content.status_effects = StatusEffectRules::from_tables(&nw_content::Tables {
            status_effect_data: vec![nw_content::table::Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows: vec![effect_row(GROUND_EFFECT, -1.0)],
            }],
            ..nw_content::Tables::default()
        });
        let ground = EffectArea {
            effects: vec![GROUND_EFFECT.to_owned()],
            removes: Vec::new(),
            volume: Detector {
                shape: Geometry::Sphere { radius: RADIUS_M },
                place,
            },
            rules: AreaRules {
                remove_on_exit: true,
                initial_delay_ms: 0,
                reapply_ms: 0,
            },
            targets,
            plays: Some(plays),
            boxed: false,
        };
        let areas = &mut content.effect_areas.spells;
        areas.insert(spell.to_lowercase(), vec![ground]);
    }

    const GROUND_EFFECT: &str = "Env_Lava_DoT";

    /// how many times `entity` got [`GROUND_EFFECT`]
    pub(in crate::world) fn on_ground(world: &SimWorld, entity: Entity) -> Option<u8> {
        let player = world.world.get::<Player>(entity).expect("player");
        player
            .status_effects
            .applications(lowercase_crc32(GROUND_EFFECT))
    }

    /// The place of `entity`.
    fn stands_at(world: &SimWorld, entity: Entity) -> Position {
        let body = world.world.get::<super::super::Body>(entity).expect("body");
        body.motion.position()
    }

    #[test]
    fn a_spells_ground_takes_the_players_it_names() {
        for (targets, by_player, taken) in [
            (AreaTargets::All, true, [true, true]),
            (AreaTargets::Friends, true, [true, false]),
            (AreaTargets::Foes, true, [false, true]),
            (AreaTargets::All, false, [true, true]),
            (AreaTargets::Friends, false, [false, false]),
            (AreaTargets::Foes, false, [true, true]),
        ] {
            let (mut world, players) = two_foes();
            let row = bomb("All");
            with_ground(&mut world, (&row.id, 0.0), targets, AreaPlay::default());
            for entity in players {
                let at = stands_at(&world, entity);
                let mut area = SpellArea::of_game_mode(TARGET, &row, at, world.server_ms, 10_000);
                if by_player {
                    area.caster = AreaCaster::Player {
                        connection: crate::world::tests::connection(1),
                        entity: players[0],
                    };
                }
                world.open_spell_area(area);
            }
            world.tick_effect_areas();
            let got = players.map(|entity| on_ground(&world, entity).is_some());
            assert_eq!(got, taken, "{targets:?}, by a player: {by_player}");
        }
    }

    /// two of one cast that open together, as the drops of a rain, are two grounds
    #[test]
    fn a_spells_ground_turns_with_it_and_is_on_for_its_time() {
        const AHEAD_M: f32 = 5.0;
        const FROM_MS: u64 = 1_000;
        const UNTIL_MS: u64 = 3_000;
        let (mut world, [entity, _]) = two_foes();
        let plays = AreaPlay {
            from_ms: FROM_MS,
            until_ms: Some(UNTIL_MS),
            path: None,
        };
        let row = bomb("All");
        with_ground(&mut world, (&row.id, AHEAD_M), AreaTargets::All, plays);
        let at = stands_at(&world, entity);
        let start_ms = world.server_ms;
        // a quarter turn to the left takes "ahead" to the west: the player is there
        let east = Position {
            x: at.x + AHEAD_M,
            ..at
        };
        for centre in [at, east] {
            let mut area = SpellArea::of_game_mode(TARGET, &row, centre, start_ms, 10_000);
            area.yaw = std::f32::consts::FRAC_PI_2;
            world.open_spell_area(area);
        }
        for (since_ms, on) in [
            (0, None),
            (FROM_MS, Some(1)),
            (UNTIL_MS - 1, Some(1)),
            (UNTIL_MS, None),
        ] {
            world.server_ms = start_ms + since_ms;
            world.tick_effect_areas();
            assert_eq!(on_ground(&world, entity), on, "{since_ms} ms");
        }
    }

    /// the ground of the second of two equal areas goes on with its delay when the first is gone
    #[test]
    fn a_spells_ground_keeps_its_time_when_an_equal_one_ends() {
        const DELAY_MS: u64 = 500;
        const FIRST_GONE_MS: u64 = 400;
        const AWAY_M: f32 = 50.0;
        let (mut world, [entity, _]) = two_foes();
        let row = bomb("All");
        with_ground(
            &mut world,
            (&row.id, 0.0),
            AreaTargets::All,
            AreaPlay::default(),
        );
        let content = std::sync::Arc::make_mut(&mut world.content);
        let grounds = &mut content.effect_areas.spells;
        for ground in grounds.values_mut().flatten() {
            ground.rules.initial_delay_ms = DELAY_MS;
        }
        let at = stands_at(&world, entity);
        let away = Position {
            x: at.x + AWAY_M,
            ..at
        };
        let start_ms = world.server_ms;
        for centre in [away, at] {
            let area = SpellArea::of_game_mode(TARGET, &row, centre, start_ms, 10_000);
            world.open_spell_area(area);
        }
        world.tick_effect_areas();
        world.spell_areas.remove(0);
        world.server_ms = start_ms + FIRST_GONE_MS;
        world.tick_effect_areas();
        assert_eq!(on_ground(&world, entity), None);
        world.server_ms = start_ms + DELAY_MS;
        world.tick_effect_areas();
        assert_eq!(on_ground(&world, entity), Some(1));
    }

    /// A bear trap holds a PvP foe of its player that steps on it, as it holds a mob.
    #[test]
    fn a_musket_trap_catches_a_pvp_foe() {
        use crate::world::tests::connection;
        const TRAPPER: u64 = 1;
        const FOE: u64 = 2;
        /// A damage row of the test combat data.
        const SWORD_ROW: &str = "1H_Sword_Attack1";
        let (mut world, [_, foe]) = two_foes();
        let at = stands_at(&world, foe);
        world.place_musket_trap(&connection(TRAPPER), at, NOW);
        world.placed_traps[0].damage_row = SWORD_ROW;
        assert!(world.tick_placed_traps(NOW).is_empty(), "not armed yet");
        let results = world.tick_placed_traps(NOW + TRAP_ARM_MS);
        assert!(
            matches!(
                results.as_slice(),
                [Ok(AttackOutcome::Hit { target: FOE, .. })]
            ),
            "{results:?}"
        );
        assert!(world.placed_traps[0].triggered);
    }

    #[test]
    fn musket_trap_static_members_decode_retail_bytes() {
        let decoded: Vec<BundleMember> = TRAP_STATIC_MEMBERS
            .iter()
            .map(|bytes| {
                BundleMember::read_from(bytes)
                    .expect("retail trap_bear_dmg static member decodes")
                    .0
            })
            .collect();
        assert_eq!(decoded.len(), 6);
        assert_eq!(
            decoded.iter().map(|m| m.component).collect::<Vec<_>>(),
            vec![2, 8, 10, 11, 12, 13]
        );
    }
}
