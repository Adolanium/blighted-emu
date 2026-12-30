// SPDX-License-Identifier: AGPL-3.0-or-later
//! The doors of the open world's locked interact plots: a level plot whose script shows an
//! interact door slice as locked or open to each player by an achievement (door study
//! 2026-11-12 and 2026-11-29, [`nw_messages::door`]).
//!
//! **The plot** (Observed, the client level and datasheets of build 25810808): the level places
//! the capital `Master_Locked_Interact_Gatherable` with the variant `CrownChamber_LightsHope` at
//! (7927.44, 2749.64, 92.45), and the variation table `LockedInteractGatherables`
//! (`javelindata_variations_locked_interact_gatherables`) gives that variant the slice
//! `slices/WorldEvents/MonarchsBluffs/CrownChamberDoor/IO_LightsHope_CrownChamberDoor` and the
//! achievement `12A_MB_Daggers_Complete` (set by the task `12A_MSQ_20_CollectCrown_Daggers_Collected`
//! of the quest Broken Oath).
//!
//! **The door** (Observed, retail `12a_msq_20_collectcrown` 123.437 s, `Playthrough_Part_01`
//! 5352.982 s, `12a_side_08_gatherfangs` 104.799 s, `12a_side_09_collectglass` 175.076 s; the
//! group read from its slot byte, `1f 05` at 123.437 s): a spawn group of five members, in this
//! order: the gatherable controller in state 4 (`Healthy`) on component 2, a card of the door
//! slice with a dynamic `GdeRef`, the door `Closed` on component 9, the position of the plot
//! capital on component 1 (x, y and height step to the step, the capital's rotation) and the
//! interact state `Enabled` off on component 5. Nothing of it changes while the player sees it;
//! the slot stops when the player leaves (499.522 s). Every player near gets it: in
//! `12a_msq_20_collectcrown` the door came at 123.437 s and the player's dagger task ended at
//! 291.70 s.
//!
//! **The plot capital** (Observed, `12a_msq_20_collectcrown` 129.039 s to 499.522 s,
//! `Playthrough_Part_01` 5359.120 s and 5398.915 s to 5938.840 s: present at each of the four
//! door uses of the two ledgers): a level entity, a card of the level form (no asset; the
//! capital's id) and before it one member, the slayer script state of the capital's component 3
//! whose `spawnedEntityIdsBySpawnerId` (version 3) has one entry: the spawner
//! `InteractGatherable` (CRC-32 `f6bd5b30`) and the door's entity id (the first 8 bytes of the
//! door's `GdeRef`). The client's script `LockedInteractGatherable` (`FUN_1402d2500`) finds the
//! door by that entry and sets it `Locked` or `Healthy` for its own player from the row's
//! achievement; the server sends no achievement name (no retail envelope holds it) and no
//! other state. The `Healthy` child of the slice holds the door use, the `Locked` child the
//! text `@12A_MSQ_20_Door_Interact_Locked`.
//!
//! Bug, game VM 2026-11-29: the server sent the door only, and only after the achievement. Two
//! players with the seals stood at the door; the client showed the barrier, offered no use and
//! sent no request. Retail differs in the plot capital's state: without it the client's script
//! has no door to set (Inferred as the cause: the root interact state stays off).
//!
//! The player opens the door with interaction kind 67 (`TeleportToOtherSideOfDoor`, name
//! `@12A_MSQ_20_Door_Interact`) at 337.881 s and again from the inside at 469.224 s; the server
//! accepts each with 3743 status 1 and the name 24 ms later ([`super::travel`] answers the
//! kind) and puts the player on the other side with its next own state
//! ([`nw_world::door_frames`]); the task `12A_MSQ_20_CollectCrown_UnlockDoor` (a `TaskTriggerArea`
//! `12A_EnterSanctum`) counts the entry.
//!
//! Observed: the door's `GdeRef` was the same in the three Monarch's Bluffs ledgers of one world
//! and another in `Playthrough_Part_01`: one id per plot and world, the same for every viewer
//! and session. This server makes it from the plot's index ([`dynamic_ref`]). The retail card of
//! the capital ends with the phase id of its sector; this server's level entities take the zero
//! phase ([`gde_ref_of`]).
//!
//! Inferred: both entities show by the view radius. Retail showed the capital later than the
//! door and stopped it sooner (a smaller radius, its size Unknown).
//!
//! Not built: the other rows of the table (`IO_CorbenicCastle_CrownChamberDoor_Active`, the
//! Season 2 egg chamber, temple, map room and chest room doors, `IO_0601_DirtHoleB`): no retail
//! capture shows their spawn group, so their components are Unknown; their plots stay level
//! objects only. The server does not check the achievement at a door use.

