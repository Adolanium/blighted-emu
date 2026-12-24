// SPDX-License-Identifier: AGPL-3.0-or-later
//! The options a client tells the server each time its character enters a level: 983 entries of 843
//! retail connections, each option in the same frame or the next one
//! (`newchar-retail-2026-09-18` 1792695698094 ms is one).
//!
//! Left out are the calls of the client's voice program (1643, 188, 2077) and its telemetry
//! (4854): the bot has neither.

use nw_messages::client_options::{ClientOptionMsg, FULL_CULL_LIMIT_PERCENT};
use nw_messages::facet::{FacetHeader, component};
use nw_messages::mount::{MOUNT_FACET, MountClientMsg};
use nw_messages::social::SocialFacet;
use nw_messages::social::chat::ChatCall;
use nw_messages::social::players::PlayerCall;
use nw_messages::titles::TitleRequest;
use nw_messages::wire::MessageError;

/// The settings of a new character (Observed: 724 of 1,282 retail calls hold these bits; the
/// meaning of each is Unknown).
const SETTINGS_BITS: u32 = 0x97c9;
/// Streamer mode is off (938 of 990).
const NO_STREAMER: [u8; 2] = [0; 2];
/// The crossplay permissions (983 of 983).
const CROSSPLAY: [u8; 10] = [1, 1, 0, 0, 0, 0, 0, 0, 0, 0];

/// The option calls of the player of facet entity `entity`, in the client's order.
///
/// # Errors
///
/// Returns [`MessageError`] when a call does not encode.
pub fn entry_options(entity: u64) -> Result<Vec<(u64, Vec<u8>)>, MessageError> {
    let header = |component: u64| FacetHeader {
        target: entity.wrapping_add(component),
        entity,
    };
    let social = SocialFacet::Social.header(entity);
    let settings = ClientOptionMsg::Settings {
        header: header(component::PLAYER_SETTINGS),
        bits: SETTINGS_BITS,
    };
    let traversal = ClientOptionMsg::AutoTraversal {
        header: header(component::TRAVERSAL),
        enabled: false,
    };
    let spectate = ClientOptionMsg::SpectatePublic {
        header: header(component::SPECTATED_PLAYER),
        public: false,
    };
    let dash = MountClientMsg::DashToggle {
        header: header(MOUNT_FACET),
        toggle: false,
    };
    let walk = MountClientMsg::SlowWalk {
        header: header(MOUNT_FACET),
        slow_walk: false,
    };
    let streamer = PlayerCall::StreamerMode {
        settings: NO_STREAMER,
    };
    let titles = TitleRequest::Available { header: social };
    let crossplay = PlayerCall::Crossplay {
        permissions: CROSSPLAY,
    };
    let filter = ChatCall::SetProfanityFilter { enabled: false };
    let drawn = ClientOptionMsg::CullLimit {
        header: header(component::PLAYER),
        percent: FULL_CULL_LIMIT_PERCENT,
    };
    Ok(vec![
        (settings.type_index(), settings.encode()),
        (traversal.type_index(), traversal.encode()),
        (spectate.type_index(), spectate.encode()),
        (dash.type_index(), dash.encode()),
        (walk.type_index(), walk.encode()),
        (streamer.type_index(), streamer.encode(social)?),
        (titles.type_index(), titles.encode()),
        (crossplay.type_index(), crossplay.encode(social)?),
        (
            filter.type_index(),
            filter.encode(SocialFacet::Chat.header(entity))?,
        ),
        (drawn.type_index(), drawn.encode()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::hex;

    /// The bytes of a facet header.
    const HEADER_LEN: usize = 16;

    #[test]
    fn an_entry_tells_the_options_of_the_retail_client() {
        let told: Vec<(u64, String)> = entry_options(7)
            .expect("encodes")
            .into_iter()
            .map(|(type_index, body)| (type_index, hex(&body[HEADER_LEN..])))
            .collect();
        let retail = [
            (2515, "000097c9"),
            (4272, "00"),
            (4122, "00"),
            (6268, "00"),
            (6271, "00"),
            (4142, "0000"),
            (4143, ""),
            (6444, "01010000000000000000"),
            (4125, "00"),
            (3967, "64"),
        ]
        .map(|(type_index, body)| (type_index, body.to_owned()));
        assert_eq!(told, retail);
    }
}
