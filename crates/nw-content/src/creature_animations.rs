// SPDX-License-Identifier: AGPL-3.0-or-later
//! The creature animation table (`mobs/creature-animations.json`, made by `content-tool
//! creature-animations` from the game paks; creature-animation note, 2026-09-18).
//!
//! A mob's replicated animation names its fragment, its action and its tag state by numbers of
//! its creature's Mannequin and CAGE files. The table keeps, per creature slice asset, the names
//! behind those numbers: the fragments (`*_controllerdefs.xml`), the scopes, the actions (the
//! CAGE grid), the bits of each tag (`*tags.xml`), and the tags the creature always has (its
//! slice's default tags and the tags of its main-hand weapon).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nw_formats::mannequin::{ReactionRow, TAG_STATE_LEN, TagBits, TagDefinition};
use serde::{Deserialize, Serialize};

use crate::creature_poses::{CreaturePose, CreaturePosesError, PoseTable};
use crate::layout::{CREATURE_ANIMATIONS, CREATURE_POSES, ContentLayout, write_atomic};
use crate::mob_prefabs::ASSET_ID_LEN;

/// Millimetres per metre.
const MM_PER_M: f32 = 1_000.0;

/// A bad table file.
#[derive(Debug, thiserror::Error)]
pub enum CreatureAnimationsError {
    /// The file cannot be read or written.
    #[error("creature animation table {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// Why.
        source: std::io::Error,
    },
    /// The file is not the table's JSON.
    #[error("creature animation table: {0} (make it again: content-tool creature-animations)")]
    Json(#[from] serde_json::Error),
    /// An asset is not 16 bytes of hex.
    #[error("creature animation table: bad asset hex {0}")]
    Asset(String),
    /// The pose table of its hit volumes does not load.
    #[error(transparent)]
    Poses(#[from] CreaturePosesError),
}

/// One tag's bits: byte, shift, value.
pub type TagRow = [u8; 3];

/// The pace of one reaction fragment option that has a `HitStun` procedural clip
/// ([`CreatureRow::reaction_paces`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactionPace {
    /// The option's length at its own speed, µs.
    pub length_us: u32,
    /// The start of its `HitStun` procedural clip, µs after the option starts.
    pub hit_stun_us: u32,
}

/// The power levels a creature's reaction fragments are kept for: 0 to 5
/// ([`CreatureReactions::fragments`]); a harder hit plays the last.
pub const REACTION_POWER_LEVELS: u32 = 6;

/// Which hits start a creature's full-body reaction: the test of its `Reaction` action (Observed:
/// the 92 creature lists of build 25810808 test in one of these four ways).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReactionGate {
    /// The attack's kind, its power level and the creature's `CreatureType` (the boar's list).
    #[default]
    CreatureType,
    /// Any hit of power level 1 or more (the corvid's).
    PowerLevel,
    /// Any hit (the prey critter's).
    Always,
    /// No hit (most bosses).
    Never,
}

/// The full-body reactions of a creature: its `Reaction` action and the reaction table it names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatureReactions {
    /// Which hits start one.
    pub gate: ReactionGate,
    /// How long after a reaction ends the count of its chain falls to 0, ms
    /// (`ReactionTrackingComponent`: `m_exitReactionDelaySeconds` of the creature's slice).
    pub chain_ms: u32,
    /// The front fragment of each power level, 0 first; `None` for a level without one.
    pub fragments: Vec<Option<String>>,
    /// The same for a blocked hit.
    pub blocked_fragments: Vec<Option<String>>,
    /// The share of a hit's push the body takes, thousandths, for each power level, 0 first
    /// (`ReactionMotion`: `Scale` times `PushBackScale` of the case that holds; the heavy
    /// corruption list gives 0 from level 4).
    pub push_permille: Vec<u32>,
    /// The same while it holds the grit effect of a promoted elite (the `PromotedElite` case:
    /// 0.15 in most lists).
    pub elite_push_permille: Vec<u32>,
}

impl CreatureReactions {
    /// The front fragment of `power_level` for a hit that was `blocked` or not.
    pub fn fragment(&self, power_level: usize, blocked: bool) -> Option<&str> {
        let fragments = if blocked {
            &self.blocked_fragments
        } else {
            &self.fragments
        };
        fragments.get(power_level)?.as_deref()
    }
}

/// One repulsor of a creature ([`CreatureRow::repulsors`]): a ball in its root space that pushes
/// a player off, mm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repulsor {
    /// Its middle: right, forward, up.
    pub middle_mm: [i32; 3],
    /// Its radius.
    pub radius_mm: u32,
}

impl Repulsor {
    /// Its middle (right, forward, up), m, at model scale `scale`.
    pub fn middle_m(&self, scale: f32) -> [f32; 3] {
        // A point a few metres from the root in millimetres is exact in an f32.
        #[allow(clippy::cast_precision_loss)]
        self.middle_mm.map(|mm| mm as f32 / MM_PER_M * scale)
    }

    /// Its radius, m, at model scale `scale`.
    pub fn radius_m(&self, scale: f32) -> f32 {
        // A radius of a few metres in millimetres is exact in an f32.
        #[allow(clippy::cast_precision_loss)]
        let radius_mm = self.radius_mm as f32;
        radius_mm / MM_PER_M * scale
    }
}

