// SPDX-License-Identifier: AGPL-3.0-or-later
//! The state a replicated component of a slice sends when its entity spawns, from the fields of
//! the slice ([`rest_state`]). A component whose first state holds live values (ids, clock times,
//! users, health) has none here; the server that spawns the entity writes it.
//!
//! Observed (build 25810808), the value retail sends for the component of the same number:
//!
//! - a delayed event starts at the spawn when it has `m_startDelayOnInit` and its entity is
//!   active: its delay `m_timeDelaySeconds`, not completed; every other one has not started
//!   (delay 0, not completed);
//! - a damage receiver does not block and has its `m_blockWeaponSlotAlias`;
//! - a gatherable controller has its own state, 4 (`Healthy`) as a rule;
//! - `AlignToTerrain` sends the greater of 1 and `m_alignmentMode`;
//! - an event timeline is at index 0, status 2 when it has `m_triggerOnInit`, else 1;
//! - a timeline whose `Environment` is 2 (client and server) sends empty lists, one of 3 or 4
//!   (server controlled, server strict) one sequence: it plays from 0 when it has
//!   `RunOnActivate` and its entity is active, else it stands at 0; 0 and 1 send nothing;
//! - a beam attack sends one empty element per `m_beamData` entry;
//! - a buildable has its `m_initialState` and no resource given yet, a placement obstruction
//!   whether it has a completion obstruction, a territory interface that its references are set;
//! - a buildable grid sends each point of its sides (front, back, right, left), numbered from 1
//!   on each side, active when it is at one of the grid's heights;
//! - a projectile spawner has its `m_curAmmo` when it has `m_usesAmmo`, else none;
//! - a slayer script names none of its spawned entities yet;
//! - a transform link has an empty entry per joint: the ids of what hangs there come later;
//! - an ownership names no owner and the rule `m_initialPermissionRule`, or the first that its
//!   `m_canBe...` fields allow.

use nw_content::variation_rows::VariationRows;
use nw_formats::objectstream::{Element, lowercase_crc32};
use nw_messages::keyed_list::KeyedList;
use nw_messages::player_components::ALIGN_TO_TERRAIN_TYPE_INDEX;
use nw_messages::temporary_affiliation::{Affiliation, TemporaryAffiliationState};
use nw_messages::timeline_state::{TIMELINE_TYPE_INDEX, TimelineState};
use nw_messages::transform_links::{TRANSFORM_LINK_TYPE_INDEX, transform_links};
use nw_messages::turrets::{PROJECTILE_SPAWNER_TYPE_INDEX, ProjectileSpawnerState};
use nw_messages::variation_state::{VARIATION_TYPE_INDEX, variation_body};
use nw_messages::{
    BuildableControllerState, BuildableGridState, BundleMember, ContainerState,
    DamageReceiverState, DelayedEventState, DoorComponentState, DoorState, FullList,
    GatherableControllerState, GridSide, InteractState, MemberState, MessageError, OwnershipState,
    PlacementObstructionState, ReplicatedList, TerritoryInterfaceState,
};
use nw_world::prefab_slices::{
    ALIGN_TO_TERRAIN, DAMAGE_RECEIVER, DELAYED_EVENT, GATHERABLE_CONTROLLER, PROJECTILE_SPAWNER,
};
use nw_world::slice_components::ReplicatedComponent;
use nw_world::stations::{BUILDABLE_GRID, GRID_SIDES, OWNERSHIP};
use nw_world::travel_slices::descendants;

use crate::extra_members::BEAM_ATTACK_TYPE_INDEX;

pub(crate) type ComponentClass = [u8; 16];

pub(crate) const fn uuid(value: u128) -> ComponentClass {
    value.to_be_bytes()
}

