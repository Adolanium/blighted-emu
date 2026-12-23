// SPDX-License-Identifier: AGPL-3.0-or-later
//! The slices a player's script spawns: the plants around a hit bend, and grow back when it ends.
//!
//! Observed (64 cards of two retail captures): each is an entity of its own at the player, with a
//! place and a turn, and all but the 5 m one a timer. It goes when the step ends, or with its
//! timer.

use bevy_ecs::entity::Entity;
use nw_content::town_props::ASSET_ID_LEN;
use nw_messages::{
    AssetId, BundleMember, DYNAMIC_SLICE_SUB_ID, DelayedEventState, GdeMetadataReplicatedState,
    MemberState, PositionInTheWorldReplicatedState, WorldPosition,
};

use super::crafting::{CARD_COMPONENT, Station, dynamic_ref};
use super::script_events::ScriptBatch;
use super::spell_areas::{SPELL_ENTITY_NAMESPACE, yaw_rotation};
use super::{Player, SimWorld};

/// The place and the timer of a slice's entity.
const PLACE_COMPONENT: u64 = 1;
const TIMER_COMPONENT: u64 = 2;
const MS_PER_S: f32 = 1_000.0;

/// A slice the steps name.
struct ScriptSlice {
    /// Its name in the step.
    name: &'static str,
    asset: [u8; ASSET_ID_LEN],
    /// The time of its timer; the 5 m one has none and lives as long as its one step
    /// (`Spear_Cyclone`, 0.333 to 0.9 s).
    life_ms: u16,
    /// Its card has a timer.
    timed: bool,
}

const SCRIPT_SLICES: [ScriptSlice; 5] = [
    ScriptSlice {
        name: "VFX_Veg_Bend_2m.dynamicslice",
        asset: [
            0xde, 0x3f, 0x7e, 0x3c, 0xf4, 0x2c, 0x5d, 0x52, 0xb8, 0xb1, 0x7a, 0xb9, 0xa4, 0x6a,
            0xd3, 0x9f,
        ],
        life_ms: 1_000,
        timed: true,
    },
    ScriptSlice {
        name: "VFX_Veg_Bend_2m_02.dynamicslice",
        asset: [
            0xe2, 0x14, 0x98, 0x0f, 0x09, 0x18, 0x5c, 0x63, 0x84, 0xdf, 0xa5, 0x60, 0xd3, 0x0f,
            0x01, 0x24,
        ],
        life_ms: 500,
        timed: true,
    },
    ScriptSlice {
        name: "VFX_Veg_Bend_5m.dynamicslice",
        asset: [
            0x61, 0x1a, 0x77, 0x67, 0x17, 0xc9, 0x51, 0x60, 0xad, 0x2b, 0x6d, 0x1b, 0x6c, 0xf7,
            0x58, 0x66,
        ],
        life_ms: 567,
        timed: false,
    },
    ScriptSlice {
        name: "VFX_Veg_Bend_Pullin_01.dynamicslice",
        asset: [
            0xfb, 0x83, 0x67, 0xff, 0x66, 0x93, 0x50, 0x84, 0xb8, 0x35, 0x06, 0x73, 0xa3, 0x8d,
            0x9c, 0x2a,
        ],
        life_ms: 500,
        timed: true,
    },
    ScriptSlice {
        name: "VFX_Veg_Push_2m.dynamicslice",
        asset: [
            0x7d, 0x1e, 0xa6, 0x6a, 0xa7, 0x3a, 0x5c, 0x2c, 0x9e, 0xe8, 0x97, 0x96, 0xa1, 0xd6,
            0x31, 0x5c,
        ],
        life_ms: 600,
        timed: true,
    },
];

impl SimWorld {
    /// Spawns the slice `name` at the player of `batch`. `Warhammer_AOE_01` has no card in 61
    /// retail captures: it does not leave the server.
    pub(super) fn spawn_script_slice(&mut self, batch: &ScriptBatch, name: &str, now_ms: u64) {
        let Some(slice) = SCRIPT_SLICES.iter().find(|slice| slice.name == name) else {
            tracing::debug!(name, "script slice without a card");
            return;
        };
        let at = batch.at;
        let Some(place) = WorldPosition::from_metres(at.x, at.y, at.z) else {
            return;
        };
        let namespace = SPELL_ENTITY_NAMESPACE ^ self.me.generation;
        let number = self.stations.place_camp(|number| {
            // A slot key is far below `usize::MAX` on the 64-bit targets the server runs on.
            let gde_ref = dynamic_ref(namespace, number as usize);
            let member = |component, state| BundleMember { component, state };
            let mut members = vec![
                member(
                    CARD_COMPONENT,
                    MemberState::GdeMetadata(GdeMetadataReplicatedState {
                        asset: Some(AssetId {
                            id: slice.asset,
                            sub_id: DYNAMIC_SLICE_SUB_ID,
                        }),
                        gde_ref: Some(gde_ref),
                    }),
                ),
                member(
                    PLACE_COMPONENT,
                    MemberState::Position(PositionInTheWorldReplicatedState {
                        position: Some(place),
                        rotation: Some(yaw_rotation(batch.yaw)),
                        scale: None,
                    }),
                ),
            ];
            if slice.timed {
                members.push(member(
                    TIMER_COMPONENT,
                    MemberState::DelayedEvent(DelayedEventState {
                        total_delay_s: Some(f32::from(slice.life_ms) / MS_PER_S),
                        completed: Some(false),
                    }),
                ));
            }
            Station {
                gde_ref,
                position: at,
                station_type: String::new(),
                name: Vec::new(),
                members,
            }
        });
        self.spell_entities
            .push((number, now_ms + u64::from(slice.life_ms)));
        if let Some(mut player) = self.world.get_mut::<Player>(batch.entity) {
            player.script.slice = Some(number);
        }
    }

    /// The step of the slice player `entity` spawned last ended: the slice goes.
    pub(super) fn despawn_script_slice(&mut self, entity: Entity, now_ms: u64) {
        let slice = self
            .world
            .get_mut::<Player>(entity)
            .and_then(|mut player| player.script.slice.take());
        if let Some(number) = slice {
            self.keep_spell_entity(number, now_ms);
        }
    }
}