/// A body that a clip puts in the place of a creature's own ([`CreatureRow::named_bodies`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedBody {
    /// `m_configId`, the clip names it (`ConfigId`)
    pub name: String,
    /// as [`CreatureRow::collider_radius_mm`]
    pub radius_mm: u32,
    /// as [`CreatureRow::collider_offset_mm`]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_mm: Option<[i32; 2]>,
    /// as [`CreatureRow::collider_line_mm`]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_mm: Option<[i32; 2]>,
    /// its lowest and its highest point above the creature's place, mm. the pounce body of an
    /// echidna starts 3 m up
    pub heights_mm: [i32; 2],
}

impl NamedBody {
    /// The radius of its capsule, m.
    pub fn radius_m(&self) -> f32 {
        radius_m(self.radius_mm)
    }

    /// Its capsule's middle from the creature's place, m (right, forward).
    pub fn offset_m(&self) -> [f32; 2] {
        ground_m(self.offset_mm)
    }

    /// Half its capsule's middle line on the ground plane, m (right, forward).
    pub fn half_line_m(&self) -> [f32; 2] {
        ground_m(self.line_mm)
    }

    /// Its lowest and its highest point above the creature's place, m.
    pub fn heights_m(&self) -> [f32; 2] {
        metres(self.heights_mm)
    }
}

/// The radius of a body, m.
fn radius_m(mm: u32) -> f32 {
    // A radius of a few metres in millimetres is exact in an f32.
    #[allow(clippy::cast_precision_loss)]
    let mm = mm as f32;
    mm / MM_PER_M
}

/// A way of a body on the ground plane, m; zero for none.
fn ground_m(mm: Option<[i32; 2]>) -> [f32; 2] {
    metres(mm.unwrap_or_default())
}

fn metres(mm: [i32; 2]) -> [f32; 2] {
    // A way of a few metres in millimetres is exact in an f32.
    #[allow(clippy::cast_precision_loss)]
    mm.map(|mm| mm as f32 / MM_PER_M)
}

/// What a hit volume is around its core segment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeForm {
    /// Its radius all round: a capsule, a sphere when its ends are one point.
    #[default]
    Round,
    /// Its radius across the segment, flat at both ends.
    Cylinder,
    /// A box with its middle at the segment, which is one point.
    Box {
        /// The three edges from its middle to its faces, in the root space, mm.
        half_axes_mm: [[i32; 3]; 3],
    },
}

/// One hit volume of a creature ([`CreatureRow::hit_volumes`]), in the creature's root space,
/// x right, y forward, z up, mm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitVolume {
    /// Its name (`m_volumeName`): a hit on it names the lowercase CRC-32 of the name.
    pub name: String,
    /// One end of its core segment.
    pub from_mm: [i32; 3],
    /// The other end.
    pub to_mm: [i32; 3],
    /// Its radius; 0 for a box.
    pub radius_mm: u32,
    /// Its form. A table without it has lost parts, so it does not load.
    pub form: VolumeForm,
    /// A hit on it is a head shot (`m_isHeadshot`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub headshot: bool,
    /// A hit on it is a leg shot (`m_isLegshot`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legshot: bool,
}

impl HitVolume {
    /// The ends of its core segment, m, at model scale `scale`.
    pub fn segment_m(&self, scale: f32) -> [[f32; 3]; 2] {
        [self.from_mm, self.to_mm].map(|end| point_m(end, scale))
    }

    /// Its radius, m, at model scale `scale`.
    pub fn radius_m(&self, scale: f32) -> f32 {
        // A radius of a few metres in millimetres is exact in an f32.
        #[allow(clippy::cast_precision_loss)]
        let metres = self.radius_mm as f32 / MM_PER_M;
        metres * scale
    }
}

/// `mm` in metres at model scale `scale`.
pub fn point_m(mm: [i32; 3], scale: f32) -> [f32; 3] {
    // A point a few metres from the root in millimetres is exact in an f32.
    #[allow(clippy::cast_precision_loss)]
    mm.map(|mm| mm as f32 / MM_PER_M * scale)
}