/// The timeline component (member class 1647).
pub const TIMELINE: ComponentClass = uuid(0x711f_015c_c03b_4735_8c69_b21a_224e_f2dd);
/// The event timeline component (member class 363).
pub const EVENT_TIMELINE: ComponentClass = uuid(0x7d6d_2ac4_0e0d_4717_9ec1_415b_7002_eb97);
/// The beam attack component (member class 2947).
pub const BEAM_ATTACK: ComponentClass = uuid(0xd381_0aaa_e459_4b0b_aa87_4bd5_3580_6c7a);
/// The interact component (member class 2930).
pub const INTERACT: ComponentClass = uuid(0xb690_45a3_a129_4334_bdfb_069c_18cc_84a2);
/// The reading interaction of a lore note.
pub const READING_INTERACTION: ComponentClass = uuid(0xb18c_9858_cbe8_4f24_8622_891f_2804_ff7d);
/// The buildable controller (member class 1594).
pub const BUILDABLE_CONTROLLER: ComponentClass = uuid(0x359f_8468_0483_46ee_b1d4_beb7_5c10_48fd);
/// The placement obstruction (member class 2187).
pub const PLACEMENT_OBSTRUCTION: ComponentClass = uuid(0xfecc_8785_5d77_7138_0bdf_573d_e220_d90e);
/// The territory interface (member class 1746).
pub const TERRITORY_INTERFACE: ComponentClass = uuid(0xe1d7_8b60_b892_4d25_9e5e_5ac8_c398_fcab);
/// The door component (member class 2330).
pub const DOOR: ComponentClass = uuid(0x0ff5_32c2_e078_4f5f_a559_3473_a4ae_b5b5);
/// The container component (member class 1755).
pub const CONTAINER: ComponentClass = uuid(0x91b8_850b_3bdf_1d1f_16bb_4b7c_b8dd_c4e1);

/// The encounter manager component (member class 6786).
pub const ENCOUNTER_MANAGER: ComponentClass = uuid(0x4886_6f1b_791b_4606_a20c_2215_3d17_50fa);
/// The encounter stage component (member class 2133).
pub const ENCOUNTER_STAGE: ComponentClass = uuid(0xd1bc_08ce_e244_4f31_84f4_dbd4_d4be_d1c8);
/// The level object's slayer script component (member class 3362).
pub const SLAYER_SCRIPT: ComponentClass = uuid(0x3d93_9617_3f24_41dc_a05f_2f29_8e8f_4cb8);

/// The boss phase component (member class 403).
pub const BOSS_PHASE: ComponentClass = uuid(0x735b_7bc7_87c7_4fed_ae64_eb03_a080_14ce);
/// The marker of a boss: its name and health bar (member class 5399).
pub const MARKER: ComponentClass = uuid(0x9802_1a39_d35a_423d_bdcd_86aa_c61c_6207);
/// The temporary affiliation component (member class 3563).
pub const TEMPORARY_AFFILIATION: ComponentClass = uuid(0x171f_a882_c8af_41df_bd19_09cb_bfeb_1c1c);
/// The transform link component: the slices that hang on joints of the creature (member class 5980).
pub const TRANSFORM_LINK: ComponentClass = uuid(0x7f24_ebe2_1729_4d59_9ef1_937d_d5bf_7654);
/// what hangs on a joint of another entity (`Javelin::TransformLinkChildComponent`)
pub const TRANSFORM_LINK_CHILD: ComponentClass = uuid(0x96e1_730a_ad0f_4aa6_a198_cb28_f771_7d66);
/// The joints of a transform link, and the attachment and the slice of each.
pub(crate) const LINKED: &str = "m_attachmentDatas";

/// `MB::MarkerComponentReplicatedState`.
pub const MARKER_TYPE_INDEX: u64 = 5399;
/// The slot byte and child mask of a marker's enabled flag.
const MARKER_HEAD: [u8; 2] = [0x01, 0x01];
/// `MB::SlayerScriptReplicatedState`.
const SLAYER_SCRIPT_TYPE_INDEX: u64 = 3362;
/// A slayer script that has spawned nothing: slot 0, its third child, a full list at
/// [`FIRST_LIST_VERSION`] without elements.
const NOTHING_SPAWNED: [u8; 6] = [0x01, 0x04, 0x00, 0x01, 0x02, 0x00];
/// `MB::EventTimelineComponentReplicatedState`.
const EVENT_TIMELINE_TYPE_INDEX: u64 = 363;
/// The slot byte and child mask of an event timeline's status alone.
const EVENT_TIMELINE_STATUS_ONLY: [u8; 2] = [0x01, 0x02];
/// An event timeline that runs from its spawn, and one that waits.
const EVENT_TIMELINE_RUNS: u8 = 2;
const EVENT_TIMELINE_WAITS: u8 = 1;
/// The slot byte and child mask of `AlignToTerrain`'s mode.
const ALIGNMENT_HEAD: [u8; 2] = [0x01, 0x01];
/// The lowest alignment mode sent.
const LOWEST_ALIGNMENT_MODE: u32 = 1;
/// The list version of a state's first list.
pub const FIRST_LIST_VERSION: u64 = 2;
/// The list version of a timeline that started right after its spawn.
const STARTED_LIST_VERSION: u64 = 3;
/// A timeline's `Environment`: the client runs it with the server, or the server alone does.
const ENVIRONMENT_BOTH: u32 = 2;
pub(crate) const ENVIRONMENT_SERVER_CONTROLLED: u32 = 3;
pub(crate) const ENVIRONMENT_SERVER_STRICT: u32 = 4;
/// The start of a beam attack's body: slot 0, its first child, a full list with a version.
const BEAM_LIST_HEAD: [u8; 4] = [0x01, 0x01, 0x00, 0x01];
/// Bytes of one beam element, all zero until a beam fires.
const BEAM_ELEMENT_LEN: usize = 74;
/// The buildable state of a whole structure (`eBuildableState` 5, `Complete`).
pub const BUILT: u8 = 5;
/// The ammunition of a projectile spawner that uses none.
const NO_AMMO: u16 = u16::MAX;
/// The permission rules a structure allows (`m_canBe...`), and that of one which names none.
const PUBLIC_RULE: u8 = 1;
const PRIVATE_RULE: u8 = 2;
const GUILD_RULE: u8 = 3;

