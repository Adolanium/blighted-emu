// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a creature slice gives the mob prefab table (`content-tool mob-prefabs`): a slice with a
//! vitals component and a place component (an ALC, or a position for a kind that stands) is a
//! kind a server can spawn, and its replicated components are the members of its spawn group.
//!
//! Observed (the capture-made table of 2026-12-20 against the creature slices of its 3,977
//! retail prefabs, `content-tool mob-prefabs` check): the place and vitals components of 3,972
//! prefabs are the `m_replicationIndex` of the slice's ALC or position and vitals components,
//! and each member of the classes below stands at the replica number of a slice component of
//! one component class (the delayed event 3139 on 26,740 members, the ALC 11 on 3,690, the
//! damage receiver 1528 on 3,883, the paperdoll 3183 on 3,621, the gatherable controller 12 on
//! 3,573). The values below are those the retail first and death bodies carry.

use nw_formats::objectstream::{Element, lowercase_crc32};

pub use crate::camps::{DAMAGE_RECEIVER, POSITION, VITALS};
pub use crate::stations::DELAYED_EVENT;

use crate::camps::VITALS_ROW;
use crate::stations::replication_index;
use crate::travel_slices::{SliceEntities, UUID_LEN, descendants, uuid};

/// `ALCReplicatedState`'s component (member class 11).
pub const ALC: [u8; UUID_LEN] = uuid(0x30ed_0ace_51dd_48b9_ba41_2fa6_775c_d106);
/// The gatherable controller (member class 12, the creature's skinnable remains).
pub const GATHERABLE_CONTROLLER: [u8; UUID_LEN] = uuid(0x0b38_2af4_7946_4698_9223_206d_1187_b612);
/// The paperdoll (member class 3183).
pub const PAPERDOLL: [u8; UUID_LEN] = uuid(0xba93_b9ff_7a7e_4028_889e_12d4_18a1_1c71);
/// `AlignToTerrain` (member class 2850, retail body `01 01 01` on 819 of 819 members).
pub const ALIGN_TO_TERRAIN: [u8; UUID_LEN] = uuid(0x1154_125c_dc3e_479f_b336_41b7_6e19_63e7);
/// The projectile spawner (member class 57, retail body `01 03 ffff 00` on 74 of 84 members).
pub const PROJECTILE_SPAWNER: [u8; UUID_LEN] = uuid(0x8067_684d_6238_4cf7_b7ef_3300_73f1_56cc);
/// The slice component of a slice's own wrapper entity: it holds the slice's entities, so a
/// search under it finds their replica numbers.
const SLICE_COMPONENT: [u8; UUID_LEN] = uuid(0xafd3_04e4_1773_47c8_855a_8b62_2398_934f);

/// The name of the entity whose delayed events start when the creature dies (Observed: the
/// retail death group of 2,321 of 2,515 dying kinds sets exactly the delayed events of the slice
/// entity of this name; the other 194 groups came late, with some events already done).
pub const ON_DEATH_ENTITY: &str = "OnDeathEvent";
/// A delayed event's delay, seconds (`f32`; name Unknown, CRC Observed: the retail death bodies
/// carry it as `totalDelayDuration`, 1.0 as `3c00`, 0.1 as `2e66`, 2.0 as `4000`).
const DELAY_FIELD: u32 = 0x63bf_7cb0;
/// A damage receiver's `blockWeaponSlotAlias` at spawn (`u32`; name Unknown, CRC Observed: the
/// retail first body `01 03 00` + this value on 3,879 of 3,883 members; the other 4 blocked).
const BLOCK_ALIAS_FIELD: u32 = 0x3d9b_8e03;
/// A gatherable controller's `gatherableState` at spawn (a byte enum; name Unknown, CRC
/// Observed: the retail first body `01 01` + this value on 3,570 of 3,573 members).
const GATHERABLE_STATE_FIELD: u32 = 0x818c_0be2;
/// The item name field of a paperdoll item.
pub const ITEM_NAME_FIELD: &str = "m_itemname";
/// The paperdoll slot field of a paperdoll item (name Unknown, CRC Observed).
pub const ITEM_SLOT_FIELD_CRC: u32 = 0x5cdb_aa46;
/// The name field of an entity.
const ENTITY_NAME_FIELD: &str = "Name";
/// The component list field of an entity.
const COMPONENTS_FIELD: &str = "Components";