/// One row of the file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatureRow {
    /// The creature slice asset GUID, hex.
    pub asset: String,
    /// The creature slice (`.dynamicslice`).
    pub slice: String,
    /// The fragment names in controller order.
    pub fragments: Vec<String>,
    /// The scope names in controller order.
    pub scopes: Vec<String>,
    /// The action names in grid order.
    pub actions: Vec<String>,
    /// The bits of each tag of its tag definition.
    pub tags: BTreeMap<String, TagRow>,
    /// The tags it always has: its slice's default tags and its main-hand weapon's tags.
    pub default_tags: Vec<String>,
    /// How long each option of each fragment lasts for the creature's default tags (the entries
    /// Mannequin picks among: the most tags, in file order), in whole scope ticks (1/30 s,
    /// `DAT_14807f948`); `None` for an option that loops or whose length is Unknown. A fragment
    /// without an option of known length is left out; a table from before this field has none.
    #[serde(default)]
    pub fragment_ticks: BTreeMap<String, Vec<Option<u32>>>,
    /// The pace of each option of each fragment (the options of [`Self::fragment_ticks`]) that
    /// has a `HitStun` procedural clip and a known length; `None` for an option without one. A
    /// fragment without such an option is left out; a table from before this field has none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reaction_paces: BTreeMap<String, Vec<Option<ReactionPace>>>,
    /// Its full-body reactions; `None` without a `Reaction` action, or in an older table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reactions: Option<CreatureReactions>,
    /// The rows of the reaction table that its death action names, in file order: the clip it
    /// falls in, by the side and the power of the killing hit. Empty for a death with one clip,
    /// or in an older table.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub falls: Vec<ReactionRow>,
    /// When its grit is on in each option of each fragment (the options of
    /// [`Self::fragment_ticks`]): from and until, ms after the option starts (its `ActivateGrit`
    /// clip; Observed: 49 of 1,758 retail hits in such a clip started a reaction). A fragment
    /// without such a clip is left out, and so is each of a creature whose grit is its stamina.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub grit_windows: BTreeMap<String, Vec<Option<[u32; 2]>>>,
    /// the collision filter of its body does not block a player's (`default.collisionfilters`): a
    /// player walks through it, as through a tornado. `false` in an older table
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub passes_players: bool,
    /// The radius of its body's capsule, mm: the query shape of its slice's component with a list
    /// of configs (`m_characterColliderConfigs`); `None` when its slice has none, or the table is
    /// older.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collider_radius_mm: Option<u32>,
    /// The ground-plane offset of that capsule from the creature's place, mm (right, forward):
    /// the component's own `m_shapeOffset`; `None` without one, or in an older table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collider_offset_mm: Option<[i32; 2]>,
    /// Half the middle line of that capsule on the ground plane, mm (right, forward): its
    /// `m_height` along its `m_axis`; `None` for an upright capsule, or in an older table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collider_line_mm: Option<[i32; 2]>,
    /// The lowest and the highest point of that capsule above the creature's place, mm; `None` for a
    /// body with no `m_height`, or in an older table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collider_heights_mm: Option<[i32; 2]>,
    /// The bodies that its `ChangeCharacterCollider` clips put in the place of that capsule
    /// (`m_characterColliderConfigs`): a bear on two legs, a staggered mammoth. Empty in an older
    /// table, which has the first of them as the capsule itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named_bodies: Vec<NamedBody>,
    /// The balls of its body that push a player off (`m_repulsors` of its slice's
    /// `CharacterComponent`), at its root. One on a bone is left out: where the bone is in each
    /// pose is not in the table. Empty in an older table.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repulsors: Vec<Repulsor>,
    /// Its hit volumes: the `HitVolume` components of its slice, each on its bone of the
    /// creature's skeleton in the bind pose (**Inferred**: retail places them on the animated
    /// bones; the bind pose is the pose the build reads). Empty in an older table.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hit_volumes: Vec<HitVolume>,
    /// The gatherable its skinnable corpse is (`m_gatherableEntryId` of its slice's gatherable
    /// controller: `PigDomestic` for `slices/characters/pig_domestic.dynamicslice`; retail
    /// `1127_0102_makinbacon` skinned `PigDomestic` from four `Pig_Domestic_49` corpses).
    /// `None` without one, or in an older table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin_gatherable: Option<String>,
    /// The vitals rows the level's point spawners give the mobs they spawn of this slice (the
    /// spawner slice names the row and spawns the slice, directly or as the one entry of its
    /// alias): a mob of such a row without a prefab of its own shows this slice's. Empty in an
    /// older table.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spawned_vitals: Vec<String>,
    /// The animation database (lowercase pak path) of its main-hand weapon's `WeaponContext`
    /// scope: the weapon row's `AnimDbPath` (Observed: Janszoon's `Corrupted_First_Mate_2hAnchor`
    /// names `npc_damned_2h_axeanims.adb`, which holds the `CAGE-Damage` clips of his axe attacks;
    /// his own `npc_damned_anims.adb` holds none). `None` without one, or in an older table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_animation_database: Option<String>,
}

/// The value of the option of `options` that an entry of last byte `tail` plays: option `tail`
/// modulo the option count ([`CreatureAnimation::fragment_ticks`]).
pub fn option_of<T: Copy>(options: &[Option<T>], tail: u8) -> Option<T> {
    let option = usize::from(tail).checked_rem(options.len())?;
    options.get(option).copied().flatten()
}

/// One creature's animation names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatureAnimation {
    /// The creature slice.
    pub slice: String,
    fragments: Vec<String>,
    scopes: Vec<String>,
    actions: Vec<String>,
    tags: TagDefinition,
    default_tags: Vec<String>,
    fragment_ticks: BTreeMap<String, Vec<Option<u32>>>,
    reaction_paces: BTreeMap<String, Vec<Option<ReactionPace>>>,
    reactions: Option<CreatureReactions>,
    falls: Vec<ReactionRow>,
    grit_windows: BTreeMap<String, Vec<Option<[u32; 2]>>>,
    passes_players: bool,
    collider_radius_mm: Option<u32>,
    collider_offset_mm: Option<[i32; 2]>,
    collider_line_mm: Option<[i32; 2]>,
    collider_heights_mm: Option<[i32; 2]>,
    named_bodies: Vec<NamedBody>,
    repulsors: Vec<Repulsor>,
    hit_volumes: Vec<HitVolume>,
    pose: Option<Arc<CreaturePose>>,
    skin_gatherable: Option<String>,
}

/// The 1-based number of `name` in `names`.
fn number_of(names: &[String], name: &str) -> Option<u16> {
    let index = names.iter().position(|known| known == name)?;
    u16::try_from(index + 1).ok()
}

impl CreatureAnimation {
    /// The gatherable its skinnable corpse is ([`CreatureRow::skin_gatherable`]).
    pub fn skin_gatherable(&self) -> Option<&str> {
        self.skin_gatherable.as_deref()
    }

    /// whether a player walks through its body ([`CreatureRow::passes_players`])
    pub fn passes_players(&self) -> bool {
        self.passes_players
    }

