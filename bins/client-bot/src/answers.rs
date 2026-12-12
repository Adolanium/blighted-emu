// SPDX-License-Identifier: AGPL-3.0-or-later
//! The server's answers to a recipe, in kind (plan step 4 gate: "the server answers match the
//! retail captures in kind (the same own states, the same hits)"). The answers of a stretch are
//! the server's messages in it, read as the client reads them: each message's type, the shape of
//! its fields (`nw-messages` reads it; every number and text is hidden, as ids, times, places
//! and names differ between our server and retail), and, for a replication bundle, only the
//! kinds of the own player's states (a bundle of other entities only is left out). Two
//! stretches answer in kind when they hold the same types, in the same order, the same own
//! state kinds, and the same shapes for each type.

use std::collections::{BTreeMap, BTreeSet};

use nw_capture::{RawMessage, SERVER_TO_CLIENT};
use nw_messages::{BundleMember, REPLICATED_STATE_BUNDLE_TYPE_INDEX, ServerMessage};
use nw_reflect::Envelope;
use nw_rep_client::own_state::{own_members, server_envelopes};

/// Hides a number of a field shape.
const HIDDEN_NUMBER: char = '#';
/// Hides a text of a field shape.
const HIDDEN_TEXT: &str = "\"\"";

/// One server message of a stretch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerAnswer {
    /// A message of another type than the bundle.
    Message {
        /// Its type.
        type_index: u64,
        /// Its fields with every number and text hidden; `None` when `nw-messages` does not
        /// read the type.
        shape: Option<String>,
    },
    /// A replication bundle with own states: their kinds.
    OwnStates(BTreeSet<String>),
}

/// The server's answers from `from_ms` to `to_ms` of the messages `messages` of one connection.
///
/// # Errors
///
/// Returns the reason when a server payload or a bundle does not read.
pub fn server_answers(
    messages: &[RawMessage],
    from_ms: u64,
    to_ms: u64,
) -> Result<Vec<ServerAnswer>, String> {
    let mut answers = Vec::new();
    for message in messages.iter().filter(|message| {
        message.direction == SERVER_TO_CLIENT && (from_ms..=to_ms).contains(&message.time_ms)
    }) {
        for envelope in server_envelopes(&message.payload)? {
            if let Some(answer) = answer_of(&envelope)? {
                answers.push(answer);
            }
        }
    }
    Ok(answers)
}

fn answer_of(envelope: &Envelope) -> Result<Option<ServerAnswer>, String> {
    let Some(type_index) = envelope.type_index() else {
        return Ok(None);
    };
    if type_index == REPLICATED_STATE_BUNDLE_TYPE_INDEX {
        let kinds: BTreeSet<String> = own_members(envelope)?.iter().map(member_kind).collect();
        return Ok((!kinds.is_empty()).then_some(ServerAnswer::OwnStates(kinds)));
    }
    let shape = ServerMessage::from_envelope(envelope)
        .and_then(Result::ok)
        .map(|message| hidden(&format!("{message:?}")));
    Ok(Some(ServerAnswer::Message { type_index, shape }))
}

