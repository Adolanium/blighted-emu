//! The retail judge: a retail clip's own input messages go through the sim's own path, at
//! retail's times, and the own states the sim sends are judged against retail's own states of
//! the same numbers (the input records they answer) by the retail bot's judge
//! ([`retail_bot::judge`]: both sides read by one reader, the kept-value wire rule).
//!
//! The judged fields are the client's take-over compare (`FUN_1421ae2c0`, Observed, findings
//! `2026-12-06-client-take-over-check.md` section 4): per slayer layer the state id, the
//! sequence id and the record in which the layer started. The state and sequence are judged in
//! every record; the started record is judged where a layer starts ([`Start`]), and each new
//! start stamp of ours must name the record that sends it ([`Stamp`]). The place is not judged:
//! the test world is flat, not retail's level.

use nw_capture::{CLIENT_TO_SERVER, connection_messages, connections};
use nw_messages::{BodyCodec, ClientInputMsg, RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX};
use nw_reflect::Envelope;
use nw_rep_client::own_state::{KeptState, OwnState, OwnStateReader, own_states};
use nw_rep_client::retail_ledgers::read_retail_ledger;
use nw_rep_client::rewrite::client_message;
use nw_sim_core::TickClock;
use retail_bot::judge::{Field, LayerPart, Pair, Side, Window};

use super::*;
use crate::world::Outgoing;

/// The slayer layers past the body (the weapon's shots, its aim pose, its block).
pub(super) const UPPER_LAYERS: &[usize] = &[1, 2, 3];

/// How long before a clip the replay starts, ms: the test player's join plays its weapon draw
/// (`33/571`, about 1 s, in the bow clip), and the judge starts once it is over.
const PRE_ROLL_MS: u64 = 3_000;

/// Microseconds per millisecond.
const US_PER_MS: u64 = 1_000;

/// How many records a layer start of ours may come before or after retail's and still count as
/// the same start: the replay feeds retail's inputs at retail's times, and a tick may land a
/// record apart.
const START_SLACK_RECORDS: u16 = 2;

/// A span of one retail ledger: the ledger (a path under the captures directory) and the
/// judged span, Unix ms, in the connection of the ledger that holds it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Clip {
    pub(super) ledger: &'static str,
    pub(super) from_ms: u64,
    pub(super) to_ms: u64,
}

/// One layer start: where a layer's state, sequence or start record changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Start {
    /// Records after the clip's first judged record.
    pub(super) record: u16,
    /// The slayer layer.
    pub(super) layer: usize,
    pub(super) state: Option<u64>,
    pub(super) sequence: Option<u64>,
}

/// One change of our start stamp (a layer's started number) that breaks the stamp rule: a new
/// stamp names an own state after the paired state before it and not after the state that sends
/// it. Retail keeps the rule in 1,879 of its 1,900 stamp changes in the 64 retail clips with own
/// bow or musket hip fire, and in all of them in the judged clips (fix-loop sweep, 2026-12-15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    /// Records after the clip's first judged record.
    pub(super) record: u16,
    /// The slayer layer.
    pub(super) layer: usize,
    /// The new started number, records after the clip's first judged record.
    pub(super) started: i32,
}

/// One record whose own state differs from retail's in a judged field.
pub(super) struct Gap {
    /// Records after the clip's first judged record.
    pub(super) record: u16,
    /// The judged fields that differ.
    pub(super) fields: Vec<Field>,
    /// Retail's and our judged layers, as `state/sequence@started` each.
    layers: [String; 2],
}

impl std::fmt::Debug for Gap {
    /// `+record [fields] retail <layers> | ours <layers>`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [retail, ours] = &self.layers;
        write!(
            f,
            "+{} {:?} retail {retail} | ours {ours}",
            self.record, self.fields
        )
    }
}

