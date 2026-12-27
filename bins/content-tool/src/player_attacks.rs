// SPDX-License-Identifier: AGPL-3.0-or-later
//! `player-attacks`: builds the player attack table (`combat/player-attacks.json`, read by
//! `nw_content::player_attacks`) from the game paks and the content bundle (combat audit,
//! 2026-09-18).
//!
//! The stances are the `MannequinTag` cells of the player weapons: the weapon rows whose
//! `AnimDbPath` is a player attach database (`PlayerMaleAnims_*`). For each stance, the charge
//! fragment (`Attack_Start_Charge`, else `Attack_Start_Charge_Upperbody`, as the player action
//! lists order them) of the player animation databases holds the transitions of the attack key:
//! the first one taken when the key is let go is the light attack, a later one with another
//! action the heavy attack, the first one taken while the key is held (no condition, or the
//! heavy magic check) with another action the charged attack. Each action's fragment (the action
//! lists) holds its hit: `CAGE-Damage` clips (in the weapon's attach database, else the player
//! one), `CAGE-RangedAttack` clips, `CAGE-CastSpell` clips, or a spell the action casts while a
//! fragment marker (a `CAGE-Named` clip) is on. A clip whose named `Condition` reads only tags
//! counts when it holds for the stance's tags; a clip whose condition reads the character's
//! state (an active ability or upgrade, a status effect, the target lock) stays, a ranged or cast
//! one with its condition (`BasicAttack::hit_cases`). The hit of a ranged or cast clip keeps its
//! shot's flat index in the ranged attack database (`BasicAttack::ranged_attack`): the server
//! names it in its answer to a spread shot.
//!
//! Each melee attack gets its hit shapes' paths ([`crate::melee_shapes`]) and its fragment's
//! length. The combo's steps are the charge actions (actions whose fragment holds the release
//! transitions) that the attacks' `CAGE-TransitionInstant` and `CAGE-TransitionBuffered` clips
//! lead to, in the order they are found, the stance's own charge action first. An action of the
//! action lists that sets a Mannequin tag while a status effect is on
//! (`Greatsword_OffenseStance`: `GenericTagA` on `Greatsword_Stance_Offense`) and whose
//! activation holds for the stance with that effect gives the stance a variant built with the
//! tag, when the variant differs.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use nw_content::Tables;
use nw_content::player_abilities::{SpellBlast, SpellRow, hits_in_own_volume, rain_shot};
use nw_content::player_attacks::{
    AttackHit, AttackMotion, BasicAttack, Bounce, ChargeStep, DamageFalloff, Flight, HitCase,
    HitReaction, MeleeShape, ReactionEntry, ShotLaunch, Stance, StanceVariant, stance_tags,
};
use nw_content::tree_things::tree_thing_rows;
use nw_formats::azcs::{decode_azcs, is_azcs};
use nw_formats::blend_space::BlendSpace;
use nw_formats::caf::Caf;
use nw_formats::character::CharacterDefinition;
use nw_formats::mannequin::{
    Action, ActionList, AnimClip, AnimDatabase, AnimationList, CageGrid, Condition, ControllerDef,
    DrivenMotion, Fragment, GridList, ProcClip, ReactionRow, reaction_table,
};
use nw_formats::objectstream::{Element, lowercase_crc32, parse_object_stream};
use nw_formats::skeleton::Skeleton;
use nw_world::level_script::{SliceScript, slice_script};
use nw_world::slice_triggers::TriggerEvent;

use crate::collision::{COLLISION_FILTERS_ENTRY, CollisionFilters};
use crate::error::ToolError;
use crate::melee_shapes::{
    ANIMATION_LIST_SUFFIX, BLEND_SPACE_SUFFIX, Bodies, CLIP_SUFFIX, ClipContext, DEFINITION_SUFFIX,
    EQUIP_TYPES, MS_PER_SECOND, PLAYER_ANIMATION_LIST, PLAYER_ANIMATION_LIST_FOLDER,
    PLAYER_DEFINITION, PLAYER_SKELETON, RootPath, WeaponBody, clip_folders, ends_in_loop,
    equip_attachments, melee_shape, ms, normalized, root_path,
};
use crate::player_abilities::{AbilityRows, TRANSITION_CLIP};
use crate::source::{GameSource, SourceError};
use crate::spell_throws::{ThrownSources, is_of_a_mob, slice_split, thrown_attacks};
use crate::spell_volumes::{
    SlicePulses, TimelineAssets, acts_by_itself, slice_pulses, timeline_paths,
};

/// The root motion multiplier where no row of an attack's motion sets one.
const DEFAULT_MOTION_MULTIPLIER: f32 = 1.0;
/// The player animation databases.
pub(crate) const PLAYER_ADB_PREFIX: &str = "animations/mannequin/adb/player/";
pub(crate) const ADB_SUFFIX: &str = ".adb";
/// The player action lists.
const PLAYER_ACTIONS_PREFIX: &str = "sharedassets/springboardentitites/playerdata/cage/";
const ACTION_LIST_SUFFIX: &str = ".actionlist";
/// The separator of an item's classes (`EquippableTwoHand+LifeStaff`).
const ITEM_CLASS_SEPARATOR: char = '+';
/// The player's CAGE grid: its action lists and the weapon classes each is on for.
const PLAYER_GRID: &str = "sharedassets/springboardentitites/playerdata/cage/player.grid";
/// The player's Mannequin controller definitions: the scopes each fragment plays on.
const PLAYER_CONTROLLER: &str = "animations/mannequin/adb/player/playermalecontrollerdefs.xml";
/// The player's Mannequin tag definition: the `<Tags filename>` of [`PLAYER_CONTROLLER`]
/// (`Animations/Mannequin/ADB/Player/PlayerMaleTags.xml`, build 25810808), as the paks name it.
pub(crate) const PLAYER_TAGS: &str = "animations/mannequin/adb/player/playermaletags.xml";
/// The folder of the client's input profiles ([`nw_formats::input_profile`]).
const INPUT_PROFILE_FOLDER: &str = "libs/config/";
/// The suffix of an input profile file.
const INPUT_PROFILE_SUFFIX: &str = ".xml";
/// The ranged attack database.
pub const RANGED_ATTACK_DATABASE: &str = "sharedassets/genericassets/rangedattackdatabase.radb";
/// A prefab path's slice in the paks.
const SLICE_PREFIX: &str = "slices/";
const SLICE_SUFFIX: &str = ".dynamicslice";
/// The separator of the meshes of a weapon row's `MeshOverride` (Observed: the dagger row
/// `wep_me1h_daggert4_lookbase.cdf|wep_axe2h_greataxea_t2.cdf`).
const MESH_SEPARATOR: char = '|';
/// The attach database of a player weapon (`AnimDbPath`).
const PLAYER_ATTACH_PREFIX: &str = "animations/mannequin/adb/playermaleanims_";

/// The charge actions of a press: the upper-body one for a stance with its own fragment of it,
/// else the full-body one. Observed: only the two staffs and the two gauntlets hold a tagged
/// `Attack_Start_Charge_UpperBody` fragment, and retail started their press in the second slayer
/// slot (the life staff's `16=33 18=934`) and their heavy cast 19 records after it, the 0.667 s
/// of that fragment; their full-body fragment (heavy at 0.167 s) is the crouched one
/// (`Attack_Start_Charge` wants no `UseUpperBodyAttacks`, the upper-body action wants it).
const CHARGE_ACTIONS: [&str; 2] = ["Attack_Start_Charge_Upperbody", "Attack_Start_Charge"];
/// The aim actions whose fragment changes to the aimed shot (`playeractions_firearms` and
/// `playeractions_archery` action lists).
const AIM_ACTIONS: [&str; 2] = ["Firearm_AimShoot_SubState", "Bow_AimChargeShoot_SubState"];
/// The Mannequin tag of a character while it aims (`Firearm_Shoot_Primary_UpperBody` entry
/// `2H_Ranged+Aim`).
const AIM_TAG: &str = "Aim";

/// Clip types and parameters.
const TRANSITION_INSTANT: &str = "CAGE-TransitionInstant";
const TRANSITION_BUFFERED: &str = "CAGE-TransitionBuffered";
pub(crate) const DAMAGE_CLIP: &str = "CAGE-Damage";
/// The clip of a ranged attack (a player's or a mob's).
pub const RANGED_CLIP: &str = "CAGE-RangedAttack";
pub(crate) const CAST_CLIP: &str = "CAGE-CastSpell";
pub(crate) const NAMED_CLIP: &str = "CAGE-Named";
pub(crate) const NAMED_CLIP_NAME: &str = "Name";
/// The marker whose start lets the next attack action start (the action lists unset
/// `AttackAction` on it: "Disable AttackAction on CanTransition").
const CAN_TRANSITION_MARKER: &str = "CanTransition";
/// The player reaction table the `Reaction` actions' `SetReactionFragment` names
/// (`ReactionTablePath`, `playeractions_reaction.actionlist`).
pub(crate) const PLAYER_REACTION_TABLE: &str =
    "sharedassets/springboardentitites/playerdata/cage/playerreactiontableharness.actionlist";
/// A root path that moves less than this, m, is no motion ([`root_motion`]).
pub(crate) const STILL_ROOT_M: f32 = 0.001;
const CONDITION: &str = "Condition";
/// The damage clip parameter of a clip that strikes allies only.
const ALLIES_ONLY: &str = "AffectAlliesOnly";
const NEW_ACTION: &str = "NewAction";
const NEW_FRAGMENT: &str = "NewFragment";
pub(crate) const DAMAGE_ROW: &str = "DamageTableRow";
pub(crate) const RANGED_ATTACK_NAME: &str = "RangedAttackName";
pub(crate) const SPELL_NAME: &str = "SpellName";
const TRUE_TEXT: &str = "true";

/// The conditions of the charge fragment that wait for the key's release. The two staffs have
/// their own (Observed: `playeractions_ability_lifemagic.actionlist` and the fire staff's list
/// define `CanAttack_Light_LifeStaff` and `CanAttack_Light_FireStaff` as the attack key up, or
/// down with too little mana for the heavy cast, the form of `Attack_Heavy_NotHeld_Magic`).
const RELEASE_CONDITIONS: [&str; 7] = [
    "Attack_Heavy_NotHeld",
    "Attack_Heavy_NotHeld_Ammo",
    "Attack_Heavy_NotHeld_Magic",
    "Attack_Primary_NotHeld",
    "Attack_Primary_Released",
    "CanAttack_Light_FireStaff",
    "CanAttack_Light_LifeStaff",
];
/// The conditions of the charge fragment that fire while the key is held. The two staffs have
/// their own (Observed, the same lists: `CanAttack_Heavy_LifeStaff` and
/// `CanAttack_Heavy_FireStaff` are the heavy cast's mana test, the form of
/// `CanAttack_Heavy_Magic`; the staffs' charge fragments take them 667 ms after the press, and
/// retail's own slayer states started the heavy cast 19 records after it).
const HELD_CONDITIONS: [&str; 5] = [
    "",
    "Test_AlwaysTrue",
    "CanAttack_Heavy_Magic",
    "CanAttack_Heavy_FireStaff",
    "CanAttack_Heavy_LifeStaff",
];

/// The ranged attack database fields.
const PROFILES_FIELD: &str = "m_rangedattackprofiles";
const ATTACKS_FIELD: &str = "m_rangedattackdata";
const KEY_FIELD: &str = "value1";
const VALUE_FIELD: &str = "value2";
const MAX_RANGE_FIELD: &str = "m_maxrange";
const RADIUS_FIELD: &str = "m_projectileradius";
/// The distance a shot flies before its gravity starts.
const DROP_AFTER_FIELD: &str = "m_projectileacceldelaydist";
const HIT_SCAN_FIELD: &str = "m_ishitscan";
const BOUNCE_COUNT_FIELD: &str = "m_bouncecountmax";
const BOUNCE_PERPENDICULAR_FIELD: &str = "m_bouncefrictionperpendicular";
const BOUNCE_PARALLEL_FIELD: &str = "m_bouncefrictionparallel";
pub(crate) const FIRE_FROM_CHARACTER_FIELD: &str = "m_firefromcharacteroffset";
pub(crate) const CHARACTER_OFFSET_FIELD: &str = "m_characteroffset";
const FIRE_PITCH_FIELD: &str = "m_projectilefireangleoffsetpitchdeg";
const FALLOFF_START_FIELD: &str = "m_projectiledamagefalloffdist";
const FALLOFF_LENGTH_FIELD: &str = "m_distforprojectiledamagefalloffmax";
const FALLOFF_MOST_FIELD: &str = "m_projectiledamagemaxfalloff";
/// the one profile whose shots lose damage over distance ([`DamageFalloff`]). Observed for the
/// normal, heavy, plus and rapid shots, Inferred for its other shots (the same three cells). other
/// profiles have the cells too, but no retail hit shows their fall: the musket's far shots have no
/// known distance, and the blunderbuss's shots end where theirs starts
const FALLOFF_PROFILE: &str = "Bow";
/// The player ranged attacks (profile, attack) that fire from the character
/// (`m_fireFromCharacterOffset`) and whose retail spawns stand at their `m_characterOffset` and
/// leave at their `m_projectileFireAngleOffsetPitchDeg` ([`ShotLaunch`]). Observed (the own
/// player's projectiles of 1252 retail ledgers, 2026-12-18): the median spawn of each stands
/// within 0.2 m of its offset on every axis and its median line within 3.5 degrees of its pitch
/// (the rest of the gap: the line from the offset to the crosshair). The other attacks that set
/// the flag keep the shot at the middle of the body: `Blunderbuss/SplittingGrenade_Mini` (423
/// spawns 1.5 m behind and 0.15 m beside), and those no retail ledger shows (`Crossbow`,
/// `Dagger`, `HealBall`, `Rune_BileBomb`, `Rune_FireStorm`, `Rune_CannonBlast/Greater`,
/// `FireBall/Charged_Range`, `Charged_Speed`, `FireGrenade` and `Slow`, `Hatchet/Basic` and
/// `Infected_Throw_AOE`, `LifeStaff/Siphon` and `Siphon_Upgrade`, `Spear/BonusDMGOverDistance`).
const RETAIL_LAUNCHES: [(&str, &str); 22] = [
    ("Blunderbuss", "ASB_Bomb"),
    ("Bow", "ExplosionShot"),
    ("FireBall", "Basic"),
    ("FireBall", "Charged"),
    ("FireBall", "Siege"),
    ("GreatAxe", "GravityWell"),
    ("Hatchet", "Aimed_Throw"),
    ("Hatchet", "Infected_Throw"),
    ("Hatchet", "QuickThrow"),
    ("IceMagic", "Heavy"),
    ("IceMagic", "Primary"),
    ("LifeStaff", "Heavy"),
    ("LifeStaff", "Primary"),
    ("Musket", "StickyBomb"),
    ("Rune_CannonBlast", "Basic"),
    ("Spear", "Basic"),
    ("Throwable", "Base"),
    ("VoidGauntlet", "DecayingOrb"),
    ("VoidGauntlet", "DrainingTether"),
    ("VoidGauntlet", "EssenceRupture"),
    ("VoidGauntlet", "Heavy"),
    ("VoidGauntlet", "Primary"),
];
/// The projectile slice fields.
const BASE_SPEED_FIELD: &str = "m_basespeed";
const EXTRA_SPEED_FIELD: &str = "m_extraspeed";
const TIME_FOR_MAX_SPEED_FIELD: &str = "m_timeformaxspeed";
const ACCEL_FIELD: &str = "m_accel";
const LIFETIME_FIELD: &str = "m_flyinglifetime";
/// The height axis of `m_accel`.
const UP_AXIS: usize = 2;
/// The ammo row a weapon of an ammo type fires when the player's ammo is not known: the
/// `Default<AmmoType>` row (`DefaultArrow`, `DefaultShot`; Observed ids).
const DEFAULT_AMMO_PREFIX: &str = "Default";
/// The ammo of a thrown weapon's ranged profile: `Base<profile>Ammo` (`AmmoItemDefinitions`, build
/// 25810808: `BaseHatchetAmmo`, `BaseSpearAmmo` and `BaseDaggerAmmo`, the profiles of the three
/// player weapons whose `AmmoType` is `Thrown`, which has no `Default` row).
const BASE_AMMO_PREFIX: &str = "Base";
const BASE_AMMO_SUFFIX: &str = "Ammo";

/// What the build did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerAttacksReport {
    /// Stances written.
    pub stances: usize,
    /// Attacks that could not be built, and why.
    pub skipped: Vec<(String, String)>,
}

/// The player animation databases and action lists, the weapons' attach databases, the ranged
/// attack database and the projectile slices.
pub struct AnimationSources {
    /// Every player animation database.
    pub player: Vec<AnimDatabase>,
    /// The attach databases, by lowercase pak path.
    pub attach: HashMap<String, AnimDatabase>,
    /// Every player action list.
    pub actions: Vec<ActionList>,
    /// The pak path of each of `actions`, in the same order.
    pub action_paths: Vec<String>,
    /// The action lists of the player grid (`player.grid`), in grid order.
    pub grid: Vec<GridList>,
    /// The player's controller definitions.
    pub controller: ControllerDef,
    /// The rows of the player reaction table, in file order.
    pub reactions: Vec<ReactionRow>,
    /// The ranged attack database: (profile, attack) to its shot.
    pub ranged: HashMap<(String, String), RangedShot>,
    /// The projectile flights, by lowercase prefab path.
    pub flights: HashMap<String, Flight>,
    /// How long the area spell slices keep their areas, ms, by lowercase prefab path
    /// ([`slice_lasting_ms`]).
    pub slice_lastings: HashMap<String, u64>,
    /// The damage volumes of the spell slices, by lowercase prefab path ([`slice_blasts`]).
    pub slice_blasts: HashMap<String, Vec<SpellBlast>>,
    /// What the volumes of the spell slices do, by lowercase prefab path
    /// ([`read_slice_pulses`]).
    pub slice_pulses: HashMap<String, SlicePulses>,
    /// the volumes of the spell slices that are left out, by prefab path, and why
    pub volume_faults: Vec<(String, String)>,
    /// the spell slices whose volume meets the structures of a fort, by lowercase prefab path
    pub structure_slices: BTreeSet<String>,
    /// how the mobs throw their spells
    pub thrown: ThrownSources,
    /// The client's input profile files (`libs/config/*.xml` and its includes), by pak path.
    pub input_files: HashMap<String, String>,
    /// The skeletons, attachments and clips of the hit shapes.
    pub bodies: Bodies,
}

impl AnimationSources {
    /// The best entry of fragment `name` for `tags` over the player databases.
    fn player_fragment(&self, name: &str, tags: &[&str]) -> Option<&Fragment> {
        self.player
            .iter()
            .filter_map(|adb| adb.best(name, tags))
            .fold(None, |best: Option<&Fragment>, fragment| match best {
                Some(best) if best.tags.len() >= fragment.tags.len() => Some(best),
                _ => Some(fragment),
            })
    }

    /// The action `name` of the action lists.
    fn action(&self, name: &str) -> Option<&Action> {
        self.actions.iter().find_map(|list| list.action(name))
    }

    /// The fragment of action `action` (case of the fragment name as the action list writes it).
    fn fragment_of(&self, action: &str) -> Option<&str> {
        self.action(action).map(|action| action.fragment.as_str())
    }

    /// When `clip` plays for a character with `tags`: always (no `Condition`, or a named one that
    /// reads only tags and holds), never (an unknown name, or one of tags alone that does not
    /// hold), or while its named condition holds at run time (it reads an active ability, the
    /// equipment or other state; [`Condition::reads_state`]).
    pub(crate) fn clip_play(&self, clip: &ProcClip, tags: &[&str]) -> ClipPlay {
        let Some(name) = clip.param(CONDITION).filter(|name| !name.is_empty()) else {
            return ClipPlay::Always;
        };
        match self.actions.iter().find_map(|list| list.condition(name)) {
            None => ClipPlay::Never,
            Some(condition) if condition.reads_state() => ClipPlay::When(condition.clone()),
            Some(condition) if condition.holds(tags, &[]) => ClipPlay::Always,
            Some(_) => ClipPlay::Never,
        }
    }

