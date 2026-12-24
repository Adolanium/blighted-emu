// SPDX-License-Identifier: AGPL-3.0-or-later
//! The components of a dynamic slice ([`slice_parts`]), and its replicated ones: each component of
//! its entities with a `m_replicationIndex`, which is the component number of its member in the
//! spawn group ([`replicated_components`]).

use std::ops::Deref;

use nw_formats::objectstream::{Element, lowercase_crc32};

use crate::stations::replication_index;
use crate::travel_slices::{SliceEntities, UUID_LEN, descendants, uuid};

/// The slice component of a slice's own wrapper entity: it holds the slice's entities, so a
/// search under it finds their replica numbers.
const SLICE_COMPONENT: [u8; UUID_LEN] = uuid(0xafd3_04e4_1773_47c8_855a_8b62_2398_934f);
/// The id field of an entity, of a component and of an entity reference.
const ID_FIELD: &str = "id";
/// The id of a reference that names no entity.
const NO_ENTITY: u64 = 0xffff_ffff;
/// The name field of an entity.
const ENTITY_NAME_FIELD: &str = "Name";
/// The component list field of an entity.
const COMPONENTS_FIELD: &str = "Components";
/// The field of an entity that is active at its spawn.
const ENTITY_ACTIVE_FIELD: &str = "IsRuntimeActive";

/// One component of a slice.
#[derive(Debug, Clone, Copy)]
pub struct SlicePart<'a> {
    /// Its entity's id.
    pub entity_id: u64,
    /// Its class UUID.
    pub class: [u8; UUID_LEN],
    /// Its entity's name.
    pub entity: &'a str,
    /// Its entity is active at the spawn (`IsRuntimeActive`).
    pub active: bool,
    /// Its element.
    pub element: &'a Element,
}

/// One replicated component of a slice.
#[derive(Debug, Clone, Copy)]
pub struct ReplicatedComponent<'a> {
    /// Its member's component number (`m_replicationIndex`).
    pub index: u8,
    /// The component.
    pub part: SlicePart<'a>,
}

impl<'a> Deref for ReplicatedComponent<'a> {
    type Target = SlicePart<'a>;

    fn deref(&self) -> &Self::Target {
        &self.part
    }
}

impl<'a> SlicePart<'a> {
    /// The first field named `name` under the component.
    pub fn field(&self, name: &str) -> Option<&'a Element> {
        let crc = lowercase_crc32(name);
        descendants(self.element)
            .into_iter()
            .find(|element| element.name_crc == Some(crc))
    }

    /// The boolean field `name`; false when it is not there.
    pub fn flag(&self, name: &str) -> bool {
        self.field(name)
            .and_then(|field| field.as_bool().ok())
            .unwrap_or_default()
    }

    /// The `u32` field `name`.
    pub fn number(&self, name: &str) -> Option<u32> {
        self.field(name)?.as_u32().ok()
    }

    /// The `f32` field `name`.
    pub fn float(&self, name: &str) -> Option<f32> {
        self.field(name)?.as_f32().ok()
    }

    /// The text field `name`; `None` when it is empty or not there.
    pub fn text(&self, name: &str) -> Option<&'a str> {
        self.field(name)?
            .as_string()
            .ok()
            .filter(|text| !text.is_empty())
    }

    /// Its own component id: the first one in its stream, its base class's.
    pub fn component_id(&self) -> Option<u64> {
        let id = lowercase_crc32(ID_FIELD);
        descendants(self.element)
            .into_iter()
            .filter(|element| element.name_crc == Some(id))
            .find_map(|element| element.as_u64().ok())
    }

    /// The entity that the reference field `name` names; `None` when it names none.
    pub fn entity_ref(&self, name: &str) -> Option<u64> {
        entity_ref(self.field(name)?)
    }
}

/// The entity that the reference `element` names; `None` when it names none.
pub fn entity_ref(element: &Element) -> Option<u64> {
    let id = lowercase_crc32(ID_FIELD);
    descendants(element)
        .into_iter()
        .filter(|element| element.name_crc == Some(id))
        .find_map(|element| element.as_u64().ok())
        .filter(|entity| *entity != NO_ENTITY)
}

/// The replicated components of the slice whose root element is `root`, lowest number first; the
/// slice component of the slice's own wrapper entity is left out ([`SLICE_COMPONENT`]).
pub fn replicated_components(root: &Element) -> Vec<ReplicatedComponent<'_>> {
    replicated_among(&descendants(root))
}

/// [`replicated_components`] of the entities among `all` (a slice's elements).
pub(crate) fn replicated_among<'a>(all: &[&'a Element]) -> Vec<ReplicatedComponent<'a>> {
    let mut found: Vec<ReplicatedComponent<'a>> = parts_among(all)
        .into_iter()
        .filter_map(|part| {
            let index = replication_index(part.element).filter(|index| *index > 0)?;
            Some(ReplicatedComponent { index, part })
        })
        .collect();
    found.sort_by_key(|component| component.index);
    found
}

/// Every component of the entities of the slice whose root element is `root`, in stream order;
/// the slice component of the slice's own wrapper entity is left out ([`SLICE_COMPONENT`]).
pub fn slice_parts(root: &Element) -> Vec<SlicePart<'_>> {
    parts_among(&descendants(root))
}

fn parts_among<'a>(all: &[&'a Element]) -> Vec<SlicePart<'a>> {
    let name = lowercase_crc32(ENTITY_NAME_FIELD);
    let components = lowercase_crc32(COMPONENTS_FIELD);
    let active = lowercase_crc32(ENTITY_ACTIVE_FIELD);
    let entities = SliceEntities::of(all);
    let mut found = Vec::new();
    for (entity_id, entity) in entities.all() {
        let Some(list) = entity.child(components) else {
            continue;
        };
        let entity_name = entity
            .child(name)
            .and_then(|name| name.as_string().ok())
            .unwrap_or_default();
        let entity_active = entity
            .child(active)
            .and_then(|active| active.as_bool().ok())
            .unwrap_or(true);
        found.extend(
            list.children
                .iter()
                .filter(|element| element.type_id != SLICE_COMPONENT)
                .map(|element| SlicePart {
                    entity_id,
                    class: element.type_id,
                    entity: entity_name,
                    active: entity_active,
                    element,
                }),
        );
    }
    found
}
