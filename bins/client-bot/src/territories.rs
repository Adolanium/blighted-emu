// SPDX-License-Identifier: AGPL-3.0-or-later
//! The zones, areas and points of interest the client reports by itself as the player goes into
//! and out of them: 2297 on the way in while the place still has something to unlock, 6416 on
//! each way out (Observed: 5,348 and 16,256 retail calls of 994 ledgers).
//!
//! The client looks at the shape of a territory and at its discovery circle, each on its own
//! (`FUN_1429f0c40`, `FUN_1429f74c0`). The id it names is the one of the territory's plot in the
//! phase of the plot's sector (Observed: 403 of the 405 calls of `Playthrough_Part_06` whose
//! sector was in the last 6310; the other two are zones, which have none). While it does not
//! know that phase, the entry waits; a player who leaves before it is known sends 6734 too
//! (Observed: 270 of 270 calls of 6734 go with a 6416 whose id has no phase).

use std::collections::BTreeMap;
use std::sync::Arc;

use nw_formats::territory_plots::{
    Plot, PlotAchievement, PlottedTerritory, TerritoryPlots, polygon_holds,
};
use nw_messages::entity_ids::phased_gde_ref;
use nw_messages::facet::component;
use nw_messages::level_info::{OPEN_WORLD_LEVEL, PhasingEntry};
use nw_messages::objectives::OBJECTIVES_TARGET;
use nw_messages::{ClientFacetMsg, FacetHeader};

use crate::brain::distance;
use crate::last_lines::LastLines;
use crate::world::World;

/// The phase in the id of a plot that has none, or whose phase the client does not know.
const NO_PHASE: u64 = 0;
/// The achievement a 2297 names when it unlocks none.
const NO_ACHIEVEMENT: u32 = 0;

/// The last phase of each sector of the world the server named (6310).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SectorPhases(Vec<PhasingEntry>);

impl SectorPhases {
    /// Keeps the entries of an update. A sector it does not name keeps its last phase (Observed:
    /// 78 of the 84 exits of `Playthrough_Part_06` from a sector that had left the update).
    pub fn read(&mut self, entries: &[PhasingEntry]) {
        for entry in entries {
            self.0
                .retain(|old| (old.key_type, old.key_id) != (entry.key_type, entry.key_id));
            self.0.push(*entry);
        }
    }

    /// The phase in the id of `plot`: of its phasing area, else of its grid cell; `None` while
    /// the client does not know it.
    fn of(&self, plot: &Plot) -> Option<u64> {
        if !plot.phased {
            return Some(NO_PHASE);
        }
        let [x, y] = plot.place;
        let of_area = plot
            .phasing_area
            .and_then(|area| self.0.iter().find(|entry| entry.is_of_area(area)));
        of_area
            .or_else(|| {
                self.0
                    .iter()
                    .find(|entry| entry.is_of_cell_at(&OPEN_WORLD_LEVEL, x, y))
            })
            .map(|entry| entry.phase_id)
    }
}

/// The two edges of a territory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Edge {
    /// Its shape: what it unlocks is charted.
    Shape,
    /// Its circle: what it unlocks is discovered.
    Circle,
}

impl Edge {
    const ALL: [Self; 2] = [Self::Shape, Self::Circle];

    fn holds(self, territory: &PlottedTerritory, here: [f32; 2]) -> bool {
        match self {
            Self::Shape => polygon_holds(&territory.corners, here),
            Self::Circle => territory
                .circle
                .is_some_and(|circle| distance(circle.centre, here) <= circle.radius),
        }
    }

    const fn unlocks(self, territory: &PlottedTerritory) -> Option<PlotAchievement> {
        match self {
            Self::Shape => territory.charted,
            Self::Circle => territory.discovered,
        }
    }
}

/// What the bot did about an edge it is inside of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    /// The entry waits for the phase of the plot's sector.
    Waits,
    /// The entry went out, or there was nothing to unlock.
    Done,
}

/// The territories a bot is in, and the calls its client owes for them.
#[derive(Debug, Default)]
pub struct Territories {
    table: Arc<TerritoryPlots>,
    /// Each edge the bot is inside of, by plot.
    inside: BTreeMap<(u64, Edge), Entry>,
    lines: LastLines,
}

impl Territories {
    /// The detector of a bot for the territories of `table`.
    pub fn new(table: Arc<TerritoryPlots>) -> Self {
        Self {
            table,
            ..Self::default()
        }
    }