    /// The entry of the fragment named `fragment` (any case) for `tags`.
    pub(crate) fn player_fragment_any_case(
        &self,
        fragment: &str,
        tags: &[&str],
    ) -> Option<&Fragment> {
        let name = self
            .player
            .iter()
            .flat_map(|adb| &adb.fragments)
            .find(|entry| entry.name.eq_ignore_ascii_case(fragment))?
            .name
            .clone();
        self.player_fragment(&name, tags)
    }
}

/// When a clip plays ([`AnimationSources::clip_play`]).
pub(crate) enum ClipPlay {
    /// Every time its fragment plays.
    Always,
    /// Never for this weapon.
    Never,
    /// While this condition holds at run time.
    When(Condition),
}

/// An attack of the ranged attack database: its flat index over all profiles in stream order
/// (the projectile state's `rangedAttackIndex`; Observed by the capture tool `radbindex`), its
/// profile, its name and its data element.
pub struct RangedAttackEntry<'a> {
    /// The flat index.
    pub index: u64,
    /// The profile.
    pub profile: String,
    /// The attack name.
    pub attack: String,
    /// The attack's data (`value2`).
    pub data: &'a Element,
}

/// The shot of an attack of the ranged attack database ([`ranged_attacks`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RangedShot {
    /// Its flat index ([`RangedAttackEntry::index`]).
    pub index: u64,
    /// How far it reaches (`m_maxRange`), m.
    pub range_m: f32,
    /// Its radius (`m_projectileRadius`), m.
    pub radius_m: f32,
    /// How far it flies before gravity starts (`m_projectileAccelDelayDist`), m.
    pub drop_after_m: f32,
    /// It is a hit scan (`m_isHitScan`).
    pub hit_scan: bool,
    /// Where it leaves the shooter, for an attack of [`RETAIL_LAUNCHES`] that fires from the
    /// character.
    pub launch: Option<ShotLaunch>,
    /// how it loses damage over distance, for a shot of [`FALLOFF_PROFILE`]
    pub falloff: Option<DamageFalloff>,
    /// how it bounces off the level (`m_bounceCountMax` above 0)
    pub bounce: Option<Bounce>,
}

/// The attacks of the ranged attack database in `root`, in stream order. The index counts every
/// attack of every profile; an attack without a profile name, a name or data is left out.
pub fn ranged_attack_entries(root: &Element) -> Vec<RangedAttackEntry<'_>> {
    let crc = lowercase_crc32;
    let string = |element: &Element, field: &str| {
        element
            .child(crc(field))
            .and_then(|value| value.as_string().ok())
            .map(str::to_owned)
    };
    let Some(profiles) = root.child(crc(PROFILES_FIELD)) else {
        return Vec::new();
    };
    let attacks = profiles.children.iter().flat_map(|profile| {
        let name = string(profile, KEY_FIELD);
        profile
            .child(crc(VALUE_FIELD))
            .and_then(|value| value.child(crc(ATTACKS_FIELD)))
            .into_iter()
            .flat_map(|attacks| &attacks.children)
            .map(move |attack| (name.clone(), attack))
    });
    (0_u64..)
        .zip(attacks)
        .filter_map(|(index, (profile, attack))| {
            Some(RangedAttackEntry {
                index,
                profile: profile?,
                attack: string(attack, KEY_FIELD)?,
                data: attack.child(crc(VALUE_FIELD))?,
            })
        })
        .collect()
}

/// The ranged attack database in `root`: (profile, attack) to its shot.
pub fn ranged_attacks(root: &Element) -> HashMap<(String, String), RangedShot> {
    let crc = lowercase_crc32;
    ranged_attack_entries(root)
        .into_iter()
        .filter_map(|entry| {
            let float = |field: &str| entry.data.child(crc(field)).and_then(|v| v.as_f32().ok());
            let hit_scan = entry
                .data
                .child(crc(HIT_SCAN_FIELD))
                .and_then(|value| value.as_bool().ok());
            let (Some(range), Some(radius), Some(hit_scan)) =
                (float(MAX_RANGE_FIELD), float(RADIUS_FIELD), hit_scan)
            else {
                return None;
            };
            let from_character = entry
                .data
                .child(crc(FIRE_FROM_CHARACTER_FIELD))
                .and_then(|value| value.as_bool().ok())
                == Some(true);
            let proven = RETAIL_LAUNCHES.contains(&(entry.profile.as_str(), entry.attack.as_str()));
            let launch = (from_character && proven)
                .then(|| {
                    Some(ShotLaunch {
                        offset_m: entry
                            .data
                            .child(crc(CHARACTER_OFFSET_FIELD))?
                            .as_vec3()
                            .ok()?,
                        pitch_deg: float(FIRE_PITCH_FIELD)?,
                    })
                })
                .flatten();
            let falloff = (entry.profile == FALLOFF_PROFILE)
                .then(|| {
                    Some(DamageFalloff {
                        start_m: float(FALLOFF_START_FIELD)?,
                        length_m: float(FALLOFF_LENGTH_FIELD)?,
                        most: float(FALLOFF_MOST_FIELD)?,
                    })
                })
                .flatten();
            Some((
                (entry.profile, entry.attack),
                RangedShot {
                    index: entry.index,
                    range_m: range,
                    radius_m: radius,
                    drop_after_m: float(DROP_AFTER_FIELD).unwrap_or(0.0),
                    hit_scan,
                    launch,
                    falloff,
                    bounce: bounce_of(entry.data),
                },
            ))
        })
        .collect()
}

/// The bounce of the attack of `data`; `None` when it does not bounce.
fn bounce_of(data: &Element) -> Option<Bounce> {
    let child = |field: &str| data.child(lowercase_crc32(field));
    let count = child(BOUNCE_COUNT_FIELD)?.as_u32().ok()?;
    let float = |field: &str| child(field)?.as_f32().ok();
    (count > 0).then_some(Bounce {
        count,
        perpendicular: float(BOUNCE_PERPENDICULAR_FIELD)?,
        parallel: float(BOUNCE_PARALLEL_FIELD)?,
    })
}

/// The first element of `element` (itself included, depth first) whose name CRC is `crc`.
pub(crate) fn find_field(element: &Element, crc: u32) -> Option<&Element> {
    if element.name_crc == Some(crc) {
        return Some(element);
    }
    element
        .children
        .iter()
        .find_map(|child| find_field(child, crc))
}

/// How long the spell slice `root` keeps its area, ms ([`area_lasting_ms`]).
pub fn slice_lasting_ms(root: &Element) -> Option<u64> {
    area_lasting_ms(&slice_script(root).ok()?)
}

/// How long the spell slice `script` keeps its area, ms: the first of its timed events that
/// turns off an entity with a detection volume and no damage volume (`Deactivate`) or triggers
/// an entity that removes the slice; `None` when it has neither. A damage volume's detection
/// volume is that volume's hit shape, not the area. Observed in the client data:
/// `voidgauntlet_spell_aoe_nullchamber` (Oblivion) turns off its `DetectionVolume` at 6.0 s and
/// its `AreaTrigger` at 6.1 s, and triggers its `Destroy` at 7.0 s;
/// `greataxe_gravitywell_vortex` (Gravity Well) turns off the root capsule of its `VortexRoot`
/// damage volume at 1.0 s and its `DetectionVolume` at 3.1 s, as its vortex effect
/// (`GreatAxe_Vortex`, `BaseDuration` 3) lasts.
fn area_lasting_ms(script: &SliceScript) -> Option<u64> {
    let ends_area = |id: u64, event: TriggerEvent| {
        script.entity(id).is_some_and(|entity| match event {
            TriggerEvent::Deactivate => {
                (entity.detection_radius_m.is_some() || entity.detection_shape.is_some())
                    && entity.explosions.is_empty()
            }
            TriggerEvent::Trigger => entity.destroys_slice,
            _ => false,
        })
    };
    script
        .timed_events()
        .filter(|(_, id, event)| ends_area(*id, *event))
        .map(|(delay_s, _, _)| delay_s)
        .min_by(f32::total_cmp)
        .map(delay_ms)
}

/// the collision filters of the detection volumes of the spell slice `root`
fn slice_filters(root: &Element) -> Vec<String> {
    slice_script(root)
        .map(|script| {
            script
                .entities
                .into_iter()
                .filter(|entity| entity.detects)
                .map(|entity| entity.detection_filter)
                .collect()
        })
        .unwrap_or_default()
}

/// The damage volumes of the spell slice `root` ([`slice_script_blasts`]).
pub fn slice_blasts(root: &Element) -> Vec<SpellBlast> {
    slice_script(root)
        .map(|script| slice_script_blasts(&script))
        .unwrap_or_default()
}

/// reads the timeline assets that the spell slices `slices` (by prefab) name from `source`, and
/// gives what the volumes of each slice do, or when it goes by itself; those left out go into
/// `faults`
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read.
fn read_slice_pulses(
    source: &GameSource,
    slices: &HashMap<String, Element>,
    faults: &mut Vec<(String, String)>,
) -> Result<HashMap<String, SlicePulses>, ToolError> {
    let paths: HashMap<String, String> = slices
        .values()
        .flat_map(timeline_paths)
        .map(|path| (path.to_lowercase(), path))
        .collect();
    let mut assets = TimelineAssets::default();
    source.for_each_entry(
        |path| paths.contains_key(path),
        |path, bytes| {
            if let Some(root) = stream_root(&bytes) {
                assets.take(&paths[path], &root);
            }
            Ok::<(), ToolError>(())
        },
    )?;
    let mut read = HashMap::new();
    for (prefab, root) in slices {
        let (pulses, left_out) = match slice_pulses(root, &assets) {
            Ok((pulses, left_out)) => (Some(pulses), left_out),
            Err(why) => (None, vec![why]),
        };
        faults.extend(left_out.into_iter().map(|why| (prefab.clone(), why)));
        if let Some(pulses) = pulses.filter(|pulses| *pulses != SlicePulses::default()) {
            read.insert(prefab.clone(), pulses);
        }
    }
    Ok(read)
}

/// The damage volumes of the spell slice `script`, in stream order: each explosion cast of an
/// entity, from the slice's start (an entity active at load) or the first timed event that
/// activates it, until the first that turns it off, else until the slice's removal; it hits in
/// its own shape, else in its entity's detection volume. An entity that never activates, or a
/// volume with no shape, hits nothing. Observed in the client data
/// (`greataxe_gravitywell_vortex`): `VortexPull` 0 to 3.5 s in 4 m, `VortexRoot` 0 to 1.0 s in
/// 0.5 m, `Burst` (inactive at load) 3.0 to 3.5 s in 4 m.
///
/// A detection volume with no shape that a timed event activates is one of its spell
/// ([`SpellBlast::of_its_spell`]; `Explosion Damage` of `elite_explosion`, 1.7 to 1.9 s).
///
/// A volume that the slice's projectile turns on where it hits
/// ([`SliceScript::collision_events`]) is a blast of that hit ([`SpellBlast::on_impact`]).
fn slice_script_blasts(script: &SliceScript) -> Vec<SpellBlast> {
    let first_event = |id: u64, wanted: TriggerEvent| {
        script
            .timed_events()
            .filter(|(_, entity, event)| *entity == id && *event == wanted)
            .map(|(delay_s, _, _)| delay_s)
            .min_by(f32::total_cmp)
    };
    let removed_s = script.lifetime_s();
    let on_impact = script
        .collision_events()
        .into_iter()
        .filter(|(_, _, event)| *event == TriggerEvent::Activate)
        .filter_map(|(delay_s, id, _)| Some((delay_s, script.entity(id)?)))
        .filter(|(_, entity)| entity.inactive_at_load)
        .flat_map(|(delay_s, entity)| {
            entity.explosions.iter().filter_map(move |explosion| {
                Some(SpellBlast {
                    after_ms: delay_ms(delay_s),
                    until_ms: None,
                    radius_m: explosion.radius_m.or(entity.detection_radius_m)?,
                    damage_row: explosion.row.clone(),
                    on_impact: true,
                    spares_downed: explosion.spares_downed,
                })
            })
        });
    script
        .entities
        .iter()
        .flat_map(|entity| {
            let from_s = if entity.inactive_at_load {
                first_event(entity.id, TriggerEvent::Activate)
            } else {
                Some(0.0)
            };
            let until_s = first_event(entity.id, TriggerEvent::Deactivate).or(removed_s);
            let of_its_spell = entity.inactive_at_load
                && entity.detects
                && entity.detection_shape.is_none()
                && entity.shape.is_none()
                && entity.explosions.is_empty();
            entity
                .explosions
                .iter()
                .filter_map(move |explosion| {
                    Some(SpellBlast {
                        after_ms: delay_ms(from_s?),
                        until_ms: until_s.map(delay_ms),
                        radius_m: explosion.radius_m.or(entity.detection_radius_m)?,
                        damage_row: explosion.row.clone(),
                        on_impact: false,
                        spares_downed: explosion.spares_downed,
                    })
                })
                .chain(from_s.filter(|_| of_its_spell).map(|from_s| {
                    SpellBlast::of_its_spell(delay_ms(from_s), until_s.map(delay_ms))
                }))
        })
        .chain(on_impact)
        .collect()
}

/// A slice that a spell slice spawns on its own: a prefab spawner that spawns on a trigger
/// (`m_spawnOnTrigger`) and that a timed event of the slice triggers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceSpawn {
    /// When it spawns, ms after the spell slice starts.
    pub after_ms: u64,
    /// The pak path of the spawned slice (`m_sliceAsset`).
    pub slice: String,
}

/// Spawned slices by pak path: each one's own damage volumes and spawns.
type SpawnedSlices = HashMap<String, (Vec<SpellBlast>, Vec<SliceSpawn>)>;

/// The slices that the spell slice `root` spawns on its own ([`slice_script_spawns`]).
pub fn slice_spawns(root: &Element) -> Vec<SliceSpawn> {
    slice_script(root)
        .map(|script| slice_script_spawns(&script))
        .unwrap_or_default()
}

/// The slices that the spell slice `script` spawns on its own, in stream order: each timed
/// `Trigger` of an entity whose prefab spawner spawns on a trigger. Observed in the client
/// data: the musket's Sticky Bomb blast (`stickybomb_explosion`) triggers its `Delay` spawner at
/// 2.9 s, which spawns `stickybomb_explosion2`, whose `Delay` entity holds the 3 m damage volume
/// `Musket_StickyBomb_Explosion`. Retail (`20261010-122623-479`, 18 throws): the blast entity
/// came 2.91 to 2.95 s after each bomb stuck.
fn slice_script_spawns(script: &SliceScript) -> Vec<SliceSpawn> {
    script
        .timed_events()
        .filter(|(_, _, event)| *event == TriggerEvent::Trigger)
        .filter_map(|(delay_s, id, _)| {
            let spawner = script.entity(id)?.spawner.as_ref()?;
            let slice = spawner.slice.as_ref().filter(|_| spawner.on_trigger)?;
            Some(SliceSpawn {
                after_ms: delay_ms(delay_s),
                slice: slice.path.to_lowercase(),
            })
        })
        .collect()
}

/// The damage volumes of a spell slice whose own volumes are `own` and that spawns `spawns`:
/// its own, then each spawned slice's (by `spawned`: a slice's pak path to its own volumes and
/// spawns), later by the spawn's delay. A slice that spawns itself again inside its own chain
/// adds nothing more.
fn with_spawned_blasts(
    own: Vec<SpellBlast>,
    spawns: &[SliceSpawn],
    spawned: &SpawnedSlices,
) -> Vec<SpellBlast> {
    fn add(
        blasts: &mut Vec<SpellBlast>,
        (spawns, delay_ms): (&[SliceSpawn], u64),
        spawned: &SpawnedSlices,
        chain: &mut Vec<String>,
    ) {
        for spawn in spawns {
            let Some((own, inner)) = spawned.get(&spawn.slice) else {
                continue;
            };
            if chain.contains(&spawn.slice) {
                continue;
            }
            let after_ms = delay_ms + spawn.after_ms;
            blasts.extend(own.iter().map(|blast| SpellBlast {
                after_ms: blast.after_ms + after_ms,
                until_ms: blast.until_ms.map(|until_ms| until_ms + after_ms),
                ..blast.clone()
            }));
            chain.push(spawn.slice.clone());
            add(blasts, (inner, after_ms), spawned, chain);
            chain.pop();
        }
    }
    let mut blasts = own;
    add(&mut blasts, (spawns, 0), spawned, &mut Vec::new());
    blasts
}

/// A slice delay of `delay_s` seconds in whole ms.
fn delay_ms(delay_s: f32) -> u64 {
    // A delay of seconds.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a slice's delay is a few seconds"
    )]
    let ms = (f64::from(delay_s) * MS_PER_SECOND).round() as u64;
    ms
}

/// How the projectile of the slice `root` flies; `None` when it has no projectile component.
pub fn slice_flight(root: &Element) -> Option<Flight> {
    let float = |field: &str| find_field(root, lowercase_crc32(field))?.as_f32().ok();
    let accel = find_field(root, lowercase_crc32(ACCEL_FIELD))?
        .as_vec3()
        .ok()?;
    Some(Flight {
        base_speed_mps: float(BASE_SPEED_FIELD)?,
        extra_speed_mps: float(EXTRA_SPEED_FIELD)?,
        time_for_max_speed_s: float(TIME_FOR_MAX_SPEED_FIELD)?,
        gravity_mps2: 0.0 - accel[UP_AXIS],
        lifetime_s: float(LIFETIME_FIELD)?,
        launch: None,
    })
}

/// The slice path of prefab `prefab` (`Items/Weapons/basic_arrow`).
pub(crate) fn slice_path(prefab: &str) -> String {
    let prefab = prefab.to_lowercase();
    let prefab = prefab.strip_suffix(SLICE_SUFFIX).unwrap_or(&prefab);
    format!("{SLICE_PREFIX}{prefab}{SLICE_SUFFIX}")
}

/// The slice of the ammunition `ammo`.
pub(crate) fn ammo_slice(tables: &Tables, ammo: &str) -> Option<String> {
    tables
        .ammo_item_definitions
        .iter()
        .flat_map(|table| &table.rows)
        .find(|row| row.ammo_id.eq_ignore_ascii_case(ammo))
        .map(|row| slice_path(&row.ammo_prefab_path))
}

/// What the player weapon rows of one `MannequinTag` cell say of their stance: the attach
/// database, ranged profile and ammo prefab of the last row, the equip types and character
/// definitions of all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct WeaponStance {
    pub(crate) attach: Option<String>,
    profile: Option<String>,
    ammo_prefab: Option<String>,
    equip_types: BTreeSet<String>,
    definitions: BTreeSet<String>,
}

/// The character definitions among the meshes of a weapon row's `MeshOverride` cell `meshes`.
pub(crate) fn mesh_definitions(meshes: Option<&str>) -> impl Iterator<Item = String> + '_ {
    meshes
        .into_iter()
        .flat_map(|paths| paths.split(MESH_SEPARATOR))
        .map(normalized)
        .filter(|path| path.ends_with(DEFINITION_SUFFIX))
}

/// A player weapon stance that shoots.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Shooter<'a> {
    /// Its `MannequinTag` cell.
    pub(crate) cell: &'a str,
    /// Its attach database.
    pub(crate) attach: &'a str,
    /// Its ranged profile.
    pub(crate) profile: &'a str,
    /// The projectile prefab of its default ammunition.
    pub(crate) ammo_prefab: Option<&'a str>,
}

