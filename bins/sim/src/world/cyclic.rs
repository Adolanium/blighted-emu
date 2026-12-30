// SPDX-License-Identifier: AGPL-3.0-or-later
//! The interactable faces of rotating quest stones. In build 25810808 the
//! Master_Cyclic_Gatherable_Instanced capital supplies the visuals. Its Gatherable0..4
//! prefab spawners are neither client-authoritative nor spawned on initialize. Each turn
//! needs its own child at the capital's transform. Register every child with
//! the parent script, but enable at most one for each player.

use std::collections::HashMap;

use nw_content::Tables;
use nw_content::gathering::CyclicGatherables;
use nw_content::variation_rows::VariationRows;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::entity_ids::phased_gde_ref;
use nw_messages::keyed_list::{KeyedList, MapChange};
use nw_messages::loot::{LOOT_TRACKER_COMPONENT, LootTrackerState, ScriptData};
use nw_messages::variation_state::{VARIATION_TYPE_INDEX, variation_body};
use nw_messages::{
    BundleGroup, BundleMember, DEPLETED_GATHERABLE, GatherableControllerState,
    GdeMetadataReplicatedState, HEALTHY_GATHERABLE, InteractState, MemberState, RAW_ID_LEN,
};
use nw_sim_core::Position;
use nw_world::records::Capital;

use super::crafting::{CARD_COMPONENT, dynamic_ref};
use super::encounter_roots::{card, turned_member};
use super::level_scripts::spawned_member;
use super::quest_objects::level_phase;
use super::slots::Slot;
use super::{ActiveQuest, Player};

/// Local interest keys between tutorial objects and weapon targets.
pub(super) const FACE_BASE: u64 = 1 << 41;
// Resolve the children's entity ids before sending the placed parent's map.
const STONE_BASE: u64 = FACE_BASE + (1 << 40);
const SCRIPT_COMPONENT: u64 = 2;
const CYCLIC_TABLE: &str = "Gatherable_Cyclic";
/// The level capital of a rotating stone.
const CYCLIC_CAPITAL_SLICE: &str = "Master_Cyclic_Gatherable_Instanced";
/// The face prefab that the stone's `Gatherable0..4` spawners name.
const AUTHORED_FACE_SLICE: &str = "slices/gatherables/master_quest_instanced.dynamicslice";
/// The spawner names of the faces: this prefix and the face's index (`Gatherable0`).
const FACE_SPAWNER_PREFIX: &str = "Gatherable";
/// A stone has two to five faces (`NumCyclicStates`; the row has `Gatherable0` to `Gatherable4`).
const MIN_CYCLIC_STATES: usize = 2;
const MAX_CYCLIC_STATES: usize = 5;
/// The replica components of the parent (`Master_Cyclic_Gatherable_Instanced`): its variation.
const PARENT_VARIATION_COMPONENT: u64 = 1;
/// The replica components of a face (`master_quest.dynamicslice`): variation, position,
/// gatherable controller and the interact state of `Healthy`.
const FACE_VARIATION_COMPONENT: u64 = 1;
const FACE_POSITION_COMPONENT: u64 = 2;
const FACE_CONTROLLER_COMPONENT: u64 = 3;
const FACE_INTERACT_COMPONENT: u64 = 4;
/// Our own design: a stone's turn state has no reset time in the player's script map (the
/// retail value is Unknown: no retail capture shows a stone's entry).
const NO_RESET_NS: u64 = 0;
/// Our own design, not retail: the namespace of the dynamic ids the server makes for the
/// faces ([`dynamic_ref`]). No retail capture shows the ids of a spawned face.
const FACE_NAMESPACE: u64 = u64::from_be_bytes(*b"cyc_face");
/// Our own design, not retail: the faces go out as Master_Quest.dynamicslice, build 25810808,
/// where retail spawns Master_Quest_Instanced. The authored spawner names
/// Master_Quest_Instanced, but that prefab points m_instancedLootEntityRef at
/// itself. The client skips replicated gatherable state for such controllers
/// (0x1433725e0, +0x200), and IsStateControlledBySlayerScript on the stone
/// disables its normal loot-based initialization (0x14337530b, +0x2da).
/// Master_Quest uses the same variation table and component indices with an
/// empty loot reference. The sim owns the private per-player state and can
/// therefore drive the Healthy child directly, without a client script event.
const FACE_ASSET: [u8; 16] = nw_messages::gde::asset_guid("f02a77538e87570a9e72ff12708dcad9");
const QUEST_TABLE: &str = "Gatherable_Quest";

