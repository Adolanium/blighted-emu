// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which layer a player gets, with no I/O. The order, never a random pick:
//!
//! 1. the layer the player asked for by hand;
//! 2. the layer of its group, then of its online friends;
//! 3. the layer with the best measured ping, then the next closest.
//!
//! The first one that takes a player at the character's place is it.

use nw_bus::{Companions, LayerCount, LayerId, LayerPing, PlayerLayer, Point, SimSlot};
use nw_db::SavedLayer;
use nw_sim_core::Position;

use crate::blocks::Assignment;

/// What the choice looks at.
#[derive(Debug, Clone, Copy)]
pub struct Preferences<'a> {
    /// The layer the player asked for by hand.
    pub asked: Option<LayerId>,
    /// Where its group and its online friends are.
    pub companions: &'a Companions,
    /// The pings its launcher measured.
    pub pings: &'a [LayerPing],
    /// The layer it was on last; `None` for a character that was on none.
    pub last: Option<LayerId>,
}

impl Preferences<'_> {
    /// `live` by closeness: the best ping first, a layer without a ping after those with one; on
    /// a tie the layer the character was on last, then the lowest number.
    #[must_use]
    pub fn nearest(&self, live: impl Iterator<Item = LayerId>) -> Vec<LayerId> {
        let mut layers: Vec<LayerId> = live.collect();
        layers.sort_by_key(|layer| {
            let ping = self
                .pings
                .iter()
                .find(|ping| ping.layer == *layer)
                .map_or(u32::MAX, |ping| ping.ping_ms);
            (ping, Some(*layer) != self.last, *layer)
        });
        layers
    }

    /// The layers `nearest` as this player wants them: the asked one, those of its group, those
    /// of its friends, then the closest ones.
    fn wanted(&self, nearest: &[LayerId]) -> Vec<LayerId> {
        let most_first = |counts: &[LayerCount]| {
            let players = |layer: &LayerId| {
                counts
                    .iter()
                    .filter(|count| count.layer == *layer)
                    .fold(0_u32, |sum, count| sum.saturating_add(count.players))
            };
            let mut with: Vec<LayerId> = nearest
                .iter()
                .copied()
                .filter(|layer| players(layer) > 0)
                .collect();
            // A stable sort: of two layers with as many companions the closest stays first.
            with.sort_by_key(|layer| std::cmp::Reverse(players(layer)));
            with
        };
        let mut wanted = Vec::with_capacity(nearest.len());
        for layer in self
            .asked
            .into_iter()
            .filter(|asked| nearest.contains(asked))
            .chain(most_first(&self.companions.group))
            .chain(most_first(&self.companions.friends))
            .chain(nearest.iter().copied())
        {
            if !wanted.contains(&layer) {
                wanted.push(layer);
            }
        }
        wanted
    }

    /// The layer that takes the player at `position`; `None` when every layer is full or closed
    /// there.
    #[must_use]
    pub fn choose(&self, assignment: &Assignment, position: Position) -> Option<LayerId> {
        self.wanted(&self.nearest(assignment.layers()))
            .into_iter()
            .find(|layer| assignment.is_open_at(*layer, position))
    }

    /// The layer that a player who is not in the open world yet belongs to: the one that would
    /// take it at `position` now, else the most wanted one. The first layer without any.
    #[must_use]
    pub fn home(&self, assignment: &Assignment, position: Position) -> LayerId {
        self.choose(assignment, position)
            .or_else(|| {
                self.wanted(&self.nearest(assignment.layers()))
                    .first()
                    .copied()
            })
            .unwrap_or(LayerId::FIRST)
    }
}

/// How a player comes to the open world.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrival {
    /// A login: any layer that takes new players.
    New,
    /// A login of a character whose body still stands on this layer: it goes into its body.
    Body(LayerId),
    /// A player in the world whose sim is gone: back to its own layer also when that takes no
    /// new players, else to the next closest one.
    Back,
}

/// Why no layer takes a player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoLayer {
    /// No live sim runs the place on any layer.
    NoSim,
    /// Every layer is full there.
    Full,
}

