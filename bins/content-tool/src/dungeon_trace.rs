// SPDX-License-Identifier: AGPL-3.0-or-later
//! `content-tool dungeon-trace`: the level entity traffic of one capture ledger as TSV lines, to
//! put a retail dungeon run beside the server's dungeon script.
//!
//! - `P t x y z`: the own player's place, at most once in [`PLACE_EVERY_MS`].
//! - `S t context/interest MOB vitals_id level x y z` or `S t context/interest ASSET asset x y z`:
//!   a card (`-` for a place the card group did not send).
//! - `D t context/interest`: the health of a mob reached 0 (the first time).
//! - `X t context/interest`: the interest stopped.
//! - `U t context/interest component class state`: a member of an entity that is no mob, or a
//!   member of a class without a reader (class `-`: a read state, in its Debug text).
//! - `O t context/interest objectives`: an objectives state that changed.
//! - `M t direction type_index bytes head`: a message that is no bundle (input, time syncs and
//!   pings are left out).
//!
//! It reads the ledger with the readers of [`crate::ai_trace`] (the bundle groups and the own
//! ALC place), so both tools read a capture the same way.

use std::collections::HashMap;
use std::fmt::Write as _;

use nw_capture::{CLIENT_TO_SERVER, Decoder, SERVER_TO_CLIENT, ledger_records};
use nw_messages::{
    BodyCodec, LEVEL_INFO_CHANGED_MSG_TYPE_INDEX, LOCAL_PLAYER_INTEREST, MemberState,
    RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX, REPLICATED_STATE_BUNDLE_TYPE_INDEX,
    ReplicatedStateBundle,
};
use nw_reflect::{PING_MSG_TYPE_INDEX, TIME_SYNCH_MSG_TYPE_INDEX};

use crate::ai_trace::{
    AlcTrack, ExtraMembers, LevelLoads, OWN_ALC_COMPONENT, ReadGroup, TraceStats, payload_groups,
};

/// Messages left out of the `M` lines: input, time syncs and pings.
const NOISE: [u64; 3] = [
    RECEIVE_INPUT_FROM_CLIENT_TYPE_INDEX,
    TIME_SYNCH_MSG_TYPE_INDEX,
    PING_MSG_TYPE_INDEX,
];
/// The time between two own place lines, ms.
const PLACE_EVERY_MS: u64 = 1_000;
/// The longest state text kept, bytes.
const STATE_CHARS: usize = 400;
/// The head bytes of a message line.
const HEAD_BYTES: usize = 48;

/// One entity in view: one interest of one connection.
type Slot = (u64, u16);

/// What the trace keeps of an entity in view.
#[derive(Debug, Default)]
struct Entity {
    mob: bool,
    dead: bool,
    objectives: String,
}

/// The trace lines of the ledger `bytes`. Records after a bad record are not read.
pub fn dungeon_trace(bytes: &[u8]) -> Vec<String> {
    let mut decoder = Decoder::new();
    let mut out = Vec::new();
    let mut first_ms = None;
    let mut live: HashMap<Slot, Entity> = HashMap::new();
    let mut level_loads = LevelLoads::default();
    let mut own = AlcTrack::default();
    let mut next_place_ms = 0_u64;
    let mut stats = TraceStats::default();
    for record in ledger_records(bytes) {
        let Ok(record) = record else {
            break;
        };
        let t = record.time_ms - *first_ms.get_or_insert(record.time_ms);
        let output = decoder.record(&record);
        if output.new_connection {
            live.retain(|(context, _), _| *context != record.context);
            own = AlcTrack::default();
            level_loads.connected(record.context);
        }
        for delivered in &output.envelopes {
            let body = &delivered.envelope.body;
            let Some(type_index) = delivered.envelope.type_index() else {
                continue;
            };
            if type_index != REPLICATED_STATE_BUNDLE_TYPE_INDEX {
                if type_index == LEVEL_INFO_CHANGED_MSG_TYPE_INDEX {
                    level_loads.level_info(t);
                }
                if !NOISE.contains(&type_index) {
                    let direction = if record.direction == CLIENT_TO_SERVER {
                        "c"
                    } else {
                        "s"
                    };
                    let head = hex::encode(&body[..body.len().min(HEAD_BYTES)]);
                    out.push(format!(
                        "M\t{t}\t{direction}\t{type_index}\t{}\t{head}",
                        body.len()
                    ));
                }
                continue;
            }
            if record.direction != SERVER_TO_CLIENT {
                continue;
            }
            let Ok(bundle) = ReplicatedStateBundle::decode(body) else {
                continue;
            };
            if let Some(block) = &bundle.index_block {
                let stops = usize::try_from(block.stop_count).unwrap_or(usize::MAX);
                for interest in block.indexes.iter().take(stops) {
                    if live.remove(&(record.context, *interest)).is_some() {
                        out.push(format!("X\t{t}\t{}/{interest}", record.context));
                    }
                }
            }
            for group in payload_groups(&bundle.payload, ExtraMembers::Keep, &mut stats) {
                let slot = (record.context, group.interest);
                for ended in level_loads.group(t, slot, &group) {
                    live.remove(&ended);
                }
                if group.interest == LOCAL_PLAYER_INTEREST {
                    own_objectives(&mut out, t, slot, &group, &mut live);
                    if t >= next_place_ms
                        && let Some([x, y, z]) = own_place(&group, &mut own, &mut stats)
                    {
                        next_place_ms = t + PLACE_EVERY_MS;
                        out.push(format!("P\t{t}\t{x:.1}\t{y:.1}\t{z:.1}"));
                    }
                    continue;
                }
                spawn_line(&mut out, t, slot, &group, &mut live, &mut stats);
                let Some(entity) = live.get_mut(&slot) else {
                    continue;
                };
                member_lines(&mut out, t, slot, &group, entity);
            }
        }
    }
    out
}

