// SPDX-License-Identifier: AGPL-3.0-or-later
//! Replays the client input of retail captures through the sim's own movement of the player
//! ([`nw_sim_core::TrackedBody`], with the sim's reading of each input record: [`sim::camera`])
//! over the level's ground, by the keys alone, and compares its motion with retail's own place
//! ([`key_windows`]).
//!
//! Retail's server runs the client's own character controller, so its own place is where the
//! client stands. A body moved by the keys alone drifts from it over a long run (small errors
//! add up, and nothing pulls it back), so the replay compares short windows: each starts at
//! retail's own place and gives the error of the body's motion against retail's.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use nw_capture::{CLIENT_TO_SERVER, Decoder, ledger_records};
use nw_content::creature_animations::CreatureAnimations;
use nw_content::layout::ContentLayout;
use nw_content::mob_prefabs::ASSET_ID_LEN;
use nw_content::mounts::MountStaminaRules;
use nw_content::player_attacks::{AttackMotion, BasicAttack, Stance};
use nw_content::player_sequences::PlayerSequences;
use nw_messages::{
    BodyCodec, ClientInputMsg, InputRecord, MountState, RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX,
};
use nw_sim_core::{
    AmongCharacters, CharacterBody, Ground, LevelGround, MountPaces, Position, TrackedBody,
};
use nw_world::WorldFile;
use sim::world::MountDash;

use crate::ai_trace::{MobTrace, MountSample, PlayerSample, trace_ledger};
use crate::ftue_entities::read_ledger;

/// A step of retail's own place longer than this between two states is a server move, m (the
/// fastest own movement, a mount's sprint, covers well under it in one state).
pub const SERVER_MOVE_M: f32 = 8.0;
/// Half of the input counter's range: a counter newer than the last read lies within it.
const COUNTER_HALF_RANGE: u16 = 0x8000;

/// The client input records of the ledger `bytes`, oldest first, each read once, with the time
/// of the message that carried it (ms from the first ledger record).
pub fn input_records(bytes: &[u8]) -> Vec<(u64, InputRecord, sim::camera::RecordView)> {
    let mut decoder = Decoder::new();
    let mut first_ms = None;
    let mut last_counter: Option<u16> = None;
    let mut out = Vec::new();
    for record in ledger_records(bytes) {
        let Ok(record) = record else {
            break;
        };
        let time_ms = record.time_ms - *first_ms.get_or_insert(record.time_ms);
        let output = decoder.record(&record);
        if record.direction != CLIENT_TO_SERVER {
            continue;
        }
        for delivered in &output.envelopes {
            if delivered.envelope.type_index() != Some(RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX) {
                continue;
            }
            let Ok(message) = ClientInputMsg::decode(&delivered.envelope.body) else {
                continue;
            };
            let views = sim::camera::record_views(&message.records);
            for (input, view) in message.records.iter().zip(views).rev() {
                let counter = input.u16_after_mask;
                let newer = last_counter.is_none_or(|last| {
                    let ahead = counter.wrapping_sub(last);
                    ahead != 0 && ahead < COUNTER_HALF_RANGE
                });
                if newer {
                    last_counter = Some(counter);
                    out.push((time_ms, input.clone(), view));
                }
            }
        }
    }
    out
}

/// The replay's ride runs with no body across its windows, so its mount stays on the ground: a
/// dash drains on every moving record, also in a mounted jump (retail drains nothing in the air,
/// [`MountDash::tick`]).
const RIDE_GROUNDED: bool = true;

/// A ride of the replay: retail's own mount states and the mount's speeds and stamina. The body
/// gets on and off as retail's `m_isMounted` says; the dash comes from the keys
/// ([`Self::states`]).
#[derive(Debug, Clone, Copy)]
pub struct Riding<'a> {
    /// Retail's own mount states, in time order.
    pub samples: &'a [MountSample],
    /// The speeds of the mount retail rode.
    pub paces: MountPaces,
    /// The stamina of the mount retail rode.
    pub stamina: MountStaminaRules,
}

/// A rider at one input record.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RideState {
    /// On the mount.
    pub mounted: bool,
    /// The mount dashes.
    pub dashing: bool,
}

impl Riding<'_> {
    /// The rider at each of `records`: on the mount as retail's own mount state says, the dash
    /// by the records' keys and the mount stamina as the server runs them
    /// ([`sim::world::MountDash`]), one tick per record of its frame time. The stamina drains
    /// while the record's keys or stick move the body (the server: while the body moves).
    pub fn states(
        &self,
        records: &[(u64, InputRecord, sim::camera::RecordView)],
    ) -> Vec<RideState> {
        let mut dash = MountDash::default();
        let mut change = MountState::default();
        let mut mounted = false;
        let mut next = 0;
        records
            .iter()
            .map(|(time_ms, record, view)| {
                while let Some(sample) = self
                    .samples
                    .get(next)
                    .filter(|sample| sample.time_ms <= *time_ms)
                {
                    match sample.mounted {
                        Some(true) if !mounted => {
                            mounted = true;
                            dash.mount_up(self.stamina, &mut change);
                        }
                        Some(false) if mounted => {
                            mounted = false;
                            dash.get_off();
                        }
                        _ => {}
                    }
                    next += 1;
                }
                let moving = sim::camera::track_input(record, *view, false)
                    .is_some_and(|input| input.character.intent.moves());
                dash.read_keys(record, mounted, &mut change);
                dash.tick(view.frame_s(), moving, RIDE_GROUNDED, mounted, &mut change);
                RideState {
                    mounted,
                    dashing: dash.dashing(),
                }
            })
            .collect()
    }
}