use nw_content::Tables;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::position::{PositionInTheWorldReplicatedState, Rotation, WorldPosition};
use nw_messages::{
    BundleGroup, BundleMember, DoorComponentState, DoorState, GatherableControllerState,
    GdeMetadataReplicatedState, HEALTHY_GATHERABLE, InteractState, MemberState,
};
use nw_sim_core::Position;
use nw_world::capitals::capital_id;
use nw_world::records::Capital;

use super::crafting::{CARD_COMPONENT, dynamic_ref};
use super::encounter_roots::card;
use super::level_scripts::spawned_member;
use super::slots::Slot;
use nw_messages::entity_ids::gde_ref_of;
use nw_world::door_frames::DoorFrame;

/// The entity numbers of the locked plots start here: each plot has [`PLOT_ENTITIES`] numbers
/// in a row, its door and then its capital. Keys are never sent; they stay above every other
/// entity range.
pub(super) const LOCKED_DOOR_ENTITY_BASE: u64 = 1 << 46;
/// The entity numbers of one plot.
const PLOT_ENTITIES: u64 = 2;
/// The place of the plot capital among a plot's entity numbers (the door is 0, so a view sorted
/// by number sends the door first, as retail did).
const CAPITAL_ENTITY: u64 = 1;
/// Names the ids this server makes for locked plot doors ("lockdoor").
const LOCKED_DOOR_NAMESPACE: u64 = 0x6c6f_636b_646f_6f72;
/// The part of the variation table's pak path that names the locked interact table.
const LOCKED_TABLE_PATH: &str = "variations_locked_interact_gatherables";
/// The slice name of the level capital of a locked plot (Observed).
const LOCKED_PLOT_SLICE: &str = "Master_Locked_Interact_Gatherable";
/// The component of the plot capital's slayer script (Observed: retail member `03 a2 34`; the
/// slice `master_locked_interact_gatherable` has its script component at index 3).
const PLOT_SCRIPT_COMPONENT: u64 = 3;
/// The child entity of the plot slice that spawns the door: the key of the spawned list is the
/// CRC-32 of its lowercase name (Observed: `f6bd5b30`).
const DOOR_SPAWNER: &str = "InteractGatherable";

/// The retail spawn group layout of one door slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DoorLayout {
    /// The slice's pak path, lowercase with `/`.
    slice: &'static str,
    /// The slice's asset id.
    asset: [u8; 16],
    /// The component of the gatherable controller.
    gatherable: u64,
    /// The component of the position.
    position: u64,
    /// The component of the interact state, and its `Enabled`.
    interact: u64,
    interact_enabled: bool,
    /// The component of the door.
    door: u64,
}

/// The door slices whose spawn group a retail capture shows (Observed: see the module notes).
const DOOR_LAYOUTS: [DoorLayout; 1] = [DoorLayout {
    slice: "slices/worldevents/monarchsbluffs/crownchamberdoor/io_lightshope_crownchamberdoor.dynamicslice",
    asset: [
        0x86, 0xe8, 0x00, 0x65, 0xc0, 0xbb, 0x59, 0xc6, 0x9f, 0xc5, 0xbe, 0x54, 0x6b, 0xa9, 0x5f,
        0x02,
    ],
    gatherable: 2,
    position: 1,
    interact: 5,
    interact_enabled: false,
    door: 9,
}];

