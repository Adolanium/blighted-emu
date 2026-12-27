// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a creature slice gives the mob prefab table (`content-tool mob-prefabs`): a slice with a
//! vitals component and a place component (an ALC, or a position for a kind that stands) is a
//! kind a server can spawn, and its replicated components are the members of its spawn group.
//!
//! Observed on the cards of 3,977 kinds: each member stands at the `m_replicationIndex` of a
//! slice component of its class.

use nw_formats::objectstream::{Element, lowercase_crc32};

pub use crate::camps::{DAMAGE_RECEIVER, POSITION, VITALS};
pub use crate::stations::DELAYED_EVENT;

use crate::camps::VITALS_ROW;
use crate::slice_components::{ReplicatedComponent, replicated_among};
use crate::travel_slices::{UUID_LEN, descendants, uuid};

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

/// The status effects (member class 4236).
pub const STATUS_EFFECTS: [u8; UUID_LEN] = uuid(0x5c82_2d39_e3ca_73f0_7ab5_9224_57e9_cc9c);
/// The stat multipliers (`StatMultiplierTableComponent`, member class 1525).
pub const STAT_MULTIPLIERS: [u8; UUID_LEN] = uuid(0x579d_9f45_aa85_4407_ae43_b0c0_58a6_0e5a);
/// what a creature looks at (`LookTargetingComponent`, member class 2443)
pub const LOOK_TARGETING: [u8; UUID_LEN] = uuid(0x1e84_749a_ae32_4ac1_8391_0395_5663_f3ea);
/// The effects a creature starts with, a field of its status effects component.
const START_EFFECTS_FIELD: &str = "m_initialStatusEffects";
/// The id of one of them.
const EFFECT_ID_FIELD: &str = "m_effectId";
/// The field that only a stamina component has.
const ROW_STAMINA_FIELD: &str = "m_useVitalsStaminaValues";

/// The name of the entity whose delayed events start when the creature dies (Observed: the
/// retail death group of 2,321 of 2,515 dying kinds sets exactly the delayed events of the slice
/// entity of this name; the other 194 groups came late, with some events already done).
pub const ON_DEATH_ENTITY: &str = "OnDeathEvent";
/// A gatherable controller's `gatherableState` at spawn (a byte enum; name Unknown, CRC
/// Observed: the retail first body `01 01` + this value on 3,570 of 3,573 members).
const GATHERABLE_STATE_FIELD: u32 = 0x818c_0be2;
/// The item name field of a paperdoll item.
pub const ITEM_NAME_FIELD: &str = "m_itemname";
/// The paperdoll slot field of a paperdoll item (name Unknown, CRC Observed).
pub const ITEM_SLOT_FIELD_CRC: u32 = 0x5cdb_aa46;

/// Where a slice's place goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlicePlace {
    /// Its ALC component: a kind that moves.
    Alc(u8),
    /// Its position component and no ALC: a kind that stands.
    Position(u8),
}

/// The stamina component of a slice.
#[derive(Debug, Clone, PartialEq)]
pub struct SliceStamina<'a> {
    /// `m_initMax`.
    pub max: f32,
    /// `m_useVitalsStaminaValues`: the vitals row gives the full stamina.
    pub of_row: bool,
    /// `m_initialStamina`, when `m_initCurrentStaminaToMax` does not start it full.
    pub start: Option<f32>,
    /// The effects the creature starts with (`m_initialStatusEffects` of its status effects
    /// component).
    pub effects: Vec<&'a str>,
}

/// What a creature slice gives its prefab.
#[derive(Debug, Clone)]
pub struct PrefabSlice<'a> {
    /// The vitals row its vitals component names.
    pub vitals_row: &'a str,
    /// Its vitals component.
    pub vitals_component: u8,
    /// Where its place goes.
    pub place: SlicePlace,
    /// Its replicated components, lowest number first.
    pub components: Vec<ReplicatedComponent<'a>>,
    /// Its paperdoll items: paperdoll slot and item id, lowest slot first.
    pub paperdoll_items: Vec<(u32, String)>,
    /// Its stamina component.
    pub stamina: Option<SliceStamina<'a>>,
}