/// What a replicated component of a slice holds for its member.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SliceValue {
    /// No value read.
    None,
    /// A delayed event: its delay, seconds, and whether its entity is [`ON_DEATH_ENTITY`].
    DelayedEvent {
        /// The delay.
        delay_s: f32,
        /// It starts at the creature's death.
        on_death: bool,
    },
    /// A damage receiver's `blockWeaponSlotAlias`.
    DamageReceiver {
        /// The alias.
        block_weapon_slot_alias: u32,
    },
    /// A gatherable controller's `gatherableState`.
    GatherableController {
        /// The state.
        state: u8,
    },
}

/// One replicated component of a slice.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SliceComponent {
    /// Its member's component number (`m_replicationIndex`).
    pub index: u8,
    /// Its class UUID.
    pub class: [u8; UUID_LEN],
    /// What it holds for its member.
    pub value: SliceValue,
}

/// Where a slice's place goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlicePlace {
    /// Its ALC component: a kind that moves.
    Alc(u8),
    /// Its position component and no ALC: a kind that stands.
    Position(u8),
}

/// What a creature slice gives its prefab.
#[derive(Debug, Clone, PartialEq)]
pub struct PrefabSlice {
    /// The vitals row its vitals component names.
    pub vitals_row: String,
    /// Its vitals component.
    pub vitals_component: u8,
    /// Where its place goes.
    pub place: SlicePlace,
    /// Its replicated components, lowest number first.
    pub components: Vec<SliceComponent>,
    /// Its paperdoll items: paperdoll slot and item id, lowest slot first.
    pub paperdoll_items: Vec<(u32, String)>,
}

impl PrefabSlice {
    /// The prefab of the dynamic slice whose root element is `root`; `None` for a slice without
    /// a vitals component that names a row, or without an ALC or a position component. Of two
    /// vitals components (the barrels with child barrels), the lowest number is the creature's.
    pub fn of(root: &Element) -> Option<Self> {
        let all = descendants(root);
        let components = replicated_components(&all);
        let lowest = |class: [u8; UUID_LEN]| {
            components
                .iter()
                .find(|(component, _)| component.class == class)
        };
        let (vitals, vitals_element) = lowest(VITALS)?;
        let vitals_row = descendants(vitals_element)
            .into_iter()
            .find(|element| element.name_crc == Some(VITALS_ROW))?
            .as_string()
            .ok()?
            .to_owned();
        let place = match (lowest(ALC), lowest(POSITION)) {
            (Some((alc, _)), _) => SlicePlace::Alc(alc.index),
            (None, Some((position, _))) => SlicePlace::Position(position.index),
            (None, None) => return None,
        };
        Some(Self {
            vitals_row,
            vitals_component: vitals.index,
            place,
            components: components.iter().map(|(component, _)| *component).collect(),
            paperdoll_items: paperdoll_items(&all),
        })
    }

    /// Whether the kind stands: no ALC, its place in its position component.
    pub const fn stands(&self) -> bool {
        matches!(self.place, SlicePlace::Position(_))
    }

    /// Whether it has a damage receiver: a kind that stands without one is an object (Observed:
    /// 73 of 73 retail standing prefabs without one were never hurt).
    pub fn has_damage_receiver(&self) -> bool {
        self.components
            .iter()
            .any(|component| component.class == DAMAGE_RECEIVER)
    }
}

/// The replicated components of the entities among `all` (a slice's elements), each with its
/// element, lowest number first; the slice component of the slice's own wrapper entity is left
/// out ([`SLICE_COMPONENT`]).
fn replicated_components<'a>(all: &[&'a Element]) -> Vec<(SliceComponent, &'a Element)> {
    let name = lowercase_crc32(ENTITY_NAME_FIELD);
    let components_field = lowercase_crc32(COMPONENTS_FIELD);
    let entities = SliceEntities::of(all);
    let mut found = Vec::new();
    for (_, entity) in entities.all() {
        let on_death = entity
            .child(name)
            .and_then(|name| name.as_string().ok())
            .is_some_and(|name| name == ON_DEATH_ENTITY);
        let Some(list) = entity.child(components_field) else {
            continue;
        };
        for element in &list.children {
            if element.type_id == SLICE_COMPONENT {
                continue;
            }
            let Some(index) = replication_index(element).filter(|index| *index > 0) else {
                continue;
            };
            found.push((
                SliceComponent {
                    index,
                    class: element.type_id,
                    value: value_of(element, on_death),
                },
                element,
            ));
        }
    }
    found.sort_by_key(|(component, _)| component.index);
    found
}