    /// The radius of its body's capsule, m ([`CreatureRow::collider_radius_mm`]).
    pub fn collider_radius_m(&self) -> Option<f32> {
        self.collider_radius_mm.map(radius_m)
    }

    /// The ground-plane offset of that capsule from its place, m (right, forward;
    /// [`CreatureRow::collider_offset_mm`]): zero without one.
    pub fn collider_offset_m(&self) -> [f32; 2] {
        ground_m(self.collider_offset_mm)
    }

    /// Half the ground-plane middle line of that capsule, m (right, forward;
    /// [`CreatureRow::collider_line_mm`]): zero for an upright one.
    pub fn collider_half_line_m(&self) -> [f32; 2] {
        ground_m(self.collider_line_mm)
    }

    /// The lowest and the highest point of that capsule above the creature's place, m
    /// ([`CreatureRow::collider_heights_mm`]).
    pub fn collider_heights_m(&self) -> Option<[f32; 2]> {
        self.collider_heights_mm.map(metres)
    }

    /// The bodies that its clips put in the place of that capsule
    /// ([`CreatureRow::named_bodies`]).
    pub fn named_bodies(&self) -> &[NamedBody] {
        &self.named_bodies
    }

    /// The balls that push a player off it ([`CreatureRow::repulsors`]).
    pub fn repulsors(&self) -> &[Repulsor] {
        &self.repulsors
    }

    /// Its hit volumes ([`CreatureRow::hit_volumes`]).
    pub fn hit_volumes(&self) -> &[HitVolume] {
        &self.hit_volumes
    }

    /// Where its hit volumes go in its clips ([`crate::creature_poses`]); `None` for a creature
    /// without hit volumes or one whose table was not read from a file.
    pub fn pose(&self) -> Option<&Arc<CreaturePose>> {
        self.pose.as_ref()
    }

    /// The number of fragment `name` (its index + 1 in the controller definitions).
    pub fn fragment(&self, name: &str) -> Option<u16> {
        number_of(&self.fragments, name)
    }

    /// The fragment names in controller order.
    pub fn fragments(&self) -> &[String] {
        &self.fragments
    }

    /// The number of action `name` (its index + 1 in the grid).
    pub fn action(&self, name: &str) -> Option<u16> {
        number_of(&self.actions, name)
    }

    /// The `scopeData` bit of scope `name` (its index in the controller definitions).
    pub fn scope_bit(&self, name: &str) -> Option<u8> {
        let index = self.scopes.iter().position(|known| known == name)?;
        u8::try_from(index).ok()
    }

    /// How long fragment `name` lasts in whole scope ticks ([`CreatureRow::fragment_ticks`]) in
    /// the option that an entry of last byte `tail` plays: option `tail` modulo the option
    /// count (Inferred from the retail dead states: the sailor's `r_Death_F` tail 0xa5 of 5
    /// options played option 0, 56 ticks, its last tick 0x38; the risen's `r_Death` tail 0x8f of
    /// 2 options played option 1, 73 ticks, 0x49).
    pub fn fragment_ticks(&self, name: &str, tail: u8) -> Option<u32> {
        option_of(self.fragment_ticks.get(name)?, tail)
    }

    /// The pace of fragment `name` ([`CreatureRow::reaction_paces`]) in the option that an entry
    /// of last byte `tail` plays (the option rule of [`Self::fragment_ticks`]).
    pub fn reaction_pace(&self, name: &str, tail: u8) -> Option<ReactionPace> {
        option_of(self.reaction_paces.get(name)?, tail)
    }

    /// Its full-body reactions ([`CreatureRow::reactions`]).
    pub const fn reactions(&self) -> Option<&CreatureReactions> {
        self.reactions.as_ref()
    }

    /// The rows of the reaction table of its death ([`CreatureRow::falls`]).
    pub fn falls(&self) -> &[ReactionRow] {
        &self.falls
    }

    /// The length of each option of fragment `name` ([`CreatureRow::fragment_ticks`]).
    pub fn option_ticks(&self, name: &str) -> &[Option<u32>] {
        self.fragment_ticks
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Its tag definition.
    pub const fn tags(&self) -> &TagDefinition {
        &self.tags
    }

    /// When its grit is on in fragment `name` ([`CreatureRow::grit_windows`], from and until, ms)
    /// in the option that an entry of last byte `tail` plays.
    pub fn grit_window(&self, name: &str, tail: u8) -> Option<[u32; 2]> {
        option_of(self.grit_windows.get(name)?, tail)
    }

    /// Whether the creature has tag `name`.
    pub fn has_tag(&self, name: &str) -> bool {
        self.tags.has(name)
    }

    /// The tag state of its default tags without `removed` and with `added`; a tag its
    /// definition does not have sets nothing.
    pub fn tag_state(&self, removed: &[&str], added: &[&str]) -> [u8; TAG_STATE_LEN] {
        self.tags.state(
            self.default_tags
                .iter()
                .map(String::as_str)
                .filter(|name| !removed.contains(name))
                .chain(added.iter().copied()),
        )
    }
}

/// Every creature in the table, by slice asset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreatureAnimations {
    by_asset: HashMap<[u8; ASSET_ID_LEN], CreatureAnimation>,
    /// The slice asset the spawners spawn for each vitals row, by the CRC-32 of the lowercase
    /// row id ([`CreatureRow::spawned_vitals`]); a row two slices name keeps the first slice in
    /// asset order.
    by_spawned_vitals: HashMap<u32, [u8; ASSET_ID_LEN]>,
}