/// What the client did in a keys-only window ([`key_windows`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Motion {
    /// No movement key and no action.
    Still,
    /// Movement keys, no action.
    Walking,
    /// An action (an attack, a dodge, an ability) started in the window.
    Acting,
    /// The body swam.
    Swimming,
    /// The body rode a mount.
    Riding,
}

/// One keys-only window: how the server's character moved by retail's keys alone, against how
/// retail's own place moved.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyWindow {
    /// Its start, ms from the first ledger record.
    pub start_ms: u64,
    /// What the client did in it.
    pub motion: Motion,
    /// Retail's own place's motion in the window (end less start), m.
    pub retail: [f32; 3],
    /// The character's motion in the window, m.
    pub body: [f32; 3],
}

impl KeyWindow {
    /// The distance between the two motions on the ground plane, m.
    pub fn error_m(&self) -> f32 {
        (self.body[0] - self.retail[0]).hypot(self.body[1] - self.retail[1])
    }
}

/// The time of each of `records` (from [`input_records`]): a message's newest record at the
/// message's time, each older one [`sim::world::INPUT_RECORD_MS`] per counter step before it, as
/// the sim reads them.
pub fn record_times(records: &[(u64, InputRecord, sim::camera::RecordView)]) -> Vec<u64> {
    let mut times = vec![0; records.len()];
    let mut end = records.len();
    while end > 0 {
        let message_ms = records[end - 1].0;
        let newest = records[end - 1].1.u16_after_mask;
        let mut index = end;
        while index > 0 && records[index - 1].0 == message_ms {
            index -= 1;
            let behind = newest.wrapping_sub(records[index].1.u16_after_mask);
            times[index] = message_ms.saturating_sub(u64::from(
                behind.saturating_mul(sim::world::INPUT_RECORD_MS),
            ));
        }
        end = index;
    }
    times
}

/// An attack the sim starts by the attack key ([`sim::world::SimWorld::attack_input`]), whose
/// animation moves its player.
#[derive(Debug, Clone, PartialEq)]
pub struct AttackStart {
    /// The time of the input message whose records start it, ms from the first ledger record:
    /// the sim starts its motion once that message's records moved the body.
    pub message_ms: u64,
    /// When it starts, ms from the first ledger record.
    pub at_ms: u64,
    /// How long before the newest record of its message it started, ms (below 0: after).
    pub since_ms: f32,
    /// The attack it plays.
    pub attack: Arc<BasicAttack>,
    /// The view's yaw in the newest record of its message: the facing its homing looks along.
    pub facing: Option<f32>,
}

impl AttackStart {
    /// Its motion moves `body` over `ground` with the sea at `sea_level_m`, as the sim's does
    /// ([`sim::world::start_attack_motion`]), toward the target of its homing among the
    /// characters of `ground` ([`sim::world::homing_body_among`]).
    pub fn start_on<G: Ground + ?Sized>(
        &self,
        body: &mut TrackedBody,
        ground: &AmongCharacters<'_, G>,
        sea_level_m: f32,
    ) -> Option<Position> {
        let target = sim::world::homing_body_among(
            &self.attack,
            body.position(),
            self.facing,
            ground.characters,
        );
        sim::world::start_attack_motion(
            body,
            &self.attack,
            target,
            self.since_ms,
            ground,
            sea_level_m,
        )
    }
}

/// How the attack key of a player fires at a time, and the stance it attacks with
/// ([`sim::world::KeyFire`]).
pub type KeyStance<'a> = (sim::world::KeyFire, Option<&'a Stance>);

/// What the attack key of a player does to its body after each input message, as the sim does
/// ([`sim::world::SimWorld::attack_input`]): the attacks it starts, then the charge it holds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeyMoves {
    /// The attacks whose animation moves the player, in message order.
    pub attacks: Vec<AttackStart>,
    /// The charges' holds, in message order.
    pub charges: Vec<ChargeHold>,
}

/// How far a replay applied a [`KeyMoves`]: the index of its next attack and next charge.
#[derive(Debug, Clone, Copy, Default)]
struct KeyMovesApplied {
    attacks: usize,
    charges: usize,
}

impl KeyMoves {
    /// Where a replay that starts at `from_ms` takes the moves up: at the first of each whose
    /// message is not before it.
    fn from(&self, from_ms: u64) -> KeyMovesApplied {
        KeyMovesApplied {
            attacks: self
                .attacks
                .partition_point(|attack| attack.message_ms < from_ms),
            charges: self
                .charges
                .partition_point(|charge| charge.message_ms < from_ms),
        }
    }

    /// Applies to `body` over `ground` with the sea at `sea_level_m` every move past `applied`
    /// whose message is before `time_ms`, message by message, the attack of a message before its
    /// charge, as the sim does; gives whether one applied.
    fn apply_before<G: Ground + ?Sized>(
        &self,
        applied: &mut KeyMovesApplied,
        time_ms: u64,
        body: &mut TrackedBody,
        ground: &AmongCharacters<'_, G>,
        sea_level_m: f32,
    ) -> bool {
        let mut moved = false;
        loop {
            let attack = self
                .attacks
                .get(applied.attacks)
                .filter(|attack| attack.message_ms < time_ms);
            let charge = self
                .charges
                .get(applied.charges)
                .filter(|charge| charge.message_ms < time_ms);
            match (attack, charge) {
                (Some(attack), charge)
                    if charge.is_none_or(|charge| attack.message_ms <= charge.message_ms) =>
                {
                    attack.start_on(body, ground, sea_level_m);
                    applied.attacks += 1;
                }
                (_, Some(charge)) => {
                    charge.apply_on(body, ground, sea_level_m);
                    applied.charges += 1;
                }
                (_, None) => return moved,
            }
            moved = true;
        }
    }
}