/// What component `element` holds for its member.
fn value_of(element: &Element, on_death: bool) -> SliceValue {
    let field = |crc: u32| {
        descendants(element)
            .into_iter()
            .find(|child| child.name_crc == Some(crc))
    };
    let read = || match element.type_id {
        DELAYED_EVENT => Some(SliceValue::DelayedEvent {
            delay_s: field(DELAY_FIELD)?.as_f32().ok()?,
            on_death,
        }),
        DAMAGE_RECEIVER => Some(SliceValue::DamageReceiver {
            block_weapon_slot_alias: field(BLOCK_ALIAS_FIELD)?.as_u32().ok()?,
        }),
        GATHERABLE_CONTROLLER => Some(SliceValue::GatherableController {
            state: field(GATHERABLE_STATE_FIELD)?.as_u8().ok()?,
        }),
        _ => None,
    };
    read().unwrap_or(SliceValue::None)
}

/// The paperdoll items among `all` (a slice's elements): each element with an item name and a
/// paperdoll slot, as (slot, item id), lowest slot first; of two items of one slot, the first.
pub fn paperdoll_items(all: &[&Element]) -> Vec<(u32, String)> {
    let item_crc = lowercase_crc32(ITEM_NAME_FIELD);
    let mut items: Vec<(u32, String)> = Vec::new();
    for element in all {
        let Some(slot) = element
            .child(ITEM_SLOT_FIELD_CRC)
            .and_then(|slot| slot.as_u32().ok())
        else {
            continue;
        };
        let Some(item) = element
            .child(item_crc)
            .and_then(|item| item.as_string().ok())
        else {
            continue;
        };
        if items.iter().all(|(known, _)| *known != slot) {
            items.push((slot, item.to_owned()));
        }
    }
    items.sort_by_key(|(slot, _)| *slot);
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::travel_slices::ENTITY;

    const WOLF_ROW: &str = "Wolf_Grey_20";
    const ALC_INDEX: u8 = 4;
    const VITALS_INDEX: u8 = 5;
    const DAMAGE_INDEX: u8 = 6;
    const GATHERABLE_INDEX: u8 = 7;
    const ALIVE_EVENT_INDEX: u8 = 8;
    const DEATH_EVENT_INDEX: u8 = 9;
    const PAPERDOLL_INDEX: u8 = 10;
    const POSITION_INDEX: u8 = 2;
    const BLOCK_ALIAS: u32 = 0x20;
    const HEALTHY: u8 = 4;
    const DEATH_DELAY_S: f32 = 2.0;
    const MOUTH_SLOT: u32 = 21;
    const TEETH: &str = "Wolf_Teeth";

    fn named(name: &str, children: Vec<Element>) -> Element {
        Element::with_children(lowercase_crc32(name), children)
    }

    fn value(name: &str, bytes: &[u8]) -> Element {
        Element::with_value(lowercase_crc32(name), bytes.to_vec())
    }

    fn component(class: [u8; UUID_LEN], index: u8, mut fields: Vec<Element>) -> Element {
        fields.insert(
            0,
            named(
                "BaseClass1",
                vec![value("m_replicationIndex", &u32::from(index).to_be_bytes())],
            ),
        );
        Element {
            type_id: class,
            children: fields,
            ..Element::default()
        }
    }

    fn entity(id: u64, name: &str, components: Vec<Element>) -> Element {
        Element {
            type_id: ENTITY,
            children: vec![
                named("Id", vec![value("id", &id.to_be_bytes())]),
                value(ENTITY_NAME_FIELD, name.as_bytes()),
                named(COMPONENTS_FIELD, components),
            ],
            ..Element::default()
        }
    }

    fn delayed_event(index: u8, delay_s: f32) -> Element {
        component(
            DELAYED_EVENT,
            index,
            vec![Element::with_value(
                DELAY_FIELD,
                delay_s.to_be_bytes().to_vec(),
            )],
        )
    }

    /// A wolf slice, cut: its base entity, its death event and its inventory, in a slice
    /// wrapper whose own component carries a replica number of an entity it holds.
    fn wolf() -> Element {
        let base = entity(
            1,
            "BASE - Wolf",
            vec![
                component(ALC, ALC_INDEX, Vec::new()),
                component(
                    VITALS,
                    VITALS_INDEX,
                    vec![Element::with_value(
                        VITALS_ROW,
                        WOLF_ROW.as_bytes().to_vec(),
                    )],
                ),
                component(
                    DAMAGE_RECEIVER,
                    DAMAGE_INDEX,
                    vec![Element::with_value(
                        BLOCK_ALIAS_FIELD,
                        BLOCK_ALIAS.to_be_bytes().to_vec(),
                    )],
                ),
                component(
                    GATHERABLE_CONTROLLER,
                    GATHERABLE_INDEX,
                    vec![Element::with_value(GATHERABLE_STATE_FIELD, vec![HEALTHY])],
                ),
                delayed_event(ALIVE_EVENT_INDEX, 0.0),
                component(POSITION, 0, Vec::new()),
            ],
        );
        let death = entity(
            2,
            ON_DEATH_ENTITY,
            vec![delayed_event(DEATH_EVENT_INDEX, DEATH_DELAY_S)],
        );
        let item = named(
            "element",
            vec![
                Element::with_value(ITEM_SLOT_FIELD_CRC, MOUTH_SLOT.to_be_bytes().to_vec()),
                value(ITEM_NAME_FIELD, TEETH.as_bytes()),
            ],
        );
        let inventory = entity(
            3,
            "Inventory",
            vec![component(PAPERDOLL, PAPERDOLL_INDEX, vec![item])],
        );
        let wrapper = component(SLICE_COMPONENT, ALC_INDEX, Vec::new());
        named(
            "Entities",
            vec![base, death, inventory, entity(4, "Slice", vec![wrapper])],
        )
    }

    #[test]
    fn a_creature_slice_gives_its_members_by_replica_number() {
        let slice = PrefabSlice::of(&wolf()).expect("creature");
        assert_eq!(slice.vitals_row, WOLF_ROW);
        assert_eq!(slice.vitals_component, VITALS_INDEX);
        assert_eq!(slice.place, SlicePlace::Alc(ALC_INDEX));
        assert!(!slice.stands());
        assert!(slice.has_damage_receiver());
        let members: Vec<(u8, SliceValue)> = slice
            .components
            .iter()
            .map(|component| (component.index, component.value))
            .collect();
        assert_eq!(
            members,
            vec![
                (ALC_INDEX, SliceValue::None),
                (VITALS_INDEX, SliceValue::None),
                (
                    DAMAGE_INDEX,
                    SliceValue::DamageReceiver {
                        block_weapon_slot_alias: BLOCK_ALIAS
                    }
                ),
                (
                    GATHERABLE_INDEX,
                    SliceValue::GatherableController { state: HEALTHY }
                ),
                (
                    ALIVE_EVENT_INDEX,
                    SliceValue::DelayedEvent {
                        delay_s: 0.0,
                        on_death: false
                    }
                ),
                (
                    DEATH_EVENT_INDEX,
                    SliceValue::DelayedEvent {
                        delay_s: DEATH_DELAY_S,
                        on_death: true
                    }
                ),
                (PAPERDOLL_INDEX, SliceValue::None),
            ],
            "the slice wrapper and a component without a replica number are no members"
        );
        assert_eq!(slice.paperdoll_items, vec![(MOUTH_SLOT, TEETH.to_owned())]);
    }

    /// A slice without an ALC stands at its position component; without a damage receiver it is
    /// an object.
    #[test]
    fn a_slice_without_an_alc_stands_at_its_position() {
        let totem = named(
            "Entities",
            vec![entity(
                1,
                "BASE - Totem",
                vec![
                    component(POSITION, POSITION_INDEX, Vec::new()),
                    component(
                        VITALS,
                        VITALS_INDEX,
                        vec![Element::with_value(VITALS_ROW, b"Totem".to_vec())],
                    ),
                ],
            )],
        );
        let slice = PrefabSlice::of(&totem).expect("standing");
        assert_eq!(slice.place, SlicePlace::Position(POSITION_INDEX));
        assert!(slice.stands() && !slice.has_damage_receiver());
    }

    #[test]
    fn a_slice_without_vitals_or_a_place_is_no_creature() {
        let mut no_vitals = wolf();
        no_vitals.children[0].children[2]
            .children
            .retain(|component| component.type_id != VITALS);
        assert_eq!(PrefabSlice::of(&no_vitals), None);
        let mut no_place = wolf();
        no_place.children[0].children[2]
            .children
            .retain(|component| component.type_id != ALC && component.type_id != POSITION);
        assert_eq!(PrefabSlice::of(&no_place), None);
    }
}
