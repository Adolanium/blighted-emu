// SPDX-License-Identifier: AGPL-3.0-or-later
//! the reaction rule against the retail captures: each chain of player hits on a mob is fed to
//! [`MobTrack`], which only gets what a server knows (the hit and the action the mob plays), and
//! each hit is compared with what the retail mob did

use std::collections::BTreeMap;

use nw_content::ContentBundle;
use nw_content::combat::{AttackRow, CombatData};

use super::super::mob_reaction::CreatureClass;
use super::*;

/// names the file of the chains. its lines, tabs between the fields, times in ms of the chain:
/// `mob`, `CreatureType` (`-`: none), slice asset in hex, 1 when it staggers
/// `play`, time, fragment, action
/// `hit`, time, 1 when blocked, damage row, `reel` or `none` as retail did
const CHAINS_VARIABLE: &str = "NW_REACTION_CHAINS";
/// a server time, ms since 2000-01-01
const START_MS: u64 = 845_730_278_284;
const STEP_MS: u64 = 33;
/// how many hits that differ from retail are printed for each creature type
const SHOWN_DIFFERENCES: usize = 5;
const NO_TYPE: &str = "-";
const MOB_AT: Position = Position {
    x: 100.0,
    y: 100.0,
    z: 90.0,
};
const PLAYER_AT: Position = Position { x: 102.0, ..MOB_AT };