    /// The calls for the edges the bot crossed since the last look, in order.
    pub fn look(&mut self, world: &World, now_ms: u64) -> Vec<ClientFacetMsg> {
        let (Some(own), Some(place)) = (world.own_entity(), world.own_place()) else {
            return Vec::new();
        };
        if world.level_folder() != Some(OPEN_WORLD_LEVEL.folder) {
            self.inside.clear();
            return Vec::new();
        }
        let here = [place.x, place.y];
        let mut calls = Vec::new();
        for territory in &self.table.territories {
            for edge in Edge::ALL {
                let within = edge.holds(territory, here);
                for plot in &territory.plots {
                    let entry = self.inside.get(&(plot.id, edge)).copied();
                    if entry.is_none() && !within {
                        continue;
                    }
                    let phase = world.sectors().of(plot);
                    let next = step(entry, within, phase, || {
                        to_unlock(territory, edge, |bit| world.has_achievement(bit))
                    });
                    match next.state {
                        Some(state) => self.inside.insert((plot.id, edge), state),
                        None => self.inside.remove(&(plot.id, edge)),
                    };
                    for call in next.calls {
                        self.lines.push(format!(
                            "territory {} {call:?} {edge:?} at {now_ms} ms, ({:.1}, {:.1})",
                            territory.territory, here[0], here[1]
                        ));
                        let achievement = edge.unlocks(territory);
                        let of = (territory.territory, plot, achievement);
                        calls.push(call.message(own, of, phase.unwrap_or(NO_PHASE)));
                    }
                }
            }
        }
        calls
    }

    /// The bot logs in again: the client loads the level anew.
    pub fn leave(&mut self) {
        self.inside.clear();
    }

    /// The last calls, one line each, for the report of the bot.
    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.lines.iter()
    }
}

/// Whether the client reports the way into `edge` of `territory`: while what the edge unlocks is
/// not `held`, or when it unlocks nothing (Observed: 1,479 of the 5,348 retail calls of 2297 name
/// no achievement, all 305 of the zones with them).
fn to_unlock(territory: &PlottedTerritory, edge: Edge, held: impl Fn(u32) -> bool) -> bool {
    edge.unlocks(territory)
        .is_none_or(|achievement| !held(achievement.bit))
}

/// One call of the client's territory detector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Call {
    /// 2297.
    Entered,
    /// 6734.
    LeftUnphased,
    /// 6416.
    Left,
}

/// What comes of a look at one edge.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Step {
    state: Option<Entry>,
    calls: Vec<Call>,
}

/// The next step of an edge in the state `entry` once the bot is `within` it or not, with the
/// phase `phase` of its plot; `to_unlock` says whether the entry is to be reported.
fn step(
    entry: Option<Entry>,
    within: bool,
    phase: Option<u64>,
    to_unlock: impl FnOnce() -> bool,
) -> Step {
    let (state, calls) = match (entry, within) {
        (None, false) => (None, Vec::new()),
        (Some(Entry::Done), true) => (Some(Entry::Done), Vec::new()),
        (None, true) if !to_unlock() => (Some(Entry::Done), Vec::new()),
        (None | Some(Entry::Waits), true) => match phase {
            Some(_) => (Some(Entry::Done), vec![Call::Entered]),
            None => (Some(Entry::Waits), Vec::new()),
        },
        (Some(Entry::Waits), false) => (None, vec![Call::LeftUnphased, Call::Left]),
        (Some(Entry::Done), false) => (None, vec![Call::Left]),
    };
    Step { state, calls }
}