/// The judge's verdict on one clip.
#[derive(Debug)]
pub(super) struct Verdict {
    /// Retail's layer starts that our server does not make.
    pub(super) missing: Vec<Start>,
    /// Our server's layer starts that retail does not make.
    pub(super) extra: Vec<Start>,
    /// Our stamp changes that break the stamp rule.
    pub(super) stamps: Vec<Stamp>,
    /// The records whose own state differs from retail's in a judged field.
    pub(super) gaps: Vec<Gap>,
    /// How many own states the judge paired (one of ours with one of retail's, by number).
    pub(super) paired: usize,
    /// How many records retail answered and our server did not (retail sends a number more than
    /// once; the judge pairs each of ours with one). Shown, not judged: the take-over compare
    /// runs on the states the client gets, and what a state that never came does is Unknown.
    pub(super) unanswered: usize,
}

impl Verdict {
    /// True when our server says what retail says in every judged record.
    pub(super) fn is_retail(&self) -> bool {
        self.missing.is_empty()
            && self.extra.is_empty()
            && self.stamps.is_empty()
            && self.gaps.is_empty()
    }

    /// How many records differ in each judged field, in the order the fields first differ.
    pub(super) fn gaps_by_field(&self) -> Vec<(Field, usize)> {
        let mut counts: Vec<(Field, usize)> = Vec::new();
        for field in self.gaps.iter().flat_map(|gap| &gap.fields) {
            match counts.iter_mut().find(|(counted, _)| counted == field) {
                Some((_, count)) => *count += 1,
                None => counts.push((*field, 1)),
            }
        }
        counts
    }
}