/// The state `component` sends when its entity spawns (module doc); `None` for a class whose
/// first state is live or that sends nothing.
pub fn rest_state(component: &ReplicatedComponent) -> Option<MemberState> {
    match component.class {
        DELAYED_EVENT => Some(MemberState::DelayedEvent(delayed_event(component))),
        DAMAGE_RECEIVER => Some(MemberState::DamageReceiver(DamageReceiverState {
            is_block_active: Some(false),
            block_weapon_slot_alias: component.number("m_blockWeaponSlotAlias"),
            debug_crit_chance: None,
        })),
        GATHERABLE_CONTROLLER => Some(MemberState::GatherableController(
            GatherableControllerState {
                gatherable_state: Some(nw_world::prefab_slices::gatherable_state(
                    component.element,
                )?),
            },
        )),
        ALIGN_TO_TERRAIN => {
            let mode = component
                .number("m_alignmentMode")
                .unwrap_or_default()
                .max(LOWEST_ALIGNMENT_MODE);
            let mut body = ALIGNMENT_HEAD.to_vec();
            body.push(u8::try_from(mode).ok()?);
            Some(recorded(ALIGN_TO_TERRAIN_TYPE_INDEX, body))
        }
        EVENT_TIMELINE => {
            let mut body = EVENT_TIMELINE_STATUS_ONLY.to_vec();
            body.push(if component.flag("m_triggerOnInit") {
                EVENT_TIMELINE_RUNS
            } else {
                EVENT_TIMELINE_WAITS
            });
            Some(recorded(EVENT_TIMELINE_TYPE_INDEX, body))
        }
        TIMELINE => Some(recorded(
            TIMELINE_TYPE_INDEX,
            timeline(component)?.body().ok()?,
        )),
        BEAM_ATTACK => beam_attack(component),
        INTERACT => Some(MemberState::Interact(InteractState {
            enabled: None,
            has_interactors: Some(0),
        })),
        BUILDABLE_CONTROLLER => {
            let state = u8::try_from(component.number("m_initialState")?).ok()?;
            Some(MemberState::BuildableController(BuildableControllerState {
                current_state: Some(state),
                check_foundation_events: (state == BUILT).then_some(false),
                committed_resources: Some(KeyedList::full(FIRST_LIST_VERSION, Vec::new())),
                ..BuildableControllerState::default()
            }))
        }
        BUILDABLE_GRID => Some(MemberState::BuildableGrid(BuildableGridState {
            grid_sides_active: Some(FullList {
                version: Some(FIRST_LIST_VERSION),
                elements: grid_points(component)?,
            }),
        })),
        PLACEMENT_OBSTRUCTION => Some(MemberState::PlacementObstruction(
            PlacementObstructionState {
                has_completion_obstruction: Some(0),
            },
        )),
        TERRITORY_INTERFACE => Some(MemberState::TerritoryInterface(TerritoryInterfaceState {
            refs_set: Some(true),
            ..TerritoryInterfaceState::default()
        })),
        TRANSFORM_LINK => {
            let joints = component.field(LINKED)?.children.len();
            let body = transform_links(FIRST_LIST_VERSION, vec![None; joints]).ok()?;
            Some(recorded(TRANSFORM_LINK_TYPE_INDEX, body))
        }
        DOOR => Some(MemberState::Door(DoorComponentState::of(DoorState::Closed))),
        CONTAINER => Some(MemberState::Container(ContainerState {
            bonus_max_encumbrance: Some(0),
            was_emptied: Some(false),
            ..ContainerState::default()
        })),
        PROJECTILE_SPAWNER => {
            let ammo = if component.flag("m_usesAmmo") {
                u16::try_from(component.number("m_curAmmo")?).ok()?
            } else {
                NO_AMMO
            };
            let state = ProjectileSpawnerState {
                ammo: Some(ammo),
                firing_blocked: Some(false),
            };
            Some(recorded(PROJECTILE_SPAWNER_TYPE_INDEX, state.encode()))
        }
        SLAYER_SCRIPT => Some(recorded(SLAYER_SCRIPT_TYPE_INDEX, NOTHING_SPAWNED.to_vec())),
        OWNERSHIP => Some(MemberState::Ownership(OwnershipState::unowned(
            permission_rule(component)?,
        ))),
        _ => None,
    }
}