/// The data of the bundle that the build reads.
pub struct BundleRows {
    /// The player weapons' stances: `MannequinTag` cell to its attach database, ranged profile
    /// and ammo prefab.
    pub(crate) weapons: BTreeMap<String, WeaponStance>,
    /// `SpellData`: spell id to (damage row, ranged profile, ranged attack, prefab).
    spells: HashMap<String, (String, String, String, String)>,
    /// The item classes of the items of each player weapon stance (`MasterItemDefinitions`
    /// `ItemClass` of the items whose `ItemStatsRef` is a weapon row of the stance).
    pub weapon_classes: BTreeMap<String, BTreeSet<String>>,
    /// The prefabs of the `SpellData` rows with a ranged attack (the ability spells' flights).
    ranged_spell_prefabs: BTreeSet<String>,
    /// The prefabs of the `SpellData` rows that do not fly and have no `Duration` above 0 (the
    /// area spells whose slice keeps their area: [`slice_lasting_ms`]), and of those that do not
    /// fly, name no damage row and are the secondary or tertiary spell of a row
    /// (`SecondaryPrefabPath`, `TertiaryPrefabPath`): such a spell hurts only by its slice's
    /// damage volumes ([`slice_blasts`]). Observed in the data: `Musket_StickyBomb_Explosion`
    /// (`Duration` 5000, no damage row) is `Musket_StickyBomb`'s secondary, and its slice
    /// spawns the volume `Musket_StickyBomb_Explosion` at 2.9 s. The secondary areas that name a
    /// damage row (`IceMagic_Spell_Spikes_Spawn_End`, `_Reach`,
    /// `Blunderbuss_Mortar_Charge_HeavyExplosion`) hurt by that row and are not read. The spells of
    /// [`hits_in_own_volume`] are read too: their slice says when they hit.
    area_spell_prefabs: BTreeSet<String>,
    /// the prefabs of all `SpellData` rows and of the shots of their rains: only their volumes are
    /// read
    spell_prefabs: BTreeSet<String>,
}

impl BundleRows {
    /// The rows of `tables` the build reads.
    pub fn of(tables: &Tables) -> Self {
        let ammo: HashMap<String, String> = tables
            .ammo_item_definitions
            .iter()
            .flat_map(|table| &table.rows)
            .map(|row| (row.ammo_id.clone(), row.ammo_prefab_path.clone()))
            .collect();
        let mut weapons: BTreeMap<String, WeaponStance> = BTreeMap::new();
        let mut stance_of_weapon: HashMap<&str, String> = HashMap::new();
        for row in tables
            .weapon_item_definitions
            .iter()
            .flat_map(|table| &table.rows)
        {
            let Some(attach) = row
                .anim_db_path
                .as_deref()
                .map(str::to_lowercase)
                .filter(|attach| attach.starts_with(PLAYER_ATTACH_PREFIX))
            else {
                continue;
            };
            let cell = row.mannequin_tag.clone().unwrap_or_default();
            stance_of_weapon.insert(row.weapon_id.as_str(), cell.clone());
            let weapon = weapons.entry(cell).or_default();
            weapon.attach = Some(attach);
            weapon.profile = row.ranged_attack_profile.clone();
            weapon.ammo_prefab = row
                .ammo_type
                .as_ref()
                .and_then(|kind| ammo.get(&format!("{DEFAULT_AMMO_PREFIX}{kind}")).cloned())
                .or_else(|| {
                    let profile = row.ranged_attack_profile.as_ref()?;
                    ammo.get(&format!("{BASE_AMMO_PREFIX}{profile}{BASE_AMMO_SUFFIX}"))
                        .cloned()
                });
            weapon
                .equip_types
                .extend(row.equip_type.as_deref().map(str::to_lowercase));
            weapon
                .definitions
                .extend(mesh_definitions(row.mesh_override.as_deref()));
        }
        let spells = tables
            .spell_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                Some((
                    row.spell_id.clone(),
                    (
                        row.damage_table_row.clone()?,
                        row.ranged_attack_profile.clone()?,
                        row.ranged_attack_name.clone()?,
                        row.spell_prefab_path.clone()?,
                    ),
                ))
            })
            .collect();
        let ranged_spell_prefabs = tables
            .spell_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter(|row| row.ranged_attack_profile.is_some() && row.ranged_attack_name.is_some())
            .filter_map(|row| row.spell_prefab_path.clone())
            .collect();
        let inner_prefabs: BTreeSet<String> = tables
            .spell_data
            .iter()
            .flat_map(|table| &table.rows)
            .flat_map(|row| [&row.secondary_prefab_path, &row.tertiary_prefab_path])
            .filter_map(|prefab| prefab.as_deref().map(str::to_lowercase))
            .collect();
        let area_spell_prefabs = tables
            .spell_data
            .iter()
            .flat_map(|table| &table.rows)
            .filter(|row| row.ranged_attack_profile.is_none())
            .filter(|row| {
                let hurts_by_slice = row.damage_table_row.as_deref().is_none_or(str::is_empty)
                    && row
                        .spell_prefab_path
                        .as_deref()
                        .is_some_and(|prefab| inner_prefabs.contains(&prefab.to_lowercase()));
                row.duration.is_none_or(|ms| ms <= 0)
                    || hurts_by_slice
                    || hits_in_own_volume(&row.spell_id)
            })
            .filter_map(|row| row.spell_prefab_path.clone())
            .filter(|prefab| !prefab.trim().is_empty())
            .collect();
        let spell_prefabs = tables
            .spell_data
            .iter()
            .flat_map(|table| &table.rows)
            .chain(tree_thing_rows())
            .flat_map(|row| {
                let shot = rain_shot(row).map(|(_, prefab)| prefab.to_owned());
                // the second spell of a mob's throw
                let profile = row.ranged_attack_profile.as_deref();
                let second = row
                    .secondary_prefab_path
                    .clone()
                    .filter(|_| profile.is_some_and(is_of_a_mob));
                [row.spell_prefab_path.clone(), shot, second]
            })
            .flatten()
            .filter(|prefab| !prefab.trim().is_empty())
            .collect();
        let mut weapon_classes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for item in tables
            .master_item_definitions
            .iter()
            .flat_map(|table| &table.rows)
        {
            let Some(cell) = item
                .item_stats_ref
                .as_deref()
                .and_then(|weapon| stance_of_weapon.get(weapon))
            else {
                continue;
            };
            weapon_classes.entry(cell.clone()).or_default().extend(
                item.item_class
                    .iter()
                    .flat_map(|classes| classes.split(ITEM_CLASS_SEPARATOR))
                    .map(str::trim)
                    .filter(|class| !class.is_empty())
                    .map(str::to_owned),
            );
        }
        Self {
            weapons,
            spells,
            weapon_classes,
            ranged_spell_prefabs,
            area_spell_prefabs,
            spell_prefabs,
        }
    }

    /// Rows with only the item classes `weapon_classes` of each stance cell.
    #[cfg(test)]
    pub(crate) fn with_weapon_classes(weapon_classes: BTreeMap<String, BTreeSet<String>>) -> Self {
        Self {
            weapons: BTreeMap::new(),
            spells: HashMap::new(),
            weapon_classes,
            ranged_spell_prefabs: BTreeSet::new(),
            area_spell_prefabs: BTreeSet::new(),
            spell_prefabs: BTreeSet::new(),
        }
    }

    /// The prefabs whose flights the build needs: the spells' and the default ammo's.
    pub fn prefabs(&self) -> BTreeSet<String> {
        self.spells
            .values()
            .map(|(_, _, _, prefab)| prefab.clone())
            .chain(self.ranged_spell_prefabs.iter().cloned())
            .chain(self.area_spell_prefabs.iter().cloned())
            .chain(
                self.weapons
                    .values()
                    .filter_map(|weapon| weapon.ammo_prefab.clone()),
            )
            .collect()
    }

    /// The stance tags, attach database, ranged profile and ammo prefab of each player weapon
    /// stance with a ranged profile.
    pub(crate) fn shooters(&self) -> impl Iterator<Item = Shooter<'_>> {
        self.weapons.iter().filter_map(|(cell, weapon)| {
            Some(Shooter {
                cell,
                attach: weapon.attach.as_deref()?,
                profile: weapon.profile.as_deref()?,
                ammo_prefab: weapon.ammo_prefab.as_deref(),
            })
        })
    }

    /// The attach databases the player weapons name.
    pub fn attach_paths(&self) -> BTreeSet<String> {
        self.weapons
            .values()
            .filter_map(|weapon| weapon.attach.clone())
            .collect()
    }

    /// The character definitions of the player weapons.
    pub fn definitions(&self) -> BTreeSet<String> {
        self.weapons
            .values()
            .flat_map(|weapon| weapon.definitions.iter().cloned())
            .collect()
    }
}

/// The weapon the attacks of `weapon` are cast on; `None` for no weapon (no equip type).
///
/// # Errors
///
/// Returns why when the rows' equip types sit on more than one attachment or a skeleton is
/// missing.
pub(crate) fn weapon_body<'a>(
    bodies: &'a Bodies,
    weapon: &WeaponStance,
) -> Result<Option<WeaponBody<'a>>, String> {
    let attachments: BTreeSet<&String> = weapon
        .equip_types
        .iter()
        .filter_map(|kind| bodies.equip_attachments.get(kind))
        .collect();
    let mut attachments = attachments.into_iter();
    let (Some(attachment), None) = (attachments.next(), attachments.next()) else {
        return if weapon.equip_types.is_empty() {
            Ok(None)
        } else {
            Err(format!(
                "equip types {:?}: not one attachment",
                weapon.equip_types
            ))
        };
    };
    Ok(Some(WeaponBody {
        attachment,
        skeletons: bodies.weapon_skeletons(&weapon.definitions)?,
    }))
}

/// The hit of the fragment of `action` for `tags`, with its damage row, its fragment's length
/// and, for a melee attack, its shapes cast on the weapon `body`.
fn attack_of(
    sources: &AnimationSources,
    rows: (&BundleRows, SpellOf<'_>),
    weapon: &WeaponStance,
    body: Result<&Option<WeaponBody<'_>>, &String>,
    tags: &[&str],
    action: &str,
) -> Result<BasicAttack, String> {
    let fragment_name = sources
        .fragment_of(action)
        .ok_or_else(|| format!("action {action}: no fragment in the action lists"))?;
    fragment_attack(sources, rows, weapon, body, tags, action, fragment_name)
}

/// Damage clip `clip` of a fragment whose animation layers play `length_s`, with an end: its
/// own, else (the last clip of its layer, on while its fragment plays) the end of the animation
/// layers, or its own start when it starts after them, in the loop of a fragment that loops: it
/// strikes once, as it starts, and its action's end cuts it (`SimWorld::cut_ability_strike`).
/// Observed (build 25810808): the fire staff's `Ability_Fire_Staff_FlameThrower` strikes in 49
/// clips (`playermaleanims_2h_rangedattach.adb`) every 0.5 s from 0.667 s, the last at 24.833 s
/// with no end, while its animation loops from 0.633 s; the ice gauntlet's
/// `Ability_IceMagic_WindChill_Aim` (`player_magicgauntlet_ice.adb`), which loops from 0 s,
/// strikes in eleven steps from 0.067 to 2.0 s, the last with no end, and moves on to its outro
/// at 2.0 s. Retail struck in each step (section "Hits of one attack" of the findings
/// `2026-10-31-player-health-and-damage.md`).
fn with_damage_end(clip: &ProcClip, length_s: f64) -> ProcClip {
    ProcClip {
        end_s: Some(clip.end_s.unwrap_or(length_s.max(clip.start_s))),
        ..clip.clone()
    }
}

/// The hit of one clip of an attack's fragment, as a `True` case, else why it has none
/// ([`fragment_attack`]).
type ClipHit = Result<HitCase, String>;

/// The spell row of a spell id, with its status effects and inner spells
/// ([`crate::player_abilities::AbilityRows`]); `None` when the spell table has no such row.
pub(crate) type SpellOf<'a> = &'a dyn Fn(&str) -> Option<SpellRow>;

/// The attack of fragment `fragment_name` that action `action` plays for `tags` ([`attack_of`]).
pub(crate) fn fragment_attack(
    sources: &AnimationSources,
    (rows, spell_of): (&BundleRows, SpellOf<'_>),
    weapon: &WeaponStance,
    body: Result<&Option<WeaponBody<'_>>, &String>,
    tags: &[&str],
    action: &str,
    fragment_name: &str,
) -> Result<BasicAttack, String> {
    let player = sources.player_fragment_any_case(fragment_name, tags);
    let attach = weapon
        .attach
        .as_ref()
        .and_then(|path| sources.attach.get(path))
        .and_then(|adb| {
            let name = adb
                .fragments
                .iter()
                .find(|entry| entry.name.eq_ignore_ascii_case(fragment_name))?
                .name
                .clone();
            adb.best(&name, tags)
        });
    // The weapon's attach database first, then the player one.
    let fragments: Vec<(&Fragment, ClipContext)> = [
        attach.map(|fragment| (fragment, ClipContext::Weapon)),
        player.map(|fragment| (fragment, ClipContext::Character)),
    ]
    .into_iter()
    .flatten()
    .collect();
    // The clips of `kind` that may play, each with its run-time condition (`None`: always;
    // [`AnimationSources::clip_play`]), of each fragment that has one, with its context. A
    // clip that strikes allies only (`AffectAlliesOnly`: the flail blast's ally heal row) never
    // hits a foe: the spell of the action reaches the allies.
    let clips_of = |kind: &'static str| {
        fragments
            .iter()
            .map(|(fragment, context)| {
                let clips = fragment
                    .clips_of(kind)
                    .filter(|clip| clip.param(ALLIES_ONLY) != Some(TRUE_TEXT))
                    .filter_map(|clip| match sources.clip_play(clip, tags) {
                        ClipPlay::Always => Some((clip, None)),
                        ClipPlay::When(condition) => Some((clip, Some(condition))),
                        ClipPlay::Never => None,
                    })
                    .collect::<Vec<_>>();
                (clips, *context)
            })
            .filter(|(clips, _)| !clips.is_empty())
            .collect::<Vec<_>>()
    };
    let clips_in = |kind: &'static str| {
        clips_of(kind)
            .into_iter()
            .next()
            .unwrap_or((Vec::new(), ClipContext::Character))
    };
    let length_s = player
        .map(|fragment| {
            sources
                .bodies
                .fragment_length_s(fragment)
                .ok_or_else(|| format!("{fragment_name}: an animation clip file is missing"))
        })
        .transpose()?
        .unwrap_or_default();
    let length_ms = ms(length_s);
    // When a marker clip (`CAGE-Named`) of the fragment starts.
    let marker_start = |marker: &str| {
        fragments.iter().find_map(|(fragment, _)| {
            fragment
                .clips_of(NAMED_CLIP)
                .find(|clip| clip.param(NAMED_CLIP_NAME) == Some(marker))
                .map(|clip| clip.start_s)
        })
    };
    let can_transition_ms = marker_start(CAN_TRANSITION_MARKER).map(ms);
    // A fragment that ends in a loop moves its player until its last transition clip moves it
    // on (Observed: `Ability_Fire_Staff_Speed_Loop`, whose `CAGE-TransitionInstant` at 0.867 s
    // goes on to `Ability_Fire_Staff_Speed_Stop`; the fragment's own length is 0, the start of
    // its loop).
    let motion_length_ms = player
        .filter(|fragment| ends_in_loop(fragment))
        .into_iter()
        .flat_map(|fragment| fragment.clips_of(TRANSITION_CLIP))
        .map(|clip| ms(clip.start_s))
        .fold(length_ms, u64::max);
    // A loop that moves its player lasts as long as its motion
    // (`BasicAttack::next_attack_from_ms`). One that does not keeps the fragment's own length
    // (Observed: Flame Thrower's loop holds the strafe, `ForceStrafeNav`).
    let travel_m = match (
        sources
            .action(action)
            .and_then(|action| action.driven_motion.as_ref()),
        player.and_then(Fragment::main_animation),
    ) {
        (Some(driven), Some(body_clip)) => driven_travel_m(
            sources,
            driven,
            body_clip,
            &fragments,
            tags,
            motion_length_ms,
        )
        .map_err(|why| format!("{fragment_name}: {why}"))?,
        _ => 0.0,
    };
    let attack_length_ms = if travel_m >= STILL_ROOT_M {
        motion_length_ms
    } else {
        length_ms
    };
    let attack = |damage_row: &str, hit, ranged_attack| BasicAttack {
        action: action.to_owned(),
        fragment: fragment_name.to_owned(),
        damage_row: damage_row.to_owned(),
        hit,
        length_ms: attack_length_ms,
        can_transition_ms,
        hit_cases: Vec::new(),
        ranged_attack,
        spell: None,
    };
    // A damage clip whose condition reads the character's state at run time stays (Observed:
    // `Ability_Flail_Slam`'s `Slam_Upgrade_Standard_Damage` tests `IfAbilityActive` and the kite
    // shield; read with tags alone it never held, and the slam struck nothing).
    // The weapon's and the player's database both play, so the damage clips of both count: the
    // flail's trip and the sword's charged second swing have one in each.
    let melee: Vec<(ProcClip, ClipContext)> = clips_of(DAMAGE_CLIP)
        .into_iter()
        .flat_map(|(clips, context)| clips.into_iter().map(move |(clip, _)| (clip, context)))
        .map(|(clip, context)| (with_damage_end(clip, length_s), context))
        .collect();
    if let Some((first, _)) = melee.first() {
        let damage_row = first
            .param(DAMAGE_ROW)
            .ok_or_else(|| format!("{fragment_name}: damage clip without a row"))?;
        let body_clip = player
            .and_then(Fragment::main_animation)
            .ok_or_else(|| format!("{fragment_name}: no animation for the shapes"))?;
        let weapon_clip = attach.and_then(Fragment::main_animation);
        let mut shapes = Vec::new();
        for (clip, context) in &melee {
            let body = match (context, body) {
                (ClipContext::Weapon, Err(why)) => return Err(format!("{fragment_name}: {why}")),
                (_, Ok(body)) => body.as_ref(),
                (ClipContext::Character, Err(_)) => None,
            };
            let shape = melee_shape(
                &sources.bodies,
                body,
                body_clip,
                weapon_clip,
                clip,
                *context,
            )
            .map_err(|why| format!("{fragment_name}: {why}"))?;
            let own_row = clip.param(DAMAGE_ROW).filter(|row| *row != damage_row);
            shapes.extend(shape.map(|shape| MeleeShape {
                damage_row: own_row.map(str::to_owned),
                ..shape
            }));
        }
        return Ok(attack(damage_row, AttackHit::Melee { shapes }, None));
    }
    let ranged_hit = |fire_ms: u64, shot: RangedShot, prefab: Option<&String>| {
        if shot.hit_scan {
            return Ok(AttackHit::HitScan {
                fire_ms,
                range_m: shot.range_m,
            });
        }
        let prefab = prefab.ok_or_else(|| format!("{fragment_name}: no projectile prefab"))?;
        let flight = sources
            .flights
            .get(&prefab.to_lowercase())
            .copied()
            .ok_or_else(|| format!("{fragment_name}: no flight in {prefab}"))?;
        Ok::<AttackHit, String>(AttackHit::Projectile {
            fire_ms,
            range_m: shot.range_m,
            radius_m: shot.radius_m,
            drop_after_m: shot.drop_after_m,
            flight: Flight {
                launch: shot.launch,
                ..flight
            },
            falloff: shot.falloff,
        })
    };
    let ranged_attack = |profile: &String, name: &str| {
        sources
            .ranged
            .get(&(profile.clone(), name.to_owned()))
            .copied()
            .ok_or_else(|| format!("{fragment_name}: no ranged attack {profile}/{name}"))
    };
    // The attack of the ranged or cast `clips` that may play (`clips_in`), each hit and shot as
    // `hit_of` says: the first clip's hit, and each clip that says another hit a case in file
    // order, a clip without a condition a `True` one ([`BasicAttack::hit_cases`]). Observed
    // (build 25810808): the Azoth Shrapnel Blast fires `BlunderbussASB_Spreadshot` on `NoMods`
    // and its other two shots on upgrade tests, which read with tags alone did not hold; Rapid
    // Shot fires three clips with no condition, the third on its own row
    // `Bow_RapidAttack_KnockBack`, which the script's third shot names.
    let clips_attack = |clips: Vec<(&ProcClip, Option<Condition>)>,
                        hit_of: &dyn Fn(&ProcClip) -> ClipHit| {
        let cased = clips.iter().any(|(_, condition)| condition.is_some());
        let mut cases = clips
            .into_iter()
            .map(|(clip, condition)| {
                Ok(HitCase {
                    condition: condition.unwrap_or(Condition::True),
                    ..hit_of(clip)?
                })
            })
            .collect::<Result<Vec<HitCase>, String>>()?;
        // two clips that say the same shot (`Ability_Dagger_Throw_4`) are one case
        cases.dedup();
        let first = cases
            .first()
            .ok_or_else(|| format!("{fragment_name}: no clip to hit by"))?;
        let mut clip_attack = attack(&first.damage_row, first.hit.clone(), first.ranged_attack);
        clip_attack.spell.clone_from(&first.spell);
        if cased || cases.len() > 1 {
            clip_attack.hit_cases = cases;
        }
        Ok::<BasicAttack, String>(clip_attack)
    };
    let ranged_clip_hit = |clip: &ProcClip| -> ClipHit {
        let profile = weapon.profile.as_ref().ok_or_else(|| {
            format!("{fragment_name}: ranged attack of a weapon without a profile")
        })?;
        let name = clip.param(RANGED_ATTACK_NAME).unwrap_or_default();
        let ranged = ranged_attack(profile, name)?;
        let damage_row = clip
            .param(DAMAGE_ROW)
            .ok_or_else(|| format!("{fragment_name}: ranged clip without a row"))?;
        let hit = ranged_hit(ms(clip.start_s), ranged, weapon.ammo_prefab.as_ref())?;
        Ok(HitCase {
            condition: Condition::True,
            damage_row: damage_row.to_owned(),
            hit,
            ranged_attack: Some(ranged.index),
            shot_name: name.to_owned(),
            spell: None,
        })
    };
    let (ranged_clips, _) = clips_in(RANGED_CLIP);
    if !ranged_clips.is_empty() {
        return clips_attack(ranged_clips, &ranged_clip_hit);
    }
    let spell_hit = |start_s: f64, spell: &str| -> ClipHit {
        let (damage_row, profile, name, prefab) = rows
            .spells
            .get(spell)
            .ok_or_else(|| format!("{fragment_name}: no projectile spell {spell}"))?;
        let shot = ranged_attack(profile, name)?;
        let hit = ranged_hit(ms(start_s), shot, Some(prefab))?;
        Ok(HitCase {
            condition: Condition::True,
            damage_row: damage_row.clone(),
            hit,
            ranged_attack: Some(shot.index),
            shot_name: String::new(),
            spell: spell_of(spell).map(Box::new),
        })
    };
    // Cast clips, else a spell the action casts while a marker clip is on.
    let (cast_clips, _) = clips_in(CAST_CLIP);
    if !cast_clips.is_empty() {
        return clips_attack(cast_clips, &|clip: &ProcClip| {
            spell_hit(clip.start_s, clip.param(SPELL_NAME).unwrap_or_default())
        });
    }
    let marker_cast = sources.action(action).and_then(|played| {
        played.casts.iter().find_map(|cast| {
            cast.condition.markers().into_iter().find_map(|marker| {
                let start_s = marker_start(marker)?;
                cast.condition
                    .holds(tags, &[marker])
                    .then_some((start_s, cast.spell.as_str()))
            })
        })
    });
    if let Some((start_s, spell)) = marker_cast {
        let cast = spell_hit(start_s, spell)?;
        return Ok(BasicAttack {
            spell: cast.spell,
            ..attack(&cast.damage_row, cast.hit, cast.ranged_attack)
        });
    }
    if fragments.is_empty() {
        return Err(format!("{fragment_name}: no entry for the stance"));
    }
    Err(format!("{fragment_name}: no damage, ranged or cast clip"))
}