#[derive(Debug, Clone, PartialEq)]
struct Face {
    id: [u8; RAW_ID_LEN],
    row: u16,
    delay_ms: u64,
    radius_m: f32,
}

#[derive(Debug, Clone, PartialEq)]
struct Stone {
    cyclic: String,
    capital: u64,
    variant: u16,
    activation: Option<String>,
    crc: u32,
    at: Position,
    rotation: [f32; 4],
    first: usize,
    count: usize,
}

/// The parent rotates and its previous interaction finishes independently.
/// Keep the child in its slot through the authored delay, even on the last turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Turn {
    ready_ms: u64,
    script_pending: bool,
}

impl Stone {
    fn visible_face(&self, player: &Player, quests: &[ActiveQuest], now_ms: u64) -> Option<usize> {
        if player
            .stone_turns
            .get(&self.crc)
            .is_some_and(|turn| now_ms < turn.ready_ms)
            || !quests
                .iter()
                .any(|quest| quest.run.waits_for_turn(&self.cyclic))
        {
            return None;
        }
        let turns = player
            .cyclic_turns
            .get(&self.cyclic)
            .copied()
            .unwrap_or_default();
        Some(self.first + turns as usize % self.count)
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Stones {
    stones: Vec<Stone>,
    faces: Vec<Face>,
    by_id: HashMap<[u8; RAW_ID_LEN], (usize, usize)>,
}

impl Stones {
    pub(crate) fn build(
        tables: &Tables,
        capitals: &[Capital],
        cyclics: &CyclicGatherables,
    ) -> Self {
        let rows = VariationRows::from_tables(tables);
        let radii: HashMap<_, _> = tables
            .variation_data
            .iter()
            .filter(|table| table.unique_id.eq_ignore_ascii_case(QUEST_TABLE))
            .flat_map(|table| &table.rows)
            .filter_map(|row| {
                Some((
                    row.variant_id.as_deref()?.to_lowercase(),
                    row.interaction_radius? as f32,
                ))
            })
            .collect();
        let definitions: HashMap<_, _> = tables
            .variation_data
            .iter()
            .filter(|table| table.unique_id.eq_ignore_ascii_case(CYCLIC_TABLE))
            .flat_map(|table| &table.rows)
            .filter_map(|row| Some((row.variant_id.as_deref()?.to_lowercase(), row)))
            .collect();
        let mut result = Self::default();
        for capital in capitals
            .iter()
            .filter(|c| c.slice_name.eq_ignore_ascii_case(CYCLIC_CAPITAL_SLICE))
        {
            let Some(cyclic) = capital.variant_name.as_ref().map(|s| s.to_lowercase()) else {
                continue;
            };
            let (Some(row), Some(variant)) =
                (definitions.get(&cyclic), rows.row(CYCLIC_TABLE, &cyclic))
            else {
                continue;
            };
            // A rotating stone reuses a single gatherable across faces. Multi-item
            // rituals have their own states and are not rotating stones.
            let [gatherable] = cyclics.gatherables_of(&cyclic) else {
                continue;
            };
            let crc = lowercase_crc32(gatherable);
            let Some(count) = row
                .num_cyclic_states
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| (MIN_CYCLIC_STATES..=MAX_CYCLIC_STATES).contains(n))
            else {
                continue;
            };
            let slots = [
                (&row.gatherable_0, &row.gatherable_0_variant, row.delay_0),
                (&row.gatherable_1, &row.gatherable_1_variant, row.delay_1),
                (&row.gatherable_2, &row.gatherable_2_variant, row.delay_2),
                (&row.gatherable_3, &row.gatherable_3_variant, row.delay_3),
                (&row.gatherable_4, &row.gatherable_4_variant, row.delay_4),
            ];
            let first = result.faces.len();
            let faces: Option<Vec<_>> = slots
                .into_iter()
                .take(count)
                .enumerate()
                .map(|(i, (slice, variant, delay))| {
                    let path = slice.as_deref()?.replace('\\', "/");
                    if !path.eq_ignore_ascii_case(AUTHORED_FACE_SLICE) {
                        return None;
                    }
                    Some(Face {
                        id: dynamic_ref(FACE_NAMESPACE, first + i),
                        row: rows.row(QUEST_TABLE, variant.as_deref()?)?,
                        radius_m: *radii.get(&variant.as_deref()?.to_lowercase())?,
                        delay_ms: std::time::Duration::try_from_secs_f64(delay.unwrap_or_default())
                            .ok()?
                            .as_millis()
                            .try_into()
                            .ok()?,
                    })
                })
                .collect();
            let Some(faces) = faces else { continue };
            let Some(id) = nw_world::capitals::capital_id(&capital.id) else {
                continue;
            };
            for (i, face) in faces.iter().enumerate() {
                result
                    .by_id
                    .insert(face.id, (result.stones.len(), first + i));
            }
            let [x, y, z] = capital.position;
            result.stones.push(Stone {
                cyclic,
                capital: id,
                variant,
                activation: row.ae_0_required_achievement_conditional.clone(),
                crc,
                at: Position { x, y, z },
                rotation: capital.rotation,
                first,
                count,
            });
            result.faces.extend(faces);
        }
        result
    }

    pub(super) fn add_visible(&self, numbers: &mut Vec<u64>, at: Position, radius_m: f32) {
        for (index, stone) in self.stones.iter().enumerate() {
            if stone.at.horizontal_distance(at) > radius_m {
                continue;
            }
            // The spawner bindings must also exist when entering the area
            // before the jewel is placed or after the quest is complete.
            numbers.extend((stone.first..stone.first + stone.count).map(|i| FACE_BASE + i as u64));
            numbers.push(STONE_BASE + index as u64);
        }
    }

    /// The placed parent carries the variation that supplies AchievementEvents
    /// on Visual_RotatedBasemesh (25810808, 0x1471f8660 and 0x1471f9da0).
    /// Bind the existing level entity in this phase. A dynamic asset here
    /// would create another mesh over the original.
    fn parent_group(&self, number: u64, slot: Slot, phase: u64) -> Option<BundleGroup> {
        if !slot.new {
            return None;
        }
        let stone = self
            .stones
            .get(usize::try_from(number.checked_sub(STONE_BASE)?).ok()?)?;
        // ReceivedServerSpawnedEntityInfo (0x90a8d6c8) counts Gatherable0..N
        // at 0x1471f7ca0. Only at NumCyclicStates, after the startup timer,
        // does 0x1471f9da0 forward AE.* to the rotating visual. The player's
        // script map can animate a turn even while this gate is still closed.
        let children = self.faces[stone.first..stone.first + stone.count]
            .iter()
            .enumerate()
            .map(|(i, face)| {
                (
                    lowercase_crc32(&format!("{FACE_SPAWNER_PREFIX}{i}")),
                    nw_messages::facet_of_raw_id(&face.id),
                )
            })
            .collect();
        Some(BundleGroup {
            interest: u64::from(slot.interest),
            members: vec![
                spawned_member(SCRIPT_COMPONENT, children)?,
                BundleMember {
                    component: CARD_COMPONENT,
                    state: MemberState::GdeMetadata(GdeMetadataReplicatedState {
                        asset: None,
                        gde_ref: Some(phased_gde_ref(stone.capital, phase)),
                    }),
                },
                BundleMember {
                    component: PARENT_VARIATION_COMPONENT,
                    state: MemberState::Recorded {
                        class: VARIATION_TYPE_INDEX,
                        body: variation_body(stone.variant),
                    },
                },
            ],
        })
    }

    /// Only the achievement named by an animating stone's AE.0 is held.
    /// Several stones of a puzzle may still be rotating together.
    pub(super) fn activation_time(&self, player: &Player, id: &str, now_ms: u64) -> Option<u64> {
        if player.stone_turns.is_empty() {
            return None;
        }
        self.stones
            .iter()
            .filter_map(|stone| {
                let turn = player.stone_turns.get(&stone.crc)?;
                (turn.ready_ms > now_ms && stone.activation.as_deref()?.eq_ignore_ascii_case(id))
                    .then_some(turn.ready_ms)
            })
            .max()
    }

    /// CyclicGatherable reads the parent's state on entry (25810808,
    /// 0x1471f9da0 via 0x143317820). On a change, 0x1471f99e0 uses the
    /// previous face's RotationPercent and Delay to animate the mesh.
    /// The quest event names the face just used, the script needs the next.
    pub(super) fn take_tracker(&self, player: &mut Player, first: bool) -> Option<BundleMember> {
        if player.cyclic_turns.is_empty()
            || !(first || player.stone_turns.values().any(|t| t.script_pending))
        {
            return None;
        }
        let phase = level_phase(player);
        let entries: Vec<_> = self
            .stones
            .iter()
            .filter_map(|stone| {
                let turns = player.cyclic_turns.get(&stone.cyclic)?;
                let pending = player
                    .stone_turns
                    .get_mut(&stone.crc)
                    .is_some_and(|turn| std::mem::take(&mut turn.script_pending));
                if !first && !pending {
                    return None;
                }
                let value = ScriptData {
                    state: u8::try_from(*turns as usize % stone.count).ok()?,
                    reset_ns: NO_RESET_NS,
                };
                Some((phased_gde_ref(stone.capital, phase), value))
            })
            .collect();
        if entries.is_empty() {
            return None;
        }
        player.list_version += 1;
        let version = player.list_version;
        let scripts = if first {
            KeyedList::full(version, entries)
        } else {
            KeyedList::Changes(
                entries
                    .into_iter()
                    .enumerate()
                    .map(|(i, (key, value))| MapChange {
                        key,
                        version: (i == 0).then_some(version),
                        value: Some(value),
                    })
                    .collect(),
            )
        };
        Some(BundleMember {
            component: LOOT_TRACKER_COMPONENT,
            state: MemberState::LootTracker(LootTrackerState {
                scripts: Some(scripts),
                ..LootTrackerState::default()
            }),
        })
    }

    pub(super) fn group(
        &self,
        number: u64,
        slot: Slot,
        player: &mut Player,
        quests: &[ActiveQuest],
        now_ms: u64,
    ) -> Option<BundleGroup> {
        if number >= STONE_BASE {
            return self.parent_group(number, slot, level_phase(player));
        }
        let index = usize::try_from(number.checked_sub(FACE_BASE)?).ok()?;
        let face = self.faces.get(index)?;
        let (stone, _) = self.by_id.get(&face.id)?;
        let stone = &self.stones[*stone];
        let enabled = stone.visible_face(player, quests, now_ms) == Some(index);
        if player.stone_faces.insert(index, enabled) == Some(enabled) && !slot.new {
            return None;
        }
        let mut members = Vec::new();
        if slot.new {
            members.extend([
                card(FACE_ASSET, face.id),
                BundleMember {
                    component: FACE_VARIATION_COMPONENT,
                    state: MemberState::Recorded {
                        class: VARIATION_TYPE_INDEX,
                        body: variation_body(face.row),
                    },
                },
                turned_member(
                    FACE_POSITION_COMPONENT,
                    [stone.at.x, stone.at.y, stone.at.z],
                    stone.rotation,
                ),
            ]);
        }
        members.extend([
            BundleMember {
                component: FACE_CONTROLLER_COMPONENT,
                state: MemberState::GatherableController(GatherableControllerState {
                    gatherable_state: Some(if enabled {
                        HEALTHY_GATHERABLE
                    } else {
                        DEPLETED_GATHERABLE
                    }),
                }),
            },
            BundleMember {
                component: FACE_INTERACT_COMPONENT,
                state: MemberState::Interact(InteractState {
                    enabled: Some(enabled),
                    has_interactors: Some(0),
                }),
            },
        ]);
        Some(BundleGroup {
            interest: u64::from(slot.interest),
            members,
        })
    }

    pub(super) fn owns(&self, id: &[u8; RAW_ID_LEN]) -> bool {
        self.by_id.contains_key(id)
    }

    pub(super) fn accepts(
        &self,
        request: &nw_messages::InteractionRequest,
        player: &Player,
        quests: &[ActiveQuest],
        position: Position,
        now_ms: u64,
    ) -> bool {
        let Some(&(stone, face)) = self.by_id.get(&request.target) else {
            return !self
                .stones
                .iter()
                .any(|stone| Some(stone.crc) == request.gatherable);
        };
        let stone = &self.stones[stone];
        request.gatherable == Some(stone.crc)
            && stone.at.distance(position) <= self.faces[face].radius_m
            && stone.visible_face(player, quests, now_ms) == Some(face)
    }

    pub(super) fn turned(&self, id: &[u8; RAW_ID_LEN], player: &mut Player, now_ms: u64) {
        if let Some(&(stone, face)) = self.by_id.get(id) {
            player.stone_turns.insert(
                self.stones[stone].crc,
                Turn {
                    ready_ms: now_ms.saturating_add(self.faces[face].delay_ms),
                    script_pending: true,
                },
            );
        }
    }
}

#[cfg(all(test, feature = "local-data"))]
mod tests {
    use super::*;
    use crate::objectives::{Event, Facts};
    use crate::world::tests::{NOW, SERVER_TIME, admit_at, bundle_in};
    use crate::world::{REPLICATION_CHANNEL, SimWorld};
    use nw_messages::{InteractionRequest, SlotRead, client_input::GATHER_KIND, facet_of_raw_id};