impl CreatureAnimations {
    /// The table of `layout`.
    ///
    /// # Errors
    ///
    /// Returns [`CreatureAnimationsError`] when the file or the pose table of its hit volumes
    /// is missing or bad.
    pub fn load(layout: &ContentLayout) -> Result<Self, CreatureAnimationsError> {
        let path = layout.file(CREATURE_ANIMATIONS);
        let text = std::fs::read_to_string(&path)
            .map_err(|source| CreatureAnimationsError::Io { path, source })?;
        let mut table = Self::parse(&text)?;
        if table
            .by_asset
            .values()
            .any(|creature| !creature.hit_volumes.is_empty())
        {
            table.pose(PoseTable::load(&layout.file(CREATURE_POSES))?)?;
        }
        Ok(table)
    }

    /// Gives each creature its poses of `poses`.
    ///
    /// # Errors
    ///
    /// Returns [`CreaturePosesError::Format`] when `poses` is of another run of the tool: it
    /// lacks a creature with hit volumes or has another count of them.
    fn pose(&mut self, poses: PoseTable) -> Result<(), CreaturePosesError> {
        let volumes_of: HashMap<String, usize> = poses
            .index
            .creatures
            .iter()
            .map(|creature| (creature.asset.clone(), creature.joints.len()))
            .collect();
        for (asset, pose) in CreaturePose::of_table(poses) {
            let creature = hex::decode(&asset)
                .ok()
                .and_then(|bytes| <[u8; ASSET_ID_LEN]>::try_from(bytes).ok())
                .and_then(|asset| self.by_asset.get_mut(&asset));
            if let Some(creature) = creature
                && volumes_of.get(&asset) == Some(&creature.hit_volumes.len())
            {
                creature.pose = Some(Arc::new(pose));
            }
        }
        let all_posed = self
            .by_asset
            .values()
            .all(|creature| creature.hit_volumes.is_empty() || creature.pose.is_some());
        all_posed.then_some(()).ok_or(CreaturePosesError::Format)
    }

    /// The table in `text`.
    ///
    /// # Errors
    ///
    /// Returns [`CreatureAnimationsError`] when the text is not the table.
    pub fn parse(text: &str) -> Result<Self, CreatureAnimationsError> {
        let rows: Vec<CreatureRow> = serde_json::from_str(text)?;
        Self::of_rows(rows)
    }

    /// The table of `rows`.
    ///
    /// # Errors
    ///
    /// Returns [`CreatureAnimationsError::Asset`] when an asset is not 16 bytes of hex.
    pub fn of_rows(mut rows: Vec<CreatureRow>) -> Result<Self, CreatureAnimationsError> {
        rows.sort_by(|left, right| left.asset.cmp(&right.asset));
        let spawned: Vec<(String, Vec<String>)> = rows
            .iter()
            .map(|row| (row.asset.clone(), row.spawned_vitals.clone()))
            .collect();
        let by_asset: HashMap<[u8; ASSET_ID_LEN], CreatureAnimation> = rows
            .into_iter()
            .map(|row| {
                let asset = hex::decode(&row.asset)
                    .ok()
                    .and_then(|bytes| <[u8; ASSET_ID_LEN]>::try_from(bytes).ok())
                    .ok_or_else(|| CreatureAnimationsError::Asset(row.asset.clone()))?;
                let tags = row
                    .tags
                    .into_iter()
                    .map(|(name, [byte, shift, value])| (name, TagBits { byte, shift, value }))
                    .collect();
                Ok((
                    asset,
                    CreatureAnimation {
                        slice: row.slice,
                        fragments: row.fragments,
                        scopes: row.scopes,
                        actions: row.actions,
                        tags,
                        default_tags: row.default_tags,
                        fragment_ticks: row.fragment_ticks,
                        reaction_paces: row.reaction_paces,
                        reactions: row.reactions,
                        falls: row.falls,
                        grit_windows: row.grit_windows,
                        passes_players: row.passes_players,
                        collider_radius_mm: row.collider_radius_mm,
                        collider_offset_mm: row.collider_offset_mm,
                        collider_line_mm: row.collider_line_mm,
                        collider_heights_mm: row.collider_heights_mm,
                        named_bodies: row.named_bodies,
                        repulsors: row.repulsors,
                        hit_volumes: row.hit_volumes,
                        pose: None,
                        skin_gatherable: row.skin_gatherable,
                    },
                ))
            })
            .collect::<Result<_, CreatureAnimationsError>>()?;
        let mut by_spawned_vitals = HashMap::new();
        for (asset, vitals) in spawned {
            let Some(asset) = hex::decode(&asset)
                .ok()
                .and_then(|bytes| <[u8; ASSET_ID_LEN]>::try_from(bytes).ok())
            else {
                continue;
            };
            for vitals_id in vitals {
                by_spawned_vitals
                    .entry(nw_formats::objectstream::lowercase_crc32(&vitals_id))
                    .or_insert(asset);
            }
        }
        Ok(Self {
            by_asset,
            by_spawned_vitals,
        })
    }

    /// The slice asset the level's spawners spawn for vitals row `vitals_id` (CRC-32 of the
    /// lowercase id; [`CreatureRow::spawned_vitals`]).
    pub fn spawned_slice(&self, vitals_id: u32) -> Option<&[u8; ASSET_ID_LEN]> {
        self.by_spawned_vitals.get(&vitals_id)
    }