impl<'a> PrefabSlice<'a> {
    /// The prefab of the dynamic slice whose root element is `root`; `None` for a slice without
    /// a vitals component that names a row, or without an ALC or a position component. Of two
    /// vitals components (the barrels with child barrels), the lowest number is the creature's.
    pub fn of(root: &'a Element) -> Option<Self> {
        let all = descendants(root);
        let components = replicated_among(&all);
        let vitals = lowest(&components, VITALS)?;
        let vitals_row = descendants(vitals.element)
            .into_iter()
            .find(|element| element.name_crc == Some(VITALS_ROW))?
            .as_string()
            .ok()?;
        let place = match (lowest(&components, ALC), lowest(&components, POSITION)) {
            (Some(alc), _) => SlicePlace::Alc(alc.index),
            (None, Some(position)) => SlicePlace::Position(position.index),
            (None, None) => return None,
        };
        Some(Self {
            vitals_row,
            vitals_component: vitals.index,
            place,
            paperdoll_items: paperdoll_items(&all),
            stamina: stamina_among(&all, start_effects(&components)),
            components,
        })
    }

    /// Whether the kind stands: no ALC, its place in its position component.
    pub const fn stands(&self) -> bool {
        matches!(self.place, SlicePlace::Position(_))
    }

    /// Whether it has a damage receiver: a kind that stands without one is an object (Observed:
    /// 73 of 73 retail standing prefabs without one were never hurt).
    pub fn has_damage_receiver(&self) -> bool {
        self.component_of(DAMAGE_RECEIVER).is_some()
    }

    /// The lowest number of a component of `class`.
    pub fn component_of(&self, class: [u8; UUID_LEN]) -> Option<u8> {
        lowest(&self.components, class).map(|component| component.index)
    }
}

/// The component of `class` with the lowest number.
fn lowest<'c, 'a>(
    components: &'c [ReplicatedComponent<'a>],
    class: [u8; UUID_LEN],
) -> Option<&'c ReplicatedComponent<'a>> {
    components.iter().find(|component| component.class == class)
}

/// The ids of the effects that the creature of `components` starts with.
fn start_effects<'a>(components: &[ReplicatedComponent<'a>]) -> Vec<&'a str> {
    let effect_id = lowercase_crc32(EFFECT_ID_FIELD);
    lowest(components, STATUS_EFFECTS)
        .and_then(|component| component.field(START_EFFECTS_FIELD))
        .into_iter()
        .flat_map(descendants)
        .filter(|element| element.name_crc == Some(effect_id))
        .filter_map(|element| element.as_string().ok())
        .collect()
}

/// The stamina component among `all` (a slice's elements), the one with
/// `m_useVitalsStaminaValues`, of a creature that starts with `effects`. It is not replicated:
/// the ALC sends the stamina.
fn stamina_among<'a>(all: &[&'a Element], effects: Vec<&'a str>) -> Option<SliceStamina<'a>> {
    let of_row_crc = lowercase_crc32(ROW_STAMINA_FIELD);
    let facet = all
        .iter()
        .find(|element| element.child(of_row_crc).is_some())?;
    let field = |name: &str| facet.child(lowercase_crc32(name));
    let points = |name: &str| field(name)?.as_f32().ok();
    let starts_full = field("m_initCurrentStaminaToMax")?.as_bool().ok()?;
    Some(SliceStamina {
        max: points("m_initMax")?,
        of_row: facet.child(of_row_crc)?.as_bool().ok()?,
        start: if starts_full {
            None
        } else {
            points("m_initialStamina")
        },
        effects,
    })
}