/// The state of a boss marker that shows, or that does not show yet.
pub fn marker(shows: bool) -> MemberState {
    let mut body = MARKER_HEAD.to_vec();
    body.push(u8::from(shows));
    recorded(MARKER_TYPE_INDEX, body)
}

/// The state of the variation component `component`: the row of its variant in the variation
/// tables `variants`.
pub fn variation(
    component: &ReplicatedComponent<'_>,
    variants: &VariationRows,
) -> Option<MemberState> {
    let row = variants.row(
        component.text("m_variationTableUniqueName")?,
        component.text("m_selectedVariant")?,
    )?;
    Some(recorded(VARIATION_TYPE_INDEX, variation_body(row)))
}

/// The temporary affiliations `groups`: the id of each group and its kind.
pub fn temporary_affiliations(groups: impl IntoIterator<Item = (u32, u32)>) -> MemberState {
    MemberState::TemporaryAffiliation(TemporaryAffiliationState {
        affiliations: Some(ReplicatedList::Full(FullList {
            version: Some(FIRST_LIST_VERSION),
            elements: groups
                .into_iter()
                .map(|(id, kind)| Affiliation { id, kind })
                .collect(),
        })),
    })
}

/// The member of `component` with the state `state`.
pub fn member(component: &ReplicatedComponent, state: MemberState) -> BundleMember {
    BundleMember {
        component: u64::from(component.index),
        state,
    }
}

/// The members of `components` that have a rest state, as the hex text of their bytes.
///
/// # Errors
///
/// Returns [`MessageError`] when a state cannot be written.
pub fn rest_members<'a>(
    components: impl IntoIterator<Item = &'a ReplicatedComponent<'a>>,
) -> Result<Vec<String>, MessageError> {
    components
        .into_iter()
        .filter_map(|component| Some(member(component, rest_state(component)?)))
        .map(|member| member.encode().map(hex::encode))
        .collect()
}

fn recorded(class: u64, body: Vec<u8>) -> MemberState {
    MemberState::Recorded { class, body }
}

fn delayed_event(component: &ReplicatedComponent) -> DelayedEventState {
    let starts = component.active && component.flag("m_startDelayOnInit");
    let delay_s = starts
        .then(|| component.float("m_timeDelaySeconds"))
        .flatten()
        .unwrap_or_default();
    DelayedEventState {
        total_delay_s: Some(delay_s),
        completed: Some(false),
    }
}

fn timeline(component: &ReplicatedComponent) -> Option<TimelineState> {
    match component.number("Environment")? {
        ENVIRONMENT_BOTH => Some(TimelineState {
            play_states: Some(FullList {
                version: Some(FIRST_LIST_VERSION),
                elements: Vec::new(),
            }),
            play_heads: Some(FullList {
                version: Some(FIRST_LIST_VERSION),
                elements: Vec::new(),
            }),
        }),
        ENVIRONMENT_SERVER_CONTROLLED | ENVIRONMENT_SERVER_STRICT => {
            Some(if component.active && component.flag("RunOnActivate") {
                TimelineState::start(STARTED_LIST_VERSION)
            } else {
                TimelineState::unplayed(FIRST_LIST_VERSION)
            })
        }
        _ => None,
    }
}

fn beam_attack(component: &ReplicatedComponent) -> Option<MemberState> {
    let beams = component.field("m_beamData")?.children.len();
    let mut body = BEAM_LIST_HEAD.to_vec();
    body.push(u8::try_from(FIRST_LIST_VERSION).ok()?);
    body.push(u8::try_from(beams).ok()?);
    body.resize(body.len() + beams * BEAM_ELEMENT_LEN, 0);
    Some(recorded(BEAM_ATTACK_TYPE_INDEX, body))
}

