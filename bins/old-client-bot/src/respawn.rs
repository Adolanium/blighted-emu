// SPDX-License-Identifier: AGPL-3.0-or-later
//! The respawn request (1938) as the retail client sends it: the call header of the player's
//! `PlayerComponent` and the chosen respawn point as `[<id>]0` (Observed: the 1938 of
//! `12a_msq_20_collectcrown` at 1790523716787 ms and of `99a_msq_14_heartgemgroup` at
//! 1790416075133 ms; each header's target less its entity is the `PlayerComponent` id, and each
//! payload names a point and ends in the digit 0).
//!
//! The bot picks the retail respawn point nearest the place it died (our choice: a player picks
//! a point on the death screen's map; the points are those retail captures showed,
//! [`nw_content::respawn_points`]).

use nw_content::respawn_points::respawn_points;
use nw_messages::facet::{FacetHeader, component};
use nw_messages::wire::MessageError;
use nw_messages::{BodyCodec, REQUEST_RESPAWN_TYPE_INDEX, RequestRespawnMsg};

/// The digit after the point's brackets in both retail requests above (its meaning: Unknown).
const POINT_DIGIT: char = '0';

/// How long a dead bot waits before it asks to respawn: retail clients asked 2.42 to 2.65 s
/// after the death message.
pub const RETAIL_RESPAWN_WAIT: std::time::Duration = std::time::Duration::from_millis(2500);

/// The 1938 call of the bot of entity number `own` that died at `died_at` (east, north, height):
/// its type index and body. With no place (`None`) it names no point: the payload is empty.
///
/// # Errors
///
/// Returns [`MessageError`] when the body cannot be written.
pub fn respawn_request(
    own: u64,
    died_at: Option<[f32; 3]>,
) -> Result<(u64, Vec<u8>), MessageError> {
    let header = FacetHeader::of(component::PLAYER, own);
    let payload = died_at
        .and_then(nearest_point)
        .map(|point| format!("[{point}]{POINT_DIGIT}").into_bytes())
        .unwrap_or_default();
    let request = RequestRespawnMsg {
        head_a: header.target,
        head_b: header.entity,
        flag: false,
        payload,
    };
    Ok((REQUEST_RESPAWN_TYPE_INDEX, request.encode()?))
}

/// The id of the retail respawn point nearest `at` (horizontally).
fn nearest_point(at: [f32; 3]) -> Option<u64> {
    let distance = |point: &[f32; 3]| (point[0] - at[0]).hypot(point[1] - at[1]);
    respawn_points()
        .iter()
        .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))
        .map(|(id, _)| *id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made-up own entity number.
    const OWN: u64 = 7;
    /// The retail respawn point at 7243.7 5439.6 (the run of 2026-12-09 respawned there).
    const TOWN_POINT: u64 = 5_711_626_716_046_173_619;

    #[test]
    fn a_respawn_names_the_nearest_retail_point_with_the_player_component_header() {
        let (type_index, body) =
            respawn_request(OWN, Some([7250.0, 5443.0, 110.0])).expect("a body");
        assert_eq!(type_index, REQUEST_RESPAWN_TYPE_INDEX);
        let request = RequestRespawnMsg::decode(&body).expect("decodes");
        let header = FacetHeader::of(component::PLAYER, OWN);
        assert_eq!(
            (request.head_a, request.head_b),
            (header.target, header.entity)
        );
        assert_eq!(
            request.head_a.wrapping_sub(request.head_b),
            component::PLAYER
        );
        assert!(!request.flag);
        assert_eq!(request.payload, format!("[{TOWN_POINT}]0").into_bytes());
        assert_eq!(request.respawn_point(), Some(TOWN_POINT));
    }

    #[test]
    fn a_respawn_with_no_place_names_no_point() {
        let (_, body) = respawn_request(OWN, None).expect("a body");
        let request = RequestRespawnMsg::decode(&body).expect("decodes");
        assert!(request.payload.is_empty());
    }
}