/// The objectives lines of the own player's group.
fn own_objectives(
    out: &mut Vec<String>,
    t: u64,
    slot: Slot,
    group: &ReadGroup,
    live: &mut HashMap<Slot, Entity>,
) {
    for member in &group.members {
        if let MemberState::Objectives(state) = &member.state {
            objectives_line(
                out,
                t,
                slot,
                live.entry(slot).or_default(),
                format!("{state:?}"),
            );
        }
    }
}

/// The own player's place from the own ALC members of `group`, when one sent it.
fn own_place(group: &ReadGroup, own: &mut AlcTrack, stats: &mut TraceStats) -> Option<[f32; 3]> {
    let mut place = None;
    for member in &group.members {
        let MemberState::Alc(state) = &member.state else {
            continue;
        };
        if member.component != OWN_ALC_COMPONENT {
            continue;
        }
        let Ok(children) = state.slot0_children() else {
            continue;
        };
        let sample = own.apply(0, false, state, &children, None, &mut stats.bad_scope_blobs);
        place = sample.position.or(place);
    }
    place
}

/// The `D`, `O` and `U` lines of the members of `group`, an entity in view.
fn member_lines(out: &mut Vec<String>, t: u64, slot: Slot, group: &ReadGroup, entity: &mut Entity) {
    for member in &group.members {
        let line = match &member.state {
            MemberState::Vitals(state) => {
                let health = state.slot_0.and_then(|slot| slot.health_amount);
                if entity.mob && !entity.dead && health.is_some_and(|health| health <= 0.0) {
                    entity.dead = true;
                    out.push(format!("D\t{t}\t{}/{}", slot.0, slot.1));
                }
                continue;
            }
            MemberState::Objectives(state) => {
                objectives_line(out, t, slot, entity, format!("{state:?}"));
                continue;
            }
            MemberState::GdeMetadata(_) | MemberState::Alc(_) => continue,
            MemberState::Recorded { class, body } => {
                format!("{class}\t{}", trimmed(hex::encode(body)))
            }
            _ if entity.mob => continue,
            other => format!("-\t{}", trimmed(format!("{other:?}"))),
        };
        out.push(format!(
            "U\t{t}\t{}/{}\t{}\t{line}",
            slot.0, slot.1, member.component
        ));
    }
}

/// An `O` line when the objectives text `text` of `entity` changed.
fn objectives_line(out: &mut Vec<String>, t: u64, slot: Slot, entity: &mut Entity, text: String) {
    let text = trimmed(text);
    if text != entity.objectives {
        out.push(format!("O\t{t}\t{}/{}\t{text}", slot.0, slot.1));
        entity.objectives = text;
    }
}

/// `text`, cut to at most [`STATE_CHARS`] bytes on a character boundary.
fn trimmed(mut text: String) -> String {
    text.truncate(text.floor_char_boundary(STATE_CHARS));
    text
}

/// A card in `group` puts an entity at `slot` in view and writes its `S` line.
fn spawn_line(
    out: &mut Vec<String>,
    t: u64,
    slot: Slot,
    group: &ReadGroup,
    live: &mut HashMap<Slot, Entity>,
    stats: &mut TraceStats,
) {
    let Some(card) = group.members.iter().find_map(|member| match &member.state {
        MemberState::GdeMetadata(card) => Some(card),
        _ => None,
    }) else {
        return;
    };
    let vitals = group.members.iter().find_map(|member| match &member.state {
        MemberState::Vitals(state) => state.slot_0,
        _ => None,
    });
    let place = card_place(group, stats).map_or_else(
        || "-\t-\t-".to_owned(),
        |[x, y, z]| format!("{x:.1}\t{y:.1}\t{z:.1}"),
    );
    let mut line = format!("S\t{t}\t{}/{}\t", slot.0, slot.1);
    let vitals_id = vitals.and_then(|vitals| vitals.vitals_id);
    if let Some(id) = vitals_id {
        let level = vitals
            .and_then(|vitals| vitals.vitals_level)
            .unwrap_or_default();
        let _ = write!(line, "MOB\t{id}\t{level}\t{place}");
    } else {
        let asset = card
            .asset
            .map_or_else(|| "-".to_owned(), |asset| hex::encode(asset.id));
        let _ = write!(line, "ASSET\t{asset}\t{place}");
    }
    out.push(line);
    live.insert(
        slot,
        Entity {
            mob: vitals_id.is_some(),
            ..Entity::default()
        },
    );
}