/// The moves of the attack key of `records` at `times`, whose key fires as `stance_at` says at
/// the time of each message.
///
/// The attacks the sim starts, those whose animation moves the player: as
/// [`sim::world::SimWorld::attack_input`] reads one message, oldest record first, the first attack
/// of a message continues the combo and starts, the others are too fast; with the right-click
/// held in its newest record a stance that aims plays its aimed shot; a spread-shot weapon's
/// swings wait for their hand and start no motion here. A charge the client names that
/// `sequences` answers at once starts its charged attack in the next record
/// ([`sim::world::names_answered_charge`]).
///
/// The charges: one hold for each input message after which the charge's state is new or a
/// charge plays.
pub fn key_moves<'a>(
    records: &[(u64, InputRecord, sim::camera::RecordView)],
    times: &[u64],
    sequences: &PlayerSequences,
    stance_at: impl Fn(u64) -> KeyStance<'a>,
) -> KeyMoves {
    let mut moves = KeyMoves::default();
    let mut last_charge = sim::world::ChargePlay::None;
    key_messages(records, times, sequences, stance_at, |message| {
        let KeyMessage {
            message_ms,
            newest_ms,
            first,
            fire,
            stance,
            newest,
            charge_play,
        } = message;
        let aiming = newest.1.blocking();
        let played = first
            .filter(|_| fire == sim::world::KeyFire::Attacks)
            .and_then(|attack| {
                let played = stance?.played(attack.step, attack.kind, aiming)?;
                played.motion.as_ref()?;
                Some((attack, played))
            });
        if let Some((attack, played)) = played {
            // An attack starts within seconds of its message.
            #[allow(clippy::cast_precision_loss)]
            let since_ms = newest_ms as f32 - attack.started_ms as f32;
            moves.attacks.push(AttackStart {
                message_ms,
                at_ms: attack.started_ms,
                since_ms,
                attack: Arc::new(played.clone()),
                facing: newest.2.view.map(|look| look.yaw),
            });
        }
        if charge_play != last_charge || matches!(charge_play, sim::world::ChargePlay::Plays { .. })
        {
            let root = match charge_play {
                sim::world::ChargePlay::Plays { step, .. } => stance
                    .and_then(|stance| stance.step_charge_motion(step))
                    .map(|motion| Arc::new(motion.clone())),
                sim::world::ChargePlay::None | sim::world::ChargePlay::Waits => None,
            };
            moves.charges.push(ChargeHold {
                message_ms,
                play: charge_play,
                root,
            });
        }
        last_charge = charge_play;
    });
    moves
}

/// Whether the charge of a combo step plays after one input message
/// ([`sim::world::AttackKeys::charge_play`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ChargeHold {
    /// The time of the input message, ms from the first ledger record: the sim holds the body
    /// once that message's records moved it.
    pub message_ms: u64,
    /// What plays after its newest record.
    pub play: sim::world::ChargePlay,
    /// The root motion of the charge that plays ([`Stance::step_charge_motion`]).
    pub root: Option<Arc<AttackMotion>>,
}

impl ChargeHold {
    /// Holds `body` in the charge or lets its keys move it again, as the sim does after the
    /// message ([`TrackedBody::start_charge`], [`TrackedBody::end_charge`]).
    pub fn apply_on(
        &self,
        body: &mut TrackedBody,
        ground: &(impl Ground + ?Sized),
        sea_level_m: f32,
    ) {
        match self.play {
            sim::world::ChargePlay::None => body.end_charge(),
            sim::world::ChargePlay::Waits => {}
            sim::world::ChargePlay::Plays { played_ms, .. } => {
                // A charge of a few seconds.
                #[allow(clippy::cast_precision_loss)]
                body.start_charge(self.root.as_deref(), played_ms as f32, ground, sea_level_m);
            }
        }
    }
}

/// One input message as the sim's attack key read it ([`key_messages`]).
struct KeyMessage<'a, 'r> {
    message_ms: u64,
    /// The time of its newest record.
    newest_ms: u64,
    /// The first attack its records start.
    first: Option<sim::world::KeyAttack>,
    fire: sim::world::KeyFire,
    stance: Option<&'a Stance>,
    /// Its newest record.
    newest: &'r (u64, InputRecord, sim::camera::RecordView),
    /// Whether a charge plays after its newest record.
    charge_play: sim::world::ChargePlay,
}

/// Reads the attack key of `records` at `times` message by message, as
/// [`sim::world::SimWorld::attack_input`] does, and gives each message to `each`.
fn key_messages<'a>(
    records: &[(u64, InputRecord, sim::camera::RecordView)],
    times: &[u64],
    sequences: &PlayerSequences,
    stance_at: impl Fn(u64) -> KeyStance<'a>,
    mut each: impl FnMut(KeyMessage<'a, '_>),
) {
    let mut keys = sim::world::AttackKeys::NONE;
    let mut from = 0;
    while from < records.len() {
        let message_ms = records[from].0;
        let to = from + records[from..].partition_point(|(time_ms, ..)| *time_ms == message_ms);
        let (fire, stance) = stance_at(message_ms);
        let mut first = None;
        for ((_, record, view), &record_ms) in records[from..to].iter().zip(&times[from..to]) {
            let share = sim::world::record_share(view.frame_s());
            if sim::world::names_answered_charge(sequences, record) {
                keys.name_charge();
            }
            let attack = keys.read(fire, stance, record, (record_ms, share), first.is_none());
            first = first.or(attack);
        }
        each(KeyMessage {
            message_ms,
            newest_ms: times[to - 1],
            first,
            fire,
            stance,
            newest: &records[to - 1],
            charge_play: keys.charge_play(),
        });
        from = to;
    }
}