    const SIRIUS: &str = "06A_MSQ_18_ReturnSiriusJewel";
    const FIRST: &str = "cyclic_06a_msq_puzzle2_stone1";
    const SECOND: &str = "cyclic_06a_msq_puzzle2_stone2";

    /// Read back what the client gets. A quest marker without an interactable
    /// object left both stones unusable in the 2026-12-29 play session.
    fn updates(world: &mut SimWorld, now: u64) -> Vec<nw_messages::SlotUpdate> {
        let sent = world.bundles(now, SERVER_TIME).expect("replication");
        sent.outgoing
            .iter()
            .filter(|out| out.channel == REPLICATION_CHANNEL)
            .flat_map(|out| &out.envelopes)
            .flat_map(|bytes| SlotRead::of(&bundle_in(bytes)).expect("bundle").updates)
            .collect()
    }

    fn new_faces(world: &mut SimWorld, now: u64) -> HashMap<String, InteractionRequest> {
        let sent = updates(world, now);
        faces_in(world, now, sent)
    }

    fn faces_in(
        world: &mut SimWorld,
        now: u64,
        updates: Vec<nw_messages::SlotUpdate>,
    ) -> HashMap<String, InteractionRequest> {
        let entity = world.player_by_number(1).unwrap();
        let stones = &world.content.stones;
        let player = world.world.get::<Player>(entity).unwrap();
        let mut result = HashMap::new();
        for update in updates {
            let Some(face) = player
                .slots
                .assigned()
                .iter()
                .find_map(|(&number, &interest)| {
                    (interest == update.interest && (FACE_BASE..STONE_BASE).contains(&number))
                        .then(|| (number - FACE_BASE) as usize)
                })
            else {
                continue;
            };
            let target = stones.faces[face].id;
            let stone = &stones.stones[stones.by_id[&target].0];
            let member = |n| {
                &update
                    .members
                    .iter()
                    .find(|m| m.component == n)
                    .expect("component")
                    .state
            };
            if let Some(card) = &update.card {
                assert_eq!(card.gde_ref, Some(target));
                let asset = card.asset.as_ref().expect("asset");
                let (id, sub_id) =
                    nw_world::capitals::capital_asset("{F02A7753-8E87-570A-9E72-FF12708DCAD9}:2")
                        .expect("Master_Quest");
                assert_eq!((asset.id, asset.sub_id), (id, sub_id));
                let MemberState::Recorded { class, body } = member(1) else {
                    panic!("variation")
                };
                assert_eq!(*class, VARIATION_TYPE_INDEX);
                assert_eq!(
                    nw_messages::variation_state::variation_row(body),
                    Some(stones.faces[face].row)
                );
                assert!(matches!(member(2), MemberState::Position(_)));
            }
            let MemberState::Interact(s) = member(4) else {
                panic!("interaction")
            };
            let enabled = s.enabled.expect("enabled");
            let expected = if enabled {
                HEALTHY_GATHERABLE
            } else {
                DEPLETED_GATHERABLE
            };
            assert!(
                matches!(member(3), MemberState::GatherableController(s) if s.gatherable_state == Some(expected))
            );
            if !enabled {
                continue;
            }
            assert!(
                result
                    .insert(
                        stone.cyclic.clone(),
                        InteractionRequest {
                            target,
                            target_entity: facet_of_raw_id(&target),
                            interaction: now + face as u64,
                            kind: GATHER_KIND,
                            gatherable: Some(stone.crc),
                        }
                    )
                    .is_none()
            );
        }
        result
    }