/// One row of the locked interact table: the plot variant, the slice it shows and the
/// achievement the client's script needs to show the slice open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedRow {
    /// `VariantID`.
    pub variant: String,
    /// The slice's pak path.
    pub slice: String,
    /// The achievement.
    pub achievement: String,
}

/// One locked plot: its door and its capital.
#[derive(Debug, Clone, PartialEq)]
struct LockedDoor {
    /// Where it stands.
    position: Position,
    /// The `GdeRef` of its door, which a door use names.
    door_ref: [u8; nw_messages::RAW_ID_LEN],
    /// The frame a pass of its door lands by.
    frame: DoorFrame,
    /// The spawn group members of the door.
    door: Vec<BundleMember>,
    /// The spawn group members of the plot capital.
    capital: Vec<BundleMember>,
}

/// The doors of the level's locked plots whose slice has a retail layout.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LockedDoors {
    doors: Vec<LockedDoor>,
}

/// The rows of the locked interact table among `tables`: each with a variant, a slice and an
/// achievement.
pub fn locked_rows(tables: &Tables) -> Vec<LockedRow> {
    tables
        .variation_data
        .iter()
        .filter(|table| table.source_path.to_lowercase().contains(LOCKED_TABLE_PATH))
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            Some(LockedRow {
                variant: row.variant_id.clone()?,
                slice: row.interact_gatherable_slice.clone()?,
                achievement: row.required_achievement_conditional.clone()?,
            })
        })
        .collect()
}

/// The pak path `path` in the form of [`DoorLayout::slice`].
fn normal_path(path: &str) -> String {
    path.replace('\\', "/").to_lowercase()
}

/// The spawn group members of a door of `layout` at `capital` with the id `gde_ref`, in the
/// retail order.
fn door_members(
    layout: &DoorLayout,
    capital: &Capital,
    gde_ref: [u8; nw_messages::RAW_ID_LEN],
) -> Vec<BundleMember> {
    let [x, y, z] = capital.position;
    vec![
        BundleMember {
            component: layout.gatherable,
            state: MemberState::GatherableController(GatherableControllerState {
                gatherable_state: Some(HEALTHY_GATHERABLE),
            }),
        },
        card(layout.asset, gde_ref),
        BundleMember {
            component: layout.door,
            state: MemberState::Door(DoorComponentState::of(DoorState::Closed)),
        },
        BundleMember {
            component: layout.position,
            state: MemberState::Position(PositionInTheWorldReplicatedState {
                position: WorldPosition::from_metres(x, y, z),
                rotation: Some(Rotation::of_quaternion(capital.rotation)),
                scale: None,
            }),
        },
        BundleMember {
            component: layout.interact,
            state: MemberState::Interact(InteractState {
                enabled: Some(layout.interact_enabled),
                has_interactors: None,
            }),
        },
    ]
}

/// The spawn group members of the plot capital with the id `capital` whose spawner made the
/// door `door_ref`, in the retail order: the script state that names the door, then the level
/// card. `None` when the list does not encode.
fn capital_members(
    capital: u64,
    door_ref: [u8; nw_messages::RAW_ID_LEN],
) -> Option<Vec<BundleMember>> {
    let door = (
        lowercase_crc32(DOOR_SPAWNER),
        nw_messages::facet_of_raw_id(&door_ref),
    );
    Some(vec![
        spawned_member(PLOT_SCRIPT_COMPONENT, vec![door])?,
        BundleMember {
            component: CARD_COMPONENT,
            state: MemberState::GdeMetadata(GdeMetadataReplicatedState {
                asset: None,
                gde_ref: Some(gde_ref_of(capital)),
            }),
        },
    ])
}

