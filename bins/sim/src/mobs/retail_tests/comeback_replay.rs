// SPDX-License-Identifier: AGPL-3.0-or-later
//! the comeback rule against the retail captures: each death of a play is replayed with the
//! player's retail way through [`Mobs::respawn_due`], with the spawners and zones of the built
//! world file

use super::*;

/// names the file of the plays. its lines, tabs between the fields:
/// `play`, then the player's way `ms:x:y:z` with spaces between; under it for each death
/// `death`, `return` or `open` or `other`, vitals row, x, y, z, died ms, and the retail wait ms
/// (`open`: how long retail showed it dead)
const PLAYS_VARIABLE: &str = "NW_COMEBACK_PLAYS";
/// how far from retail a time still fits
const FIT_MS: u64 = 2_000;
const STEP_MS: u64 = 100;
/// longer than any rule waits
const LONGEST_MS: u64 = 400_000;
/// a death belongs to the level spawn of its row this near
const SPAWN_REACH_M: f32 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    Return,
    Open,
    Other,
}

struct Death {
    shown: Shown,
    row: u32,
    at: Position,
    died_ms: u64,
    wait_ms: u64,
}

#[derive(Default)]
struct Play {
    way: Vec<(u64, Position)>,
    deaths: Vec<Death>,
}

#[derive(Debug, Default, PartialEq)]
struct Count {
    returns: u32,
    fits: u32,
    open: u32,
    too_early: u32,
}

fn number<T: std::str::FromStr>(field: Option<&str>) -> T {
    field
        .and_then(|field| field.parse().ok())
        .expect("a number")
}

fn place<'a>(fields: &mut impl Iterator<Item = &'a str>) -> Position {
    let mut next = || number(fields.next());
    Position {
        x: next(),
        y: next(),
        z: next(),
    }
}

fn plays_of(text: &str) -> Vec<Play> {
    let mut plays: Vec<Play> = Vec::new();
    for line in text.lines() {
        let mut fields = line.split('\t');
        if fields.next() == Some("play") {
            let way = fields.next().expect("the way").split_whitespace();
            plays.push(Play {
                way: way
                    .map(|point| {
                        let mut parts = point.split(':');
                        (number(parts.next()), place(&mut parts))
                    })
                    .collect(),
                deaths: Vec::new(),
            });
            continue;
        }
        let shown = match fields.next() {
            Some("return") => Shown::Return,
            Some("open") => Shown::Open,
            _ => Shown::Other,
        };
        let death = Death {
            shown,
            row: number(fields.next()),
            at: place(&mut fields),
            died_ms: number(fields.next()),
            wait_ms: number(fields.next()),
        };
        plays.last_mut().expect("a play").deaths.push(death);
    }
    plays
}

/// how long each death of `play` waits, by index; none for one the rule keeps dead
fn waits(play: &Play, mut mobs: Mobs) -> HashMap<u32, u64> {
    let mut waits = HashMap::new();
    let (Some(first), Some(last)) = (play.deaths.first(), play.deaths.last()) else {
        return waits;
    };
    let mut deaths = (0..).zip(&play.deaths).peekable();
    let mut way = play.way.iter().peekable();
    let mut player = None;
    // the empty time of a zone runs from before the first death
    let start_ms = play
        .way
        .first()
        .map_or(first.died_ms, |(at_ms, _)| first.died_ms.min(*at_ms));
    for now_ms in (start_ms..=last.died_ms + LONGEST_MS).step_by(STEP_MS as usize) {
        while let Some((_, at)) = way.next_if(|(at_ms, _)| *at_ms <= now_ms) {
            player = Some(Seen {
                entity: PLAYER,
                position: *at,
                facing: None,
            });
        }
        while let Some((index, death)) = deaths.next_if(|(_, death)| death.died_ms <= now_ms) {
            mobs.died(mob_entity(index), death.died_ms);
        }
        let mut grid = SpatialGrid::new(comeback::NEAR_M).expect("grid");
        if let Some(player) = &player {
            grid.insert((player.entity, player.facing), player.position);
        }
        // a look in each step: the look of each second would add up to 1 s
        mobs.respawn_look = None;
        mobs.respawn_due(player.as_slice(), &grid, now_ms);
        for entity in mobs.take_respawned() {
            let index = spawn_index(entity).expect("a mob");
            waits.insert(index, now_ms - play.deaths[index as usize].died_ms);
        }
    }
    waits
}