/// The points of the grid `component` (module doc).
fn grid_points(component: &ReplicatedComponent) -> Option<Vec<GridSide>> {
    let heights = &component.field("m_gridHeightsData")?.children;
    let points_of = |height: &Element, side: &str| -> Option<Vec<GridSide>> {
        let side = height.child(lowercase_crc32(side))?;
        let number = u8::try_from(side.child(lowercase_crc32("m_side"))?.as_u32().ok()?).ok()?;
        let points = side.child(lowercase_crc32("m_activeGridPoints"))?;
        let active = lowercase_crc32("m_active");
        Some(
            points
                .children
                .iter()
                .zip(1..)
                .map(|(point, index)| GridSide {
                    side: number,
                    points: index,
                    active: descendants(point)
                        .into_iter()
                        .any(|field| field.name_crc == Some(active) && field.as_bool() == Ok(true)),
                })
                .collect(),
        )
    };
    let mut all = Vec::new();
    for side in GRID_SIDES {
        let mut points = points_of(heights.first()?, side)?;
        for height in &heights[1..] {
            for (point, other) in points.iter_mut().zip(points_of(height, side)?) {
                point.active |= other.active;
            }
        }
        all.extend(points);
    }
    Some(all)
}

fn permission_rule(component: &ReplicatedComponent) -> Option<u8> {
    let named = component.number("m_initialPermissionRule")?;
    if named > 0 {
        return u8::try_from(named).ok();
    }
    Some(
        [
            ("m_canBePublic", PUBLIC_RULE),
            ("m_canBePrivate", PRIVATE_RULE),
            ("m_canBeGuildRestricted", GUILD_RULE),
        ]
        .into_iter()
        .find(|(field, _)| component.flag(field))
        .map_or(PUBLIC_RULE, |(_, rule)| rule),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use nw_world::slice_components::replicated_components;
    use nw_world::travel_slices::ENTITY;

    /// An element of field `name`.
    pub(crate) fn element(name: &str, value: &[u8], children: Vec<Element>) -> Element {
        Element {
            name_crc: Some(lowercase_crc32(name)),
            version: None,
            type_id: [0; 16],
            value: value.to_vec(),
            children,
        }
    }

    /// A component of class `class` and number `index` with the fields `fields`.
    pub(crate) fn component(
        class: ComponentClass,
        index: u32,
        mut fields: Vec<Element>,
    ) -> Element {
        fields.push(element(
            "m_replicationIndex",
            &index.to_be_bytes(),
            Vec::new(),
        ));
        Element {
            type_id: class,
            ..element("element", &[], fields)
        }
    }

    /// A slice of one entity with the components `components`.
    pub(crate) fn slice(active: bool, components: Vec<Element>) -> Element {
        slice_of(vec![(1, active, components)])
    }

    /// A slice of `entities`: the id of each, whether it is active, and its components.
    pub(crate) fn slice_of(entities: Vec<(u64, bool, Vec<Element>)>) -> Element {
        let entity = |(id, active, components): (u64, bool, Vec<Element>)| Element {
            type_id: ENTITY,
            ..element(
                "element",
                &[],
                vec![
                    element(
                        "Id",
                        &[],
                        vec![element("id", &id.to_be_bytes(), Vec::new())],
                    ),
                    element("Name", b"Main", Vec::new()),
                    element("IsRuntimeActive", &[u8::from(active)], Vec::new()),
                    element("Components", &[], components),
                ],
            )
        };
        let entities = entities.into_iter().map(entity).collect();
        let entities = element("Entities", &[], entities);
        let slice = element("element", &[], vec![entities]);
        element("", &[], vec![element("Components", &[], vec![slice])])
    }

    fn flag(name: &str) -> Element {
        element(name, &[1], Vec::new())
    }

    fn states(root: &Element) -> Vec<String> {
        rest_members(&replicated_components(root)).expect("members")
    }

    #[test]
    fn a_delay_runs_from_the_spawn_when_it_starts_on_init_and_its_entity_is_active() {
        let delayed = |fields| component(DELAYED_EVENT, 4, fields);
        let delay = || element("m_timeDelaySeconds", &1.0_f32.to_be_bytes(), Vec::new());
        let starts = vec![delay(), flag("m_startDelayOnInit")];
        assert_eq!(
            states(&slice(true, vec![delayed(starts.clone())])),
            ["04833101033c0000"]
        );
        assert_eq!(
            states(&slice(false, vec![delayed(starts)])),
            ["0483310103000000"]
        );
        assert_eq!(
            states(&slice(true, vec![delayed(vec![delay()])])),
            ["0483310103000000"]
        );
    }

    #[test]
    fn a_timeline_plays_stands_or_is_not_sent_by_its_environment() {
        let timeline = |environment: u32, runs: bool| {
            let mut fields = vec![element(
                "Environment",
                &environment.to_be_bytes(),
                Vec::new(),
            )];
            if runs {
                fields.push(flag("RunOnActivate"));
            }
            states(&slice(true, vec![component(TIMELINE, 3, fields)]))
        };
        assert!(timeline(0, true).is_empty());
        assert!(timeline(1, true).is_empty());
        assert_eq!(timeline(2, true).len(), 1);
        assert!(timeline(3, true)[0].ends_with("010300010301010001030100000000"));
        assert!(timeline(4, false)[0].ends_with("010300010201000001020100000000"));
    }

    #[test]
    fn an_ownership_has_its_named_rule_or_the_first_it_allows() {
        let rule = |fields: Vec<Element>| {
            let mut fields = fields;
            if !fields
                .iter()
                .any(|field| field.name_crc == Some(lowercase_crc32("m_initialPermissionRule")))
            {
                fields.push(element(
                    "m_initialPermissionRule",
                    &0_u32.to_be_bytes(),
                    Vec::new(),
                ));
            }
            let root = slice(true, vec![component(OWNERSHIP, 1, fields)]);
            let components = replicated_components(&root);
            match rest_state(&components[0]) {
                Some(MemberState::Ownership(state)) => state.permission_rule,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(
            rule(vec![element(
                "m_initialPermissionRule",
                &5_u32.to_be_bytes(),
                Vec::new()
            )]),
            Some(5)
        );
        assert_eq!(
            rule(vec![flag("m_canBePrivate"), flag("m_canBeGuildRestricted")]),
            Some(PRIVATE_RULE)
        );
        assert_eq!(rule(Vec::new()), Some(PUBLIC_RULE));
    }

    /// the card of an arm of the leviathan (404): component 22, three joints
    #[test]
    fn a_transform_link_has_an_empty_entry_per_joint() {
        const EMPTY: &str = "0000000000000000000000000000000000000000ffffffff";
        let joints = (0..3).map(|_| element("element", &[], Vec::new()));
        let joints = element(LINKED, &[], joints.collect());
        let states = states(&slice(
            true,
            vec![component(TRANSFORM_LINK, 22, vec![joints])],
        ));
        let [state] = states.as_slice() else {
            panic!("one state: {states:?}");
        };
        assert!(state.starts_with("16"), "{state}");
        let body = format!("010100010203{}", EMPTY.repeat(3));
        assert!(state.ends_with(&body), "{state}");
    }

    #[test]
    fn a_grid_point_is_active_when_it_is_at_one_height() {
        let points = |states: &[u8]| {
            let children = states
                .iter()
                .map(|state| {
                    let active = element("m_active", &[*state], Vec::new());
                    element("Element", &[], vec![active])
                })
                .collect();
            element("m_activeGridPoints", &[], children)
        };
        let height = |front: &[u8]| {
            let sides = GRID_SIDES
                .iter()
                .zip(1_u32..)
                .map(|(name, number)| {
                    let number = element("m_side", &number.to_be_bytes(), Vec::new());
                    let points = points(if *name == GRID_SIDES[0] { front } else { &[] });
                    element(name, &[], vec![number, points])
                })
                .collect();
            element("Element", &[], sides)
        };
        let heights = element(
            "m_gridHeightsData",
            &[],
            vec![height(&[0, 0]), height(&[0, 1])],
        );
        let root = slice(true, vec![component(BUILDABLE_GRID, 7, vec![heights])]);
        let components = replicated_components(&root);
        let Some(MemberState::BuildableGrid(state)) = rest_state(&components[0]) else {
            panic!("a grid");
        };
        let sent: Vec<_> = state
            .grid_sides_active
            .expect("list")
            .elements
            .iter()
            .map(|point| (point.side, point.points, point.active))
            .collect();
        assert_eq!(sent, [(1, 1, false), (1, 2, true)]);
    }

    #[test]
    fn a_class_with_live_values_has_no_rest_state() {
        assert!(states(&slice(true, vec![component([7; 16], 2, Vec::new())])).is_empty());
    }
}
