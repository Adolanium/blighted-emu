// SPDX-License-Identifier: AGPL-3.0-or-later
//! The inputs of a crowd in one batch ([`SimWorld::client_inputs`]) do what they do one by one.

use nw_bus::ConnectionRef;
use nw_sim_core::slayer_script::homing::LONGEST_RADIUS_M;
use nw_sim_core::slayer_script::layers::Layer;
use uuid::Uuid;

use super::super::Outgoing;
use super::super::player_input::TWO_INPUTS_M;
use super::*;

/// The threads of the worlds that run their batches side by side; each also runs on every core.
const THREADS: [usize; 2] = [2, 4];
/// The metres between two players, and between two mobs: the wolves stand among the players.
const SPACING_M: f32 = 2.0;
const MOB_SPACING_M: f32 = 5.0;
const MOBS: usize = 5;
/// How far behind the player before it each player is in the keys, records.
const LATER: usize = 7;
/// The dice of both worlds.
const SEED: u64 = 7;

/// What each player does over and over: the keys and for how many records.
const KEYS: [(&[ClientKey], usize); 12] = [
    (&[ClientKey::Forward], 15),
    (&[ClientKey::Weapon1], TAP),
    (&[], 12),
    (&[ClientKey::Attack], TAP),
    (&[], CHAIN_REST),
    (&[ClientKey::Attack], TAP),
    (&[ClientKey::Left, ClientKey::Dodge], TAP),
    (&[ClientKey::Right], 10),
    (&[ClientKey::Jump], TAP),
    (&[ClientKey::Block], 12),
    (&[ClientKey::Block, ClientKey::Attack], TAP),
    (&[ClientKey::Back], 10),
];

/// The keys of the player at `place` in the crowd in record `record`.
fn keys_of(place: usize, record: usize) -> &'static [ClientKey] {
    let round: usize = KEYS.iter().map(|(_, records)| records).sum();
    let mut at = (record + place * LATER) % round;
    for (keys, records) in KEYS {
        if at < records {
            return keys;
        }
        at -= records;
    }
    &[]
}

/// The Syndicate and the Marauders (`FactionData`).
const FACTIONS: [u8; 2] = [1, 2];
const RECORDS: usize = 120;

/// Whom a crowd fights.
#[derive(Clone, Copy)]
enum Fights {
    /// The wolves among them.
    Wolves,
    /// Each player the ones next to it, so many metres from it, with no wolf: only players hurt
    /// players.
    EachOther(f32),
}

/// How a crowd gives its inputs to the world.
#[derive(Clone, Copy)]
enum Gives {
    OneByOne,
    InOneBatch,
}

/// What a record and the tick after it left: each player's body, health and layers, and what
/// every client was sent.
#[derive(Debug, PartialEq)]
struct Left {
    players: Vec<(Position, [f32; 2], u32, Vec<Layer>)>,
    messages: Vec<Outgoing>,
}