/// How far an attack of the action motion `driven` moves its player for `tags`, m: the root path
/// of `body_clip` over the fragment's `length_ms`, each step times the multiplier of the row that
/// the markers of `fragments` on at the step's start pick (1 where no row sets one).
///
/// # Errors
///
/// Returns why when the body's clip file is missing or has no frame time.
fn driven_travel_m(
    sources: &AnimationSources,
    driven: &DrivenMotion,
    body_clip: &AnimClip,
    fragments: &[(&Fragment, ClipContext)],
    tags: &[&str],
    length_ms: u64,
) -> Result<f32, String> {
    let condition = |name: &str| sources.actions.iter().find_map(|list| list.condition(name));
    let multiplier_at = |time_s: f64| {
        let markers: Vec<&str> = fragments
            .iter()
            .flat_map(|(fragment, _)| fragment.clips_of(NAMED_CLIP))
            .filter(|clip| clip.start_s <= time_s && clip.end_s.is_none_or(|end| time_s < end))
            .filter_map(|clip| clip.param(NAMED_CLIP_NAME))
            .collect();
        driven
            .row(condition, tags, &markers)
            .multiplier
            .unwrap_or(DEFAULT_MOTION_MULTIPLIER)
    };
    // A fragment is a few seconds long.
    #[allow(clippy::cast_precision_loss)]
    let length_s = length_ms as f64 / MS_PER_SECOND;
    let (step_s, path) = root_path(&sources.bodies, body_clip, length_s)?;
    let mut offset = [0.0_f32; 2];
    let mut last = [0.0_f32; 2];
    for (time_s, root) in path {
        let multiplier = multiplier_at(time_s - step_s);
        offset = [
            offset[0] + (root[0] - last[0]) * multiplier,
            offset[1] + (root[1] - last[1]) * multiplier,
        ];
        last = root;
    }
    Ok(offset[0].hypot(offset[1]))
}

/// The motion of the root path `(step_s, path)` ([`root_path`]) with no multiplier and no kept
/// velocity: its offsets, one per step; `None` for a path that never moves [`STILL_ROOT_M`] from
/// its start.
pub(crate) fn root_motion((step_s, path): (f64, RootPath)) -> Option<AttackMotion> {
    let moves = path
        .iter()
        .any(|(_, offset)| offset[0].hypot(offset[1]) >= STILL_ROOT_M);
    // A frame time is a few tens of milliseconds.
    #[allow(clippy::cast_possible_truncation)]
    let step_ms = (step_s * MS_PER_SECOND) as f32;
    moves.then(|| AttackMotion {
        step_ms,
        offsets: path.into_iter().map(|(_, offset)| offset).collect(),
        inherit_velocity: false,
        inherit_max_mps: None,
        decel_mps2: [0.0; 2],
    })
}

/// The rows of the player reaction table, each with the entry of its fragment for a character
/// with `tags` ([`HitReaction`]); an entry that cannot be built goes to `skipped` and leaves its
/// row without one.
fn reactions_of(
    sources: &AnimationSources,
    tags: &[&str],
    label: &str,
    skipped: &mut Vec<(String, String)>,
) -> Vec<HitReaction> {
    sources
        .reactions
        .iter()
        .map(|row| {
            let entry = sources
                .player_fragment_any_case(&row.fragment, tags)
                .map(|fragment| reaction_entry(sources, fragment))
                .transpose()
                .unwrap_or_else(|why| {
                    skipped.push((label.to_owned(), format!("{}: {why}", row.fragment)));
                    None
                });
            HitReaction {
                power_level: row.power_level,
                fragment: row.fragment.clone(),
                condition: row.condition.clone(),
                entry,
            }
        })
        .collect()
}

/// A reaction fragment's entry ([`ReactionEntry`]): its length and its `CanTransition` marker.
///
/// # Errors
///
/// Returns why when an animation file is missing.
fn reaction_entry(
    sources: &AnimationSources,
    fragment: &Fragment,
) -> Result<ReactionEntry, String> {
    let fragment_s = sources
        .bodies
        .fragment_length_s(fragment)
        .ok_or("an animation clip file is missing")?;
    Ok(ReactionEntry {
        length_ms: ms(fragment_s),
        can_transition_ms: fragment
            .clips_of(NAMED_CLIP)
            .find(|clip| clip.param(NAMED_CLIP_NAME) == Some(CAN_TRANSITION_MARKER))
            .map(|clip| ms(clip.start_s)),
    })
}

/// The fragments that the instant transitions of `fragment` change to.
fn new_fragments(fragment: &Fragment) -> impl Iterator<Item = &str> {
    fragment
        .clips_of(TRANSITION_INSTANT)
        .filter_map(|clip| clip.param(NEW_FRAGMENT))
        .filter(|name| !name.is_empty())
}

/// The aimed shot and the drawn charge's shot of the stance of `tags` ([`Stance::aimed`],
/// [`Stance::aimed_charged`]): the entry of an aim action's fragment for the stance while it
/// aims (not the default entry), and its instant transitions to a fragment with an attack; a
/// transition to a fragment without one is a charge, whose own transitions give the charged
/// shot. A shot fragment with a ranged or cast clip that cannot be built goes to `skipped`.
fn aimed_of(
    sources: &AnimationSources,
    rows: (&BundleRows, SpellOf<'_>),
    weapon: &WeaponStance,
    body: Result<&Option<WeaponBody<'_>>, &String>,
    tags: &[&str],
    skipped: &mut Vec<(String, String)>,
) -> (Option<BasicAttack>, Option<BasicAttack>) {
    let aiming: Vec<&str> = tags.iter().copied().chain([AIM_TAG]).collect();
    for action in AIM_ACTIONS {
        let Some(aim) = charge_fragment(sources, &aiming, action) else {
            continue;
        };
        let mut shot_of = |fragment: &str| {
            let shoots = sources
                .player_fragment_any_case(fragment, &aiming)
                .is_some_and(|entry| {
                    entry.clips_of(RANGED_CLIP).next().is_some()
                        || entry.clips_of(CAST_CLIP).next().is_some()
                });
            if !shoots {
                return None;
            }
            fragment_attack(sources, rows, weapon, body, &aiming, action, fragment)
                .map_err(|why| skipped.push((tags.join(","), why)))
                .ok()
        };
        let mut shot = None;
        let mut charges = Vec::new();
        for next in new_fragments(aim) {
            match shot_of(next) {
                Some(attack) => {
                    shot = shot.or(Some(attack));
                }
                None => charges.push(next),
            }
        }
        let charged = charges.into_iter().find_map(|charge| {
            let entry = sources.player_fragment_any_case(charge, &aiming)?;
            new_fragments(entry).find_map(&mut shot_of)
        });
        if shot.is_some() || charged.is_some() {
            return (shot, charged);
        }
    }
    (None, None)
}

/// One transition of a charge fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Transition<'a> {
    /// When its clip starts, ms after the press.
    start_ms: u64,
    /// Its named condition (empty for none).
    condition: &'a str,
    /// The action it starts.
    action: &'a str,
}

/// The charge fragment entry of action `action` for `tags` (not the default entry).
fn charge_fragment<'a>(
    sources: &'a AnimationSources,
    tags: &[&str],
    action: &str,
) -> Option<&'a Fragment> {
    let fragment = sources.fragment_of(action)?;
    sources
        .player_fragment_any_case(fragment, tags)
        .filter(|entry| !entry.tags.is_empty())
}

/// The instant transitions of `fragment`, by start.
fn transitions_of(fragment: &Fragment) -> Vec<Transition<'_>> {
    let mut transitions: Vec<Transition<'_>> = fragment
        .clips_of(TRANSITION_INSTANT)
        .map(|clip| Transition {
            start_ms: ms(clip.start_s),
            condition: clip.param(CONDITION).unwrap_or_default(),
            action: clip.param(NEW_ACTION).unwrap_or_default(),
        })
        .filter(|transition| !transition.action.is_empty())
        .collect();
    transitions.sort_by_key(|transition| transition.start_ms);
    transitions
}

/// Whether `action` is a charge action for `tags`: its fragment holds a release transition.
fn is_charge(sources: &AnimationSources, tags: &[&str], action: &str) -> bool {
    charge_fragment(sources, tags, action).is_some_and(|fragment| {
        transitions_of(fragment)
            .iter()
            .any(|transition| RELEASE_CONDITIONS.contains(&transition.condition))
    })
}

/// The light, heavy and charged transitions of a charge fragment's `transitions`: the first one
/// taken when the key is let go is the light attack, a later one with another action the heavy
/// attack, the first one taken while the key is held with another action the charged attack.
fn schedule_of<'t, 'a>(transitions: &'t [Transition<'a>]) -> [Option<&'t Transition<'a>>; 3] {
    let releases: Vec<&Transition> = transitions
        .iter()
        .filter(|transition| RELEASE_CONDITIONS.contains(&transition.condition))
        .collect();
    let light = releases.first().copied();
    let light_action = light.map(|transition| transition.action);
    let heavy = releases
        .iter()
        .find(|transition| Some(transition.action) != light_action)
        .copied();
    // A transition taken at the press holds nothing: a held one starts later.
    let charged = transitions.iter().find(|transition| {
        transition.start_ms > 0
            && HELD_CONDITIONS.contains(&transition.condition)
            && Some(transition.action) != light_action
    });
    [light, heavy, charged]
}

/// Adds to `chain` the charge actions that the instant and buffered transitions of the fragment of
/// `attack` for `tags` lead to and that it does not hold yet.
fn extend_chain(
    sources: &AnimationSources,
    tags: &[&str],
    attack: &BasicAttack,
    chain: &mut Vec<String>,
) {
    let Some(fragment) = sources.player_fragment_any_case(&attack.fragment, tags) else {
        return;
    };
    let actions = fragment
        .clips
        .iter()
        .filter(|clip| clip.kind == TRANSITION_INSTANT || clip.kind == TRANSITION_BUFFERED)
        .filter_map(|clip| clip.param(NEW_ACTION));
    for action in actions {
        if is_charge(sources, tags, action) && !chain.iter().any(|known| known == action) {
            chain.push(action.to_owned());
        }
    }
}

/// The stance of the weapons whose `MannequinTag` cell is `cell`, with the Mannequin tag `extra`
/// as well when given; the attacks it cannot build go to `skipped`.
fn stance_of(
    sources: &AnimationSources,
    rows: (&BundleRows, SpellOf<'_>),
    cell: &str,
    extra: Option<&str>,
    weapon: &WeaponStance,
    skipped: &mut Vec<(String, String)>,
) -> Stance {
    let label = extra.map_or_else(|| cell.to_owned(), |tag| format!("{cell},{tag}"));
    let owned = stance_tags(&label);
    let tags: Vec<&str> = owned.iter().map(String::as_str).collect();
    let body = weapon_body(&sources.bodies, weapon);
    let mut chain: Vec<String> = CHARGE_ACTIONS
        .iter()
        .find(|action| charge_fragment(sources, &tags, action).is_some())
        .map(|action| (*action).to_owned())
        .into_iter()
        .collect();
    let mut steps: Vec<ChargeStep> = Vec::new();
    while let Some(charge_action) = chain.get(steps.len()).cloned() {
        let transitions = charge_fragment(sources, &tags, &charge_action)
            .map(transitions_of)
            .unwrap_or_default();
        let [light, heavy, charged] = schedule_of(&transitions);
        let mut build = |transition: Option<&Transition>| {
            let action = transition?.action;
            match attack_of(sources, rows, weapon, body.as_ref(), &tags, action) {
                Ok(attack) => {
                    extend_chain(sources, &tags, &attack, &mut chain);
                    Some(attack)
                }
                Err(why) => {
                    skipped.push((label.clone(), why));
                    None
                }
            }
        };
        steps.push(ChargeStep {
            action: charge_action,
            light: build(light),
            heavy: build(heavy),
            charged: build(charged),
        });
    }
    let (aimed, aimed_charged) = aimed_of(sources, rows, weapon, body.as_ref(), &tags, skipped);
    let reactions = reactions_of(sources, &tags, &label, skipped);
    let mut steps = steps.into_iter();
    let first = steps.next();
    Stance {
        tags: label,
        light: first.as_ref().and_then(|step| step.light.clone()),
        heavy: first.as_ref().and_then(|step| step.heavy.clone()),
        charged: first.and_then(|step| step.charged),
        combo: steps.collect(),
        variants: Vec::new(),
        aimed,
        aimed_charged,
        reactions,
    }
}

/// The status effects that set a Mannequin tag on a character of `tags`, with the tag: actions
/// of the action lists with a `SetMannequinTag` activity active on a status effect whose other
/// tests hold for the character.
fn tag_setters(sources: &AnimationSources, tags: &[&str]) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = sources
        .actions
        .iter()
        .flat_map(|list| &list.actions)
        .filter_map(|action| {
            let (effect, rest) = action.on_status_effect.as_ref()?;
            rest.holds(tags, &[]).then_some((effect, &action.sets_tags))
        })
        .flat_map(|(effect, set)| {
            set.iter()
                .filter(|tag| !tags.iter().any(|own| own.eq_ignore_ascii_case(tag)))
                .map(move |tag| (effect.clone(), tag.clone()))
        })
        .collect();
    found.sort();
    found.dedup();
    found
}

/// The stance of `cell` with its variants.
fn stance_with_variants(
    sources: &AnimationSources,
    rows: (&BundleRows, SpellOf<'_>),
    cell: &str,
    weapon: &WeaponStance,
    skipped: &mut Vec<(String, String)>,
) -> Stance {
    let mut stance = stance_of(sources, rows, cell, None, weapon, skipped);
    let owned = stance_tags(cell);
    let tags: Vec<&str> = owned.iter().map(String::as_str).collect();
    for (status_effect, tag) in tag_setters(sources, &tags) {
        let variant = stance_of(sources, rows, cell, Some(&tag), weapon, skipped);
        let same = Stance {
            tags: stance.tags.clone(),
            ..variant.clone()
        } == stance;
        if !same {
            stance.variants.push(StanceVariant {
                status_effect,
                tag,
                stance: variant,
            });
        }
    }
    stance
}

/// The stances of every player weapon `MannequinTag` cell of `rows`, and of no weapon.
pub fn build_stances(
    sources: &AnimationSources,
    rows: &BundleRows,
    tables: &Tables,
) -> (Vec<Stance>, PlayerAttacksReport) {
    let mut report = PlayerAttacksReport::default();
    let data = AbilityRows::of(tables);
    let spell_notes = RefCell::new(Vec::new());
    let spell_of = data.spell_of(sources, &spell_notes);
    let no_weapon = (String::new(), WeaponStance::default());
    let stances: Vec<Stance> = std::iter::once((&no_weapon.0, &no_weapon.1))
        .chain(rows.weapons.iter().filter(|(cell, _)| !cell.is_empty()))
        .map(|(cell, weapon)| {
            stance_with_variants(
                sources,
                (rows, &spell_of),
                cell,
                weapon,
                &mut report.skipped,
            )
        })
        .collect();
    report.skipped.extend(spell_notes.take());
    report.stances = stances.len();
    report.skipped.sort();
    report.skipped.dedup();
    (stances, report)
}

/// The root element of the object stream `bytes` (AZCS-compressed or not); `None` when it is
/// not one.
pub(crate) fn stream_root(bytes: &[u8]) -> Option<Element> {
    let decoded;
    let bytes = if is_azcs(bytes) {
        decoded = decode_azcs(bytes).ok()?;
        &decoded
    } else {
        bytes
    };
    parse_object_stream(bytes).ok()
}

/// The animation names of the clips of `databases`.
fn clip_names<'a>(databases: impl Iterator<Item = &'a AnimDatabase>) -> BTreeSet<String> {
    databases
        .flat_map(|adb| &adb.fragments)
        .flat_map(|fragment| fragment.anim_layers.iter().flatten())
        .map(|clip| clip.name.to_lowercase())
        .collect()
}

/// The animation name of the file at `path` (lower case) with suffix `suffix` (a clip's or a
/// blend space's) under the clip folders `folders` ([`clip_folders`]).
fn animation_name<'a>(path: &'a str, folders: &[String], suffix: &str) -> Option<&'a str> {
    folders
        .iter()
        .any(|folder| path.starts_with(folder.as_str()))
        .then(|| path.strip_suffix(suffix))
        .flatten()
        .and_then(|stem| stem.rsplit('/').next())
}