#[derive(Debug, Clone, PartialEq)]
enum Event {
    Play {
        fragment: String,
        action: String,
    },
    Hit {
        blocked: bool,
        row: String,
        reeled: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct Chain {
    creature_type: Option<String>,
    asset: String,
    staggers: bool,
    events: Vec<(u64, Event)>,
}

#[derive(Debug, Default)]
struct Count {
    hits: u32,
    retail_reels: u32,
    right: u32,
    says_reel_wrongly: u32,
    says_none_wrongly: u32,
    differences: Vec<String>,
}

fn chains_of(text: &str) -> Vec<Chain> {
    const YES: &str = "1";
    let mut chains: Vec<Chain> = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        let (at_ms, event) = match fields[..] {
            ["mob", creature_type, asset, staggers] => {
                chains.push(Chain {
                    creature_type: (creature_type != NO_TYPE).then(|| creature_type.to_owned()),
                    asset: asset.to_owned(),
                    staggers: staggers == YES,
                    events: Vec::new(),
                });
                continue;
            }
            ["play", at_ms, fragment, action] => (
                at_ms,
                Event::Play {
                    fragment: fragment.to_owned(),
                    action: action.to_owned(),
                },
            ),
            ["hit", at_ms, blocked, row, retail] => (
                at_ms,
                Event::Hit {
                    blocked: blocked == YES,
                    row: row.to_owned(),
                    reeled: retail == "reel",
                },
            ),
            _ => panic!("no line of a chain: {line}"),
        };
        let at_ms = at_ms.parse().expect("a time");
        chains
            .last_mut()
            .expect("a mob")
            .events
            .push((at_ms, event));
    }
    chains
}

/// a hit of damage row `row` as `SimWorld::mob_hit` gives it to the track
fn land(track: &mut MobTrack, chain: &Chain, row: &AttackRow, blocked: bool) {
    #[allow(clippy::cast_possible_truncation, reason = "a cell of a few units")]
    let breakout = row.creature.breakout as f32;
    track.hurt(MobHit {
        from: PLAYER_AT,
        class: CreatureClass::of(chain.creature_type.as_deref()),
        kind: row.creature.kind,
        power_level: row.creature.power_level(blocked),
        hit_stun: row.creature_hit_stun,
        blocked,
        ranged: false,
        no_reaction: row.creature.no_reaction,
        staggers: chain.staggers,
        stunned: false,
        promoted_elite: false,
        hard_fall_immune: false,
        breakout,
        push_m: 0.0,
        push_decay: 0.0,
    });
}

/// whether each hit of `chain` made the mob reel, in its order
fn reels(
    chain: &Chain,
    creature: &CreatureAnimation,
    animations: &Animations,
    data: &CombatData,
) -> Vec<bool> {
    let mut track = MobTrack::default();
    let mut tree = TreePose {
        entry: None,
        tags: creature.tag_state(&[], &[]),
        facing: None,
        stood_up: true,
        turn_rad: None,
        ends_reaction: false,
    };
    let mut answers = Vec::new();
    let mut events = (0u32..).zip(&chain.events).peekable();
    let last_ms = chain.events.last().map_or(0, |(at_ms, _)| *at_ms);
    for now_ms in (0..=last_ms + STEP_MS).step_by(STEP_MS as usize) {
        let mut hits = 0;
        while let Some((serial, (_, event))) = events.next_if(|(_, (at_ms, _))| *at_ms <= now_ms) {
            match event {
                Event::Play { fragment, action } => {
                    tree.entry = creature
                        .fragment(fragment)
                        .zip(creature.action(action))
                        .map(|(fragment, action)| TreeEntry {
                            fragment,
                            action,
                            serial,
                        });
                }
                Event::Hit { blocked, row, .. } => {
                    let row = data.attack(row).expect("a damage row of the player");
                    land(&mut track, chain, row, *blocked);
                    hits += 1;
                }
            }
        }
        let pose = MobPose {
            position: MOB_AT,
            fighting: true,
            dead: false,
            target: Some(PLAYER_AT),
            phase_two: false,
            tree: Some(tree),
        };
        track.advance(START_MS + now_ms, &pose, Some(animations));
        let reeled = track.take_reaction().is_some();
        answers.extend(std::iter::repeat_n(reeled, hits));
    }
    answers
}

#[test]
#[ignore = "a measure on the retail chains of NW_REACTION_CHAINS: it prints, it checks nothing"]
fn the_reaction_rule_against_the_retail_chains() {
    let path = std::env::var_os(CHAINS_VARIABLE).expect("the file of the chains");
    let chains = chains_of(&std::fs::read_to_string(path).expect("the chains"));
    let layout = nw_content::layout::repo_layout();
    let bundle = ContentBundle::load(&layout).expect("the content bundle");
    let config = crate::config::tests::committed();
    let data = CombatData::from_tables(&bundle.tables, &config.combat.rows()).expect("rows");
    let table = CreatureAnimations::load(&layout).expect("creature animations");
    let creatures: HashMap<String, (&CreatureAnimation, Option<Animations>)> = table
        .iter()
        .map(|(asset, creature)| {
            let name = asset.iter().map(|byte| format!("{byte:02x}")).collect();
            (name, (creature, Animations::of(asset, creature)))
        })
        .collect();
    let mut counts: BTreeMap<&str, Count> = BTreeMap::new();
    for (number, chain) in chains.iter().enumerate() {
        let (creature, animations) = &creatures[&chain.asset];
        let answers = animations
            .as_ref()
            .map(|animations| reels(chain, creature, animations, &data));
        let creature_type = chain.creature_type.as_deref().unwrap_or(NO_TYPE);
        let count = counts.entry(creature_type).or_default();
        let hits = chain
            .events
            .iter()
            .filter_map(|(at_ms, event)| match event {
                Event::Hit { row, reeled, .. } => Some((at_ms, row, *reeled)),
                Event::Play { .. } => None,
            });
        for (index, (at_ms, row, reeled)) in hits.enumerate() {
            // a mob without animations shows no reaction
            let ours = answers.as_ref().is_some_and(|answers| answers[index]);
            count.hits += 1;
            count.retail_reels += u32::from(reeled);
            count.right += u32::from(ours == reeled);
            count.says_reel_wrongly += u32::from(ours && !reeled);
            count.says_none_wrongly += u32::from(!ours && reeled);
            if ours != reeled && count.differences.len() < SHOWN_DIFFERENCES {
                count.differences.push(format!(
                    "chain {number} at {at_ms} ms, {row}: ours {ours}, retail {reeled}"
                ));
            }
        }
    }
    for (creature_type, count) in &counts {
        eprintln!("REACTION {creature_type}: {count:#?}");
    }
    let sum = |part: fn(&Count) -> u32| counts.values().map(part).sum::<u32>();
    eprintln!(
        "REACTION all: {} hits, {} right",
        sum(|count| count.hits),
        sum(|count| count.right)
    );
}

#[test]
fn a_file_of_chains_reads() {
    let chains = chains_of(
        "mob\t-\tab01\t1\nplay\t5\tMove\tRun\nhit\t40\t1\tSword\treel\nmob\tSolo\tcd\t0\n",
    );
    let hit = Event::Hit {
        blocked: true,
        row: "Sword".to_owned(),
        reeled: true,
    };
    assert_eq!(chains.len(), 2);
    assert_eq!(chains[0].creature_type, None);
    assert!(chains[0].staggers && !chains[1].staggers);
    assert_eq!(chains[0].events[1], (40, hit));
    assert_eq!(chains[1].creature_type.as_deref(), Some("Solo"));
}