impl LockedDoors {
    /// The doors of the locked plots among `capitals` whose variant has a row in `rows` and
    /// whose row's slice has a retail layout.
    pub fn build(capitals: &[Capital], rows: &[LockedRow]) -> Self {
        let doors = capitals
            .iter()
            .filter(|capital| {
                capital
                    .slice_name
                    .rsplit(['/', '\\'])
                    .next()
                    .is_some_and(|name| name.eq_ignore_ascii_case(LOCKED_PLOT_SLICE))
            })
            .filter_map(|capital| {
                let variant = capital.variant_name.as_deref()?;
                let row = rows.iter().find(|row| row.variant == variant)?;
                let slice = normal_path(&row.slice);
                let layout = DOOR_LAYOUTS.iter().find(|layout| layout.slice == slice)?;
                Some((capital, capital_id(&capital.id)?, layout))
            })
            .enumerate()
            .filter_map(|(index, (capital, id, layout))| {
                let [x, y, z] = capital.position;
                let door_ref = dynamic_ref(LOCKED_DOOR_NAMESPACE, index);
                Some(LockedDoor {
                    position: Position { x, y, z },
                    door_ref,
                    frame: DoorFrame::of_capital(capital.position, capital.rotation),
                    door: door_members(layout, capital, door_ref),
                    capital: capital_members(id, door_ref)?,
                })
            })
            .collect();
        Self { doors }
    }

    /// How many doors the level has.
    pub fn len(&self) -> usize {
        self.doors.len()
    }

    /// Whether the level has no door.
    pub fn is_empty(&self) -> bool {
        self.doors.is_empty()
    }

    /// The entity numbers of the plots within `radius_m` of `at` (across the ground): of each,
    /// its door and then its capital.
    pub(super) fn numbers_near(&self, at: Position, radius_m: f32) -> impl Iterator<Item = u64> {
        self.doors
            .iter()
            .enumerate()
            .filter(move |(_, door)| door.position.horizontal_distance(at) <= radius_m)
            .flat_map(|(index, _)| {
                let first = LOCKED_DOOR_ENTITY_BASE + PLOT_ENTITIES * index as u64;
                first..first + PLOT_ENTITIES
            })
    }

    /// The frame of the plot door that a door use names with `gde_ref` ([`DoorFrame`]).
    pub(super) fn frame_of(&self, gde_ref: &[u8; nw_messages::RAW_ID_LEN]) -> Option<DoorFrame> {
        self.doors
            .iter()
            .find(|door| door.door_ref == *gde_ref)
            .map(|door| door.frame)
    }