/// Keeps the clip file `bytes` of animation `name` in `bodies` (two files of one name: the name
/// is not known for sure).
fn keep_clip(bodies: &mut Bodies, name: &str, bytes: &[u8]) {
    bodies
        .clips
        .entry(name.to_owned())
        .and_modify(|known| *known = None)
        .or_insert_with(|| Caf::parse(bytes).ok());
}

/// Reads into `bodies` the clips and blend spaces under the clip folders `folders`
/// ([`clip_folders`]) whose lower-case animation name `wanted` takes, and the clips of the
/// blend spaces' examples.
///
/// # Errors
///
/// Returns [`SourceError`] when the paks cannot be read.
pub(crate) fn read_clips(
    source: &GameSource,
    bodies: &mut Bodies,
    folders: &[String],
    wanted: impl Fn(&str) -> bool,
) -> Result<(), SourceError> {
    source.for_each_entry(
        |path| {
            [CLIP_SUFFIX, BLEND_SPACE_SUFFIX]
                .into_iter()
                .any(|suffix| animation_name(path, folders, suffix).is_some_and(&wanted))
        },
        |path, bytes| {
            if let Some(name) = animation_name(path, folders, CLIP_SUFFIX) {
                keep_clip(bodies, name, &bytes);
            } else if let Some(name) = animation_name(path, folders, BLEND_SPACE_SUFFIX) {
                // Two files of one name: the name is not known for sure.
                let space = std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(|text| BlendSpace::parse(text).ok());
                bodies
                    .blend_spaces
                    .entry(name.to_owned())
                    .and_modify(|known| *known = None)
                    .or_insert(space);
            }
            Ok::<(), SourceError>(())
        },
    )?;
    let examples: BTreeSet<String> = bodies
        .blend_spaces
        .values()
        .flatten()
        .flat_map(|space| &space.examples)
        .map(|name| name.to_lowercase())
        .filter(|name| !bodies.clips.contains_key(name))
        .collect();
    source.for_each_entry(
        |path| {
            animation_name(path, folders, CLIP_SUFFIX).is_some_and(|name| examples.contains(name))
        },
        |path, bytes| {
            if let Some(name) = animation_name(path, folders, CLIP_SUFFIX) {
                keep_clip(bodies, name, &bytes);
            }
            Ok::<(), SourceError>(())
        },
    )?;
    Ok(())
}

/// Reads the slices that `spawns` name from `source`, then the slices those spawn, until none is
/// new: each slice's pak path to its own damage volumes and spawns ([`slice_blasts`],
/// [`slice_spawns`]).
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read.
fn read_spawned_slices<'a>(
    source: &GameSource,
    spawns: impl IntoIterator<Item = &'a SliceSpawn>,
) -> Result<SpawnedSlices, ToolError> {
    let mut spawned: SpawnedSlices = HashMap::new();
    let mut wanted: BTreeSet<String> = spawns
        .into_iter()
        .map(|spawn| spawn.slice.clone())
        .collect();
    while !wanted.is_empty() {
        source.for_each_entry(
            |path| wanted.contains(path),
            |path, bytes| {
                if let Some(root) = stream_root(&bytes) {
                    spawned.insert(path.to_owned(), (slice_blasts(&root), slice_spawns(&root)));
                }
                Ok::<(), ToolError>(())
            },
        )?;
        let read = std::mem::take(&mut wanted);
        wanted = spawned
            .values()
            .flat_map(|(_, inner)| inner)
            .map(|spawn| spawn.slice.clone())
            .filter(|slice| !spawned.contains_key(slice) && !read.contains(slice))
            .collect();
    }
    Ok(spawned)
}