    /// Every vitals row (CRC-32 of the lowercase id) with the slice asset its spawners spawn.
    pub fn spawned(&self) -> impl Iterator<Item = (u32, [u8; ASSET_ID_LEN])> + '_ {
        self.by_spawned_vitals
            .iter()
            .map(|(vitals_id, asset)| (*vitals_id, *asset))
    }

    /// The creature of slice asset `asset`, when the table has it.
    pub fn get(&self, asset: &[u8; ASSET_ID_LEN]) -> Option<&CreatureAnimation> {
        self.by_asset.get(asset)
    }

    /// Every creature with its slice asset.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8; ASSET_ID_LEN], &CreatureAnimation)> {
        self.by_asset.iter()
    }

    /// Creatures in the table.
    pub fn len(&self) -> usize {
        self.by_asset.len()
    }

    /// Whether the table is empty.
    pub fn is_empty(&self) -> bool {
        self.by_asset.is_empty()
    }
}

/// Writes `rows` as the table file at `path`, creating parent folders.
///
/// # Errors
///
/// Returns [`CreatureAnimationsError`] when the file cannot be written.
pub fn write_rows(path: &Path, rows: &[CreatureRow]) -> Result<(), CreatureAnimationsError> {
    let io = |source| CreatureAnimationsError::Io {
        path: path.to_path_buf(),
        source,
    };
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(io)?;
    }
    write_atomic(path, &serde_json::to_vec_pretty(rows)?).map_err(io)
}