    const FIRST_CAPITAL: &str = "2cc56fab-4eea-cb4c-421d-009a5103a490";
    const SECOND_CAPITAL: &str = "bcd80a51-a524-762d-d41e-8bd843333c81";

    fn parent(guid: &str) -> [u8; RAW_ID_LEN] {
        phased_gde_ref(nw_world::capitals::capital_id(guid).expect("capital"), 1)
    }

    fn check_parents(world: &SimWorld, sent: &[nw_messages::SlotUpdate]) {
        use nw_messages::wire::Reader;
        let stones = &world.content.stones;
        // Gatherable_Cyclic rows from the client's 25810808 datasheet.
        for (guid, row) in [(FIRST_CAPITAL, 17), (SECOND_CAPITAL, 18)] {
            let mut parents = sent.iter().filter(|update| {
                update.card.as_ref().and_then(|card| card.gde_ref) == Some(parent(guid))
            });
            let update = parents.next().expect("placed stone");
            assert!(parents.next().is_none(), "no duplicate mesh");
            assert!(update.card.as_ref().unwrap().asset.is_none());
            let script = update
                .members
                .iter()
                .find(|m| m.component == 2)
                .expect("parent script");
            let MemberState::Recorded { class: 3362, body } = &script.state else {
                panic!("Slayer script")
            };
            let mut reader = Reader::new(body);
            assert_eq!(reader.bytes(2).unwrap(), [1, 4]);
            let list =
                nw_messages::FullList::read(&mut reader, |r| Ok((r.u32()?, r.u64()?))).unwrap();
            reader.finish().unwrap();
            let stone = stones.stones.iter().find(|s| s.variant == row).unwrap();
            assert_eq!(list.elements.len(), 4);
            // CRCs from the four script entities in 0x1471f9270.
            for (i, key) in [0x578b4739, 0x208c77af, 0xb9852615, 0xce821683]
                .into_iter()
                .enumerate()
            {
                let target = stones.faces[stone.first + i].id;
                assert!(list.elements.contains(&(key, facet_of_raw_id(&target))));
                assert_eq!(
                    sent.iter()
                        .filter(|u| u.card.as_ref().and_then(|c| c.gde_ref) == Some(target))
                        .count(),
                    1
                );
            }
            assert!(update.members.iter().any(|m| m.component == 1
                && matches!(
                    &m.state, MemberState::Recorded {class, body} if *class == VARIATION_TYPE_INDEX
                        && nw_messages::variation_state::variation_row(body) == Some(row)
                )));
        }
    }