/// The layer and the sim that take a player of `preferences` at `position`.
///
/// # Errors
///
/// Returns [`NoLayer`] when none does.
pub fn place(
    assignment: &Assignment,
    preferences: &Preferences<'_>,
    arrival: Arrival,
    position: Position,
) -> Result<(LayerId, SimSlot), NoLayer> {
    if arrival == Arrival::Back {
        let nearest = preferences.nearest(assignment.layers());
        let player = PlayerLayer {
            home: preferences
                .last
                .or_else(|| nearest.first().copied())
                .unwrap_or(LayerId::FIRST),
            nearest,
            moved_at_ms: 0,
        };
        return assignment
            .table()
            .way_back(&player, Point::from(position))
            .map(|(layer, sim)| (layer, sim.clone()))
            .ok_or(NoLayer::NoSim);
    }
    let body = match arrival {
        Arrival::Body(layer) => Some(layer),
        Arrival::New | Arrival::Back => None,
    };
    if let Some((layer, sim)) =
        body.and_then(|layer| Some((layer, assignment.sim_at(layer, position)?)))
    {
        return Ok((layer, sim.clone()));
    }
    preferences
        .choose(assignment, position)
        .and_then(|layer| Some((layer, assignment.sim_at(layer, position)?.clone())))
        .ok_or_else(|| {
            let any_sim = assignment
                .layers()
                .any(|layer| assignment.sim_at(layer, position).is_some());
            if any_sim {
                NoLayer::Full
            } else {
                NoLayer::NoSim
            }
        })
}

/// Whether a character with the saved layer `saved` may go to layer `asked` by hand at
/// `now_ms`: it is its own, or its last move by hand is `wait_ms` ago.
#[must_use]
pub fn may_move(saved: Option<SavedLayer>, asked: LayerId, wait_ms: u64, now_ms: u64) -> bool {
    saved.is_none_or(|saved| {
        saved.layer == asked.number() || now_ms.saturating_sub(saved.moved_ms) >= wait_ms
    })
}

