// SPDX-License-Identifier: AGPL-3.0-or-later
//! The layers of a world. A layer is one whole copy of the open world with its own players and
//! mobs; every layer has the same map, the same blocks and the same rules. The characters, the
//! companies and the territories are one for all layers. Sims that run instances and the
//! tutorial have no layer: players of every layer meet there.

use nw_messages::{GDE_ID_LEN, RAW_ID_LEN};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::id::BusId;
use crate::message::{ItemState, Point};

/// The most layers of a world: far above any real world, so a bad number is found early.
pub const MAX_LAYERS: u16 = 256;

/// The number of a layer, from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct LayerId(u16);

/// A number that is no layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a layer has a number from 1 to {MAX_LAYERS}, not {0}")]
pub struct LayerIdError(pub u16);

impl LayerId {
    /// The first layer: the only one of a world without more.
    pub const FIRST: Self = Self(1);

    /// The number.
    #[must_use]
    pub const fn number(self) -> u16 {
        self.0
    }
}

impl TryFrom<u16> for LayerId {
    type Error = LayerIdError;

    fn try_from(number: u16) -> Result<Self, LayerIdError> {
        if (Self::FIRST.0..=MAX_LAYERS).contains(&number) {
            Ok(Self(number))
        } else {
            Err(LayerIdError(number))
        }
    }
}

impl From<LayerId> for u16 {
    fn from(layer: LayerId) -> Self {
        layer.0
    }
}

impl std::fmt::Display for LayerId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// One live layer in the director's cell table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerTable {
    /// The layer.
    pub layer: LayerId,
    /// The owner of each block, as an index into the table's sims.
    pub owners: Vec<Option<u16>>,
    /// The blocks whose sim takes no new players now, in order.
    pub closed: Vec<u16>,
    /// Whether the layer is full: every busy block of it is closed.
    pub full: bool,
    /// Its players.
    pub players: u32,
}

/// What a player keeps of the layers, on every sim it is on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerLayer {
    /// Its layer. A player on a shared sim comes back to it.
    pub home: LayerId,
    /// Every layer it knows, the closest first, by the ping its launcher measured: where it goes
    /// when its own layer is gone.
    pub nearest: Vec<LayerId>,
    /// Unix milliseconds of its last move to another layer by hand; 0 for none.
    pub moved_at_ms: u64,
}

impl Default for PlayerLayer {
    fn default() -> Self {
        Self {
            home: LayerId::FIRST,
            nearest: Vec::new(),
            moved_at_ms: 0,
        }
    }
}

impl PlayerLayer {
    /// The layers it wants to be in, the best first: its own, then the closest ones.
    pub fn wanted(&self) -> impl Iterator<Item = LayerId> + '_ {
        std::iter::once(self.home).chain(
            self.nearest
                .iter()
                .copied()
                .filter(|layer| *layer != self.home),
        )
    }
}

/// What a player's launcher says about the layers at a login.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerWish {
    /// The layer the player asked for by hand.
    #[serde(default)]
    pub layer: Option<LayerId>,
    /// The measured time to each layer and back, in milliseconds.
    #[serde(default)]
    pub pings: Vec<LayerPing>,
}

/// The measured time to a layer and back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerPing {
    /// The layer.
    pub layer: LayerId,
    /// Milliseconds there and back.
    pub ping_ms: u32,
}

/// The load of one block in a sim's heartbeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockLoad {
    /// The block.
    pub block: u16,
    /// The players in it.
    pub players: u32,
    /// It cannot move to another sim now: players fight in a world event or take a fort there,
    /// or a free-for-all drop lies there.
    pub held: bool,
}

/// The director asks the social service on which layers the companions of a character play.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanionsQuery {
    /// The character.
    pub character: Uuid,
}

/// The answer to [`CompanionsQuery`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Companions {
    /// The online members of its group in each layer.
    pub group: Vec<LayerCount>,
    /// Its online friends in each layer.
    pub friends: Vec<LayerCount>,
}

/// Some players in a layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerCount {
    /// The layer.
    pub layer: LayerId,
    /// How many.
    pub players: u32,
}

/// The login service asks the director which layer a character will get, so that it can name the
/// gateway of that layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerAsk {
    /// The character.
    pub character: Uuid,
    /// What its launcher says about the layers.
    pub wish: LayerWish,
}

/// The answer to [`LayerAsk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayerAnswer {
    /// This layer takes the character now.
    Layer(LayerId),
    /// Every layer is full, or the director has none yet.
    NoLayer,
}