/// The row of a tag's bits.
pub const fn tag_row(bits: TagBits) -> TagRow {
    [bits.byte, bits.shift, bits.value]
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOAR: &str = "db96d765b50459d98c9e04adaa9c9485";
    /// The boar's `r_R2_F`: 25 frames, its `HitStun` clip at 0.18714666 s.
    const BOAR_R2_PACE: ReactionPace = ReactionPace {
        length_us: 833_333,
        hit_stun_us: 187_147,
    };
    /// A body capsule 0.2 m ahead of the creature's place (the stag's).
    const BOAR_BODY_OFFSET_MM: [i32; 2] = [0, 200];
    /// A body capsule laid along the creature, half its middle line 0.45 m (the earth wolf's).
    const BOAR_BODY_LINE_MM: [i32; 2] = [0, 450];
    const BOAR_REPULSOR: Repulsor = Repulsor {
        middle_mm: [0, 150, 500],
        radius_mm: 650,
    };

    /// the mammoth's
    fn staggered_body() -> NamedBody {
        NamedBody {
            name: "Staggered".to_owned(),
            radius_mm: 1_500,
            offset_mm: Some([0, -2_500]),
            line_mm: Some([0, 500]),
            heights_mm: [-1_506, 1_506],
        }
    }

    fn boar_row() -> CreatureRow {
        CreatureRow {
            asset: BOAR.to_owned(),
            slice: "slices/characters/boar.dynamicslice".to_owned(),
            fragments: vec!["Idle".to_owned(), "Move".to_owned()],
            scopes: vec![
                "FullBody".to_owned(),
                "Additive".to_owned(),
                "LookPose".to_owned(),
            ],
            actions: vec!["Spawn".to_owned(), "Move".to_owned()],
            tags: BTreeMap::from([
                ("Boar".to_owned(), [0, 0, 2]),
                ("Alerted".to_owned(), [0, 5, 1]),
            ]),
            default_tags: vec!["Boar".to_owned()],
            fragment_ticks: BTreeMap::from([
                ("r_Death".to_owned(), vec![Some(88)]),
                ("Alert".to_owned(), vec![Some(56), Some(73), None]),
            ]),
            reaction_paces: BTreeMap::from([("r_R2_F".to_owned(), vec![Some(BOAR_R2_PACE)])]),
            reactions: None,
            falls: Vec::new(),
            grit_windows: BTreeMap::from([(
                "Attack_Gore".to_owned(),
                vec![Some([0, 1_000]), None],
            )]),
            passes_players: false,
            collider_radius_mm: Some(500),
            collider_offset_mm: Some(BOAR_BODY_OFFSET_MM),
            collider_line_mm: Some(BOAR_BODY_LINE_MM),
            collider_heights_mm: Some([0, 1_400]),
            named_bodies: vec![staggered_body()],
            repulsors: vec![BOAR_REPULSOR],
            hit_volumes: Vec::new(),
            skin_gatherable: Some("Boar".to_owned()),
            spawned_vitals: vec!["Boar_Spawned_12".to_owned()],
            weapon_animation_database: None,
        }
    }

    #[test]
    fn a_row_gives_numbers_and_tag_states() {
        let text = serde_json::to_string(&[boar_row()]).expect("json");
        let table = CreatureAnimations::parse(&text).expect("table");
        let asset = <[u8; ASSET_ID_LEN]>::try_from(hex::decode(BOAR).expect("hex")).expect("len");
        assert_eq!(
            table.spawned_slice(nw_formats::objectstream::lowercase_crc32("boar_spawned_12")),
            Some(&asset),
            "the slice its spawners spawn for the row"
        );
        assert_eq!(table.spawned_slice(0), None);
        let boar = table.get(&asset).expect("boar");
        assert_eq!(
            (boar.fragment("Move"), boar.action("Move")),
            (Some(2), Some(2))
        );
        assert_eq!(boar.fragment("Attack_Gore"), None);
        assert_eq!(boar.scope_bit("LookPose"), Some(2));
        assert_eq!(boar.tag_state(&[], &[])[0], 0x02);
        assert_eq!(boar.tag_state(&[], &["Alerted"])[0], 0x22);
        assert_eq!(boar.tag_state(&["Boar"], &[])[0], 0x00);
        assert!(boar.has_tag("Alerted") && !boar.has_tag("Phase_2"));
        assert_eq!(boar.fragment_ticks("r_Death", 0xe9), Some(88));
        assert_eq!(boar.fragment_ticks("Idle", 0), None, "not in the table");
        // Three options: the tail picks one, modulo 3.
        assert_eq!(boar.fragment_ticks("Alert", 3), Some(56));
        assert_eq!(boar.fragment_ticks("Alert", 4), Some(73));
        assert_eq!(boar.fragment_ticks("Alert", 0x8f), None, "a looping option");
        assert_eq!(boar.collider_radius_m(), Some(0.5));
        assert_eq!(boar.collider_offset_m(), [0.0, 0.2]);
        assert_eq!(boar.collider_half_line_m(), [0.0, 0.45]);
        assert_eq!(boar.collider_heights_m(), Some([0.0, 1.4]));
        let [staggered] = boar.named_bodies() else {
            panic!("one named body");
        };
        assert_eq!(*staggered, staggered_body());
        assert_eq!(staggered.radius_m(), 1.5);
        assert_eq!(staggered.offset_m(), [0.0, -2.5]);
        assert_eq!(staggered.half_line_m(), [0.0, 0.5]);
        assert_eq!(staggered.heights_m(), [-1.506, 1.506]);
        assert_eq!(boar.repulsors(), [BOAR_REPULSOR]);
        assert_eq!(BOAR_REPULSOR.middle_m(2.0), [0.0, 0.3, 1.0]);
        assert_eq!(BOAR_REPULSOR.radius_m(2.0), 1.3);
        assert_eq!(boar.reaction_pace("r_R2_F", 0x20), Some(BOAR_R2_PACE));
        assert_eq!(boar.reaction_pace("Alert", 0), None, "no stun clip");
        assert_eq!(boar.grit_window("Attack_Gore", 2), Some([0, 1_000]));
        assert_eq!(
            boar.grit_window("Attack_Gore", 1),
            None,
            "no grit in this option"
        );
        assert_eq!(boar.grit_window("Move", 0), None);
    }

    #[test]
    fn a_table_without_fragment_lengths_still_reads() {
        let text = r#"[{"asset":"db96d765b50459d98c9e04adaa9c9485","slice":"s","fragments":["r_Death"],"scopes":[],"actions":[],"tags":{},"default_tags":[]}]"#;
        let table = CreatureAnimations::parse(text).expect("table");
        let asset = <[u8; ASSET_ID_LEN]>::try_from(hex::decode(BOAR).expect("hex")).expect("len");
        let row = table.get(&asset).expect("row");
        assert_eq!(row.fragment_ticks("r_Death", 0), None);
        assert_eq!(row.collider_radius_m(), None, "no collider radius either");
        assert_eq!(row.collider_offset_m(), [0.0, 0.0], "nor an offset");
        assert_eq!(row.collider_half_line_m(), [0.0, 0.0], "nor a lying line");
        assert_eq!(row.collider_heights_m(), None, "nor its heights");
        assert_eq!(row.named_bodies(), [], "nor a named body");
        assert_eq!(row.repulsors(), [], "nor a repulsor");
    }

    #[test]
    fn a_bad_asset_is_refused() {
        let row = CreatureRow {
            asset: "db96".to_owned(),
            ..boar_row()
        };
        assert!(matches!(
            CreatureAnimations::of_rows(vec![row]),
            Err(CreatureAnimationsError::Asset(_))
        ));
    }

    /// A retail mob's FullBody entry of one fragment: the largest scope time its states carried.
    struct RetailPlay {
        /// The creature slice asset, hex.
        asset: &'static str,
        /// The fragment the entry played.
        fragment: &'static str,
        /// The entry's last byte, which picks the option.
        tail: u8,
        /// The largest scope time (children 28/38, 1/30 s ticks) of the entry.
        ticks: u32,
        /// The mob stayed in the entry past its end, so the scope time stopped at the last tick.
        played_out: bool,
    }

    /// Retail plays of the fragments whose ticks the shared Mannequin reader fix changed
    /// (2026-11-13; `blighted-emu-tools` `scratch-work/guardshow/src/bin/fragticks.rs` over all
    /// 1,195 ledgers of `local-data/capture-index.tsv`). Ledger and start of each play:
    /// bloodbeast `ION---FULL-RUN-201b7a933118afb5` 2908.490 s; damned great axeman
    /// `09-shattered-mountain-19eb69b005537359/99g_msq_sm_freeprisoner-...` 308.570 s; spider
    /// `NH-MSQ-7.2-e2b07100d015b1ed` 362.537 s; Hercyne spider `Gorgon-6820df85e53a6be0`
    /// 654.496 s; Upyr thrall grunt `12-2-nighthaven-420c3fb8288cc0a2/quest_18031-...`
    /// 318.074 s; swamp fiend `05-Garden_of_Genesis-58d803fc3701e708` 206.017 s; flame grunt
    /// `Hatchery-ddd73429b051c23c` 407.348 s; twin jesters `ION---FULL-RUN-201b7a933118afb5`
    /// 969.387 s; fire naga `10-Empyrean_Forge-af76ac3a945e1721/EXP-Empyrian-Forge-M1`
    /// 677.552 s; risen `01-Amrine_Excavation-7f9a78dd54b66ed2` 101.573 s. The whole-tick rule
    /// (combat helper A7, the same sweep): damned swordsman
    /// `06-great-cleave-b543aedabd76e9a7/99d_msq_08_thorpefight-...` 108.538 and 116.056 s;
    /// withered grunt `03-Smuggler-s-Ring-Circuit-Complete-d5f5ea88cef84010/...-Divers-Bluff-Rally`
    /// 115.133 s.
    const RETAIL_PLAYS: [RetailPlay; 13] = [
        // `Attack_Slash_Overhead`: the first blend's ExitTime 1.5025 s, then a clip chained to
        // the clip before (ExitTime -1). The table before the fix: 116 ticks.
        RetailPlay {
            asset: "548ff45fcc795a48a0468cc44bf1dfd4",
            fragment: "Attack_Slash_Overhead",
            tail: 155,
            ticks: 161,
            played_out: true,
        },
        // `POI_Patrol_Fidget` (`2H_Melee` entries): one clip, then an empty clip of ExitTime -1
        // that ends the fragment when the clip ends (`AnimClip::chained_end`).
        RetailPlay {
            asset: "2adfbcb03e2355ab8b6c0030aece4140",
            fragment: "POI_Patrol_Fidget",
            tail: 108,
            ticks: 235,
            played_out: true,
        },
        // Before the fix: 100.
        RetailPlay {
            asset: "96f792d1fbe5545b95f3b484f8fa1dda",
            fragment: "Fidget",
            tail: 199,
            ticks: 101,
            played_out: true,
        },
        // Before the fix: 66 (the first blend's ExitTime 0.0112 s was left out).
        RetailPlay {
            asset: "99e9772feceb549b9c4338c50131077a",
            fragment: "Attack_Stab",
            tail: 113,
            ticks: 67,
            played_out: true,
        },
        // Before the fix: 109.
        RetailPlay {
            asset: "889a1f9064865a3cb8f69cf2a8170531",
            fragment: "Attack_BattleScreech",
            tail: 118,
            ticks: 110,
            played_out: true,
        },
        // Before the fix: no option of known length.
        RetailPlay {
            asset: "a8c7c532c30d53408cd887a5b58adb1d",
            fragment: "Alert_Turn",
            tail: 12,
            ticks: 43,
            played_out: true,
        },
        // Before the fix: 45 ticks, short of the 69 retail played.
        RetailPlay {
            asset: "22ecbab2ef425ee1b53d44e43e68b755",
            fragment: "Spawn",
            tail: 73,
            ticks: 69,
            played_out: false,
        },
        // Before the fix: 52.
        RetailPlay {
            asset: "9f30668ec4e2504197019c68330e462b",
            fragment: "GoneInSmoke_End",
            tail: 223,
            ticks: 64,
            played_out: false,
        },
        // Before the fix: 88.
        RetailPlay {
            asset: "7a10b72b0f9658dc9d681f66c93108e8",
            fragment: "Attack_Multi_Fire_Shot",
            tail: 126,
            ticks: 91,
            played_out: false,
        },
        // `POI_Patrol_Fidget` (`1H_Melee` entries): one clip, then an empty clip at `ExitTime`
        // 5 s (6.6999998 s): the last tick before the end, 149 (200); the table had 150 (201).
        RetailPlay {
            asset: "951489b2be9a52bab140276140b09494",
            fragment: "POI_Patrol_Fidget",
            tail: 161,
            ticks: 149,
            played_out: true,
        },
        RetailPlay {
            asset: "951489b2be9a52bab140276140b09494",
            fragment: "POI_Patrol_Fidget",
            tail: 46,
            ticks: 200,
            played_out: true,
        },
        // `Fidget` (the pain option): 150 frames at speed 1.25, a length a hair past 4 s in f32.
        RetailPlay {
            asset: "1c14682cf7a45b8291fb5b8703b9e437",
            fragment: "Fidget",
            tail: 2,
            ticks: 120,
            played_out: true,
        },
        // Before the fix: 31.
        RetailPlay {
            asset: "497a0037653a53cc9b2677b2da932ade",
            fragment: "Alert_Turn",
            tail: 113,
            ticks: 43,
            played_out: false,
        },
    ];

    #[test]
    #[ignore = "needs the build 25810808 content in NW_CONTENT_DIR"]
    fn the_built_fragment_ticks_hold_the_retail_scope_times() {
        // Observed (the same sweep): a retail scope time stops at the fragment's last tick (the
        // spider's `Fidget` and the great axeman's `POI_Patrol_Fidget` stay at it while the
        // entry holds). A play the mob left early only bounds the length from below.
        let table = CreatureAnimations::load(&crate::layout::repo_layout()).expect("table");
        for play in &RETAIL_PLAYS {
            let asset =
                <[u8; ASSET_ID_LEN]>::try_from(hex::decode(play.asset).expect("hex")).expect("len");
            let ticks = table
                .get(&asset)
                .and_then(|creature| creature.fragment_ticks(play.fragment, play.tail))
                .expect(play.fragment);
            if play.played_out {
                assert_eq!(ticks, play.ticks, "{} {}", play.asset, play.fragment);
            } else {
                assert!(
                    ticks >= play.ticks,
                    "{} {}: {ticks}",
                    play.asset,
                    play.fragment
                );
            }
        }
    }
}