    fn scripts(updates: &[nw_messages::SlotUpdate]) -> &KeyedList<[u8; RAW_ID_LEN], ScriptData> {
        updates
            .iter()
            .filter(|update| update.is_local_player())
            .flat_map(|update| &update.members)
            .find_map(|member| match &member.state {
                MemberState::LootTracker(state) => state.scripts.as_ref(),
                _ => None,
            })
            .expect("player Slayer state")
    }

    // Both placed variations use SiriusPuzzleActivated for AE.0. The
    // achievement switches Glowing_Decals on for the whole puzzle.
    const SIRIUS_ACTIVATED: u32 = 5202;

    fn glow_bit(updates: &[nw_messages::SlotUpdate]) -> Option<bool> {
        use nw_messages::AchievementBits;
        let byte = SIRIUS_ACTIVATED / 8;
        let mask = 1 << (SIRIUS_ACTIVATED % 8);
        updates
            .iter()
            .filter(|u| u.is_local_player())
            .flat_map(|u| &u.members)
            .find_map(|m| {
                let MemberState::Achievement(achievements) = &m.state else {
                    return None;
                };
                let value = match achievements.bits.as_ref()? {
                    AchievementBits::Full(bits) => *bits.elements.get(byte as usize)?,
                    AchievementBits::Changes(changes) => {
                        changes.iter().find(|c| c.byte == byte)?.value
                    }
                };
                Some(value & mask != 0)
            })
    }