/// The place a card group sent: its position member, else its ALC place.
fn card_place(group: &ReadGroup, stats: &mut TraceStats) -> Option<[f32; 3]> {
    group
        .members
        .iter()
        .find_map(|member| match &member.state {
            MemberState::Position(state) => state.position.map(|at| [at.x, at.y, at.z()]),
            _ => None,
        })
        .or_else(|| {
            group.members.iter().find_map(|member| {
                let MemberState::Alc(state) = &member.state else {
                    return None;
                };
                let children = state.slot0_children().ok()?;
                AlcTrack::default()
                    .apply(0, true, state, &children, None, &mut stats.bad_scope_blobs)
                    .position
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_trace::tests::{
        CARD_MS, EXTRA_COMPONENT, HIT_MS, LEVEL, LONE_CARD_INTEREST, LOOT_DROP_BODY, MOB_INTEREST,
        MOB_VITALS_ID, MOVE_MS, PLAYER_AT, STOP_MS, ledger,
    };
    use crate::extra_members::LOOT_DROP_TYPE_INDEX;

    /// The lines of `kind` as their tab fields after the kind.
    fn lines_of(lines: &[String], kind: &str) -> Vec<Vec<String>> {
        lines
            .iter()
            .filter_map(|line| line.strip_prefix(kind)?.strip_prefix('\t'))
            .map(|rest| rest.split('\t').map(str::to_owned).collect())
            .collect()
    }

    /// The interest of a `context/interest` field.
    fn interest(field: &str) -> u16 {
        field
            .rsplit('/')
            .next()
            .and_then(|interest| interest.parse().ok())
            .expect("context/interest")
    }

    #[test]
    fn the_ledger_gives_its_cards_places_members_messages_and_stops() {
        let lines = dungeon_trace(&ledger());
        let spawns = lines_of(&lines, "S");
        let mob = spawns
            .iter()
            .find(|fields| interest(&fields[1]) == MOB_INTEREST)
            .expect("the mob card");
        assert_eq!(mob[0], CARD_MS.to_string());
        assert_eq!(
            mob[2..5],
            ["MOB", &MOB_VITALS_ID.to_string(), &LEVEL.to_string()]
        );
        let lone = spawns
            .iter()
            .find(|fields| interest(&fields[1]) == LONE_CARD_INTEREST)
            .expect("the card without vitals");
        assert_eq!(lone[2], "ASSET");

        let places = lines_of(&lines, "P");
        assert_eq!(places.len(), 1, "{lines:?}");
        let [x, y, z] = PLAYER_AT;
        assert_eq!(
            places[0],
            [
                CARD_MS.to_string(),
                format!("{x:.1}"),
                format!("{y:.1}"),
                format!("{z:.1}")
            ]
        );

        let kept = lines_of(&lines, "U");
        let loot = kept
            .iter()
            .find(|fields| fields[3] == LOOT_DROP_TYPE_INDEX.to_string())
            .expect("the kept loot member");
        assert_eq!(loot[0], MOVE_MS.to_string());
        assert_eq!(interest(&loot[1]), MOB_INTEREST);
        assert_eq!(loot[2], EXTRA_COMPONENT.to_string());
        assert_eq!(loot[4], hex::encode(LOOT_DROP_BODY));

        let messages = lines_of(&lines, "M");
        assert!(
            messages.iter().any(|fields| fields[0] == HIT_MS.to_string()
                && fields[2] == nw_messages::ON_DAMAGE_TYPE_INDEX.to_string()),
            "{lines:?}"
        );
        let stops = lines_of(&lines, "X");
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0][0], STOP_MS.to_string());
        assert_eq!(interest(&stops[0][1]), MOB_INTEREST);
        assert!(lines_of(&lines, "D").is_empty(), "the mob kept its health");
    }

    #[test]
    fn a_long_state_text_is_cut_on_a_character_boundary() {
        let text = "é".repeat(STATE_CHARS);
        let cut = trimmed(text);
        assert!(cut.len() <= STATE_CHARS);
        assert_eq!(cut.len(), STATE_CHARS, "two-byte characters fit exactly");
        assert_eq!(trimmed("short".to_owned()), "short");
    }
}