/// What a player keeps of the layers after it got `layer`: a layer it asked for, other than the
/// one it was on, is a move by hand at `now_ms`.
#[must_use]
pub fn player_layer(
    layer: LayerId,
    preferences: &Preferences<'_>,
    assignment: &Assignment,
    moved_at_ms: u64,
    now_ms: u64,
) -> PlayerLayer {
    let moved =
        preferences.asked == Some(layer) && preferences.last.is_some_and(|last| last != layer);
    PlayerLayer {
        home: layer,
        nearest: preferences.nearest(assignment.layers()),
        moved_at_ms: if moved { now_ms } else { moved_at_ms },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::BlockOwners;
    use crate::blocks::tests::{in_block, layer, sim, strip};

    const NOW_MS: u64 = 1_000_000;
    const WAIT_MS: u64 = 60_000;

    /// Three layers of one busy and one quiet block, each with one sim; the sims of the layers
    /// `closed` take no players.
    fn three_layers(closed: &[u16]) -> Assignment {
        let mut owners = BlockOwners::new(strip(&[(10, true), (10, false)]));
        let sims: Vec<_> = [1, 2, 3]
            .map(|number| crate::blocks::BlockSim {
                takes_players: !closed.contains(&number),
                ..sim(&format!("sim-{number}"), number, &[])
            })
            .into();
        owners.share(&sims);
        Assignment::new(1, &owners, &sims, Vec::new(), WAIT_MS)
    }

    fn pings(of: &[(u16, u32)]) -> Vec<LayerPing> {
        of.iter()
            .map(|(number, ping_ms)| LayerPing {
                layer: layer(*number),
                ping_ms: *ping_ms,
            })
            .collect()
    }

    fn count(number: u16, players: u32) -> LayerCount {
        LayerCount {
            layer: layer(number),
            players,
        }
    }

    #[test]
    fn the_asked_layer_goes_before_companions_and_companions_before_the_ping() {
        let pings = pings(&[(1, 90), (2, 20), (3, 50)]);
        let nobody = Companions::default();
        let friends = Companions {
            group: Vec::new(),
            friends: vec![count(1, 1), count(3, 2)],
        };
        let all = Companions {
            group: vec![count(1, 1)],
            ..friends.clone()
        };
        let table = three_layers(&[]);
        let chosen = |asked: Option<u16>, companions: &Companions| {
            Preferences {
                asked: asked.map(layer),
                companions,
                pings: &pings,
                last: Some(layer(1)),
            }
            .choose(&table, in_block(0))
            .map(LayerId::number)
        };
        assert_eq!(chosen(None, &nobody), Some(2), "the best ping");
        assert_eq!(chosen(None, &friends), Some(3), "where most friends are");
        assert_eq!(chosen(None, &all), Some(1), "the group before the friends");
        assert_eq!(chosen(Some(3), &all), Some(3), "asked by hand");
        assert_eq!(chosen(Some(9), &nobody), Some(2), "no such layer");
    }

    #[test]
    fn a_full_layer_sends_the_player_to_the_next_closest() {
        let pings = pings(&[(1, 90), (2, 20), (3, 50)]);
        let nobody = Companions::default();
        let chosen = |closed: &[u16]| {
            Preferences {
                asked: None,
                companions: &nobody,
                pings: &pings,
                last: None,
            }
            .choose(&three_layers(closed), in_block(1))
            .map(LayerId::number)
        };
        assert_eq!(chosen(&[2]), Some(3));
        assert_eq!(chosen(&[2, 3]), Some(1));
        assert_eq!(chosen(&[1, 2, 3]), None);
    }

    #[test]
    fn a_body_and_a_player_in_the_world_go_back_to_their_layer_also_when_it_is_closed() {
        let nobody = Companions::default();
        let pings = pings(&[(1, 90), (2, 20), (3, 50)]);
        let preferences = Preferences {
            asked: None,
            companions: &nobody,
            pings: &pings,
            last: Some(layer(1)),
        };
        let got = |closed: &[u16], arrival| {
            place(&three_layers(closed), &preferences, arrival, in_block(0))
                .map(|(layer, _)| layer.number())
        };
        assert_eq!(got(&[], Arrival::New), Ok(2));
        assert_eq!(got(&[1], Arrival::Body(layer(1))), Ok(1));
        assert_eq!(got(&[1], Arrival::Back), Ok(1));
        assert_eq!(got(&[1, 2, 3], Arrival::New), Err(NoLayer::Full));
        // Its layer is gone: the next closest one.
        let gone = Preferences {
            last: Some(layer(4)),
            ..preferences
        };
        let back = place(&three_layers(&[2]), &gone, Arrival::Back, in_block(0));
        assert_eq!(back.map(|(layer, _)| layer.number()), Ok(3));
        let off_the_map = Position {
            x: -1.0,
            ..in_block(0)
        };
        assert_eq!(
            place(&three_layers(&[]), &gone, Arrival::New, off_the_map),
            Err(NoLayer::NoSim)
        );
    }

    #[test]
    fn equal_pings_keep_the_last_layer() {
        let nobody = Companions::default();
        let nearest = |last: Option<u16>, pings: &[LayerPing]| {
            Preferences {
                asked: None,
                companions: &nobody,
                pings,
                last: last.map(layer),
            }
            .nearest([1, 2, 3].map(layer).into_iter())
            .into_iter()
            .map(LayerId::number)
            .collect::<Vec<_>>()
        };
        assert_eq!(nearest(None, &[]), [1, 2, 3]);
        assert_eq!(nearest(Some(3), &[]), [3, 1, 2]);
        assert_eq!(nearest(Some(3), &pings(&[(1, 5), (2, 5)])), [1, 2, 3]);
    }

    #[test]
    fn a_move_by_hand_waits_and_is_written_down() {
        let saved = |number: u16, ago_ms: u64| {
            Some(SavedLayer {
                layer: number,
                moved_ms: NOW_MS - ago_ms,
            })
        };
        let may = |saved, asked| may_move(saved, layer(asked), WAIT_MS, NOW_MS);
        assert!(may(None, 2), "a new character");
        assert!(may(saved(2, 1), 2), "its own layer");
        assert!(!may(saved(1, WAIT_MS - 1), 2));
        assert!(may(saved(1, WAIT_MS), 2));

        let nobody = Companions::default();
        let table = three_layers(&[]);
        let moved_at = |asked: Option<u16>, last: Option<u16>, got: u16| {
            let preferences = Preferences {
                asked: asked.map(layer),
                companions: &nobody,
                pings: &[],
                last: last.map(layer),
            };
            player_layer(layer(got), &preferences, &table, 5, NOW_MS).moved_at_ms
        };
        assert_eq!(moved_at(Some(2), Some(1), 2), NOW_MS);
        assert_eq!(moved_at(Some(2), Some(2), 2), 5, "it stays");
        assert_eq!(moved_at(None, Some(1), 2), 5, "not by hand");
        assert_eq!(moved_at(Some(2), None, 2), 5, "its first layer");
    }
}