/// What a block that moves to another sim of its layer holds: the old owner sends it to the new
/// one, so no mob comes back to life, no empty gather node is full and no loot is lost by the
/// move.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockHandover {
    /// The old owner.
    pub from: BusId,
    /// The layer.
    pub layer: LayerId,
    /// The block.
    pub block: u16,
    /// The version of the table that moved it.
    pub version: u64,
    /// The mobs that are not as a new spawn is.
    pub mobs: Vec<HandoverMob>,
    /// The gather nodes that left their default state.
    pub nodes: Vec<SharedNode>,
    /// The loot bags that wait for their owners.
    pub bags: Vec<HandoverBag>,
}

/// One mob of a [`BlockHandover`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HandoverMob {
    /// Its place in the level's list of spawns, the same on every sim of a level.
    pub spawn: u32,
    /// The slice asset it was made with, when its spawner has more than one.
    pub asset: Option<[u8; GDE_ID_LEN]>,
    /// Where it is.
    pub position: Point,
    /// Its heading, radians; `None` when it never turned from its spawn's.
    pub yaw: Option<f32>,
    /// Its health, of its max health without effects: the new sim gives it its buffs anew.
    pub health: u32,
    /// Since when it is dead; `None` while it lives.
    pub dead: Option<DeadMob>,
}

/// The death of a [`HandoverMob`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeadMob {
    /// Milliseconds since it died.
    pub for_ms: u64,
    /// Its corpse is gone.
    pub buried: bool,
    /// Milliseconds since its corpse was skinned; `None` when it was not.
    pub skinned_for_ms: Option<u64>,
}

/// What a sim tells the sims beside it on its layer: how the gather nodes and the corpses near them
/// stand now. One that players of two sims reach has one state for both.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeNews {
    /// The sim that tells.
    pub from: BusId,
    /// Its layer.
    pub layer: LayerId,
    /// The nodes.
    pub nodes: Vec<SharedNode>,
    /// The corpses.
    pub corpses: Vec<SharedCorpse>,
}

/// The corpse of a mob that players skin, as one sim tells another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedCorpse {
    /// The mob's entity number.
    pub mob: u64,
    /// How it stands.
    pub state: SharedCorpseState,
}

/// How a [`SharedCorpse`] stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SharedCorpseState {
    /// No player of the sim that tells skins it.
    Whole,
    /// A player of the sim that tells skins it.
    InWork {
        /// Since when, Unix ms.
        since_unix_ms: u64,
    },
    /// Skinned.
    Skinned {
        /// When, Unix ms.
        at_unix_ms: u64,
    },
}

/// A gather node that left its default state, as one sim tells another.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SharedNode {
    /// Its id (`GdeRef`).
    pub gde_ref: [u8; RAW_ID_LEN],
    /// The level gatherable point it stands at.
    pub point: u32,
    /// Where its first gatherer stood.
    pub position: Point,
    /// The version of its states, which its clients got last.
    pub version: u32,
    /// How it stands.
    pub state: SharedNodeState,
}

/// How a [`SharedNode`] stands.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum SharedNodeState {
    /// Harvested.
    Empty {
        /// When, Unix ms; `None` when the sim does not know (a depletion kept over a restart).
        harvested_at_unix_ms: Option<u64>,
        /// When it grows back, Unix ms.
        respawn_at_unix_ms: u64,
    },
    /// Grown.
    Grown {
        /// How many players of the sim that tells gather it.
        gatherers: u32,
        /// Since when the first of them does, Unix ms (0 without one).
        since_unix_ms: u64,
        /// The work a stopped gather left on it, ms.
        work_left_ms: Option<u64>,
    },
}

/// One loot bag of a [`BlockHandover`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HandoverBag {
    /// Its id.
    pub id: [u8; RAW_ID_LEN],
    /// Where it lies.
    pub position: Point,
    /// The entity number of the player whose loot it holds.
    pub owner: u64,
    /// Its items with their counts and own values.
    pub items: Vec<(String, u32, Option<ItemState>)>,
    /// How long it lies already, ms.
    pub lies_for_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layer_has_a_number_from_one() {
        assert!(LayerId::try_from(0).is_err());
        assert!(LayerId::try_from(MAX_LAYERS + 1).is_err());
        assert_eq!(LayerId::try_from(1), Ok(LayerId::FIRST));
        assert_eq!(LayerId::try_from(MAX_LAYERS).map(u16::from), Ok(MAX_LAYERS));
    }

    #[test]
    fn a_player_wants_its_own_layer_first() {
        let layer = |number| LayerId::try_from(number).expect("a layer");
        let player = PlayerLayer {
            home: layer(2),
            nearest: vec![layer(3), layer(2), layer(1)],
            moved_at_ms: 0,
        };
        assert_eq!(
            player.wanted().collect::<Vec<_>>(),
            [layer(2), layer(3), layer(1)]
        );
    }
}
