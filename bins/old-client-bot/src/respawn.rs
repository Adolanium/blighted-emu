// SPDX-License-Identifier: AGPL-3.0-or-later
//! The respawn request (1938) as the retail client sends it: the call header of the player's
//! `PlayerComponent`. The bot names no point (our choice: a player picks one on the death
//! screen's map), so the server puts it at the respawn point nearest the place it died.

use nw_messages::facet::{FacetHeader, component};
use nw_messages::wire::MessageError;
use nw_messages::{BodyCodec, REQUEST_RESPAWN_TYPE_INDEX, RequestRespawnMsg};

/// How long a dead bot waits before it asks to respawn: retail clients asked 2.42 to 2.65 s
/// after the death message.
pub const RETAIL_RESPAWN_WAIT: std::time::Duration = std::time::Duration::from_millis(2500);

/// The 1938 call of the bot of entity number `own`: its type index and body.
///
/// # Errors
///
/// Returns [`MessageError`] when the body cannot be written.
pub fn respawn_request(own: u64) -> Result<(u64, Vec<u8>), MessageError> {
    let header = FacetHeader::of(component::PLAYER, own);
    let request = RequestRespawnMsg {
        head_a: header.target,
        head_b: header.entity,
        flag: false,
        payload: Vec::new(),
    };
    Ok((REQUEST_RESPAWN_TYPE_INDEX, request.encode()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made-up own entity number.
    const OWN: u64 = 7;

    #[test]
    fn a_respawn_names_the_player_component_and_no_point() {
        let (type_index, body) = respawn_request(OWN).expect("a body");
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
        assert_eq!(request.respawn_point(), None);
    }
}
