// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the creatures hear: the noise lists (`.virtualaudiodb`) that the perception component of
//! a slice names, from the game paks. Observed (build 25810808): three lists, `generic` (1,601
//! slices), `deaf` (14: the bisons and the invasion's mobs) and `springstag` (2).

use std::collections::{HashMap, HashSet};

use nw_ai::data::Hearing;
use nw_formats::objectstream::Element;

use super::{AiDataReport, child, first, slice_root};
use crate::creature_animations::read_entries;
use crate::error::ToolError;
use crate::source::GameSource;

/// The fields of a noise list and of one noise (Observed names).
const NOISES: &str = "Triggers";
const NOISE: &str = "TriggerName";
const RADIUS: &str = "audioRadius";
/// The noise of a player who walks or runs upright, and of one who sprints (Observed names).
const MOVING: &str = "Movement_Stand";
const SPRINTING: &str = "Sprint_Stand";

/// How far the noises of the list `root` are heard; `None` when one of them is not in it.
fn hearing(root: &Element) -> Option<Hearing> {
    let noises = first(root, NOISES)?;
    let radius_of = |name: &str| {
        noises
            .children
            .iter()
            .find(|noise| {
                child(noise, NOISE)
                    .and_then(|named| named.as_string().ok())
                    .is_some_and(|named| named.eq_ignore_ascii_case(name))
            })
            .and_then(|noise| child(noise, RADIUS)?.as_f32().ok())
    };
    Some(Hearing {
        moving_m: radius_of(MOVING)?,
        sprinting_m: radius_of(SPRINTING)?,
    })
}

/// The hearing of each noise list of `wanted` (pak paths). One that cannot be read goes into the
/// skipped files of `report`.
pub(super) fn hearings(
    source: &GameSource,
    wanted: &HashSet<String>,
    report: &mut AiDataReport,
) -> Result<HashMap<String, Hearing>, ToolError> {
    let files = read_entries(source, wanted)?;
    let mut lists = HashMap::new();
    for path in wanted {
        let read = files
            .get(path)
            .ok_or_else(|| "not in the paks".to_owned())
            .and_then(|bytes| slice_root(bytes))
            .and_then(|root| hearing(&root).ok_or_else(|| "no noise of a player".to_owned()));
        match read {
            Ok(heard) => {
                lists.insert(path.clone(), heard);
            }
            Err(reason) => {
                report.skipped.insert(path.clone(), reason);
            }
        }
    }
    Ok(lists)
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::lowercase_crc32;

    use super::*;

    fn noise(name: &str, radius_m: f32) -> Element {
        let mut noise = Element::with_value(lowercase_crc32("element"), Vec::new());
        noise.children = vec![
            Element::with_value(lowercase_crc32(RADIUS), radius_m.to_be_bytes().to_vec()),
            Element::with_value(lowercase_crc32(NOISE), name.as_bytes().to_vec()),
        ];
        noise
    }

    /// The numbers of `springstag.virtualaudiodb`.
    #[test]
    fn a_noise_list_gives_how_far_a_moving_and_a_sprinting_player_is_heard() {
        let mut noises = Element::with_value(lowercase_crc32(NOISES), Vec::new());
        noises.children = vec![noise("Gun_Shot", 40.0), noise(SPRINTING, 20.0)];
        let list = |noises: &Element| {
            let mut root = Element::with_value(0, Vec::new());
            root.children = vec![noises.clone()];
            root
        };
        assert_eq!(hearing(&list(&noises)), None, "no noise of a moving player");
        noises.children.push(noise("movement_stand", 10.0));
        assert_eq!(
            hearing(&list(&noises)),
            Some(Hearing {
                moving_m: 10.0,
                sprinting_m: 20.0
            })
        );
    }
}