/// The kind of an own state: the name of its `MemberState` variant.
fn member_kind(member: &BundleMember) -> String {
    let text = format!("{:?}", member.state);
    text.split(['(', ' ', '{'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// `text` with every number and every quoted text hidden.
fn hidden(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            let mut escaped = false;
            for inner in chars.by_ref() {
                match (escaped, inner) {
                    (false, '\\') => escaped = true,
                    (false, '"') => break,
                    _ => escaped = false,
                }
            }
            out.push_str(HIDDEN_TEXT);
        } else if c.is_ascii_digit()
            && !out.ends_with(|last: char| last.is_alphanumeric() || last == '_')
        {
            while chars
                .next_if(|next| next.is_ascii_digit() || *next == '.')
                .is_some()
            {}
            if out.ends_with('-') {
                out.pop();
            }
            out.push(HIDDEN_NUMBER);
        } else {
            out.push(c);
        }
    }
    out
}

/// How the answers `ours` differ in kind from the retail answers `retail`: one line per
/// difference.
pub fn differences(ours: &[ServerAnswer], retail: &[ServerAnswer]) -> Vec<String> {
    let mut lines = Vec::new();
    let types = |answers: &[ServerAnswer]| -> Vec<u64> {
        answers
            .iter()
            .filter_map(|answer| match answer {
                ServerAnswer::Message { type_index, .. } => Some(*type_index),
                ServerAnswer::OwnStates(_) => None,
            })
            .collect()
    };
    let (our_types, retail_types) = (types(ours), types(retail));
    let counts = |types: &[u64]| {
        types
            .iter()
            .fold(BTreeMap::new(), |mut counts, type_index| {
                *counts.entry(*type_index).or_insert(0_usize) += 1;
                counts
            })
    };
    let (our_counts, retail_counts) = (counts(&our_types), counts(&retail_types));
    for type_index in our_counts
        .keys()
        .chain(retail_counts.keys())
        .collect::<BTreeSet<_>>()
    {
        let (ours, retail) = (
            our_counts.get(type_index).copied().unwrap_or_default(),
            retail_counts.get(type_index).copied().unwrap_or_default(),
        );
        if ours != retail {
            lines.push(format!("type {type_index}: {ours} ours, {retail} retail"));
        }
    }
    if our_counts == retail_counts
        && let Some(index) = our_types
            .iter()
            .zip(&retail_types)
            .position(|(ours, retail)| ours != retail)
    {
        lines.push(format!(
            "order: message {index} is type {} ours, {} retail",
            our_types[index], retail_types[index]
        ));
    }
    let kinds = |answers: &[ServerAnswer]| -> BTreeSet<String> {
        answers
            .iter()
            .filter_map(|answer| match answer {
                ServerAnswer::OwnStates(kinds) => Some(kinds.iter().cloned()),
                ServerAnswer::Message { .. } => None,
            })
            .flatten()
            .collect()
    };
    let (our_kinds, retail_kinds) = (kinds(ours), kinds(retail));
    for kind in our_kinds.difference(&retail_kinds) {
        lines.push(format!("own state {kind}: ours only"));
    }
    for kind in retail_kinds.difference(&our_kinds) {
        lines.push(format!("own state {kind}: retail only"));
    }
    let shapes = |answers: &[ServerAnswer]| {
        answers.iter().fold(
            BTreeMap::<u64, BTreeSet<String>>::new(),
            |mut shapes, answer| {
                if let ServerAnswer::Message {
                    type_index,
                    shape: Some(shape),
                } = answer
                {
                    shapes.entry(*type_index).or_default().insert(shape.clone());
                }
                shapes
            },
        )
    };
    let (our_shapes, retail_shapes) = (shapes(ours), shapes(retail));
    for (type_index, ours) in &our_shapes {
        if let Some(retail) = retail_shapes.get(type_index)
            && ours != retail
        {
            for shape in ours.difference(retail) {
                lines.push(format!("type {type_index} shape ours only: {shape}"));
            }
            for shape in retail.difference(ours) {
                lines.push(format!("type {type_index} shape retail only: {shape}"));
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(type_index: u64, shape: &str) -> ServerAnswer {
        ServerAnswer::Message {
            type_index,
            shape: Some(shape.to_owned()),
        }
    }

    fn own(kinds: &[&str]) -> ServerAnswer {
        ServerAnswer::OwnStates(kinds.iter().map(|kind| (*kind).to_owned()).collect())
    }

    #[test]
    fn numbers_and_texts_are_hidden_and_names_are_kept() {
        assert_eq!(
            hidden(r#"Hit { entity: 12, amount: -3.5, name: "a\"b", slot_0: true }"#),
            r#"Hit { entity: #, amount: #, name: "", slot_0: true }"#
        );
    }

    #[test]
    fn the_same_answers_in_kind_have_no_difference() {
        let retail = vec![message(1, "A { x: # }"), own(&["Vitals"]), message(2, "B")];
        let ours = vec![own(&["Vitals"]), message(1, "A { x: # }"), message(2, "B")];
        assert_eq!(differences(&ours, &retail), Vec::<String>::new());
    }

    #[test]
    fn each_kind_of_difference_is_named() {
        let retail = vec![message(1, "A { x: # }"), message(2, "B"), own(&["Vitals"])];
        let order = vec![message(2, "B"), message(1, "A { x: # }"), own(&["Vitals"])];
        assert_eq!(
            differences(&order, &retail),
            vec!["order: message 0 is type 2 ours, 1 retail".to_owned()]
        );
        let other = vec![message(1, "A { x: None }"), own(&["Groups"])];
        assert_eq!(
            differences(&other, &retail),
            vec![
                "type 2: 0 ours, 1 retail".to_owned(),
                "own state Groups: ours only".to_owned(),
                "own state Vitals: retail only".to_owned(),
                "type 1 shape ours only: A { x: None }".to_owned(),
                "type 1 shape retail only: A { x: # }".to_owned(),
            ]
        );
    }
}