    /// The spawn group of plot entity `number` for a viewer whose slot `slot` is new; a plot
    /// never changes, so a held slot gets nothing.
    pub(super) fn group(&self, number: u64, slot: Slot) -> Option<BundleGroup> {
        let entity = number.checked_sub(LOCKED_DOOR_ENTITY_BASE)?;
        let door = self
            .doors
            .get(usize::try_from(entity / PLOT_ENTITIES).ok()?)?;
        let members = if entity % PLOT_ENTITIES == CAPITAL_ENTITY {
            &door.capital
        } else {
            &door.door
        };
        slot.new.then(|| BundleGroup {
            interest: u64::from(slot.interest),
            members: members.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::position::RotationComponent;

    use super::*;

    /// The retail door's id (`12a_msq_20_collectcrown`), for a group test.
    const GDE_REF: [u8; nw_messages::RAW_ID_LEN] = [7; nw_messages::RAW_ID_LEN];
    /// The retail member bodies of the crown chamber door (Observed, 123.437 s): gatherable
    /// controller, door and interact, each the whole member.
    const RETAIL_GATHERABLE: &str = "020c010104";
    const RETAIL_INTERACT: &str = "05b22d010100";
    const RETAIL_DOOR: &str = "099a24010101";
    /// The members of the retail door group: gatherable controller, card, door, position and
    /// interact (4 of 4 ledgers, read from the slot byte).
    const RETAIL_MEMBERS: usize = 5;
    /// The retail door's `GdeRef` and the script member of its plot capital, the whole member
    /// (Observed, `12a_msq_20_collectcrown` 123.437 s and 129.039 s).
    const RETAIL_DOOR_REF: [u8; nw_messages::RAW_ID_LEN] = [
        0xfc, 0x5e, 0x8d, 0x70, 0xcc, 0xf5, 0xc4, 0x99, 0xfa, 0x01, 0x1d, 0x41, 0x23, 0x25, 0xe2,
        0x14,
    ];
    const RETAIL_CAPITAL_SCRIPT: &str = "03a234010400010301f6bd5b3099c4f5cc708d5efc";
    /// The retail card of the plot capital without its phase id (Observed, 129.039 s): the
    /// level form and the capital's id.
    const RETAIL_CAPITAL_CARD: &str = "000a0102cbdc129bca8fcee2";
    /// The members of the retail capital group: script and card.
    const CAPITAL_MEMBERS: usize = 2;
    /// The retail position: x, y, height step and the rotation's z.
    const RETAIL_X: f32 = 7927.443;
    const RETAIL_Y: f32 = 2749.6392;
    const RETAIL_Z_RAW: u16 = 6005;
    const RETAIL_ROTATION_Z: u16 = 9597;
    /// The achievement of the crown chamber plot.
    const DAGGERS: &str = "12A_MB_Daggers_Complete";
    /// The id of the crown chamber plot's capital in the open world's world file.
    const CROWN_CAPITAL: &str = "6ba512ee-59e3-4fe7-896b-9d24c2f1932e";
    /// A view radius for the tests.
    const RADIUS_M: f32 = 100.0;

    /// The level capital of the crown chamber plot as the world file holds it (Observed:
    /// `12mb04_props.capitals.json`, id `6ba512ee-...`, rotation (0, 0, -0.70710677,
    /// 0.70710677): -90 degrees about the up axis, the retail door's z 9597).
    fn crown_plot() -> Capital {
        let half_yaw = -std::f32::consts::FRAC_PI_4;
        Capital {
            id: CROWN_CAPITAL.into(),
            position: [7927.443, 2749.6392, 92.4478],
            rotation: [0.0, 0.0, half_yaw.sin(), half_yaw.cos()],
            scale: None,
            slice_name: LOCKED_PLOT_SLICE.into(),
            variant_name: Some("CrownChamber_LightsHope".into()),
            slice_asset_id: String::new(),
        }
    }

    fn crown_row() -> LockedRow {
        LockedRow {
            variant: "CrownChamber_LightsHope".into(),
            slice: r"slices\WorldEvents\MonarchsBluffs\CrownChamberDoor\IO_LightsHope_CrownChamberDoor.dynamicslice".into(),
            achievement: DAGGERS.into(),
        }
    }

    fn encoded(member: &BundleMember) -> String {
        hex::encode(member.encode().expect("encode"))
    }

    #[test]
    fn the_crown_door_spawns_with_the_retail_states_at_its_plot() {
        let plot = crown_plot();
        let members = door_members(&DOOR_LAYOUTS[0], &plot, GDE_REF);
        assert_eq!(members.len(), RETAIL_MEMBERS);
        assert_eq!(encoded(&members[0]), RETAIL_GATHERABLE);
        assert!(matches!(
            &members[1].state,
            MemberState::GdeMetadata(card)
                if card.asset.is_some_and(|asset| asset.id == DOOR_LAYOUTS[0].asset)
                    && card.gde_ref == Some(GDE_REF)
        ));
        assert_eq!(encoded(&members[2]), RETAIL_DOOR);
        assert_eq!(encoded(&members[4]), RETAIL_INTERACT);
        let MemberState::Position(PositionInTheWorldReplicatedState {
            position: Some(position),
            rotation: Some(rotation),
            ..
        }) = &members[3].state
        else {
            panic!("a position");
        };
        assert!((position.x - RETAIL_X).abs() < 0.01);
        assert!((position.y - RETAIL_Y).abs() < 0.01);
        assert!(
            position.z_raw.abs_diff(RETAIL_Z_RAW) <= 1,
            "{}",
            position.z_raw
        );
        let RotationComponent::Value(z) = rotation.components[2] else {
            panic!("a turn about the up axis");
        };
        assert!(z.abs_diff(RETAIL_ROTATION_Z) <= 8, "{z}");
        assert!(!rotation.w_negative);
    }

    #[test]
    fn the_plot_capital_names_its_door_as_retail() {
        let capital = capital_id(CROWN_CAPITAL).expect("a capital id");
        let members = capital_members(capital, RETAIL_DOOR_REF).expect("members");
        assert_eq!(members.len(), CAPITAL_MEMBERS);
        assert_eq!(encoded(&members[0]), RETAIL_CAPITAL_SCRIPT);
        let card = encoded(&members[1]);
        assert!(card.starts_with(RETAIL_CAPITAL_CARD), "{card}");
    }

    #[test]
    fn a_player_near_sees_the_door_and_then_its_capital() {
        let doors = LockedDoors::build(&[crown_plot()], &[crown_row()]);
        assert_eq!(doors.len(), 1);
        let at = Position {
            x: RETAIL_X,
            y: RETAIL_Y + 10.0,
            z: 92.0,
        };
        let near: Vec<u64> = doors.numbers_near(at, RADIUS_M).collect();
        assert_eq!(
            near,
            [
                LOCKED_DOOR_ENTITY_BASE,
                LOCKED_DOOR_ENTITY_BASE + CAPITAL_ENTITY
            ]
        );
        let far = Position {
            x: RETAIL_X + 2.0 * RADIUS_M,
            ..at
        };
        assert_eq!(doors.numbers_near(far, RADIUS_M).count(), 0);
    }

    #[test]
    fn a_new_slot_gets_the_group_and_a_held_one_nothing() {
        let doors = LockedDoors::build(&[crown_plot()], &[crown_row()]);
        let new = Slot {
            interest: 31,
            new: true,
        };
        let door = doors.group(LOCKED_DOOR_ENTITY_BASE, new).expect("a group");
        assert_eq!(door.interest, 31);
        assert_eq!(door.members.len(), RETAIL_MEMBERS);
        let capital = doors
            .group(LOCKED_DOOR_ENTITY_BASE + CAPITAL_ENTITY, new)
            .expect("a group");
        assert_eq!(capital.members.len(), CAPITAL_MEMBERS);
        // The capital's script names the entity id of the door this server made.
        let MemberState::GdeMetadata(card) = &door.members[1].state else {
            panic!("the door's card");
        };
        let door_ref = card.gde_ref.expect("a door id");
        let named = capital_members(capital_id(CROWN_CAPITAL).expect("an id"), door_ref);
        assert_eq!(Some(capital.members), named);
        // A use of the door finds its frame by the id of that card.
        assert!(doors.frame_of(&door_ref).is_some());
        assert!(doors.frame_of(&RETAIL_DOOR_REF).is_none());
        let held = Slot { new: false, ..new };
        assert!(doors.group(LOCKED_DOOR_ENTITY_BASE, held).is_none());
        assert!(
            doors
                .group(LOCKED_DOOR_ENTITY_BASE + CAPITAL_ENTITY, held)
                .is_none()
        );
        assert!(
            doors
                .group(LOCKED_DOOR_ENTITY_BASE + PLOT_ENTITIES, new)
                .is_none()
        );
    }

    #[test]
    fn a_plot_without_a_row_or_a_retail_layout_has_no_door() {
        let other = LockedRow {
            slice: r"slices\WorldEvents\Seasons\Season_02\IO_Season_02_Temple_Door.dynamicslice"
                .into(),
            ..crown_row()
        };
        assert!(LockedDoors::build(&[crown_plot()], &[other]).is_empty());
        let unnamed = Capital {
            variant_name: None,
            ..crown_plot()
        };
        assert!(LockedDoors::build(&[unnamed], &[crown_row()]).is_empty());
    }

    #[test]
    #[ignore = "needs the build 25810808 content bundle in NW_CONTENT_DIR"]
    fn the_game_tables_give_the_crown_plot_its_slice_and_achievement() {
        let bundle =
            nw_content::ContentBundle::load(&nw_content::layout::repo_layout()).expect("bundle");
        let rows = locked_rows(&bundle.tables);
        let row = rows
            .iter()
            .find(|row| row.variant == "CrownChamber_LightsHope")
            .expect("the crown chamber row");
        assert_eq!(normal_path(&row.slice), DOOR_LAYOUTS[0].slice);
        assert_eq!(row.achievement, DAGGERS);
    }
}

#[cfg(all(test, feature = "local-data"))]
mod retail_tests {
    use nw_content::ContentBundle;
    use nw_content::layout::repo_layout;
    use nw_messages::position::RotationComponent;
    use nw_world::dungeon_scripts::OPEN_WORLD_LEVEL;
    use nw_world::records::WorldFile;

    use super::*;

    /// The retail crown chamber door's rotation z (`12a_msq_20_collectcrown` 123.437 s).
    const RETAIL_ROTATION_Z: u16 = 9597;
    /// The id in the retail card of the crown chamber's plot capital (129.039 s).
    const RETAIL_CAPITAL_ID: [u8; 8] = [0xcb, 0xdc, 0x12, 0x9b, 0xca, 0x8f, 0xce, 0xe2];

    #[test]
    fn a_pass_of_the_real_crown_door_lands_where_retail_put_the_player() {
        let layout = repo_layout();
        let bundle = ContentBundle::load(&layout).expect("bundle");
        let level = WorldFile::load(&layout, OPEN_WORLD_LEVEL).expect("world");
        let doors = LockedDoors::build(&level.capitals, &locked_rows(&bundle.tables));
        let [door] = doors.doors.as_slice() else {
            panic!("one crown chamber door: {}", doors.doors.len());
        };
        let frame = doors.frame_of(&door.door_ref).expect("its frame");
        // Retail `12a_msq_20_collectcrown`: the own place at the use (337.881 s) and the place
        // of the server's own state 68 ms later.
        let to = frame.other_side(Position {
            x: 7928.93,
            y: 2749.46,
            z: 92.56,
        });
        assert!(
            (to.x - 7924.443).abs() < 0.01 && (to.y - 2749.4614).abs() < 0.01,
            "{to:?}"
        );
    }

    #[test]
    fn the_crown_plot_capital_takes_the_retail_card_id_from_its_world_file_capital() {
        let layout = repo_layout();
        let bundle = ContentBundle::load(&layout).expect("bundle");
        let level = WorldFile::load(&layout, OPEN_WORLD_LEVEL).expect("world");

        let doors = LockedDoors::build(&level.capitals, &locked_rows(&bundle.tables));
        let cards: Vec<[u8; nw_messages::RAW_ID_LEN]> = doors
            .doors
            .iter()
            .flat_map(|door| &door.capital)
            .filter_map(|member| match &member.state {
                MemberState::GdeMetadata(card) => card.gde_ref,
                _ => None,
            })
            .collect();
        let [card] = cards.as_slice() else {
            panic!("one crown chamber plot: {}", cards.len());
        };
        assert!(card.starts_with(&RETAIL_CAPITAL_ID), "{card:02x?}");
    }

    #[test]
    fn the_crown_door_takes_the_retail_turn_from_its_world_file_capital() {
        let layout = repo_layout();
        let bundle = ContentBundle::load(&layout).expect("bundle");
        let level = WorldFile::load(&layout, OPEN_WORLD_LEVEL).expect("world");

        let doors = LockedDoors::build(&level.capitals, &locked_rows(&bundle.tables));
        let rotations: Vec<&Rotation> = doors
            .doors
            .iter()
            .flat_map(|door| &door.door)
            .filter_map(|member| match &member.state {
                MemberState::Position(PositionInTheWorldReplicatedState {
                    rotation: Some(rotation),
                    ..
                }) => Some(rotation),
                _ => None,
            })
            .collect();
        let [rotation] = rotations.as_slice() else {
            panic!("one crown chamber door: {}", rotations.len());
        };
        assert_eq!(
            rotation.components[2],
            RotationComponent::Value(RETAIL_ROTATION_Z)
        );
        assert!(!rotation.w_negative);
    }
}