/// The `gatherableState` that the gatherable controller `element` has at its spawn.
pub fn gatherable_state(element: &Element) -> Option<u8> {
    descendants(element)
        .into_iter()
        .find(|child| child.name_crc == Some(GATHERABLE_STATE_FIELD))?
        .as_u8()
        .ok()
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

    const ENTITY_NAME_FIELD: &str = "Name";
    const COMPONENTS_FIELD: &str = "Components";
    const SLICE_COMPONENT: [u8; UUID_LEN] = uuid(0xafd3_04e4_1773_47c8_855a_8b62_2398_934f);
    const WOLF_ROW: &str = "Wolf_Grey_20";
    const ALC_INDEX: u8 = 4;
    const VITALS_INDEX: u8 = 5;
    const DAMAGE_INDEX: u8 = 6;
    const GATHERABLE_INDEX: u8 = 7;
    const ALIVE_EVENT_INDEX: u8 = 8;
    const DEATH_EVENT_INDEX: u8 = 9;
    const PAPERDOLL_INDEX: u8 = 10;
    const EFFECTS_INDEX: u8 = 11;
    const POSITION_INDEX: u8 = 2;
    const BASE: &str = "BASE - Wolf";
    const STAMINA: f32 = 50.0;
    const TIRED: &str = "Wolf_RemoveStamina";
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
                lowercase_crc32("m_timeDelaySeconds"),
                delay_s.to_be_bytes().to_vec(),
            )],
        )
    }

    /// A wolf slice, cut: its base entity, its death event and its inventory, in a slice
    /// wrapper whose own component carries a replica number of an entity it holds.
    fn wolf() -> Element {
        let base = entity(
            1,
            BASE,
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
                        lowercase_crc32("m_blockWeaponSlotAlias"),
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
                named(
                    "stamina",
                    vec![
                        value("m_initMax", &STAMINA.to_be_bytes()),
                        value(ROW_STAMINA_FIELD, &[1]),
                        value("m_initCurrentStaminaToMax", &[1]),
                        value("m_initialStamina", &0.0_f32.to_be_bytes()),
                    ],
                ),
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
        let start = named(
            START_EFFECTS_FIELD,
            vec![named(
                "element",
                vec![value(EFFECT_ID_FIELD, TIRED.as_bytes())],
            )],
        );
        let inventory = entity(
            3,
            "Inventory",
            vec![
                component(PAPERDOLL, PAPERDOLL_INDEX, vec![item]),
                component(STATUS_EFFECTS, EFFECTS_INDEX, vec![start]),
            ],
        );
        let wrapper = component(SLICE_COMPONENT, ALC_INDEX, Vec::new());
        named(
            "Entities",
            vec![base, death, inventory, entity(4, "Slice", vec![wrapper])],
        )
    }

    #[test]
    fn a_creature_slice_gives_its_members_by_replica_number() {
        let root = wolf();
        let slice = PrefabSlice::of(&root).expect("creature");
        assert_eq!(slice.vitals_row, WOLF_ROW);
        assert_eq!(slice.vitals_component, VITALS_INDEX);
        assert_eq!(slice.place, SlicePlace::Alc(ALC_INDEX));
        assert!(!slice.stands());
        assert!(slice.has_damage_receiver());
        let members: Vec<(u8, [u8; UUID_LEN], &str)> = slice
            .components
            .iter()
            .map(|component| (component.index, component.class, component.entity))
            .collect();
        assert_eq!(
            members,
            [
                (ALC_INDEX, ALC, BASE),
                (VITALS_INDEX, VITALS, BASE),
                (DAMAGE_INDEX, DAMAGE_RECEIVER, BASE),
                (GATHERABLE_INDEX, GATHERABLE_CONTROLLER, BASE),
                (ALIVE_EVENT_INDEX, DELAYED_EVENT, BASE),
                (DEATH_EVENT_INDEX, DELAYED_EVENT, ON_DEATH_ENTITY),
                (PAPERDOLL_INDEX, PAPERDOLL, "Inventory"),
                (EFFECTS_INDEX, STATUS_EFFECTS, "Inventory"),
            ],
            "the slice wrapper and a component without a replica number are no members"
        );
        assert_eq!(
            slice.stamina,
            Some(SliceStamina {
                max: STAMINA,
                of_row: true,
                start: None,
                effects: vec![TIRED],
            })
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
        assert!(PrefabSlice::of(&no_vitals).is_none());
        let mut no_place = wolf();
        no_place.children[0].children[2]
            .children
            .retain(|component| component.type_id != ALC && component.type_id != POSITION);
        assert!(PrefabSlice::of(&no_place).is_none());
    }
}