    fn check_turn(
        world: &mut SimWorld,
        now: u64,
        request: InteractionRequest,
        guid: &str,
        state: u8,
    ) {
        let sent = updates(world, now);
        assert_ne!(glow_bit(&sent), Some(true), "the stone is still turning");
        let KeyedList::Changes(changes) = scripts(&sent) else {
            panic!("one turn")
        };
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].key, parent(guid));
        assert_eq!(changes[0].value, Some(ScriptData { state, reset_ns: 0 }));
        let entity = world.player_by_number(1).expect("player");
        let player = world.world.get::<Player>(entity).expect("player");
        let (_, face) = world.content.stones.by_id[&request.target];
        let slot = player.slots.assigned()[&(FACE_BASE + face as u64)];
        let spent = sent
            .iter()
            .find(|update| update.interest == slot)
            .expect("spent child");
        assert!(spent.card.is_none());
        assert!(spent.members.iter().any(|m|
            matches!(&m.state, MemberState::GatherableController(s) if s.gatherable_state == Some(DEPLETED_GATHERABLE))
        ));
        assert!(
            spent
                .members
                .iter()
                .any(|m| matches!(&m.state, MemberState::Interact(s) if s.enabled == Some(false)))
        );
    }

    #[test]
    #[ignore = "needs the build 25810808 content bundle in NW_CONTENT_DIR"]
    fn sirius_rejoin_sends_two_usable_faces_and_rotates_only_the_gathered_one() {
        let (_level, mut world) = crate::quest_walk::tests::retail_world("sirius-stones");
        let mut admit = admit_at(1, 9797.25, false);
        admit.position.y = 3202.7;
        admit.position.z = 135.0;
        world.admit(&admit, NOW, SERVER_TIME).expect("admit");
        world.start_quest(1, SIRIUS, NOW).expect("quest");
        assert!(new_faces(&mut world, NOW).is_empty());
        let quest = world
            .quests
            .get_mut(&1)
            .expect("quests")
            .iter_mut()
            .find(|quest| quest.def.id.eq_ignore_ascii_case(SIRIUS))
            .expect("Sirius");
        quest.run.sync(
            &Facts {
                held: &[],
                places: Some(&["ancient_ruins_40123"]),
                achieved: None,
                level: None,
                territories: None,
                of_family: None,
                house_score: None,
            },
            NOW,
        );
        quest
            .run
            .event(Event::GameEvent("IO_06A_MSQ_18_siriusJewel_interact"), NOW);
        admit
            .quests
            .active
            .push((SIRIUS.to_owned(), quest.run.export(NOW)));
        world.leave(&admit.connection).expect("logout");

        // Use the normal login path, including the time sync. No explicit
        // quest event or turn after login should be needed to see the stones.
        admit.login = true;
        world.admit(&admit, NOW, SERVER_TIME).expect("login");
        let spawn = NOW + crate::world::OWN_CARD_DELAY_MS;
        assert!(new_faces(&mut world, spawn).is_empty());
        world.heard_from(&admit.connection);
        assert!(new_faces(&mut world, spawn + 1).is_empty());
        let ready = spawn + crate::world::OTHER_ENTITY_SETTLE_MS + 2;
        let sent = updates(&mut world, ready);
        check_parents(&world, &sent);
        let faces = faces_in(&mut world, ready, sent);
        assert_eq!(
            faces.len(),
            2,
            "stone definitions {:?}",
            world.content.stones.stones
        );
        let first = faces[FIRST];
        let second = faces[SECOND];
        assert_eq!(first.gatherable, Some(0xc6f7_8d00));
        assert_eq!(second.gatherable, Some(0x5ffe_dcba));
        let entity = world.player_by_number(1).expect("player");
        let player = world.world.get::<Player>(entity).expect("player");
        let stone = &world.content.stones;
        let at = Position::of_point([9796.031, 3202.2456, 134.8833]);
        assert!(
            !stone.accepts(&first, player, &[], at, ready + 100),
            "other player without the quest"
        );
        assert!(
            !stone.accepts(
                &first,
                player,
                world.quests_of_player(1),
                Position {
                    z: at.z + 4.0,
                    ..at
                },
                ready + 100
            ),
            "above the interaction sphere"
        );
        world.interact(&admit.connection, first, &[], ready + 200);
        assert_eq!(world.open_gathers.len(), 1);
        world.gathers_due(ready + 5000);
        assert!(world.open_gathers.is_empty());
        check_turn(&mut world, ready + 5000, first, FIRST_CAPITAL, 1);
        assert!(new_faces(&mut world, ready + 5999).is_empty());
        let next = new_faces(&mut world, ready + 6000);
        assert_eq!(next.len(), 1);
        let turned = next[FIRST];
        assert_ne!(first.target, turned.target);
        world.interact(
            &admit.connection,
            InteractionRequest {
                interaction: ready + 7500,
                ..first
            },
            &[],
            ready + 7500,
        );
        assert!(world.open_gathers.is_empty(), "old face refused");
        // Align the first stone, turn it away, then align the second.
        // The first must make the rest of a full revolution before the
        // two are correct together. Use only faces actually sent to us.
        let mut available = HashMap::from([(FIRST, turned), (SECOND, second)]);
        let mut now = ready + 8000;
        for (name, guid, state, solved) in [
            (FIRST, FIRST_CAPITAL, 2, false),
            (FIRST, FIRST_CAPITAL, 3, false),
            (SECOND, SECOND_CAPITAL, 1, false),
            (FIRST, FIRST_CAPITAL, 0, false),
            (FIRST, FIRST_CAPITAL, 1, false),
            (FIRST, FIRST_CAPITAL, 2, true),
        ] {
            let request = available[&name];
            world.interact(&admit.connection, request, &[], now);
            assert_eq!(world.open_gathers.len(), 1);
            world.gathers_due(now + 5000);
            assert!(world.open_gathers.is_empty());
            check_turn(&mut world, now + 5000, request, guid, state);
            now += 6000;
            let during = updates(&mut world, now - 1);
            assert_ne!(glow_bit(&during), Some(true));
            assert!(faces_in(&mut world, now - 1, during).is_empty());
            let settled = updates(&mut world, now);
            assert_eq!(glow_bit(&settled) == Some(true), solved);
            let next = faces_in(&mut world, now, settled);
            if solved {
                assert!(next.is_empty());
            } else {
                assert_eq!(next.len(), 1);
                assert_ne!(next[name].target, request.target);
                available.insert(name, next[name]);
            }
        }
        let entity = world.player_by_number(1).expect("player");
        let player = world.world.get::<Player>(entity).expect("player");
        assert_eq!(player.cyclic_turns.get(FIRST), Some(&6));
        assert_eq!(player.cyclic_turns.get(SECOND), Some(&1));
        admit.progression.achievements = player.flow.achievement_bits();
        assert!(
            world
                .quests_of_player(1)
                .iter()
                .all(|q| !q.run.waits_for_turn(FIRST) && !q.run.waits_for_turn(SECOND))
        );
        assert!(admit.progression.achievements.contains(&SIRIUS_ACTIVATED));
        assert!(new_faces(&mut world, now + 2000).is_empty());

        // On login the player's script map must already be available when
        // the client loads the two level objects, even after solving the puzzle.
        world.leave(&admit.connection).expect("logout");
        admit.progression.cyclic_turns = [(FIRST.to_owned(), 6), (SECOND.to_owned(), 1)].into();
        admit.quests.active.clear();
        let login = now + 4000;
        world.admit(&admit, login, SERVER_TIME).expect("login");
        let sent = updates(&mut world, login + crate::world::OWN_CARD_DELAY_MS);
        assert_eq!(glow_bit(&sent), Some(true), "solved on login");
        let KeyedList::Full(states) = scripts(&sent) else {
            panic!("initial state")
        };
        assert_eq!(states.elements.len(), 2);
        for (guid, state) in [(FIRST_CAPITAL, 2), (SECOND_CAPITAL, 1)] {
            assert!(
                states
                    .elements
                    .contains(&(parent(guid), ScriptData { state, reset_ns: 0 }))
            );
        }
        world.heard_from(&admit.connection);
        let spawn = login + crate::world::OWN_CARD_DELAY_MS;
        assert!(new_faces(&mut world, spawn + 1).is_empty());
        let now = spawn + crate::world::OTHER_ENTITY_SETTLE_MS + 2;
        let sent = updates(&mut world, now);
        check_parents(&world, &sent);
        assert!(faces_in(&mut world, now, sent).is_empty());
    }
}
