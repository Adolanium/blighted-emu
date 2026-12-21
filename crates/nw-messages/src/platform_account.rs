// SPDX-License-Identifier: AGPL-3.0-or-later
//! A player's platform account as retail sends it to other players (2026-12-20 study of 1,267
//! retail ledgers): the 3935 card's `platformAccountId` and `platformType`, and a platform
//! `u32` with the id as decimal text in chat lines (293, 4118), player data (4140), the mute
//! notice (1866), group finder members (1091), company invites (3147) and generic invite
//! participants (3408). The platform value is the same in all of them: 1 for Steam (40,027
//! cards), 13 and 14 for the console platforms. A player with no platform account sends
//! `u32::MAX` (the player data's -1) and no id text.

/// The platform type of a Steam player; its id is its Steam 64-bit id.
pub const STEAM_PLATFORM_TYPE: u8 = 1;
/// The platform `u32` of a player without a platform account (`-1` as the player data's
/// signed platform).
pub const NO_PLATFORM_TYPE: u32 = u32::MAX;

/// The platform `u32` and the id text of a player with the Steam id `steam_id`, or of a
/// player with none.
pub fn platform_account(steam_id: Option<u64>) -> (u32, String) {
    steam_id.map_or((NO_PLATFORM_TYPE, String::new()), |steam_id| {
        (u32::from(STEAM_PLATFORM_TYPE), steam_id.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up Steam id (universe 0, which no real account has).
    const MADE_UP_STEAM_ID: u64 = 0x0010_0001_0000_0001;

    #[test]
    fn a_steam_player_sends_platform_1_and_the_decimal_id() {
        assert_eq!(
            platform_account(Some(MADE_UP_STEAM_ID)),
            (1, "4503603922337793".to_owned())
        );
    }

    #[test]
    fn a_player_without_a_steam_id_sends_no_platform() {
        assert_eq!(platform_account(None), (u32::MAX, String::new()));
    }
}