/// The mobs of a ledger as bodies on the ground ([`AmongCharacters`]): each one's places until
/// its death (its first `Death` fragment) or its last state, with its creature's capsule radius,
/// or the sim's default capsule for a creature without one
/// ([`sim::mobs::DEFAULT_MOB_CAPSULE`]), and the default capsule's height (the creature table
/// keeps the radius only), as the sim's own mobs stand.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MobBodies {
    mobs: Vec<(f32, MobPlaces)>,
}

/// One mob's places, by time (ms from the first ledger record).
type MobPlaces = Vec<(u64, Position)>;

/// The fragment names of a creature's deaths hold this.
const DEATH_FRAGMENT: &str = "Death";

impl MobBodies {
    /// The bodies of the mobs of `trace`, with the radii of `creatures`.
    pub fn of(trace: &[MobTrace], creatures: &CreatureAnimations) -> Self {
        let mobs = trace
            .iter()
            .map(|mob| {
                let asset: Option<[u8; ASSET_ID_LEN]> = hex::decode(&mob.asset)
                    .ok()
                    .and_then(|asset| asset.try_into().ok());
                let radius_m = asset
                    .and_then(|asset| creatures.get(&asset)?.collider_radius_m())
                    .unwrap_or(sim::mobs::DEFAULT_MOB_CAPSULE.radius_m);
                let places = mob
                    .samples
                    .iter()
                    .take_while(|sample| {
                        !sample.full_body.as_ref().is_some_and(|entry| {
                            entry
                                .fragment_name
                                .as_deref()
                                .is_some_and(|name| name.contains(DEATH_FRAGMENT))
                        })
                    })
                    .filter_map(|sample| {
                        sample
                            .position
                            .map(|[x, y, z]| (sample.time_ms, Position { x, y, z }))
                    })
                    .collect();
                (radius_m, places)
            })
            .collect();
        Self { mobs }
    }

    /// The bodies standing at `time_ms`: each mob's newest place not after it, while it lives.
    pub fn at(&self, time_ms: u64) -> Vec<CharacterBody> {
        self.mobs
            .iter()
            .filter_map(|(radius_m, places)| {
                let last = places.last()?;
                if time_ms > last.0 {
                    return None;
                }
                let index = places.partition_point(|(at_ms, _)| *at_ms <= time_ms);
                let (_, at) = places.get(index.checked_sub(1)?)?;
                Some(CharacterBody {
                    x: at.x,
                    y: at.y,
                    feet_m: at.z,
                    radius_m: *radius_m,
                    height_m: sim::mobs::DEFAULT_MOB_CAPSULE.height_m,
                    // The ledger gives no facing: the circle only.
                    half_line_m: sim::mobs::UPRIGHT,
                })
            })
            .collect()
    }
}

/// The server's character against retail's own controller. Each window starts `window_ms` of
/// warm-up earlier at retail's own place, so the character is at speed when the window opens;
/// then the window compares the character's motion with retail's, both by retail's input records
/// alone (the keys and the look direction), the key's `moves` moving it (attacks by their
/// animations, charges holding it), on the mount of `riding` when retail rode. Retail's server
/// ran the client's own controller, so a controller that is the client's moves as retail's place
/// did. Windows with a server move, and windows in which the body got on or off its mount, are
/// left out.
#[allow(
    clippy::too_many_arguments,
    reason = "the run's parts, each read once per window"
)]
pub fn key_windows(
    records: &[(u64, InputRecord, sim::camera::RecordView)],
    retail: &[PlayerSample],
    moves: &KeyMoves,
    mobs: &MobBodies,
    riding: Option<Riding<'_>>,
    ground: &(impl Ground + ?Sized),
    sea_level_m: f32,
    window_ms: u64,
) -> Vec<KeyWindow> {
    let place = |sample: &PlayerSample| Position {
        x: sample.position[0],
        y: sample.position[1],
        z: sample.position[2],
    };
    // Retail's place at `time_ms`: the newest sample not after it.
    let at = |time_ms: u64| {
        let index = retail.partition_point(|sample| sample.time_ms <= time_ms);
        index.checked_sub(1).map(|index| place(&retail[index]))
    };
    let motion_of = |from: Position, to: Position| [to.x - from.x, to.y - from.y, to.z - from.z];
    let mut windows = Vec::new();
    let rides = riding.map_or_else(Vec::new, |riding| riding.states(records));
    let (Some(first_ms), Some(last_ms)) = (
        records.first().map(|(time_ms, ..)| *time_ms),
        records.last().map(|(time_ms, ..)| *time_ms),
    ) else {
        return windows;
    };
    let mut warm_ms = first_ms;
    while warm_ms + 2 * window_ms <= last_ms {
        let (start_ms, end_ms) = (warm_ms + window_ms, warm_ms + 2 * window_ms);
        let span = (at(warm_ms), at(start_ms), at(end_ms));
        let moved = retail
            .iter()
            .filter(|sample| (warm_ms..=end_ms).contains(&sample.time_ms))
            .collect::<Vec<_>>()
            .windows(2)
            .any(|pair| place(pair[0]).horizontal_distance(place(pair[1])) > SERVER_MOVE_M);
        let (Some(warm_at), Some(begin), Some(end)) = span else {
            warm_ms = start_ms;
            continue;
        };
        let first = records.partition_point(|(time_ms, ..)| *time_ms < warm_ms);
        let first_ride = rides.get(first..).unwrap_or_default();
        let mut body = TrackedBody::new(warm_at);
        let mut body_begin = warm_at;
        let (mut keys, mut acted, mut swam) = (false, false, false);
        let (mut rode, mut walked) = (false, false);
        let mut applied = moves.from(warm_ms);
        for (index, (time_ms, record, view)) in records[first..]
            .iter()
            .take_while(|(time_ms, ..)| *time_ms < end_ms)
            .enumerate()
        {
            if let (Some(riding), Some(ride)) = (riding, first_ride.get(index)) {
                match (ride.mounted, body.is_mounted()) {
                    (true, false) => body.mount(riding.paces),
                    (false, true) => body.dismount(),
                    _ => {}
                }
                if ride.mounted {
                    body.set_mount_dash(ride.dashing);
                }
            }
            let Some(input) = sim::camera::track_input(record, *view, false) else {
                continue;
            };
            let mounted = body.is_mounted();
            (rode, walked) = (rode || mounted, walked || !mounted);
            let characters = mobs.at(*time_ms);
            let ground = AmongCharacters {
                ground,
                characters: &characters,
                player_height_m: body.capsule_shape().height_m(),
            };
            let ground = &ground;
            let key_moved =
                moves.apply_before(&mut applied, *time_ms, &mut body, ground, sea_level_m);
            if *time_ms >= start_ms {
                let intent = input.character.intent;
                keys |= intent.forward != 0 || intent.right != 0;
                acted |= input.action_started || intent.dodge || key_moved;
            } else {
                body_begin = body.position();
            }
            body.record(input, ground, sea_level_m);
            if *time_ms >= start_ms {
                swam |= body.is_swimming();
            } else {
                body_begin = body.position();
            }
        }
        let got_on_or_off = rode && walked;
        if !(moved || got_on_or_off) {
            let motion = match (rode, swam, acted, keys) {
                (true, ..) => Motion::Riding,
                (false, true, ..) => Motion::Swimming,
                (false, false, true, _) => Motion::Acting,
                (false, false, false, true) => Motion::Walking,
                (false, false, false, false) => Motion::Still,
            };
            windows.push(KeyWindow {
                start_ms,
                motion,
                retail: motion_of(begin, end),
                body: motion_of(body_begin, body.position()),
            });
        }
        warm_ms = start_ms;
    }
    windows
}