/// The layers `layers` of `kept`, as `state/sequence@started` each.
fn layers_text(kept: &KeptState, layers: &[usize]) -> String {
    let shown = |value: Option<String>| value.unwrap_or_else(|| "-".to_owned());
    layers
        .iter()
        .map(|layer| {
            let layer = &kept.layers[*layer];
            format!(
                "{}/{}@{}",
                shown(layer.state.map(|state| state.to_string())),
                shown(layer.sequence.map(|sequence| sequence.to_string())),
                shown(layer.started.map(|started| started.to_string())),
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The layer starts of one side's states `states` (each with its record after the clip's first
/// judged record, in record order), of the layers `layers`.
fn starts<'a>(states: impl Iterator<Item = (u16, &'a KeptState)>, layers: &[usize]) -> Vec<Start> {
    let mut before: Option<&KeptState> = None;
    let mut out = Vec::new();
    for (record, now) in states {
        if let Some(before) = before {
            for layer in layers {
                let (old, new) = (&before.layers[*layer], &now.layers[*layer]);
                if (old.state, old.sequence, old.started) != (new.state, new.sequence, new.started)
                {
                    out.push(Start {
                        record,
                        layer: *layer,
                        state: new.state,
                        sequence: new.sequence,
                    });
                }
            }
        }
        before = Some(now);
    }
    out
}

/// The starts of `starts` that `others` has no match for: the same layer, state and sequence,
/// at most [`START_SLACK_RECORDS`] records apart; each start of `others` matches once.
fn unmatched(starts: &[Start], others: &[Start]) -> Vec<Start> {
    let mut used = vec![false; others.len()];
    starts
        .iter()
        .filter(|start| {
            let found = others.iter().enumerate().position(|(index, other)| {
                !used[index]
                    && (other.layer, other.state, other.sequence)
                        == (start.layer, start.state, start.sequence)
                    && other.record.abs_diff(start.record) <= START_SLACK_RECORDS
            });
            found.inspect(|index| used[*index] = true).is_none()
        })
        .copied()
        .collect()
}

/// Our stamp changes in the layers `layers` of `pairs` (in number order, from `first`) that break
/// the stamp rule ([`Stamp`]).
fn stamps(pairs: &[Pair], layers: &[usize], first: u16) -> Vec<Stamp> {
    let mut out = Vec::new();
    for window in pairs.windows(2) {
        let (before, now) = (&window[0], &window[1]);
        for layer in layers {
            let Some(started) = now.ours.kept.layers[*layer].started else {
                continue;
            };
            let after_before = started.wrapping_sub(before.number);
            if before.ours.kept.layers[*layer].started == Some(started)
                || (1..=now.number.wrapping_sub(before.number)).contains(&after_before)
            {
                continue;
            }
            out.push(Stamp {
                record: now.number.wrapping_sub(first),
                layer: *layer,
                started: i32::from(started.wrapping_sub(first) as i16),
            });
        }
    }
    out
}

/// `ours` with each layer value our server has not sent yet taken from `start`, retail's own
/// state at the replay's first record: the clip starts where retail's client stood, and our
/// server is judged on every change it sends from there (our card sends no slayer layer).
fn seeded(mut ours: OwnState, start: &KeptState) -> OwnState {
    for (layer, start) in ours.kept.layers.iter_mut().zip(&start.layers) {
        layer.state = layer.state.or(start.state);
        layer.started = layer.started.or(start.started);
        layer.sequence = layer.sequence.or(start.sequence);
    }
    ours
}

/// Whether `field` is a state or sequence of one of the layers `layers` that retail has a value
/// for at `retail`: a part retail never sent in the clip (and did not hold at its start) has no
/// retail value, so what our server sends for it cannot be judged. The started number is judged
/// only where it changes (the layer starts and the stamp rule): a start a record apart from
/// retail's keeps a different stamp until the next start, and a layer that does not start in the
/// clip keeps a stamp from before the replay.
fn judged_field(field: Field, layers: &[usize], retail: &KeptState) -> bool {
    let Field::Layer(layer, part) = field else {
        return false;
    };
    let Some(value) = retail.layers.get(layer).filter(|_| layers.contains(&layer)) else {
        return false;
    };
    match part {
        LayerPart::State => value.state.is_some(),
        LayerPart::Started => false,
        LayerPart::Sequence => value.sequence.is_some(),
    }
}

/// The judge's verdict on `clip` when the player wears `loadout`, on the slayer layers
/// `layers`; `None` when the ledger is not installed.
pub(super) fn judge(clip: Clip, loadout: &[Armed], layers: &[usize]) -> Option<Verdict> {
    let bytes = read_retail_ledger(clip.ledger)?;
    let span = connections(&bytes)
        .expect("the ledger reads")
        .into_iter()
        .find(|span| span.first_ms <= clip.from_ms && clip.to_ms <= span.last_ms)
        .expect("a connection that holds the clip");
    let messages = connection_messages(&bytes, span.id)
        .expect("the connection reads")
        .messages;
    let first_ms = messages.first().expect("a message").time_ms;
    let replay = Window {
        from_ms: clip.from_ms - PRE_ROLL_MS,
        to_ms: clip.to_ms,
    };
    let judged = Window {
        from_ms: clip.from_ms,
        ..replay
    };
    let retail = own_states(&messages).states;
    let start = retail
        .iter()
        .find(|state| replay.holds(state.time_ms) && state.kept.number.is_some())
        .map(|state| state.kept.clone())
        .expect("a retail own state in the replay");
    let mut driven = Driven::live_numbered(RETAIL, loadout);
    let mut reader = OwnStateReader::default();
    let joined = std::mem::take(&mut driven.joined);
    read_sent(&mut reader, &joined, 0, first_ms);
    // The join ran the world's first tick at `NOW`; the replay's start is `NOW` too.
    let mut clock = TickClock::new(NOW * US_PER_MS);
    clock.due(NOW * US_PER_MS);
    let world_ms = |unix_ms: u64| NOW + unix_ms - replay.from_ms;
    let unix_ms = |world_ms: u64| replay.from_ms + world_ms - NOW;
    let mut record = 0;
    let mut beats_until = |driven: &mut Driven, reader: &mut OwnStateReader, until_ms, record| {
        for (at_ms, sent) in driven.beats(&mut clock, until_ms) {
            read_sent(reader, &sent, record, unix_ms(at_ms));
        }
    };
    for message in messages
        .iter()
        .filter(|message| message.direction == CLIENT_TO_SERVER && replay.holds(message.time_ms))
    {
        let Ok((RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX, body)) = client_message(&message.payload)
        else {
            continue;
        };
        let input = ClientInputMsg::decode(&body).expect("a retail input message reads");
        let at_ms = world_ms(message.time_ms);
        beats_until(&mut driven, &mut reader, at_ms, record);
        driven.feed(&input, at_ms);
        record = message.record;
    }
    beats_until(&mut driven, &mut reader, world_ms(replay.to_ms), record);
    let ours: Vec<OwnState> = reader
        .take_states()
        .into_iter()
        .map(|state| seeded(state, &start))
        .collect();
    let side = |states| Side {
        states,
        window: judged,
        zero_ms: judged.from_ms,
    };
    let judgement = retail_bot::judge::judge(side(&retail), side(&ours));
    let first = judgement.pairs.first().expect("a judged record").number;
    let record = |pair: &Pair| pair.number.wrapping_sub(first);
    let retail_starts = starts(
        judgement
            .pairs
            .iter()
            .map(|pair| (record(pair), &pair.retail.kept)),
        layers,
    );
    let our_starts = starts(
        judgement
            .pairs
            .iter()
            .map(|pair| (record(pair), &pair.ours.kept)),
        layers,
    );
    Some(Verdict {
        missing: unmatched(&retail_starts, &our_starts),
        extra: unmatched(&our_starts, &retail_starts),
        stamps: stamps(&judgement.pairs, layers, first),
        gaps: judgement
            .pairs
            .iter()
            .filter_map(|pair| {
                let fields: Vec<Field> = pair
                    .differences
                    .iter()
                    .copied()
                    .filter(|field| judged_field(*field, layers, &pair.retail.kept))
                    .collect();
                (!fields.is_empty()).then(|| Gap {
                    record: record(pair),
                    fields,
                    layers: [
                        layers_text(&pair.retail.kept, layers),
                        layers_text(&pair.ours.kept, layers),
                    ],
                })
            })
            .collect(),
        paired: judgement.pairs.len(),
        unanswered: judgement
            .only_retail
            .iter()
            .map(|lone| lone.number)
            .filter(|number| judgement.pairs.iter().all(|pair| pair.number != *number))
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
    })
}

/// Reads the own states among what the world sent the test player, `sent` (every channel, as
/// the retail ledgers are read), into `reader`.
fn read_sent(reader: &mut OwnStateReader, sent: &[Outgoing], record: u32, time_ms: u64) {
    for out in sent
        .iter()
        .filter(|out| out.connection == connection(PLAYER))
    {
        for bytes in &out.envelopes {
            let envelope = Envelope::decode(bytes).expect("our envelope");
            reader
                .add(record, time_ms, &envelope)
                .expect("our own state reads");
        }
    }
}

impl Driven {
    /// Sends the retail input message `input` at world time `now_ms`, as a live client's.
    fn feed(&mut self, input: &ClientInputMsg, now_ms: u64) {
        let _ = self.world.client_input(&connection(PLAYER), input, now_ms);
    }

    /// Runs the beats of `clock` before world time `until_ms` as the sim's loop does: each due
    /// tick, and between two ticks the half tick, which sends the tick's states again
    /// ([`SimWorld::states_now`]). What each beat sent, with its world time.
    fn beats(&mut self, clock: &mut TickClock, until_ms: u64) -> Vec<(u64, Vec<Outgoing>)> {
        let mut out = Vec::new();
        while clock.next_beat_us() < until_ms * US_PER_MS {
            let at_us = clock.next_beat_us();
            let at_ms = at_us / US_PER_MS;
            let sent = if clock.due(at_us).count > 0 {
                self.world
                    .tick(at_ms, SERVER_TIME + at_ms - NOW)
                    .expect("tick")
                    .messages
            } else {
                assert!(clock.half_due(at_us), "the beat is the half tick");
                self.world
                    .states_now(at_ms)
                    .expect("the half tick's states")
            };
            out.push((at_ms, sent));
        }
        out
    }
}