/// Plays a crowd, one player with each weapon, for [`RECORDS`] records.
fn play(fights: Fights, gives: Gives, threads: usize) -> Vec<Left> {
    let mobs: Vec<f32> = match fights {
        Fights::Wolves => (0..MOBS)
            .map(|mob| MOB_X + mob as f32 * MOB_SPACING_M)
            .collect(),
        Fights::EachOther(_) => Vec::new(),
    };
    let spacing_m = match fights {
        Fights::Wolves => SPACING_M,
        Fights::EachOther(apart_m) => apart_m,
    };
    let weapons = &installed().weapons;
    let mut world = installed_world(&mobs, |settings| {
        settings.tick_threads = threads;
        settings.max_players = u32::try_from(weapons.len()).expect("a crowd");
    });
    world.dice = nw_sim_core::Dice::new(SEED);
    let crowd: Vec<(ConnectionRef, Entity)> = weapons
        .iter()
        .zip(1_u64..)
        .enumerate()
        .map(|(place, ((item, _), number))| {
            let x = PLAYER_X + place as f32 * spacing_m;
            let entity = join_with(&mut world, (number, x), &[item]);
            let mut player = world.world.get_mut::<Player>(entity).expect("player");
            // Its messages hold it: the same in each world.
            player.character = Uuid::from_u128(number.into());
            if matches!(fights, Fights::EachOther(_)) {
                player.pvp_flagged = true;
                player.faction.faction = FACTIONS[place % FACTIONS.len()];
            }
            (connection(number), entity)
        })
        .collect();
    let mut before = vec![ClientControls::new(InputDevice::Keys); crowd.len()];
    let mut now_ms = NOW;
    let mut left = Vec::with_capacity(RECORDS);
    for record in 0..RECORDS {
        let inputs: Vec<ClientInputMsg> = crowd
            .iter()
            .zip(&mut before)
            .enumerate()
            .map(|(place, ((_, entity), before))| {
                let keys = ClientControls::new(InputDevice::Keys).with_keys(keys_of(place, record));
                let at = world.world.get::<Body>(*entity).expect("body");
                let counter = u16::try_from(record + 1).expect("a counter");
                let at = at.motion.position();
                let mut sent = camera_record(counter, at, VIEW, [0.0; 2], &keys, before);
                sent.bit_5 = Some(FRAME_S);
                sent.bit_0 = Some(InputDevice::Keys.record_flags());
                *before = keys;
                ClientInputMsg {
                    records: vec![sent],
                    ..ClientInputMsg::default()
                }
            })
            .collect();
        match gives {
            Gives::OneByOne => {
                let connections: Vec<_> = crowd.iter().map(|(client, _)| client).collect();
                for place in world.turns(&connections).into_iter().flatten() {
                    let _ = world.client_input(connections[place], &inputs[place], now_ms);
                }
            }
            Gives::InOneBatch => {
                let batch: Vec<_> = crowd
                    .iter()
                    .zip(&inputs)
                    .map(|((connection, _), input)| (connection, input))
                    .collect();
                assert_eq!(world.client_inputs(&batch, now_ms).len(), crowd.len());
            }
        }
        now_ms += FRAME_MS;
        let output = world.tick(now_ms, SERVER_AHEAD_MS + now_ms).expect("tick");
        left.push(Left {
            players: crowd
                .iter()
                .map(|(_, entity)| {
                    let player = world.world.get::<Player>(*entity).expect("player");
                    let health = &world.world.get::<Vitals>(*entity).expect("vitals").health;
                    (
                        player.tracked.position(),
                        player.tracked.velocity(),
                        health.current(),
                        player.slayer.layers().to_vec(),
                    )
                })
                .collect(),
            messages: output.messages,
        });
    }
    for (_, entity) in &crowd {
        let player = world.world.get::<Player>(*entity).expect("player");
        let faults: Vec<String> = player.script.faults().map(str::to_owned).collect();
        assert_no_error(&faults);
    }
    left
}

/// Fails at the first record that left another thing.
fn assert_same(one: &[Left], other: &[Left]) {
    assert_eq!(one.len(), other.len());
    for (record, (one, other)) in one.iter().zip(other).enumerate() {
        assert_eq!(one.players, other.players, "record {record}");
        assert!(
            one.messages == other.messages,
            "messages of record {record}"
        );
    }
}

/// Whether a player lost health from the first record to the last.
fn somebody_is_hurt(left: &[Left]) -> bool {
    let (first, last) = (&left[0], &left[RECORDS - 1]);
    let mut players = first.players.iter().zip(&last.players);
    players.any(|(first, last)| last.2 < first.2)
}

/// Whether each player is in another place in the last record than in the first.
fn all_go(left: &[Left]) -> bool {
    let (first, last) = (&left[0], &left[RECORDS - 1]);
    let mut players = first.players.iter().zip(&last.players);
    players.all(|(first, last)| first.0.horizontal_distance(last.0) > 0.0)
}

/// The thread counts of the worlds that run side by side: one, [`THREADS`] and every core.
fn thread_counts() -> impl Iterator<Item = usize> {
    let every_core = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    std::iter::once(1).chain(THREADS).chain([every_core])
}

#[test]
fn a_crowd_in_one_batch_does_what_it_does_one_by_one() {
    let one_by_one = play(Fights::Wolves, Gives::OneByOne, 1);
    assert!(all_go(&one_by_one) && somebody_is_hurt(&one_by_one));
    for threads in thread_counts() {
        assert_same(
            &one_by_one,
            &play(Fights::Wolves, Gives::InOneBatch, threads),
        );
    }
}

/// Players that hit, push and block each other in one batch.
#[test]
fn a_crowd_that_fights_itself_does_what_it_does_one_by_one() {
    let fights = Fights::EachOther(SPACING_M);
    let one_by_one = play(fights, Gives::OneByOne, 1);
    assert!(all_go(&one_by_one) && somebody_is_hurt(&one_by_one));
    for threads in thread_counts() {
        assert_same(&one_by_one, &play(fights, Gives::InOneBatch, threads));
    }
}

/// A chain of foes, each just in or just out of the reach of the next one's homing.
#[test]
fn foes_at_the_edge_of_the_reach_do_what_they_do_one_by_one() {
    const REACH_M: f32 = LONGEST_RADIUS_M + TWO_INPUTS_M;
    const STEP_M: f32 = 0.5;
    for apart_m in [REACH_M - STEP_M, REACH_M + STEP_M] {
        let fights = Fights::EachOther(apart_m);
        let one_by_one = play(fights, Gives::OneByOne, 1);
        assert!(all_go(&one_by_one));
        let threads = THREADS[THREADS.len() - 1];
        assert_same(&one_by_one, &play(fights, Gives::InOneBatch, threads));
    }
}