/// The ground of `level` of the content of `layout`, as the sim builds it, and the sea level
/// ([`nw_sim_core::player_level_ground`]).
pub fn level_ground(layout: &ContentLayout, level: &str) -> (LevelGround<Arc<WorldFile>>, f32) {
    nw_sim_core::player_level_ground(layout, level).expect("run `just collision` first")
}

/// The repository root.
pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[cfg(test)]
mod tests {
    use nw_content::layout::repo_layout;
    use nw_content::player_attacks::{PlayerAttacks, stance_key};

    use super::*;

    /// The weapon the tutorial gives (`1hSwordT2_FTUE`).
    const TUTORIAL_SWORD: &str = "1H_Melee,Sword";
    /// Until when each of [`LEDGERS`] holds the tutorial sword, ms from its first record
    /// (Observed: the own paperdoll's main hand, `run15/lockaim2/seqmine.py`: the blunderbuss from
    /// 448.2 s in the retail run, the great axe from 654.1 s in the Linux run).
    const SWORD_UNTIL_MS: [u64; 2] = [448_200, 654_100];
    const MEDIAN: f32 = 0.5;
    const NINETIETH: f32 = 0.9;

    /// One ledger as the replays read it: retail's own places, the input records, the moves of
    /// the attack key with the tutorial sword, and the mobs' bodies.
    struct Run {
        retail: Vec<PlayerSample>,
        records: Vec<(u64, InputRecord, sim::camera::RecordView)>,
        moves: KeyMoves,
        mobs: MobBodies,
    }

    /// The run of `ledger`, whose player holds the tutorial sword until `sword_until_ms`.
    fn run_of(ledger: &str, sword_until_ms: u64) -> Run {
        let layout = repo_layout();
        let table = PlayerAttacks::load(&layout).expect("run `content-tool player-attacks` first");
        let sword = table
            .stance(stance_key(TUTORIAL_SWORD))
            .expect("the sword's stance");
        let creatures = CreatureAnimations::load(&layout)
            .expect("run `content-tool creature-animations` first");
        let bytes = read_ledger(&repo().join(ledger)).expect("ledger");
        let trace = trace_ledger(&bytes, &[]);
        let records = input_records(&bytes);
        let sequences = PlayerSequences::load(&layout).expect("the player sequence table");
        let moves = key_moves(
            &records,
            &record_times(&records),
            &sequences,
            |message_ms| {
                (
                    sim::world::KeyFire::Attacks,
                    (message_ms < sword_until_ms).then_some(sword),
                )
            },
        );
        Run {
            mobs: MobBodies::of(&trace.mobs, &creatures),
            retail: trace.player,
            records,
            moves,
        }
    }