/// Reads the animation sources of `rows` from `source`: a first walk for the databases, action
/// lists, ranged attacks, projectile slices, character definitions, equip types and the
/// player's animation lists, walks for the slices the spell slices spawn
/// ([`read_spawned_slices`]: their damage volumes join the spawning slice's,
/// [`with_spawned_blasts`]), one for the skeletons, and those for the clips and blend spaces the
/// databases name ([`read_clips`]); then the databases' chained clips are timed with the
/// animation lengths ([`AnimDatabase::time_chained_clips`], [`Bodies::animation_length_s`]).
///
/// # Errors
///
/// Returns [`ToolError`] when the paks cannot be read.
pub fn read_sources(source: &GameSource, rows: &BundleRows) -> Result<AnimationSources, ToolError> {
    let attach_paths = rows.attach_paths();
    let definitions = rows.definitions();
    let prefab_slices: HashMap<String, String> = rows
        .prefabs()
        .into_iter()
        .map(|prefab| (slice_path(&prefab), prefab.to_lowercase()))
        .collect();
    let spell_slices: HashMap<String, String> = rows
        .spell_prefabs
        .iter()
        .map(|prefab| (slice_path(prefab), prefab.to_lowercase()))
        .collect();
    let mut sources = AnimationSources {
        player: Vec::new(),
        attach: HashMap::new(),
        actions: Vec::new(),
        action_paths: Vec::new(),
        grid: Vec::new(),
        controller: ControllerDef::default(),
        reactions: Vec::new(),
        ranged: HashMap::new(),
        flights: HashMap::new(),
        slice_lastings: HashMap::new(),
        slice_blasts: HashMap::new(),
        slice_pulses: HashMap::new(),
        volume_faults: Vec::new(),
        structure_slices: BTreeSet::new(),
        thrown: ThrownSources::default(),
        input_files: HashMap::new(),
        bodies: Bodies::default(),
    };
    let mut animation_lists: HashMap<String, AnimationList> = HashMap::new();
    let mut prefab_spawns: HashMap<String, Vec<SliceSpawn>> = HashMap::new();
    let mut volume_filters: HashMap<String, Vec<String>> = HashMap::new();
    let mut pulse_slices: HashMap<String, Element> = HashMap::new();
    let mut filters = CollisionFilters::default();
    source.for_each_entry(
        |path| {
            (path.starts_with(PLAYER_ADB_PREFIX) && path.ends_with(ADB_SUFFIX))
                || attach_paths.contains(path)
                || (path.starts_with(PLAYER_ACTIONS_PREFIX) && path.ends_with(ACTION_LIST_SUFFIX))
                || path == PLAYER_GRID
                || path == PLAYER_CONTROLLER
                || (path.starts_with(INPUT_PROFILE_FOLDER) && path.ends_with(INPUT_PROFILE_SUFFIX))
                || path == RANGED_ATTACK_DATABASE
                || prefab_slices.contains_key(path)
                || spell_slices.contains_key(path)
                || path == PLAYER_DEFINITION
                || path == EQUIP_TYPES
                || path == COLLISION_FILTERS_ENTRY
                || definitions.contains(path)
                || (path.starts_with(PLAYER_ANIMATION_LIST_FOLDER)
                    && path.ends_with(ANIMATION_LIST_SUFFIX))
        },
        |path, bytes| {
            let text = || std::str::from_utf8(&bytes).ok();
            if path.ends_with(ANIMATION_LIST_SUFFIX) {
                if let Some(list) = text().and_then(|text| AnimationList::parse(text).ok()) {
                    animation_lists.insert(path.to_owned(), list);
                }
            } else if path == RANGED_ATTACK_DATABASE {
                if let Some(root) = stream_root(&bytes) {
                    sources.ranged = ranged_attacks(&root);
                    sources.thrown.attacks = thrown_attacks(&root);
                }
            } else if path == COLLISION_FILTERS_ENTRY {
                if let Some(root) = stream_root(&bytes) {
                    filters = CollisionFilters::of(&root);
                }
            } else if path == EQUIP_TYPES {
                if let Some(root) = stream_root(&bytes) {
                    sources.bodies.equip_attachments = equip_attachments(&root);
                }
            } else if prefab_slices.contains_key(path) || spell_slices.contains_key(path) {
                if let Some(root) = stream_root(&bytes) {
                    if let Some(prefab) = prefab_slices.get(path) {
                        if let Some(flight) = slice_flight(&root) {
                            sources.flights.insert(prefab.clone(), flight);
                        }
                        if let Some(split) = slice_split(&root) {
                            sources.thrown.splits.insert(prefab.clone(), split);
                        }
                        if let Some(lasting_ms) = slice_lasting_ms(&root) {
                            sources.slice_lastings.insert(prefab.clone(), lasting_ms);
                        }
                        let blasts = slice_blasts(&root);
                        if !blasts.is_empty() {
                            sources.slice_blasts.insert(prefab.clone(), blasts);
                        }
                        let spawns = slice_spawns(&root);
                        if !spawns.is_empty() {
                            prefab_spawns.insert(prefab.clone(), spawns);
                        }
                    }
                    if let Some(prefab) = spell_slices.get(path) {
                        volume_filters.insert(prefab.clone(), slice_filters(&root));
                        match acts_by_itself(&root) {
                            Ok(true) => {
                                pulse_slices.insert(prefab.clone(), root);
                            }
                            Ok(false) => {}
                            Err(why) => sources.volume_faults.push((prefab.clone(), why)),
                        }
                    }
                }
            } else if path == PLAYER_DEFINITION || definitions.contains(path) {
                if let Some(definition) =
                    text().and_then(|text| CharacterDefinition::parse(text).ok())
                {
                    if path == PLAYER_DEFINITION {
                        sources.bodies.player_definition = definition;
                    } else {
                        sources
                            .bodies
                            .weapon_definitions
                            .insert(path.to_owned(), definition);
                    }
                }
            } else if path.starts_with(INPUT_PROFILE_FOLDER) && path.ends_with(INPUT_PROFILE_SUFFIX)
            {
                if let Some(text) = text() {
                    sources.input_files.insert(path.to_owned(), text.to_owned());
                }
            } else if path == PLAYER_GRID {
                if let Some(text) = text() {
                    sources.grid = CageGrid::lists(text).unwrap_or_default();
                }
            } else if path == PLAYER_CONTROLLER {
                if let Some(controller) = text().and_then(|text| ControllerDef::parse(text).ok()) {
                    sources.controller = controller;
                }
            } else if path == PLAYER_REACTION_TABLE {
                if let Some(rows) = text().and_then(|text| reaction_table(text).ok()) {
                    sources.reactions = rows;
                }
            } else if path.ends_with(ACTION_LIST_SUFFIX) {
                if let Some(list) = text().and_then(|text| ActionList::parse(text).ok()) {
                    sources.actions.push(list);
                    sources.action_paths.push(path.to_owned());
                }
            } else if let Some(adb) = text().and_then(|text| AnimDatabase::parse(text).ok()) {
                if attach_paths.contains(path) {
                    sources.attach.insert(path.to_owned(), adb);
                } else {
                    sources.player.push(adb);
                }
            }
            Ok::<(), ToolError>(())
        },
    )?;
    sources.slice_pulses = read_slice_pulses(source, &pulse_slices, &mut sources.volume_faults)?;
    sources.volume_faults.sort();
    sources.structure_slices = volume_filters
        .into_iter()
        .filter(|(_, own)| own.iter().any(|filter| filters.meets_structures(filter)))
        .map(|(prefab, _)| prefab)
        .collect();
    let spawned = read_spawned_slices(source, prefab_spawns.values().flatten())?;
    for (prefab, spawns) in &prefab_spawns {
        let own = sources.slice_blasts.remove(prefab).unwrap_or_default();
        let blasts = with_spawned_blasts(own, spawns, &spawned);
        if !blasts.is_empty() {
            sources.slice_blasts.insert(prefab.clone(), blasts);
        }
    }
    let names = clip_names(sources.player.iter().chain(sources.attach.values()));
    let folders = clip_folders(&animation_lists, PLAYER_ANIMATION_LIST);
    let skeletons: BTreeSet<String> = std::iter::once(PLAYER_SKELETON.to_owned())
        .chain(
            sources
                .bodies
                .weapon_definitions
                .values()
                .map(|definition| normalized(&definition.model)),
        )
        .collect();
    let bodies = &mut sources.bodies;
    source.for_each_entry(
        |path| skeletons.contains(path),
        |path, bytes| {
            if let Ok(skeleton) = Skeleton::parse(&bytes) {
                if path == PLAYER_SKELETON {
                    bodies.player = skeleton.clone();
                }
                bodies.skeletons.insert(path.to_owned(), skeleton);
            }
            Ok::<(), ToolError>(())
        },
    )?;
    read_clips(source, bodies, &folders, |name| names.contains(name))?;
    let AnimationSources {
        player,
        attach,
        bodies,
        ..
    } = &mut sources;
    let length_s = |name: &str| bodies.animation_length_s(name);
    for database in player.iter_mut().chain(attach.values_mut()) {
        database.time_chained_clips(&length_s);
    }
    Ok(sources)
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::write_object_stream;

    use super::*;

    /// A player database cut: the sword's charge, light and heavy fragments (`player_sword.adb`,
    /// build 25810808), with a perk-only clip, the transitions of the light attacks to the next
    /// charge (`Attack_Primary` to `Attack_Start_Charge_C2`), the light attack's translation
    /// marker for its first half second, and a stance whose `GenericTagA` charge plays another
    /// light attack.
    const PLAYER_ADB: &str = r#"<AnimDB><FragmentList>
 <Attack_Start_Charge><Fragment Tags="1H_Melee+Sword"><ProcLayer>
  <Blend ExitTime="0"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Condition value="Attack_Heavy_NotHeld"/><NewAction value="Attack_Primary_C1"/></ProceduralParams></Procedural>
  <Blend ExitTime="0.33333334"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Condition value="Attack_Primary_Released"/><NewAction value="Attack_Heavy"/></ProceduralParams></Procedural>
  <Blend ExitTime="0.33333334"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Condition value=""/><NewAction value="Attack_Heavy_Charged"/></ProceduralParams></Procedural>
 </ProcLayer><ProcLayer>
  <Blend ExitTime="0.16666667"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Condition value="CanAttack_SpinAttack"/><NewAction value="Sword_SpinAttack"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment>
 <Fragment Tags="1H_Melee+Sword+GenericTagA"><ProcLayer>
  <Blend ExitTime="0"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Condition value="Attack_Heavy_NotHeld"/><NewAction value="Attack_Primary_C2"/></ProceduralParams></Procedural>
  <Blend ExitTime="0.5"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Condition value=""/><NewAction value="Attack_Heavy_Charged"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Attack_Start_Charge>
 <Attack_Start_Charge_C2><Fragment Tags="1H_Melee+Sword"><AnimLayer>
  <Blend ExitTime="0" StartTime="0" Duration="0.2"/><Animation name="swing"/>
 </AnimLayer><ProcLayer>
  <Blend ExitTime="0"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Condition value="Attack_Heavy_NotHeld"/><NewAction value="Attack_Primary_C2"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Attack_Start_Charge_C2>
 <Attack_Primary><Fragment Tags="1H_Melee+Sword"><AnimLayer>
  <Blend ExitTime="0" StartTime="0" Duration="0.2"/><Animation name="swing"/>
 </AnimLayer><ProcLayer>
  <Blend ExitTime="0.76666665"/><Procedural type="CAGE-Named"><ProceduralParams><Name value="CanTransition"/></ProceduralParams></Procedural>
 </ProcLayer><ProcLayer>
  <Blend ExitTime="0"/><Procedural type="CAGE-Named"><ProceduralParams><Name value="Attack_Translation"/></ProceduralParams></Procedural>
  <Blend ExitTime="0.5"/><Procedural type=""/>
 </ProcLayer><ProcLayer>
  <Blend ExitTime="0.33333334"/><Procedural type="CAGE-TransitionBuffered"><ProceduralParams><Condition value="CanAttack_Heavy"/><NewAction value="Attack_Start_Charge_C2"/></ProceduralParams></Procedural>
  <Blend ExitTime="0.2"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Condition value="CanAttack_Heavy"/><NewAction value="Attack_Start_Charge_C2"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Attack_Primary>
 <Attack_Primary_Strike2><Fragment Tags="1H_Melee+Sword"><AnimLayer>
  <Blend ExitTime="0" StartTime="0.25" Duration="0.2"/><Animation name="swing" speed="2"/>
 </AnimLayer><ProcLayer>
  <Blend ExitTime="0.1"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Condition value="CanAttack_Heavy"/><NewAction value="Attack_Start_Charge"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Attack_Primary_Strike2>
 <Attack_Heavy_Charged><Fragment Tags="1H_Melee+Sword"><ProcLayer/></Fragment></Attack_Heavy_Charged>
 <r_R2_F><Fragment Tags="1H_Melee+Sword"><AnimLayer>
  <Blend ExitTime="0" StartTime="0" Duration="0"/><Animation name="swing"/>
 </AnimLayer><ProcLayer>
  <Blend ExitTime="0.5"/><Procedural type="CAGE-Named"><ProceduralParams><Name value="CanTransition"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></r_R2_F>
</FragmentList></AnimDB>"#;

    /// The sword's attach database cut (`playermaleanims_1h_meleeattach.adb`): the light
    /// attack's capsule on the weapon, 333-433 ms, the second light attack's, and a heavy whose
    /// clip is the last of its layer (no end).
    const ATTACH_ADB: &str = r#"<AnimDB><FragmentList>
 <Attack_Primary><Fragment Tags="1H_Melee+Sword"><ProcLayer>
  <Blend ExitTime="0.33333334"/><Procedural type="CAGE-Damage"><ProceduralParams><DamageTableRow value="1H_Sword_Attack1"/><OffsetX value="0"/><OffsetY value="0"/><OffsetZ value="0.5"/><MeleeAttackShapeCastType value="MeleeAttackShapeCastTypeCapsule"/><MeleeAttackShapeRadius value="0.3"/><MeleeAttackCapsuleHalfHeight value="0.3"/><JointName value=""/><xRotationOffset value="0"/><yRotationOffset value="0"/><zRotationOffset value="0"/><Condition value=""/></ProceduralParams></Procedural>
  <Blend ExitTime="0.1"/><Procedural type=""/>
 </ProcLayer><ProcLayer>
  <Blend ExitTime="0.2"/><Procedural type="CAGE-Damage"><ProceduralParams><DamageTableRow value="Perk_Row"/><Condition value="Some_Perk"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Attack_Primary>
 <Attack_Primary_Strike2><Fragment Tags="1H_Melee+Sword"><ProcLayer>
  <Blend ExitTime="0.1"/><Procedural type="CAGE-Damage"><ProceduralParams><DamageTableRow value="1H_Sword_Attack1"/><OffsetX value="0"/><OffsetY value="0"/><OffsetZ value="0"/><MeleeAttackShapeCastType value="MeleeAttackShapeCastTypeSphere"/><MeleeAttackShapeRadius value="0.5"/><JointName value="master_root"/><xRotationOffset value="0"/><yRotationOffset value="0"/><zRotationOffset value="0"/></ProceduralParams></Procedural>
  <Blend ExitTime="0.1"/><Procedural type=""/>
 </ProcLayer></Fragment></Attack_Primary_Strike2>
 <Attack_Heavy><Fragment Tags="1H_Melee+Sword"><ProcLayer>
  <Blend ExitTime="0.2"/><Procedural type="CAGE-Damage"><ProceduralParams><DamageTableRow value="1H_Sword_Attack2"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Attack_Heavy>
</FragmentList></AnimDB>"#;

    /// Two rows of `playerreactiontableharness.actionlist`: the block, which the test databases
    /// have no entry of, and the front stagger of power level 2.
    const REACTIONS: &str = r#"<ActionList><Reactions>
 <ReactionTableData PowerLevel="*" Reaction="r_B0"><IfExternalCondition ConditionName="blocked"/></ReactionTableData>
 <ReactionTableData PowerLevel="2" Reaction="r_R2_F"><IfExternalCondition ConditionName="damaged_front"/></ReactionTableData>
</Reactions></ActionList>"#;

    const ACTIONS: &str = r#"<ActionList><Actions>
 <Action Name="Attack_Start_Charge" FragmentName="Attack_Start_Charge"/>
 <Action Name="Attack_Start_Charge_C2" FragmentName="Attack_Start_Charge_C2"><Activities><AnimationDrivenMotion>
  <Default/>
 </AnimationDrivenMotion></Activities></Action>
 <Action Name="Attack_Primary_C1" FragmentName="Attack_Primary"><Activities><AnimationDrivenMotion>
  <Default MotionMultiplier="1.00" Decel="9,9,9" InheritVelocity="false"/>
  <Conditional Name="Attack_Translation_Sword" MotionMultiplier="2.0" InheritVelocity="true" InheritVelocityMaxSpeed="6"/>
 </AnimationDrivenMotion></Activities></Action>
 <Action Name="Attack_Primary_C2" FragmentName="Attack_Primary_Strike2"/>
 <Action Name="Attack_Heavy" FragmentName="Attack_Heavy"/>
 <Action Name="Attack_Heavy_Charged" FragmentName="Attack_Heavy_Charged"/>
 <Action Name="Sword_OffenseStance">
  <ActivationCondition><And><IfHasStatusEffect StatusEffect="Sword_Stance_Offense"/><IfMannequinTag TagName="Sword"/></And></ActivationCondition>
  <Activities><SetMannequinTag><Default TagName="GenericTagA" OnEnter="Set" OnExit="Unset"/></SetMannequinTag></Activities>
 </Action>
 <Action Name="Bow_Stance">
  <ActivationCondition><And><IfHasStatusEffect StatusEffect="Bow_Stance"/><IfMannequinTag TagName="Bow"/></And></ActivationCondition>
  <Activities><SetMannequinTag><Default TagName="GenericTagB" OnEnter="Set" OnExit="Unset"/></SetMannequinTag></Activities>
 </Action>
</Actions>
<Conditions><And Name="Attack_Translation_Sword"><IfMannequinMarker MarkerName="Attack_Translation"/><IfMannequinTag TagName="Sword"/></And></Conditions>
</ActionList>"#;

    const ATTACH: &str = "animations/mannequin/adb/playermaleanims_1h_meleeattach.adb";
    const SWORD: &str = "1H_Melee,Sword";

    fn sources() -> AnimationSources {
        AnimationSources {
            player: vec![AnimDatabase::parse(PLAYER_ADB).expect("player")],
            attach: HashMap::from([(
                ATTACH.to_owned(),
                AnimDatabase::parse(ATTACH_ADB).expect("attach"),
            )]),
            actions: vec![ActionList::parse(ACTIONS).expect("actions")],
            action_paths: vec![String::new()],
            grid: Vec::new(),
            controller: ControllerDef::default(),
            reactions: reaction_table(REACTIONS).expect("reactions"),
            ranged: HashMap::new(),
            flights: HashMap::new(),
            slice_lastings: HashMap::new(),
            slice_blasts: HashMap::new(),
            slice_pulses: HashMap::new(),
            volume_faults: Vec::new(),
            structure_slices: BTreeSet::new(),
            thrown: ThrownSources::default(),
            input_files: HashMap::new(),
            bodies: crate::melee_shapes::test_support::bodies(),
        }
    }

    fn rows() -> BundleRows {
        use crate::melee_shapes::test_support::{SWORD_DEFINITION, SWORD_EQUIP_TYPE};
        BundleRows {
            weapons: BTreeMap::from([(
                SWORD.to_owned(),
                WeaponStance {
                    attach: Some(ATTACH.to_owned()),
                    profile: None,
                    ammo_prefab: None,
                    equip_types: BTreeSet::from([SWORD_EQUIP_TYPE.to_owned()]),
                    definitions: BTreeSet::from([SWORD_DEFINITION.to_owned()]),
                },
            )]),
            spells: HashMap::new(),
            weapon_classes: BTreeMap::new(),
            ranged_spell_prefabs: BTreeSet::new(),
            area_spell_prefabs: BTreeSet::new(),
            spell_prefabs: BTreeSet::new(),
        }
    }

    fn sword(stances: &[Stance]) -> &Stance {
        stances
            .iter()
            .find(|stance| stance.tags == SWORD)
            .expect("sword")
    }

    #[test]
    fn a_stance_has_the_reaction_rows_with_its_entries() {
        let (stances, _) = build_stances(&sources(), &rows(), &Tables::default());
        let sword = sword(&stances);
        let fragments: Vec<(&str, Option<u32>)> = sword
            .reactions
            .iter()
            .map(|row| (row.fragment.as_str(), row.power_level))
            .collect();
        assert_eq!(fragments, [("r_B0", None), ("r_R2_F", Some(2))]);
        assert_eq!(
            sword.reactions[0].entry, None,
            "no database has the block's entry"
        );
        let stagger = sword.reactions[1]
            .entry
            .as_ref()
            .expect("the stagger's entry");
        assert_eq!(stagger.length_ms, 1_000, "the clip's 30 frames");
        assert_eq!(stagger.can_transition_ms, Some(500));
        assert_eq!(
            stagger.stun_ms(18),
            500,
            "its marker, whatever the hit's stun"
        );
        let unarmed = stances
            .iter()
            .find(|stance| stance.tags.is_empty())
            .expect("no weapon");
        assert!(
            unarmed.reactions.iter().all(|row| row.entry.is_none()),
            "the test entry needs the sword's tags"
        );
    }

    #[test]
    fn a_stance_has_the_attacks_its_charge_leads_to() {
        let (stances, report) = build_stances(&sources(), &rows(), &Tables::default());
        assert_eq!(stances.len(), 2, "no weapon and the sword");
        let sword = sword(&stances);
        let light = sword.light.as_ref().expect("light");
        assert_eq!(light.damage_row, "1H_Sword_Attack1", "not the perk clip");
        let AttackHit::Melee { shapes } = &light.hit else {
            panic!("melee");
        };
        assert_eq!(shapes.len(), 1, "not the perk clip");
        assert_eq!(shapes[0].window_ms, [333, 433]);
        assert_eq!(light.length_ms, 1_000, "the clip's 30 frames at its speed");
        assert_eq!(
            light.can_transition_ms,
            Some(767),
            "its CanTransition marker"
        );
        assert_eq!(sword.heavy, None, "no player animation for its shapes");
        assert_eq!(sword.charged, None, "no clip at all");
        assert!(
            report
                .skipped
                .iter()
                .any(|(cell, why)| cell == SWORD && why.contains("no animation for the shapes")),
            "{report:?}"
        );
    }

    /// As the flail's trip: the weapon's database holds one damage clip of the attack and the
    /// player's a second one, on the hand.
    #[test]
    fn an_attack_hits_by_the_clips_of_the_weapon_and_of_the_player() {
        const HAND_ROW: &str = "1H_Sword_Attack1_Hand";
        const MARKER_LAYER: &str = r#"<ProcLayer>
  <Blend ExitTime="0.76666665"/>"#;
        let hand_clip = format!(
            r#"<ProcLayer>
  <Blend ExitTime="0.5"/><Procedural type="CAGE-Damage"><ProceduralParams><DamageTableRow value="{HAND_ROW}"/><OffsetX value="0"/><OffsetY value="0"/><OffsetZ value="0"/><MeleeAttackShapeCastType value="MeleeAttackShapeCastTypeSphere"/><MeleeAttackShapeRadius value="0.5"/><JointName value="right_hand_attach"/><xRotationOffset value="0"/><yRotationOffset value="0"/><zRotationOffset value="0"/></ProceduralParams></Procedural>
  <Blend ExitTime="0.1"/><Procedural type=""/>
 </ProcLayer>{MARKER_LAYER}"#
        );
        assert_eq!(PLAYER_ADB.matches(MARKER_LAYER).count(), 1);
        let both = AnimationSources {
            player: vec![
                AnimDatabase::parse(&PLAYER_ADB.replace(MARKER_LAYER, &hand_clip)).expect("player"),
            ],
            ..sources()
        };
        let (stances, report) = build_stances(&both, &rows(), &Tables::default());
        let light = sword(&stances).light.as_ref().expect("light");
        let AttackHit::Melee { shapes } = &light.hit else {
            panic!("melee: {report:?}");
        };
        assert_eq!(light.damage_row, "1H_Sword_Attack1");
        let hits: Vec<([u64; 2], Option<&str>)> = shapes
            .iter()
            .map(|shape| (shape.window_ms, shape.damage_row.as_deref()))
            .collect();
        assert_eq!(hits, [([333, 433], None), ([500, 600], Some(HAND_ROW))]);
    }

    /// The root goes 1 m forward over the clip's 30 frames; the light attack's marker doubles
    /// its first half second (`Attack_Translation_Sword`).
    #[test]
    fn a_driven_attack_travels_its_root_times_the_multiplier_of_its_markers() {
        const CLOSE: f32 = 1e-4;
        const CLIP_MS: u64 = 1_000;
        let sources = sources();
        let tags = ["1H_Melee", "Sword"];
        let driven = sources
            .action("Attack_Primary_C1")
            .and_then(|action| action.driven_motion.as_ref())
            .expect("a driven motion");
        let fragment = sources
            .player_fragment_any_case("Attack_Primary", &tags)
            .expect("the light attack");
        let travel_m = driven_travel_m(
            &sources,
            driven,
            fragment.main_animation().expect("a clip"),
            &[(fragment, ClipContext::Character)],
            &tags,
            CLIP_MS,
        )
        .expect("a path");
        assert!((travel_m - 1.5).abs() < CLOSE, "{travel_m}");
    }

    #[test]
    fn a_damage_clip_without_an_end_strikes_to_the_animation_end_or_once_in_the_loop() {
        let clip = |start_s: f64, end_s: Option<f64>| ProcClip {
            kind: DAMAGE_CLIP.to_owned(),
            start_s,
            end_s,
            ..ProcClip::default()
        };
        // Flame Thrower: the animation loops from 0.633 s; its clips run every 0.5 s.
        const LOOP_FROM_S: f64 = 0.633;
        assert_eq!(
            with_damage_end(&clip(0.667, Some(1.167)), LOOP_FROM_S).end_s,
            Some(1.167),
            "a clip's own end"
        );
        assert_eq!(
            with_damage_end(&clip(24.833, None), LOOP_FROM_S).end_s,
            Some(24.833),
            "the last clip, in the loop: once, as it starts"
        );
        assert_eq!(
            with_damage_end(&clip(0.2, None), 1.0).end_s,
            Some(1.0),
            "the last clip before the animation's end: to that end"
        );
    }

    #[test]
    fn a_light_attack_leads_to_the_next_combo_step_and_back() {
        let (stances, _) = build_stances(&sources(), &rows(), &Tables::default());
        let sword = sword(&stances);
        assert_eq!(sword.combo.len(), 1, "the second leads back to the first");
        let second = &sword.combo[0];
        assert_eq!(second.action, "Attack_Start_Charge_C2");
        let light_2 = second.light.as_ref().expect("second light");
        assert_eq!(light_2.action, "Attack_Primary_C2");
        // 1 s / 2 - 0.25 s
        assert_eq!(light_2.length_ms, 250);
        assert_eq!(light_2.can_transition_ms, None, "no CanTransition marker");
        let AttackHit::Melee { shapes } = &light_2.hit else {
            panic!("melee");
        };
        assert_eq!(shapes.len(), 1);
    }

    #[test]
    fn a_status_effect_that_sets_a_tag_gives_a_stance_variant() {
        let (stances, _) = build_stances(&sources(), &rows(), &Tables::default());
        let sword = sword(&stances);
        assert_eq!(sword.variants.len(), 1, "not the bow's stance");
        let variant = &sword.variants[0];
        assert_eq!(
            (variant.status_effect.as_str(), variant.tag.as_str()),
            ("Sword_Stance_Offense", "GenericTagA")
        );
        assert_eq!(variant.stance.tags, "1H_Melee,Sword,GenericTagA");
        let light = |stance: &Stance| stance.light.as_ref().map(|light| light.action.clone());
        assert_eq!(light(sword).as_deref(), Some("Attack_Primary_C1"));
        assert_eq!(light(&variant.stance).as_deref(), Some("Attack_Primary_C2"));
    }

    /// The aim fragments of `player_2h_ranged.adb` and `player_bow.adb` (build 25810808), cut:
    /// the musket's aim changes to its aimed shot (`MusketAttack1` at 0.033 s) or lowers the
    /// weapon; the bow's aim shoots at once (`BowAttack1`) or draws a charge whose release
    /// shoots the charged arrow (`BowAttack2`).
    const AIM_ADB: &str = r#"<AnimDB><FragmentList>
 <Firearm_Aim_UpperBody><Fragment Tags="2H_Ranged"><ProcLayer>
  <Blend ExitTime="0"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Condition value="Aim_Shoot"/><NewFragment value="Firearm_Shoot_Primary_UpperBody"/><NewAction value=""/></ProceduralParams></Procedural>
  <Blend ExitTime="0"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Condition value="Aim_Exit"/><NewFragment value="Firearm_LowerWeapon_UpperBody"/><NewAction value=""/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Firearm_Aim_UpperBody>
 <Firearm_Shoot_Primary_UpperBody><Fragment Tags="2H_Ranged+Aim"><ProcLayer>
  <Blend ExitTime="0.033333335"/><Procedural type="CAGE-RangedAttack"><ProceduralParams><RangedAttackName value="Basic"/><DamageTableRow value="MusketAttack1"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Firearm_Shoot_Primary_UpperBody>
 <Firearm_Shoot_HipFire><Fragment Tags="2H_Ranged"><ProcLayer>
  <Blend ExitTime="0.2"/><Procedural type="CAGE-RangedAttack"><ProceduralParams><RangedAttackName value="Basic"/><DamageTableRow value="MusketAttack_Hipfire"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Firearm_Shoot_HipFire>
 <Firearm_LowerWeapon_UpperBody><Fragment Tags="2H_Ranged"><ProcLayer/></Fragment></Firearm_LowerWeapon_UpperBody>
 <Bow_Aim_UpperBody><Fragment Tags="Bow"><ProcLayer>
  <Blend ExitTime="0"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Condition value="Charge_Bow"/><NewFragment value="Bow_Charge_UpperBody"/><NewAction value=""/></ProceduralParams></Procedural>
  <Blend ExitTime="0"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Condition value="Shoot_NoCharge_Bow"/><NewFragment value="Bow_Shoot_UpperBody"/><NewAction value=""/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Bow_Aim_UpperBody>
 <Bow_Charge_UpperBody><Fragment Tags="Bow"><ProcLayer>
  <Blend ExitTime="0"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Condition value="Charge_Release_Bow"/><NewFragment value="Bow_Shoot_Charged"/><NewAction value=""/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Bow_Charge_UpperBody>
 <Bow_Shoot_UpperBody><Fragment Tags="Bow"><ProcLayer>
  <Blend ExitTime="0.033333335"/><Procedural type="CAGE-RangedAttack"><ProceduralParams><RangedAttackName value="Basic"/><DamageTableRow value="BowAttack1"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Bow_Shoot_UpperBody>
 <Bow_Shoot_Charged><Fragment Tags="Bow"><ProcLayer>
  <Blend ExitTime="0"/><Procedural type="CAGE-RangedAttack"><ProceduralParams><RangedAttackName value="Basic"/><DamageTableRow value="BowAttack2"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Bow_Shoot_Charged>
</FragmentList></AnimDB>"#;

    const AIM_ACTION_LIST: &str = r#"<ActionList><Actions>
 <Action Name="Firearm_AimShoot_SubState" FragmentName="Firearm_Aim_UpperBody"/>
 <Action Name="Bow_AimChargeShoot_SubState" FragmentName="Bow_Aim_UpperBody"/>
</Actions></ActionList>"#;

    #[test]
    fn a_gun_and_a_bow_fire_the_aimed_shots_of_their_aim_fragments() {
        const MUSKET: &str = "2H_Ranged,Rifle";
        const BOW: &str = "Bow,LongBow";
        /// The hit scan of the test profiles: 200 m.
        const RANGE_M: f32 = 200.0;
        /// The test profiles' `Basic` shots: their flat indexes in the ranged attack database.
        const MUSKET_SHOT: u64 = 0;
        const BOW_SHOT: u64 = 1;
        let basic_shot = |index| RangedShot {
            index,
            range_m: RANGE_M,
            radius_m: 0.0,
            drop_after_m: 0.0,
            hit_scan: true,
            launch: None,
            falloff: None,
            bounce: None,
        };
        let weapon = |profile: &str| WeaponStance {
            attach: None,
            profile: Some(profile.to_owned()),
            ammo_prefab: None,
            equip_types: BTreeSet::new(),
            definitions: BTreeSet::new(),
        };
        let sources = AnimationSources {
            player: vec![AnimDatabase::parse(AIM_ADB).expect("player")],
            attach: HashMap::new(),
            actions: vec![ActionList::parse(AIM_ACTION_LIST).expect("actions")],
            action_paths: vec![String::new()],
            grid: Vec::new(),
            controller: ControllerDef::default(),
            reactions: Vec::new(),
            ranged: HashMap::from([
                (
                    ("Musket".to_owned(), "Basic".to_owned()),
                    basic_shot(MUSKET_SHOT),
                ),
                (("Bow".to_owned(), "Basic".to_owned()), basic_shot(BOW_SHOT)),
            ]),
            flights: HashMap::new(),
            slice_lastings: HashMap::new(),
            slice_blasts: HashMap::new(),
            slice_pulses: HashMap::new(),
            volume_faults: Vec::new(),
            structure_slices: BTreeSet::new(),
            thrown: ThrownSources::default(),
            input_files: HashMap::new(),
            bodies: crate::melee_shapes::test_support::bodies(),
        };
        let rows = BundleRows {
            weapons: BTreeMap::from([
                (MUSKET.to_owned(), weapon("Musket")),
                (BOW.to_owned(), weapon("Bow")),
            ]),
            spells: HashMap::new(),
            weapon_classes: BTreeMap::new(),
            ranged_spell_prefabs: BTreeSet::new(),
            area_spell_prefabs: BTreeSet::new(),
            spell_prefabs: BTreeSet::new(),
        };
        let (stances, _) = build_stances(&sources, &rows, &Tables::default());
        let of = |tags: &str| {
            stances
                .iter()
                .find(|stance| stance.tags == tags)
                .expect("stance")
        };
        let musket = of(MUSKET);
        let aimed = musket.aimed.as_ref().expect("the aimed shot");
        assert_eq!(aimed.damage_row, "MusketAttack1", "not the hip fire's row");
        assert_eq!(aimed.fragment, "Firearm_Shoot_Primary_UpperBody");
        assert_eq!(
            aimed.hit,
            AttackHit::HitScan {
                fire_ms: 33,
                range_m: RANGE_M
            }
        );
        assert_eq!(aimed.ranged_attack, Some(MUSKET_SHOT), "its clip's shot");
        assert_eq!(musket.aimed_charged, None, "lowering the gun is no charge");
        let bow = of(BOW);
        assert_eq!(
            bow.aimed.as_ref().map(|shot| shot.damage_row.as_str()),
            Some("BowAttack1")
        );
        assert_eq!(
            bow.aimed_charged
                .as_ref()
                .map(|shot| shot.damage_row.as_str()),
            Some("BowAttack2"),
            "the charge's release"
        );
        assert_eq!(of("").aimed, None, "no weapon aims");
    }

    /// The blunderbuss's Azoth Shrapnel Blast, cut (`player_blunderbuss.adb` and
    /// `playeractions_ability_blunderbuss.actionlist`, build 25810808): three
    /// `CAGE-RangedAttack` clips, each on an upgrade condition that reads the abilities on
    /// (`IfAbilityActive`). Each is a case of the attack in file order, with its own shot: 12 m
    /// on `NoMods` (radb 224), 16 m on `ASB_Mod1` (225) and on `Discord` (226). Before, the
    /// conditions were read with tags alone: only `NoMods` held, and the table had no upgraded
    /// blast.
    #[test]
    fn each_ranged_clip_on_a_run_time_condition_is_a_case_of_its_attack() {
        const BLAST: &str = "Ability_Blunderbuss_AzothShrapnelBlast";
        const TAGS: [&str; 2] = ["2H_Ranged", "Blunderbuss"];
        const PROFILE: &str = "Blunderbuss";
        const PREFAB: &str = "Items/Weapons/Blunderbuss_Ammo";
        const ROW: &str = "Blunderbuss_Azoth_Shrapnel";
        const PLAIN: &str = "BlunderbussASB_Spreadshot";
        const FIRST_UPGRADE: &str = "BlunderbussASB_Spreadshot_mod1";
        const SECOND_UPGRADE: &str = "BlunderbussASB_Spreadshot_mod2v2";
        const PLAIN_M: f32 = 12.0;
        const UPGRADED_M: f32 = 16.0;
        /// The clips' shots: their flat indexes in the ranged attack database (build 25810808).
        const PLAIN_SHOT: u64 = 224;
        const FIRST_UPGRADE_SHOT: u64 = 225;
        const SECOND_UPGRADE_SHOT: u64 = 226;
        const PLAIN_FIRE_MS: u64 = 167;
        const UPGRADED_FIRE_MS: u64 = 200;
        const FLIGHT: Flight = Flight {
            base_speed_mps: 250.0,
            extra_speed_mps: 50.0,
            time_for_max_speed_s: 0.33,
            gravity_mps2: 12.0,
            lifetime_s: 1.0,
            launch: None,
        };
        const ADB: &str = r#"<AnimDB><FragmentList>
 <Ability_Blunderbuss_AzothShrapnelBlast><Fragment Tags="2H_Ranged+Blunderbuss"><ProcLayer>
  <Blend ExitTime="0.16666667"/><Procedural type="CAGE-RangedAttack"><ProceduralParams><RangedAttackName value="BlunderbussASB_Spreadshot"/><DamageTableRow value="Blunderbuss_Azoth_Shrapnel"/><Condition value="NoMods"/></ProceduralParams></Procedural>
 </ProcLayer><ProcLayer>
  <Blend ExitTime="0.2"/><Procedural type="CAGE-RangedAttack"><ProceduralParams><RangedAttackName value="BlunderbussASB_Spreadshot_mod1"/><DamageTableRow value="Blunderbuss_Azoth_Shrapnel"/><Condition value="ASB_Mod1"/></ProceduralParams></Procedural>
 </ProcLayer><ProcLayer>
  <Blend ExitTime="0.2"/><Procedural type="CAGE-RangedAttack"><ProceduralParams><RangedAttackName value="BlunderbussASB_Spreadshot_mod2v2"/><DamageTableRow value="Blunderbuss_Azoth_Shrapnel"/><Condition value="Discord"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Ability_Blunderbuss_AzothShrapnelBlast>
</FragmentList></AnimDB>"#;
        const CONDITIONS: &str = r#"<ActionList><Actions></Actions><Conditions>
 <And Name="ASB_Mod1"><IfAbilityActive AbilityName="Blunderbuss_AzothShrapnelBlast_Mod1"/><Not><IfAbilityActive AbilityName="Blunderbuss_AzothShrapnelBlast_Mod2"/></Not></And>
 <And Name="Discord"><IfAbilityActive AbilityName="Blunderbuss_AzothShrapnelBlast_Mod2"/></And>
 <And Name="NoMods"><Not><IfAbilityActive AbilityName="Blunderbuss_AzothShrapnelBlast_Mod1"/></Not></And>
</Conditions></ActionList>"#;
        let ranged = |name: &str, index: u64, range_m: f32| {
            let shot = RangedShot {
                index,
                range_m,
                radius_m: 0.0,
                drop_after_m: 0.0,
                hit_scan: false,
                launch: None,
                falloff: None,
                bounce: None,
            };
            ((PROFILE.to_owned(), name.to_owned()), shot)
        };
        let sources = AnimationSources {
            player: vec![AnimDatabase::parse(ADB).expect("player")],
            actions: vec![ActionList::parse(CONDITIONS).expect("conditions")],
            ranged: HashMap::from([
                ranged(PLAIN, PLAIN_SHOT, PLAIN_M),
                ranged(FIRST_UPGRADE, FIRST_UPGRADE_SHOT, UPGRADED_M),
                ranged(SECOND_UPGRADE, SECOND_UPGRADE_SHOT, UPGRADED_M),
            ]),
            flights: HashMap::from([(PREFAB.to_lowercase(), FLIGHT)]),
            ..sources()
        };
        let weapon = WeaponStance {
            attach: None,
            profile: Some(PROFILE.to_owned()),
            ammo_prefab: Some(PREFAB.to_owned()),
            equip_types: BTreeSet::new(),
            definitions: BTreeSet::new(),
        };
        let blast = fragment_attack(
            &sources,
            (&rows(), &|_| None),
            &weapon,
            Ok(&None),
            &TAGS,
            BLAST,
            BLAST,
        )
        .expect("the blast");
        let case =
            |condition: &str, (name, shot): (&str, u64), range_m: f32, fire_ms: u64| HitCase {
                condition: sources.actions[0]
                    .condition(condition)
                    .cloned()
                    .expect("condition"),
                damage_row: ROW.to_owned(),
                hit: AttackHit::Projectile {
                    fire_ms,
                    range_m,
                    radius_m: 0.0,
                    drop_after_m: 0.0,
                    flight: FLIGHT,
                    falloff: None,
                },
                ranged_attack: Some(shot),
                shot_name: name.to_owned(),
                spell: None,
            };
        let first = (FIRST_UPGRADE, FIRST_UPGRADE_SHOT);
        let second = (SECOND_UPGRADE, SECOND_UPGRADE_SHOT);
        assert_eq!(
            blast.hit_cases,
            [
                case("NoMods", (PLAIN, PLAIN_SHOT), PLAIN_M, PLAIN_FIRE_MS),
                case("ASB_Mod1", first, UPGRADED_M, UPGRADED_FIRE_MS),
                case("Discord", second, UPGRADED_M, UPGRADED_FIRE_MS),
            ]
        );
        assert_eq!(
            (blast.damage_row.as_str(), &blast.hit, blast.ranged_attack),
            (ROW, &blast.hit_cases[0].hit, Some(PLAIN_SHOT)),
            "the first case's"
        );
    }

    /// Rapid Shot, cut (`player_bow.adb`, build 25810808): three ranged clips with no
    /// condition, the third on its own row. Each row is a case, the first one the attack's.
    /// Dagger Throw's fourth throw has two clips that say the same shot: one, with no cases.
    #[test]
    fn each_clip_that_says_another_hit_is_a_case_and_equal_clips_are_one() {
        const RAPID: &str = "Ability_Bow_RapidShot";
        const THROW: &str = "Ability_Dagger_Throw_4";
        const TAGS: [&str; 1] = ["Bow"];
        const PROFILE: &str = "Bow";
        const SHOT: &str = "TripleShot";
        const PREFAB: &str = "Items/Weapons/Arrow";
        const STANDARD: &str = "Bow_RapidAttack_Standard";
        const KNOCKBACK: &str = "Bow_RapidAttack_KnockBack";
        const INDEX: u64 = 260;
        const RANGE_M: f32 = 100.0;
        const FIRE_MS: [u64; 3] = [333, 867, 1_733];
        const FLIGHT: Flight = Flight {
            base_speed_mps: 100.0,
            extra_speed_mps: 0.0,
            time_for_max_speed_s: 0.0,
            gravity_mps2: 0.0,
            lifetime_s: 1.0,
            launch: None,
        };
        let clip = |row: &str| {
            format!(
                r#"<Procedural type="CAGE-RangedAttack"><ProceduralParams><RangedAttackName value="{SHOT}"/><DamageTableRow value="{row}"/></ProceduralParams></Procedural>"#
            )
        };
        let adb = format!(
            r#"<AnimDB><FragmentList>
 <{RAPID}><Fragment Tags="Bow"><ProcLayer>
  <Blend ExitTime="0.33333334"/>{standard}<Blend ExitTime="0.53333336"/>{standard}<Blend ExitTime="0.86666667"/>{knockback}
 </ProcLayer></Fragment></{RAPID}>
 <{THROW}><Fragment Tags="Bow"><ProcLayer>
  <Blend ExitTime="0.33333334"/>{standard}
 </ProcLayer><ProcLayer>
  <Blend ExitTime="0.33333334"/>{standard}
 </ProcLayer></Fragment></{THROW}>
</FragmentList></AnimDB>"#,
            standard = clip(STANDARD),
            knockback = clip(KNOCKBACK),
        );
        let shot = RangedShot {
            index: INDEX,
            range_m: RANGE_M,
            radius_m: 0.0,
            drop_after_m: 0.0,
            hit_scan: false,
            launch: None,
            falloff: None,
            bounce: None,
        };
        let sources = AnimationSources {
            player: vec![AnimDatabase::parse(&adb).expect("player")],
            ranged: HashMap::from([((PROFILE.to_owned(), SHOT.to_owned()), shot)]),
            flights: HashMap::from([(PREFAB.to_lowercase(), FLIGHT)]),
            ..sources()
        };
        let weapon = WeaponStance {
            attach: None,
            profile: Some(PROFILE.to_owned()),
            ammo_prefab: Some(PREFAB.to_owned()),
            equip_types: BTreeSet::new(),
            definitions: BTreeSet::new(),
        };
        let built = |fragment: &str| {
            fragment_attack(
                &sources,
                (&rows(), &|_| None),
                &weapon,
                Ok(&None),
                &TAGS,
                fragment,
                fragment,
            )
            .expect("the shot")
        };
        let rapid = built(RAPID);
        let cases: Vec<(&str, &AttackHit)> = rapid
            .hit_cases
            .iter()
            .map(|case| (case.damage_row.as_str(), &case.hit))
            .collect();
        let at = |fire_ms| AttackHit::Projectile {
            fire_ms,
            range_m: RANGE_M,
            radius_m: 0.0,
            drop_after_m: 0.0,
            flight: FLIGHT,
            falloff: None,
        };
        assert_eq!(
            cases,
            [STANDARD, STANDARD, KNOCKBACK]
                .into_iter()
                .zip(&FIRE_MS.map(at))
                .collect::<Vec<_>>()
        );
        assert_eq!(rapid.damage_row, STANDARD);
        let throw = built(THROW);
        assert_eq!(throw.damage_row, STANDARD);
        assert!(throw.hit_cases.is_empty(), "{:?}", throw.hit_cases);
    }

    /// The flying spell of a cast clip comes with the fragment's hit: the musket's Sticky Bomb
    /// throw (`Ability_Musket_StickyBomb_Throw`, build 25810808) casts `Musket_StickyBomb`,
    /// which holds `Musket_Sticky_Slow` and opens `Musket_StickyBomb_Explosion`. Before, the hit
    /// kept only the spell's row and shot, and no live bomb exploded (2026-12-13 to 2026-12-18,
    /// 26 throws).
    #[test]
    fn a_cast_clip_s_flying_spell_comes_with_its_hit() {
        const THROW: &str = "Ability_Musket_StickyBomb_Throw";
        const TAGS: [&str; 2] = ["2H_Ranged", "Rifle"];
        const PROFILE: &str = "Musket";
        const NAME: &str = "StickyBomb";
        const PREFAB: &str = "Items/Weapons/StickyBomb_Projectile";
        const BOMB: &str = "Musket_StickyBomb";
        const ROW: &str = "Musket_StickyBomb_Projectile";
        const SLOW: &str = "Musket_Sticky_Slow";
        const SHOT: u64 = 301;
        const RANGE_M: f32 = 50.0;
        const RADIUS_M: f32 = 0.33;
        const FLIGHT: Flight = Flight {
            base_speed_mps: 20.0,
            extra_speed_mps: 0.0,
            time_for_max_speed_s: 0.0,
            gravity_mps2: 9.8,
            lifetime_s: 5.0,
            launch: None,
        };
        const ADB: &str = r#"<AnimDB><FragmentList>
 <Ability_Musket_StickyBomb_Throw><Fragment Tags="2H_Ranged+Rifle"><ProcLayer>
  <Blend ExitTime="0.3"/><Procedural type="CAGE-CastSpell"><ProceduralParams><SpellName value="Musket_StickyBomb"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Ability_Musket_StickyBomb_Throw>
</FragmentList></AnimDB>"#;
        let sources = AnimationSources {
            player: vec![AnimDatabase::parse(ADB).expect("player")],
            ranged: HashMap::from([(
                (PROFILE.to_owned(), NAME.to_owned()),
                RangedShot {
                    index: SHOT,
                    range_m: RANGE_M,
                    radius_m: RADIUS_M,
                    drop_after_m: 0.0,
                    hit_scan: false,
                    launch: None,
                    falloff: None,
                    bounce: None,
                },
            )]),
            flights: HashMap::from([(PREFAB.to_lowercase(), FLIGHT)]),
            ..sources()
        };
        let rows = BundleRows {
            spells: HashMap::from([(
                BOMB.to_owned(),
                (
                    ROW.to_owned(),
                    PROFILE.to_owned(),
                    NAME.to_owned(),
                    PREFAB.to_owned(),
                ),
            )]),
            ..rows()
        };
        let bomb = SpellRow {
            id: BOMB.to_owned(),
            types: None,
            shape: None,
            radius_m: Some(RADIUS_M),
            cast_distance_m: None,
            duration_ms: None,
            damage_row: Some(ROW.to_owned()),
            status_effects: vec![SLOW.to_owned()],
            target_types: None,
            mana_cost: None,
            projectile: None,
            clear_on_exit: false,
            clear_on_end: false,
            secondary: None,
            tertiary: None,
            slice_lasting_ms: None,
            slice_life_ms: None,
            areas_from_ms: None,
            keeps_old_life: false,
            split: None,
            attach_to_owner: false,
            siphon: false,
            blasts: Vec::new(),
            ahead_box: None,
            pulses: Vec::new(),
            structures: false,
            spares_downed: false,
            rain: None,
            touch: None,
            thrown: None,
            gifts: Vec::new(),
            trail: None,
            casts: Vec::new(),
        };
        let spell_of = |id: &str| (id == BOMB).then(|| bomb.clone());
        let weapon = WeaponStance {
            attach: None,
            profile: Some(PROFILE.to_owned()),
            ammo_prefab: None,
            equip_types: BTreeSet::new(),
            definitions: BTreeSet::new(),
        };
        let throw = fragment_attack(
            &sources,
            (&rows, &spell_of),
            &weapon,
            Ok(&None),
            &TAGS,
            THROW,
            THROW,
        )
        .expect("the throw");
        assert_eq!(throw.damage_row, ROW);
        assert_eq!(throw.ranged_attack, Some(SHOT));
        assert_eq!(throw.spell.as_deref(), Some(&bomb));
    }

    /// A ranged attack that fires from the character (`m_fireFromCharacterOffset`) leaves its
    /// `m_characterOffset` at its `m_projectileFireAngleOffsetPitchDeg` only when the retail
    /// spawns showed it ([`RETAIL_LAUNCHES`]): `Musket/StickyBomb` does; the blunderbuss's
    /// `SplittingGrenade_Mini` (423 retail spawns 1.5 m behind) and `Spear/Basic` without the
    /// flag do not.
    #[test]
    fn a_shot_leaves_its_character_offset_only_with_the_flag_and_a_retail_match() {
        const OFFSET_M: [f32; 3] = [0.4, 0.1, 1.75];
        const PITCH_DEG: f32 = 10.0;
        const RANGE_M: f32 = 50.0;
        const RADIUS_M: f32 = 0.33;
        let crc = lowercase_crc32;
        let float =
            |field: &str, value: f32| Element::with_value(crc(field), value.to_be_bytes().to_vec());
        let attack = |name: &str, from_character: bool| {
            Element::with_children(
                0,
                vec![
                    Element::with_value(crc(KEY_FIELD), name.as_bytes().to_vec()),
                    Element::with_children(
                        crc(VALUE_FIELD),
                        vec![
                            float(MAX_RANGE_FIELD, RANGE_M),
                            float(RADIUS_FIELD, RADIUS_M),
                            Element::with_value(crc(HIT_SCAN_FIELD), vec![0]),
                            Element::with_value(
                                crc(FIRE_FROM_CHARACTER_FIELD),
                                vec![u8::from(from_character)],
                            ),
                            Element::with_value(
                                crc(CHARACTER_OFFSET_FIELD),
                                OFFSET_M.iter().flat_map(|v| v.to_be_bytes()).collect(),
                            ),
                            float(FIRE_PITCH_FIELD, PITCH_DEG),
                        ],
                    ),
                ],
            )
        };
        let profile = |name: &str, attacks: Vec<Element>| {
            Element::with_children(
                0,
                vec![
                    Element::with_value(crc(KEY_FIELD), name.as_bytes().to_vec()),
                    Element::with_children(
                        crc(VALUE_FIELD),
                        vec![Element::with_children(crc(ATTACKS_FIELD), attacks)],
                    ),
                ],
            )
        };
        let root = Element::with_children(
            0,
            vec![Element::with_children(
                crc(PROFILES_FIELD),
                vec![
                    profile("Blunderbuss", vec![attack("SplittingGrenade_Mini", true)]),
                    profile("Musket", vec![attack("StickyBomb", true)]),
                    profile("Spear", vec![attack("Basic", false)]),
                ],
            )],
        );
        let shots = ranged_attacks(&root);
        let launch =
            |profile: &str, name: &str| shots[&(profile.to_owned(), name.to_owned())].launch;
        assert_eq!(
            launch("Musket", "StickyBomb"),
            Some(ShotLaunch {
                offset_m: OFFSET_M,
                pitch_deg: PITCH_DEG,
            })
        );
        assert_eq!(launch("Blunderbuss", "SplittingGrenade_Mini"), None);
        assert_eq!(launch("Spear", "Basic"), None);
    }

    /// build 25810808: `Bow/Basic` 30, 80, 1 and `Musket/Basic` 40, 200, 1. only the bow's fall is
    /// proven on retail
    #[test]
    fn a_shot_gets_its_drop_distance_and_only_a_bow_s_the_damage_fall() {
        const DROP_AFTER_M: f32 = 35.0;
        let crc = lowercase_crc32;
        let float =
            |field: &str, value: f32| Element::with_value(crc(field), value.to_be_bytes().to_vec());
        let profile = |name: &str, [start, length, most]: [f32; 3]| {
            let attack = Element::with_children(
                0,
                vec![
                    Element::with_value(crc(KEY_FIELD), b"Basic".to_vec()),
                    Element::with_children(
                        crc(VALUE_FIELD),
                        vec![
                            float(MAX_RANGE_FIELD, 100.0),
                            float(RADIUS_FIELD, 0.15),
                            Element::with_value(crc(HIT_SCAN_FIELD), vec![0]),
                            float(FALLOFF_START_FIELD, start),
                            float(FALLOFF_LENGTH_FIELD, length),
                            float(FALLOFF_MOST_FIELD, most),
                            float(DROP_AFTER_FIELD, DROP_AFTER_M),
                        ],
                    ),
                ],
            );
            Element::with_children(
                0,
                vec![
                    Element::with_value(crc(KEY_FIELD), name.as_bytes().to_vec()),
                    Element::with_children(
                        crc(VALUE_FIELD),
                        vec![Element::with_children(crc(ATTACKS_FIELD), vec![attack])],
                    ),
                ],
            )
        };
        let root = Element::with_children(
            0,
            vec![Element::with_children(
                crc(PROFILES_FIELD),
                vec![
                    profile("Bow", [30.0, 80.0, 1.0]),
                    profile("Musket", [40.0, 200.0, 1.0]),
                    profile("Blunderbuss", [14.0, 14.0, 1.3]),
                ],
            )],
        );
        let shots = ranged_attacks(&root);
        let falloff = |profile: &str| shots[&(profile.to_owned(), "Basic".to_owned())].falloff;
        assert_eq!(
            falloff("Bow"),
            Some(DamageFalloff {
                start_m: 30.0,
                length_m: 80.0,
                most: 1.0,
            })
        );
        assert_eq!(falloff("Musket"), None);
        assert_eq!(falloff("Blunderbuss"), None);
        assert!(shots.values().all(|shot| shot.drop_after_m == DROP_AFTER_M));
    }

    #[test]
    fn a_ranged_attack_index_counts_every_attack_of_every_profile_in_stream_order() {
        let crc = lowercase_crc32;
        let attack = |name: Option<&str>| {
            let mut children = vec![Element::with_children(crc(VALUE_FIELD), Vec::new())];
            children.extend(
                name.map(|name| Element::with_value(crc(KEY_FIELD), name.as_bytes().to_vec())),
            );
            Element::with_children(0, children)
        };
        let profile = |name: &str, attacks: Vec<Element>| {
            Element::with_children(
                0,
                vec![
                    Element::with_value(crc(KEY_FIELD), name.as_bytes().to_vec()),
                    Element::with_children(
                        crc(VALUE_FIELD),
                        vec![Element::with_children(crc(ATTACKS_FIELD), attacks)],
                    ),
                ],
            )
        };
        let root = Element::with_children(
            0,
            vec![Element::with_children(
                crc(PROFILES_FIELD),
                vec![
                    profile(
                        "AI_Undead",
                        vec![
                            attack(Some("BreakoutGrenade")),
                            attack(None),
                            attack(Some("Grenadier_Bomb")),
                        ],
                    ),
                    profile("AI_UndeadNaga", vec![attack(Some("FireballSpit"))]),
                ],
            )],
        );
        assert_eq!(
            ranged_attack_entries(&root)
                .iter()
                .map(|entry| (entry.index, entry.profile.as_str(), entry.attack.as_str()))
                .collect::<Vec<_>>(),
            [
                (0, "AI_Undead", "BreakoutGrenade"),
                (2, "AI_Undead", "Grenadier_Bomb"),
                (3, "AI_UndeadNaga", "FireballSpit"),
            ]
        );
    }

    #[test]
    fn the_ranged_database_and_a_slice_give_range_radius_and_flight() {
        let crc = lowercase_crc32;
        let float =
            |name: &str, value: f32| Element::with_value(crc(name), value.to_be_bytes().to_vec());
        let text =
            |name: &str, value: &str| Element::with_value(crc(name), value.as_bytes().to_vec());
        // `Bow` / `Basic` of build 25810808: 100 m, radius 0.15, no hit scan; the test database's
        // only attack, index 0.
        let attack = Element::with_children(
            0,
            vec![
                text(KEY_FIELD, "Basic"),
                Element::with_children(
                    crc(VALUE_FIELD),
                    vec![
                        Element::with_value(crc(HIT_SCAN_FIELD), vec![0]),
                        float(MAX_RANGE_FIELD, 100.0),
                        float(RADIUS_FIELD, 0.15),
                        float(FALLOFF_START_FIELD, 30.0),
                        float(FALLOFF_LENGTH_FIELD, 80.0),
                        float(FALLOFF_MOST_FIELD, 1.0),
                    ],
                ),
            ],
        );
        let profile = Element::with_children(
            0,
            vec![
                text(KEY_FIELD, "Bow"),
                Element::with_children(
                    crc(VALUE_FIELD),
                    vec![Element::with_children(crc(ATTACKS_FIELD), vec![attack])],
                ),
            ],
        );
        let root = Element::with_children(
            0,
            vec![Element::with_children(crc(PROFILES_FIELD), vec![profile])],
        );
        let bytes = write_object_stream(&root).expect("stream");
        let ranged = ranged_attacks(&stream_root(&bytes).expect("root"));
        assert_eq!(
            ranged.get(&("Bow".to_owned(), "Basic".to_owned())),
            Some(&RangedShot {
                index: 0,
                range_m: 100.0,
                radius_m: 0.15,
                drop_after_m: 0.0,
                hit_scan: false,
                launch: None,
                falloff: Some(DamageFalloff {
                    start_m: 30.0,
                    length_m: 80.0,
                    most: 1.0,
                }),
                bounce: None,
            })
        );
        // `basic_arrow.dynamicslice`: 100 m/s, 25 more over 1 s, `m_accel` (0, 0, -9.8), 10 s.
        let accel: Vec<u8> = [0.0_f32, 0.0, -9.8]
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        let slice = Element::with_children(
            0,
            vec![Element::with_children(
                0,
                vec![
                    float(BASE_SPEED_FIELD, 100.0),
                    float(EXTRA_SPEED_FIELD, 25.0),
                    float(TIME_FOR_MAX_SPEED_FIELD, 1.0),
                    Element::with_value(crc(ACCEL_FIELD), accel),
                    float(LIFETIME_FIELD, 10.0),
                ],
            )],
        );
        let flight = slice_flight(&slice).expect("flight");
        assert_eq!(
            flight,
            Flight {
                base_speed_mps: 100.0,
                extra_speed_mps: 25.0,
                time_for_max_speed_s: 1.0,
                gravity_mps2: 9.8,
                lifetime_s: 10.0,
                launch: None,
            }
        );
        assert_eq!(
            slice_path("Items/Weapons/basic_arrow"),
            "slices/items/weapons/basic_arrow.dynamicslice"
        );
    }

    /// The Gravity Well vortex slice as the reader keeps it (client data,
    /// `greataxe_gravitywell_vortex.dynamicslice`): the area's detection volume (4 m, off at
    /// 3.1 s), the pull (4 m, own shape), the root (in its entity's 0.5 m capsule, off at
    /// 1.0 s), the burst (inactive at load, on at 3.0 s) and the removal at 3.5 s.
    fn vortex_script() -> SliceScript {
        use nw_world::level_script::{
            Explosion, ReplicatedComponent, ReplicatedKind, ScriptEntity,
        };
        const AREA: u64 = 1;
        const PULL: u64 = 2;
        const ROOT: u64 = 3;
        const BURST: u64 = 4;
        const DESTROY: u64 = 5;
        const TIMER: u64 = 6;
        const VORTEX_RADIUS_M: f32 = 4.0;
        const ROOT_RADIUS_M: f32 = 0.5;
        let explosion = |radius_m: Option<f32>, row: &str| Explosion {
            radius_m,
            table: "DamageTable".to_owned(),
            row: row.to_owned(),
            spares_downed: false,
        };
        let delayed = |delay_s: f32, entity: u64, event: TriggerEvent| ReplicatedComponent {
            kind: ReplicatedKind::DelayedEvent {
                delay_s,
                event: Some((entity, event)),
                starts_on_init: true,
                starts_on_trigger: false,
            },
            index: 1,
        };
        SliceScript {
            entities: vec![
                ScriptEntity {
                    id: AREA,
                    detection_radius_m: Some(VORTEX_RADIUS_M),
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: PULL,
                    explosions: vec![explosion(
                        Some(VORTEX_RADIUS_M),
                        "GreatAxe_GravityWell_Vortex",
                    )],
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: ROOT,
                    detection_radius_m: Some(ROOT_RADIUS_M),
                    explosions: vec![explosion(None, "GreatAxe_GravityWell_Vortex_Root")],
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: BURST,
                    inactive_at_load: true,
                    explosions: vec![explosion(
                        Some(VORTEX_RADIUS_M),
                        "GreatAxe_GravityWell_Burst",
                    )],
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: DESTROY,
                    destroys_slice: true,
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: TIMER,
                    replicated: vec![
                        delayed(3.1, AREA, TriggerEvent::Deactivate),
                        delayed(3.0, BURST, TriggerEvent::Activate),
                        delayed(1.0, ROOT, TriggerEvent::Deactivate),
                        delayed(3.5, DESTROY, TriggerEvent::Trigger),
                    ],
                    ..ScriptEntity::default()
                },
            ],
        }
    }

    /// The blunderbuss's `mortar_shot` as the reader keeps it (client data): its projectile
    /// triggers `OnProjectileCollision`, which turns `Explosion` (3 m,
    /// `Blunderbuss_Mortar_Charge`) on at once and `Destroy` 3 s later. Before, the shell had no
    /// blast and each hit cost 1 health (live 2026-12-26 05:47 to 05:52 UTC).
    #[test]
    fn a_shell_s_blast_goes_off_where_it_hits() {
        use nw_world::level_script::{
            Explosion, ReplicatedComponent, ReplicatedKind, ScriptEntity,
        };
        const SHELL: u64 = 1;
        const MESH: u64 = 2;
        const ON_COLLISION: u64 = 3;
        const EXPLOSION: u64 = 4;
        const DESTROY: u64 = 5;
        const STAYS_S: f32 = 3.0;
        const ROW: &str = "Blunderbuss_Mortar_Charge";
        let script = SliceScript {
            entities: vec![
                ScriptEntity {
                    id: SHELL,
                    collision: Some((ON_COLLISION, TriggerEvent::Trigger)),
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: ON_COLLISION,
                    relayed: vec![
                        (MESH, TriggerEvent::Deactivate),
                        (EXPLOSION, TriggerEvent::Activate),
                    ],
                    replicated: vec![ReplicatedComponent {
                        kind: ReplicatedKind::DelayedEvent {
                            delay_s: STAYS_S,
                            event: Some((DESTROY, TriggerEvent::Activate)),
                            starts_on_init: false,
                            starts_on_trigger: true,
                        },
                        index: 5,
                    }],
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: EXPLOSION,
                    inactive_at_load: true,
                    explosions: vec![Explosion {
                        radius_m: Some(BOMB_RADIUS_M),
                        table: "DamageTable".to_owned(),
                        row: ROW.to_owned(),
                        spares_downed: false,
                    }],
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: DESTROY,
                    inactive_at_load: true,
                    destroys_slice: true,
                    ..ScriptEntity::default()
                },
            ],
        };
        assert_eq!(
            script.collision_events(),
            [
                (0.0, ON_COLLISION, TriggerEvent::Trigger),
                (0.0, MESH, TriggerEvent::Deactivate),
                (0.0, EXPLOSION, TriggerEvent::Activate),
                (STAYS_S, DESTROY, TriggerEvent::Activate),
            ]
        );
        assert_eq!(
            slice_script_blasts(&script),
            [SpellBlast {
                after_ms: 0,
                until_ms: None,
                radius_m: BOMB_RADIUS_M,
                damage_row: ROW.to_owned(),
                on_impact: true,
                spares_downed: false,
            }]
        );
    }

    /// The musket's Sticky Bomb blast slices as the reader keeps them (client data,
    /// `stickybomb_explosion.dynamicslice` and `stickybomb_explosion2.dynamicslice`): the first
    /// triggers its `Delay` prefab spawner at 2.9 s, which spawns the second; the second's
    /// damage volume (3 m, `Musket_StickyBomb_Explosion`) hits from its start to its removal at
    /// 3.0 s.
    const BOMB_BLAST_SLICE: &str = "slices/items/weapons/stickybomb_explosion2.dynamicslice";
    const BOMB_SPAWN_MS: u64 = 2_900;
    const BOMB_BLAST_MS: u64 = 3_000;
    const BOMB_RADIUS_M: f32 = 3.0;
    const BOMB_ROW: &str = "Musket_StickyBomb_Explosion";

    fn bomb_blast() -> SpellBlast {
        SpellBlast {
            after_ms: 0,
            until_ms: Some(BOMB_BLAST_MS),
            radius_m: BOMB_RADIUS_M,
            damage_row: BOMB_ROW.to_owned(),
            on_impact: false,
            spares_downed: false,
        }
    }

    fn bomb_spawn(slice: &str) -> SliceSpawn {
        SliceSpawn {
            after_ms: BOMB_SPAWN_MS,
            slice: slice.to_owned(),
        }
    }

    /// The slice of an area spell is read when its `Duration` is not above 0, or when it is a
    /// secondary spell that names no damage row (the musket's Sticky Bomb blast, `Duration`
    /// 5000, data build 25810808). A secondary area that names a damage row (the ice gauntlet's
    /// `IceMagic_Spell_Spikes_Spawn_End`) and an area that is no secondary are not read.
    #[test]
    fn an_area_spell_s_slice_is_read_without_a_duration_or_as_a_secondary_without_a_row() {
        use nw_content::generated::SpellData;
        use nw_content::table::Table;
        const BOMB: &str = "Items/Weapons/StickyBomb_Projectile";
        const BLAST: &str = "Items/Weapons/StickyBomb_Explosion";
        const SPIKES: &str = "Items/Weapons/Ice_Spike_End";
        const TRAP: &str = "Items/Weapons/Trap_Bear";
        const AREA: &str = "Items/Weapons/Ice_Pylon";
        const SELF_DESTRUCT: &str = "Characters/Elite_Explosion";
        let row =
            |value: serde_json::Value| -> SpellData { serde_json::from_value(value).expect("row") };
        let tables = Tables {
            spell_data: vec![Table {
                source_path: String::new(),
                unique_id: String::new(),
                rows: vec![
                    row(serde_json::json!({
                        "spell_id": "Musket_StickyBomb",
                        "ranged_attack_profile": "Musket",
                        "ranged_attack_name": "StickyBomb",
                        "spell_prefab_path": BOMB,
                        "secondary_prefab_path": BLAST,
                        "tertiary_prefab_path": SPIKES,
                    })),
                    row(serde_json::json!({
                        "spell_id": "Musket_StickyBomb_Explosion",
                        "duration": 5000,
                        "spell_prefab_path": BLAST,
                    })),
                    row(serde_json::json!({
                        "spell_id": "IceMagic_Spell_Spikes_Spawn_End",
                        "duration": 1000,
                        "damage_table_row": "IceMagic_Spikes_End",
                        "spell_prefab_path": SPIKES,
                    })),
                    row(serde_json::json!({
                        "spell_id": "Musket_Trap_Set",
                        "duration": 60000,
                        "spell_prefab_path": TRAP,
                    })),
                    row(serde_json::json!({
                        "spell_id": "IceMagic_Spell_Pylon",
                        "duration": -1,
                        "spell_prefab_path": AREA,
                    })),
                    row(serde_json::json!({
                        "spell_id": "AI_Explosion",
                        "duration": 5000,
                        "damage_table_row": "Explosion",
                        "spell_prefab_path": SELF_DESTRUCT,
                    })),
                ],
            }],
            ..Tables::default()
        };
        let rows = BundleRows::of(&tables);
        assert_eq!(
            rows.area_spell_prefabs,
            BTreeSet::from([AREA.to_owned(), BLAST.to_owned(), SELF_DESTRUCT.to_owned()])
        );
        let read = tables.spell_data[0].rows.len() + tree_thing_rows().len();
        assert_eq!(
            rows.spell_prefabs.len(),
            read,
            "the volumes of all are read"
        );
    }

    #[test]
    fn a_timed_trigger_of_a_spawner_spawns_its_slice() {
        use nw_world::level_script::{
            AssetRef, ReplicatedComponent, ReplicatedKind, ScriptEntity, Spawner,
        };
        const TIMERS: u64 = 1;
        const DELAY: u64 = 2;
        const MESH: u64 = 3;
        const ASSET_GUID_LEN: usize = 16;
        let delayed = |entity: u64, event: TriggerEvent| ReplicatedComponent {
            kind: ReplicatedKind::DelayedEvent {
                delay_s: 2.9,
                event: Some((entity, event)),
                starts_on_init: true,
                starts_on_trigger: false,
            },
            index: 1,
        };
        let spawner = |on_trigger: bool| Spawner {
            slice: Some(AssetRef {
                guid: [0; ASSET_GUID_LEN],
                path: BOMB_BLAST_SLICE.to_owned(),
            }),
            on_trigger,
            ..Spawner::default()
        };
        let script = |on_trigger: bool| SliceScript {
            entities: vec![
                ScriptEntity {
                    id: TIMERS,
                    replicated: vec![
                        delayed(MESH, TriggerEvent::Deactivate),
                        delayed(DELAY, TriggerEvent::Trigger),
                    ],
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: DELAY,
                    spawner: Some(spawner(on_trigger)),
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: MESH,
                    ..ScriptEntity::default()
                },
            ],
        };
        assert_eq!(
            slice_script_spawns(&script(true)),
            [bomb_spawn(BOMB_BLAST_SLICE)]
        );
        assert_eq!(
            slice_script_spawns(&script(false)),
            [],
            "a spawner that waits for no trigger"
        );
    }

    #[test]
    fn a_spawned_slice_s_damage_volumes_come_later_by_its_spawn() {
        let spawned = HashMap::from([(
            BOMB_BLAST_SLICE.to_owned(),
            (vec![bomb_blast()], vec![bomb_spawn(BOMB_BLAST_SLICE)]),
        )]);
        assert_eq!(
            with_spawned_blasts(Vec::new(), &[bomb_spawn(BOMB_BLAST_SLICE)], &spawned),
            [SpellBlast {
                after_ms: BOMB_SPAWN_MS,
                until_ms: Some(BOMB_SPAWN_MS + BOMB_BLAST_MS),
                ..bomb_blast()
            }],
            "once: the spawned slice spawns itself again"
        );
        assert_eq!(
            with_spawned_blasts(
                vec![bomb_blast()],
                &[bomb_spawn("slices/unread.dynamicslice")],
                &spawned
            ),
            [bomb_blast()],
            "a slice the paks do not hold adds nothing"
        );
    }

    #[test]
    fn a_damage_volume_capsule_does_not_end_the_area() {
        const AREA_LASTING_MS: u64 = 3_100;
        assert_eq!(area_lasting_ms(&vortex_script()), Some(AREA_LASTING_MS));
    }

    /// Client data `elite_explosion.dynamicslice`: `Explosion Damage` is inactive at load, its
    /// detection volume has no shape, and the timers turn it on at 1.7 s and off at 1.9 s. The same
    /// volume active at load (`elite_frostaura`) or with a shape is none.
    #[test]
    fn a_timed_volume_with_no_shape_is_one_of_its_spell() {
        use nw_world::level_script::{ReplicatedComponent, ReplicatedKind, ScriptEntity};
        const DAMAGE: u64 = 1;
        const TIMERS: u64 = 2;
        let delayed = |delay_s: f32, event: TriggerEvent| ReplicatedComponent {
            kind: ReplicatedKind::DelayedEvent {
                delay_s,
                event: Some((DAMAGE, event)),
                starts_on_init: true,
                starts_on_trigger: false,
            },
            index: 1,
        };
        let volume = ScriptEntity {
            id: DAMAGE,
            detects: true,
            inactive_at_load: true,
            ..ScriptEntity::default()
        };
        let blasts_of = |volume: ScriptEntity| {
            slice_script_blasts(&SliceScript {
                entities: vec![
                    volume,
                    ScriptEntity {
                        id: TIMERS,
                        replicated: vec![
                            delayed(1.7, TriggerEvent::Activate),
                            delayed(1.9, TriggerEvent::Deactivate),
                        ],
                        ..ScriptEntity::default()
                    },
                ],
            })
        };
        assert_eq!(
            blasts_of(volume.clone()),
            [SpellBlast::of_its_spell(1_700, Some(1_900))]
        );
        assert_eq!(
            blasts_of(ScriptEntity {
                inactive_at_load: false,
                ..volume.clone()
            }),
            []
        );
        assert_eq!(
            blasts_of(ScriptEntity {
                detection_shape: Some((Element::default(), [0.0; 3])),
                ..volume
            }),
            []
        );
    }

    #[test]
    fn slice_damage_volumes_hit_from_their_activation_to_their_end() {
        let blasts = slice_script_blasts(&vortex_script());
        let windows: Vec<(&str, u64, Option<u64>, f32)> = blasts
            .iter()
            .map(|blast| {
                (
                    blast.damage_row.as_str(),
                    blast.after_ms,
                    blast.until_ms,
                    blast.radius_m,
                )
            })
            .collect();
        assert_eq!(
            windows,
            vec![
                ("GreatAxe_GravityWell_Vortex", 0, Some(3_500), 4.0),
                ("GreatAxe_GravityWell_Vortex_Root", 0, Some(1_000), 0.5),
                ("GreatAxe_GravityWell_Burst", 3_000, Some(3_500), 4.0),
            ]
        );
    }
}