#[test]
#[ignore = "a measure on the retail plays of NW_COMEBACK_PLAYS: it prints, it checks nothing"]
fn the_comeback_rule_against_the_retail_plays() {
    let path = std::env::var_os(PLAYS_VARIABLE).expect("the file of the plays");
    let plays = plays_of(&std::fs::read_to_string(path).expect("the plays"));
    let layout = nw_content::layout::repo_layout();
    let world = nw_world::WorldFile::load(&layout, OPEN_WORLD_LEVEL).expect("world file");
    let bundle = nw_content::ContentBundle::load(&layout).expect("the content bundle");
    let config = crate::config::tests::committed();
    let data =
        Arc::new(CombatData::from_tables(&bundle.tables, &config.combat.rows()).expect("rows"));
    let mut spawners: HashMap<u32, Vec<&VitalsSpawn>> = HashMap::new();
    for spawn in &world.vitals {
        spawners.entry(spawn.vitals_id).or_default().push(spawn);
    }
    let respawn_of = |death: &Death| {
        spawners
            .get(&death.row)?
            .iter()
            .map(|spawn| (position_of(spawn).distance(death.at), spawn))
            .filter(|(far_m, _)| *far_m <= SPAWN_REACH_M)
            .min_by(|(one, _), (other, _)| one.total_cmp(other))?
            .1
            .respawn
            .clone()
    };
    // with no name no zone is one of an unproven config
    let nameless = world.refresh_zones.iter().map(|zone| RefreshZone {
        config: String::new(),
        ..zone.clone()
    });
    for (choice, zones) in [
        (
            "the rule as built",
            Arc::from(world.refresh_zones.as_slice()),
        ),
        (
            "the zone rule in all zones",
            nameless.collect::<Arc<[RefreshZone]>>(),
        ),
    ] {
        let mut count = Count::default();
        for play in &plays {
            let spawns: Arc<[VitalsSpawn]> = play
                .deaths
                .iter()
                .map(|death| VitalsSpawn {
                    vitals_id: death.row,
                    level: TEST_LEVEL,
                    position: [death.at.x, death.at.y, death.at.z],
                    respawn: respawn_of(death),
                    ..VitalsSpawn::default()
                })
                .collect();
            let combat = config.combat_settings(
                Arc::clone(&data),
                Arc::clone(&spawns),
                crate::combat::tests::test_mob_ai(),
                crate::combat::test_support::test_scripts(),
            );
            let mut mobs = Mobs::new(spawns, &combat);
            mobs.set_refresh_zones(Arc::clone(&zones));
            mobs.set_cells(every);
            let waits = waits(play, mobs);
            for (index, death) in (0..).zip(&play.deaths) {
                let wait_ms = waits.get(&index);
                match death.shown {
                    Shown::Return => {
                        count.returns += 1;
                        count.fits += u32::from(
                            wait_ms.is_some_and(|wait| wait.abs_diff(death.wait_ms) <= FIT_MS),
                        );
                    }
                    Shown::Open => {
                        count.open += 1;
                        count.too_early +=
                            u32::from(wait_ms.is_some_and(|wait| wait + FIT_MS < death.wait_ms));
                    }
                    Shown::Other => {}
                }
            }
        }
        eprintln!("COMEBACK {choice}: {count:?}");
    }
}

#[test]
fn a_file_of_plays_reads() {
    let plays = plays_of(
        "play\t100:1:2:3 600:4:5:6\ndeath\topen\t7\t1.5\t2.5\t3.5\t200\t900\nplay\t\ndeath\treturn\t8\t0\t0\t0\t1\t2\n",
    );
    assert_eq!(plays.len(), 2);
    assert_eq!(plays[0].way.len(), 2);
    assert_eq!(plays[0].way[1].0, 600);
    let death = &plays[0].deaths[0];
    assert_eq!(
        (death.shown, death.row, death.died_ms, death.wait_ms),
        (Shown::Open, 7, 200, 900)
    );
    assert_eq!(plays[1].deaths[0].shown, Shown::Return);
}