impl Call {
    /// The message of the player `own` about the territory `id`, its `plot` in the phase `phase`
    /// and the `achievement` of the edge.
    fn message(
        self,
        own: u64,
        (territory, plot, achievement): (u16, &Plot, Option<PlotAchievement>),
        phase: u64,
    ) -> ClientFacetMsg {
        let header = |component: u64| FacetHeader {
            target: own.wrapping_add(component),
            entity: own,
        };
        let area = phased_gde_ref(plot.id, phase);
        match self {
            Self::Entered => ClientFacetMsg::TerritoryEntered {
                header: header(component::TERRITORY_DETECTOR),
                area,
                area_entity: plot.id,
                extra: plot.target(),
                territory,
                unknown: achievement.map_or(NO_ACHIEVEMENT, |achievement| achievement.crc),
            },
            Self::Left => ClientFacetMsg::TerritoryExited {
                header: header(component::TERRITORY_DETECTOR),
                area,
                area_entity: plot.id,
                extra: plot.target(),
                territory,
            },
            Self::LeftUnphased => ClientFacetMsg::ExitedTerritoryFallback {
                header: header(OBJECTIVES_TARGET),
                territory,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_formats::territory_plots::PlotCircle;

    use super::*;

    const PHASE: u64 = 0xa5b5_ccc4_6aa9_72b9;
    const FARM: PlotAchievement = PlotAchievement { crc: 0x21, bit: 3 };

    /// The retail 2297 for the watchtower 40148 has its id in the phase of its sector.
    const WATCHTOWER: Plot = Plot {
        id: 0xcf8e_a04c_c45e_cb33,
        child: 0,
        component: 0x4fb0_21a8_6df7_ae7a,
        place: [7305.0, 3093.0],
        phased: true,
        phasing_area: None,
    };

    fn farm() -> PlottedTerritory {
        PlottedTerritory {
            territory: 40_148,
            corners: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
            circle: Some(PlotCircle {
                centre: [5.0, 5.0],
                radius: 20.0,
            }),
            charted: Some(FARM),
            ..PlottedTerritory::default()
        }
    }

    #[test]
    fn an_entry_goes_out_once_and_each_way_out_too() {
        let entered = step(None, true, Some(PHASE), || true);
        assert_eq!(entered.state, Some(Entry::Done));
        assert_eq!(entered.calls, [Call::Entered]);
        let stays = step(entered.state, true, Some(PHASE), || true);
        assert_eq!((stays.state, stays.calls), (Some(Entry::Done), Vec::new()));
        let left = step(stays.state, false, Some(PHASE), || true);
        assert_eq!((left.state, left.calls), (None, vec![Call::Left]));
        let charted = step(None, true, Some(PHASE), || false);
        assert_eq!(charted.state, Some(Entry::Done));
        assert!(charted.calls.is_empty());
    }

    #[test]
    fn an_entry_waits_for_the_phase_of_its_sector() {
        let waits = step(None, true, None, || true);
        assert_eq!((waits.state, waits.calls), (Some(Entry::Waits), Vec::new()));
        let known = step(Some(Entry::Waits), true, Some(PHASE), || true);
        assert_eq!(known.calls, [Call::Entered]);
        let left = step(Some(Entry::Waits), false, None, || true);
        assert_eq!(left.calls, [Call::LeftUnphased, Call::Left]);
    }

    #[test]
    fn a_held_achievement_leaves_nothing_to_unlock() {
        let held = |bit| bit == FARM.bit;
        assert!(!to_unlock(&farm(), Edge::Shape, held));
        assert!(to_unlock(&farm(), Edge::Shape, |_| false));
        assert!(to_unlock(&farm(), Edge::Circle, held), "it unlocks nothing");
    }

    #[test]
    fn the_circle_reaches_beyond_the_shape() {
        const BESIDE: [f32; 2] = [15.0, 5.0];
        assert!(!Edge::Shape.holds(&farm(), BESIDE));
        assert!(Edge::Circle.holds(&farm(), BESIDE));
    }

    #[test]
    fn a_sector_keeps_its_last_phase() {
        let mut sectors = SectorPhases::default();
        assert_eq!(sectors.of(&WATCHTOWER), None);
        let [x, y] = WATCHTOWER.place;
        sectors.read(&PhasingEntry::open_world(
            &OPEN_WORLD_LEVEL,
            x,
            y,
            PHASE,
            &[],
        ));
        sectors.read(&[PhasingEntry::area(30_155, 1)]);
        assert_eq!(sectors.of(&WATCHTOWER), Some(PHASE));
        let in_area = Plot {
            phasing_area: Some(30_155),
            ..WATCHTOWER
        };
        assert_eq!(sectors.of(&in_area), Some(1));
    }

    #[test]
    fn a_plot_without_a_phase_waits_for_no_sector() {
        let omnipresent = Plot {
            phased: false,
            ..WATCHTOWER
        };
        assert_eq!(SectorPhases::default().of(&omnipresent), Some(NO_PHASE));
    }

    #[test]
    fn an_entry_names_the_plot_its_component_and_the_achievement() {
        const OWN: u64 = 7;
        let call = Call::Entered.message(OWN, (40_148, &WATCHTOWER, Some(FARM)), PHASE);
        assert_eq!(
            call,
            ClientFacetMsg::TerritoryEntered {
                header: FacetHeader {
                    target: OWN + component::TERRITORY_DETECTOR,
                    entity: OWN,
                },
                area: phased_gde_ref(WATCHTOWER.id, PHASE),
                area_entity: WATCHTOWER.id,
                extra: 0x1f3e_c1f5_3256_79ad,
                territory: 40_148,
                unknown: FARM.crc,
            }
        );
    }
}