    /// The value at `share` of the sorted `values`; NaN without values.
    fn quantile(values: &[f32], share: f32) -> f32 {
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "an index into a few thousand values"
        )]
        let index = (values.len().saturating_sub(1) as f32 * share) as usize;
        values.get(index).copied().unwrap_or(f32::NAN)
    }
    const TUTORIAL_LEVEL: &str = "ftue_v2";
    /// One second of keys, after one second of warm-up: long enough to show speed,
    /// acceleration and turning.
    const WINDOW_MS: u64 = 1_000;
    /// The most error of one motion's windows, m: median and 90th percentile.
    type MotionLimit = (Motion, [f32; 2]);
    /// The retail captures of the tutorial (a new character, ship to beach), each with the most
    /// error of its windows' motion by the keys and the attacks' motion, per motion: the result
    /// of 2026-12-09 by the keys alone plus 0.02. Lower one when a change brings the error down;
    /// a change that passes one is a step back.
    const LEDGERS: [(&str, [MotionLimit; 4]); 2] = [
        (
            "local-data/captures/own/newchar-retail-2026-09-18/ledger.bin",
            [
                (Motion::Still, [0.02, 4.40]),
                (Motion::Walking, [0.21, 0.97]),
                (Motion::Acting, [1.12, 3.70]),
                (Motion::Swimming, [0.02, 1.37]),
            ],
        ),
        (
            "local-data/captures/own/newchar-linux-2026-09-12/ledger.bin",
            [
                (Motion::Still, [0.02, 0.02]),
                (Motion::Walking, [0.29, 1.49]),
                (Motion::Acting, [0.46, 2.08]),
                (Motion::Swimming, [0.02, 0.29]),
            ],
        ),
    ];

    #[test]
    fn the_server_character_follows_retail_keys_like_the_client_controller() {
        let (ground, sea) = level_ground(&repo_layout(), TUTORIAL_LEVEL);
        for ((ledger, limits), sword_until_ms) in LEDGERS.into_iter().zip(SWORD_UNTIL_MS) {
            let Run {
                retail,
                records,
                moves,
                mobs,
            } = run_of(ledger, sword_until_ms);
            let keys_only = key_windows(
                &records,
                &retail,
                &KeyMoves::default(),
                &MobBodies::default(),
                None,
                &ground,
                sea,
                WINDOW_MS,
            );
            let windows = key_windows(
                &records, &retail, &moves, &mobs, None, &ground, sea, WINDOW_MS,
            );
            println!(
                "{ledger}: {} windows, {} attacks, {} charge holds",
                windows.len(),
                moves.attacks.len(),
                moves.charges.len()
            );
            let acting = |set: &[KeyWindow]| {
                let starts: Vec<u64> = windows
                    .iter()
                    .filter(|window| window.motion == Motion::Acting)
                    .map(|window| window.start_ms)
                    .collect();
                let mut errors: Vec<f32> = set
                    .iter()
                    .filter(|window| starts.contains(&window.start_ms))
                    .map(KeyWindow::error_m)
                    .collect();
                errors.sort_by(f32::total_cmp);
                errors
            };
            for (name, errors) in [
                ("keys only", acting(&keys_only)),
                ("attacks", acting(&windows)),
            ] {
                println!(
                    "  the attack windows by {name}: median {:.2} m, 90% {:.2} m",
                    quantile(&errors, MEDIAN),
                    quantile(&errors, NINETIETH)
                );
            }
            assert!(!windows.is_empty(), "{ledger}: no windows");
            for (motion, [most_median, most_ninetieth]) in limits {
                let mut horizontal: Vec<f32> = windows
                    .iter()
                    .filter(|window| window.motion == motion)
                    .map(KeyWindow::error_m)
                    .collect();
                horizontal.sort_by(f32::total_cmp);
                let (median, ninetieth) = (
                    quantile(&horizontal, MEDIAN),
                    quantile(&horizontal, NINETIETH),
                );
                println!(
                    "  {motion:?}: {} windows, error after 1 s median {median:.2} m, 90% {ninetieth:.2} m",
                    horizontal.len()
                );
                assert!(
                    median < most_median,
                    "{ledger}, {motion:?}: median {median} m (under {most_median})"
                );
                assert!(
                    ninetieth < most_ninetieth,
                    "{ledger}, {motion:?}: 90th percentile {ninetieth} m (under {most_ninetieth})"
                );
            }
        }
    }

    #[test]
    #[ignore = "needs the local captures, the build 25810808 content and the open world level files"]
    fn the_mounted_own_movement_replays_against_retail() {
        use nw_content::ContentBundle;
        use nw_content::mounts::MountRules;
        use nw_content::progression::Progression;
        use nw_formats::objectstream::lowercase_crc32;
        /// Retail Hermit's Rally: the first race of the mount quest chain on Moonshadow.
        const LEDGER: &str = "local-data/captures/ow captures extracted/01-Get_Mounts-cd14fc4d0041e80e/\
            ef_tour_0-Hermit-s-Rally/ledger.bin";
        const OPEN_WORLD_LEVEL: &str = "newworld_vitaeeterna";
        const HORSE: &str = "Mount_Horse_1";
        /// Riding after the mount quest's 500 (its success event).
        const RIDING_EXPERIENCE: u32 = 500;
        /// The most error of the ridden windows' motion, m (median, 90th percentile): the result
        /// of 2026-12-09 by the keys alone (0.43 m and 1.23 m) plus 0.02. Lower them when a
        /// change brings the error down; a change that passes one is a step back. Not built yet,
        /// and seen in the worst windows as heading errors of 6 to 8 degrees: the mount's turn
        /// rates (`<Surface>TurnRate*`, unit Unknown).
        const RIDDEN_MEDIAN_M: f32 = 0.45;
        const RIDDEN_NINETIETH_M: f32 = 1.25;
        /// The most height error of the ridden windows' motion, m (median): the result of
        /// 2026-12-09 (0.09 m) plus 0.02.
        const RIDDEN_HEIGHT_MEDIAN_M: f32 = 0.11;
        /// The worst windows the report prints.
        const WORST: usize = 10;
        let layout = repo_layout();
        let bundle = ContentBundle::load(&layout).expect("bundle");
        let mounts = MountRules::from_tables(&bundle.tables);
        let progression = Progression::of_tables(&bundle.tables);
        let mount_type = mounts
            .mount(lowercase_crc32(HORSE))
            .and_then(|mount| mounts.mount_type(mount))
            .expect("the horse's type");
        let rank = progression
            .tradeskill(&mount_type.tradeskill)
            .map_or(0, |riding| riding.rank_of(RIDING_EXPERIENCE).0);
        let movement = mounts
            .movement(mount_type, rank)
            .expect("the horse's movement");
        let (ground, sea) = level_ground(&layout, OPEN_WORLD_LEVEL);
        let bytes = read_ledger(&repo().join(LEDGER)).expect("ledger");
        let trace = trace_ledger(&bytes, &[]);
        let records = input_records(&bytes);
        let riding = Riding {
            samples: &trace.player_mount,
            paces: MountPaces::of(movement),
            stamina: movement.stamina,
        };
        let windows = key_windows(
            &records,
            &trace.player,
            &KeyMoves::default(),
            &MobBodies::default(),
            Some(riding),
            &ground,
            sea,
            WINDOW_MS,
        );
        let mut ridden: Vec<&KeyWindow> = windows
            .iter()
            .filter(|window| window.motion == Motion::Riding)
            .collect();
        ridden.sort_by(|a, b| b.error_m().total_cmp(&a.error_m()));
        let errors: Vec<f32> = ridden.iter().rev().map(|window| window.error_m()).collect();
        let (median, ninetieth) = (quantile(&errors, MEDIAN), quantile(&errors, NINETIETH));
        let mut heights: Vec<f32> = ridden
            .iter()
            .map(|window| (window.body[2] - window.retail[2]).abs())
            .collect();
        heights.sort_by(f32::total_cmp);
        let height_median = quantile(&heights, MEDIAN);
        println!(
            "rank {rank}: {} ridden windows, error after 1 s median {median:.2} m, 90% {ninetieth:.2} m, height median {height_median:.2} m",
            ridden.len()
        );
        for window in ridden.iter().take(WORST) {
            println!(
                "  {:>7} ms: retail {:>6.2} {:>6.2} {:>5.2}, body {:>6.2} {:>6.2} {:>5.2}, error {:.2} m",
                window.start_ms,
                window.retail[0],
                window.retail[1],
                window.retail[2],
                window.body[0],
                window.body[1],
                window.body[2],
                window.error_m()
            );
        }
        assert!(!ridden.is_empty(), "the ride is compared");
        assert!(median < RIDDEN_MEDIAN_M, "ridden median {median} m");
        assert!(
            ninetieth < RIDDEN_NINETIETH_M,
            "ridden 90th percentile {ninetieth} m"
        );
        assert!(
            height_median < RIDDEN_HEIGHT_MEDIAN_M,
            "ridden height median {height_median} m"
        );
    }

    /// The line of the capture index that names the jump pad spawner of a shared retail capture
    /// (`capindex` text facts: the pads' area entity).
    const PAD_SPAWNER_FACT: &str = "@17DW_Jumppad_Spawner";
    /// A rise of a place over this between two states is a pad's lift, m (a plain jump rises
    /// 0.18 m in its first record).
    const PAD_LIFT_STEP_M: f32 = 1.0;
    /// The longest gap of one lift's two states, ms.
    const PAD_LIFT_GAP_MS: u64 = 60;
    /// The replay starts this long before a retail lift and runs this long after it, ms.
    const PAD_LEAD_MS: u64 = 1_000;
    const PAD_FLIGHT_MS: u64 = 1_400;
    /// The flight's ground distance is taken this long after its top, ms (before the landing of
    /// most retail launches).
    const PAD_FALL_MS: u64 = 600;
    /// The pad's area around the place of the lift: the raven and springboard pads' sphere, m.
    const PAD_RADIUS_M: f32 = 1.4;
    /// `GM_JumpPad_High` (`javelindata_statuseffects_jumppad`).
    const PAD_SCALAR: f64 = 0.85;
    /// The most the replayed flights' top heights (median of the errors) and their ground
    /// distances (median of the signed errors: the flights neither fall short nor go far) may be
    /// off retail's, m: retail's `IdleHorizontalCorrectionThreshold`
    /// ([`nw_messages::correction::CorrectionLimits::RETAIL`]).
    const PAD_FLIGHT_ERROR_M: f32 = 0.3;
    /// The most the replayed tops may come before or after retail's (median), ms: one input
    /// record.
    const PAD_TOP_ERROR_MS: f32 = 34.0;
    /// The least share of retail's lifts that the replay lifts on too: a replay that walks off
    /// the pad's sphere before the lift does not lift (2026-12-12: 48 of 75 lift).
    const PAD_LIFTED_SHARE: f32 = 0.6;

    /// The shared retail captures whose index lines name a jump pad spawner, from the capture
    /// index of the content folder's parent (`local-data`).
    fn pad_ledgers() -> Vec<PathBuf> {
        let content = repo_layout().content_dir().to_path_buf();
        let local = content
            .parent()
            .expect("the content folder's parent")
            .to_path_buf();
        let index = std::fs::read_to_string(local.join("capture-index.tsv")).unwrap_or_default();
        let mut ledgers: Vec<PathBuf> = index
            .lines()
            .filter(|line| line.split('\t').any(|cell| cell == PAD_SPAWNER_FACT))
            .filter_map(|line| line.split('\t').nth(1))
            .map(|ledger| local.join("captures").join(ledger))
            .filter(|path| path.exists())
            .collect();
        ledgers.sort();
        ledgers.dedup();
        ledgers
    }

    /// A pad flight: its top over the lift's place, m, the time from the lift to the top, ms,
    /// and the ground distance from the lift [`PAD_FALL_MS`] after the top, m.
    #[derive(Debug, Clone, Copy)]
    struct PadFlight {
        top_m: f32,
        top_ms: u64,
        ground_m: f32,
    }

    impl PadFlight {
        /// The first pad flight of the places `path` (time, place), oldest first.
        fn of(path: &[(u64, Position)]) -> Option<Self> {
            let lift = path.windows(2).position(|pair| {
                pair[1].1.z - pair[0].1.z > PAD_LIFT_STEP_M
                    && pair[1].0 - pair[0].0 < PAD_LIFT_GAP_MS
            })?;
            let (lift_ms, lift_at) = path[lift];
            let (top_ms, top_at) = path[lift..]
                .iter()
                .copied()
                .max_by(|a, b| a.1.z.total_cmp(&b.1.z))?;
            let fall_end = path.partition_point(|(time_ms, _)| *time_ms <= top_ms + PAD_FALL_MS);
            let (_, fall_at) = *path.get(fall_end.checked_sub(1)?)?;
            Some(Self {
                top_m: top_at.z - lift_at.z,
                top_ms: top_ms - lift_ms,
                ground_m: lift_at.horizontal_distance(fall_at),
            })
        }
    }

    /// Retail's `GM_JumpPad_High` launches against the server's pad jump by the same keys: the
    /// body starts at retail's place a second before each lift, holds the pad's effect while it
    /// stands within the pad's sphere around the lift's place, and goes on by retail's input
    /// records. Over the lifts of the six shared captures that name the pads' spawner, the
    /// median errors of the flights' tops, their times and their ground distances stay within
    /// one correction and one record: one flight is off more where retail's player steered in
    /// the air or met a wall the replay meets elsewhere (2026-12-12: 75 lifts; medians 0.17 m,
    /// 9 ms and -0.04 m).
    #[test]
    fn a_pad_jump_by_retail_keys_flies_as_retail_s_own_place() {
        use nw_content::status_effects::{JumpKind, JumpModifier};
        use nw_sim_core::JumpScale;
        let ledgers = pad_ledgers();
        assert!(
            !ledgers.is_empty(),
            "no shared retail capture names a jump pad"
        );
        let pad = JumpScale::of(JumpModifier {
            kind: JumpKind::High,
            scalar: PAD_SCALAR,
        });
        let (ground, sea) = level_ground(&repo_layout(), nw_content::layout::OPEN_WORLD_LEVEL);
        let mut flights = Vec::new();
        for ledger in ledgers {
            let bytes = read_ledger(&ledger).expect("ledger");
            let retail: Vec<(u64, Position)> = trace_ledger(&bytes, &[])
                .player
                .iter()
                .map(|sample| {
                    let [x, y, z] = sample.position;
                    (sample.time_ms, Position { x, y, z })
                })
                .collect();
            let records = input_records(&bytes);
            let mut next_ms = 0;
            for pair in retail.windows(2) {
                let ((lift_ms, lift), (after_ms, after)) = (pair[0], pair[1]);
                if after.z - lift.z <= PAD_LIFT_STEP_M
                    || after_ms - lift_ms >= PAD_LIFT_GAP_MS
                    || lift_ms < next_ms.max(PAD_LEAD_MS)
                {
                    continue;
                }
                next_ms = lift_ms + PAD_FLIGHT_MS;
                let start_ms = lift_ms - PAD_LEAD_MS;
                let span = |path: &[(u64, Position)]| -> Vec<(u64, Position)> {
                    path.iter()
                        .copied()
                        .filter(|(time_ms, _)| (start_ms..next_ms).contains(time_ms))
                        .collect()
                };
                let retail_path = span(&retail);
                let Some(&(_, start)) = retail_path.first() else {
                    continue;
                };
                let mut body = TrackedBody::new(start);
                let mut body_path = Vec::new();
                let first = records.partition_point(|(time_ms, ..)| *time_ms < start_ms);
                for (time_ms, record, view) in records[first..]
                    .iter()
                    .take_while(|(time_ms, ..)| *time_ms < next_ms)
                {
                    let Some(input) = sim::camera::track_input(record, *view, false) else {
                        continue;
                    };
                    let feet = body.position();
                    let on_pad = feet.horizontal_distance(lift) < PAD_RADIUS_M
                        && (feet.z - lift.z).abs() < PAD_RADIUS_M;
                    body.set_jump_pad(on_pad.then_some(pad));
                    body.record(input, &ground, sea);
                    body_path.push((*time_ms, body.position()));
                }
                let (Some(retail_flight), body_flight) =
                    (PadFlight::of(&retail_path), PadFlight::of(&body_path))
                else {
                    continue;
                };
                flights.push((retail_flight, body_flight));
            }
        }
        assert!(!flights.is_empty(), "no pad lift in the captures");
        let lifted: Vec<(PadFlight, PadFlight)> = flights
            .iter()
            .filter_map(|(retail, body)| Some((*retail, (*body)?)))
            .collect();
        #[allow(
            clippy::cast_precision_loss,
            reason = "a count of a few hundred flights"
        )]
        let lifted_share = lifted.len() as f32 / flights.len() as f32;
        assert!(
            lifted_share >= PAD_LIFTED_SHARE,
            "{} of {} replays lift",
            lifted.len(),
            flights.len()
        );
        let median = |mut errors: Vec<f32>| {
            errors.sort_by(f32::total_cmp);
            quantile(&errors, MEDIAN)
        };
        #[allow(clippy::cast_precision_loss, reason = "a time of a few seconds, ms")]
        let top_ms = median(
            lifted
                .iter()
                .map(|(retail, body)| body.top_ms.abs_diff(retail.top_ms) as f32)
                .collect(),
        );
        let top_m = median(
            lifted
                .iter()
                .map(|(retail, body)| (body.top_m - retail.top_m).abs())
                .collect(),
        );
        let ground_m = median(
            lifted
                .iter()
                .map(|(retail, body)| body.ground_m - retail.ground_m)
                .collect(),
        );
        assert!(top_m < PAD_FLIGHT_ERROR_M, "top: median error {top_m} m");
        assert!(
            top_ms <= PAD_TOP_ERROR_MS,
            "time to the top: median error {top_ms} ms"
        );
        assert!(
            ground_m.abs() < PAD_FLIGHT_ERROR_M,
            "ground distance: median error {ground_m} m"
        );
    }
}
