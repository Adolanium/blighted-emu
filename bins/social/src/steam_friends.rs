// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Steam friend list of a player's Steam account, from Steam's web API
//! (`ISteamUser/GetFriendList/v1`, `relationship=friend`), for the start beach pick
//! ([`nw_social::SocialWorld::steam_friends_found`]).
//!
//! The service reads it only with a Steam web key (`steam_web_key_env`). A player without Steam
//! has no Steam id and no Steam list; a player whose friend list is private gets an empty list
//! (Steam answers 401). Either way the player still plays: the beach pick then counts its in-game
//! friends only.

use std::collections::BTreeSet;
use std::time::Duration;

use reqwest::StatusCode;
use serde::Deserialize;

/// The friend list method of Steam's public web API.
const GET_FRIEND_LIST_URL: &str = "https://api.steampowered.com/ISteamUser/GetFriendList/v1/";
/// The relationship the list keeps: real friends only.
const FRIEND_RELATIONSHIP: &str = "friend";
/// The longest wait for Steam's answer. Our own choice: the list is read when the player comes
/// online, minutes before it can leave the tutorial.
const STEAM_TIMEOUT: Duration = Duration::from_secs(10);

/// Steam's web API, with the community's key.
#[derive(Debug, Clone)]
pub struct SteamFriendsApi {
    client: reqwest::Client,
    key: String,
}

/// A friend list that Steam did not give.
#[derive(Debug, thiserror::Error)]
pub enum SteamFriendsError {
    /// Steam cannot be reached or answered with an error.
    #[error("steam friend list: {0}")]
    Http(#[from] reqwest::Error),
    /// The key is not a Steam web key: those are letters and digits only.
    #[error("the Steam web key holds a character that is not a letter or a digit")]
    BadKey,
}

/// Steam's answer (Inferred from the public use of the method: `friendslist.friends[].steamid`,
/// the id as decimal text).
#[derive(Debug, Deserialize)]
struct FriendListReply {
    friendslist: FriendList,
}

#[derive(Debug, Deserialize)]
struct FriendList {
    #[serde(default)]
    friends: Vec<Friend>,
}

#[derive(Debug, Deserialize)]
struct Friend {
    steamid: String,
}

impl SteamFriendsApi {
    /// A client with the Steam web key `key`.
    ///
    /// # Errors
    ///
    /// Returns [`SteamFriendsError`] when the key is not letters and digits or the HTTP client
    /// cannot start.
    pub fn new(key: String) -> Result<Self, SteamFriendsError> {
        if !key.chars().all(|letter| letter.is_ascii_alphanumeric()) {
            return Err(SteamFriendsError::BadKey);
        }
        nw_login::install_crypto_provider();
        let client = reqwest::Client::builder().timeout(STEAM_TIMEOUT).build()?;
        Ok(Self { client, key })
    }

    /// The Steam ids of the friends of the Steam account `steam_id`; empty when its friend list
    /// is private.
    ///
    /// # Errors
    ///
    /// Returns [`SteamFriendsError`] when Steam cannot be reached or answers with an error.
    pub async fn friends_of(&self, steam_id: u64) -> Result<BTreeSet<u64>, SteamFriendsError> {
        // The key is letters and digits only ([`Self::new`]) and the id a number: nothing in
        // the address needs escaping.
        let url = format!(
            "{GET_FRIEND_LIST_URL}?key={}&steamid={steam_id}&relationship={FRIEND_RELATIONSHIP}",
            self.key
        );
        let reply = self.client.get(url).send().await?;
        if reply.status() == StatusCode::UNAUTHORIZED {
            return Ok(BTreeSet::new());
        }
        let list: FriendListReply = reply.error_for_status()?.json().await?;
        Ok(steam_ids(&list))
    }
}

/// The Steam ids of `list`; an id that is not a number is left out.
fn steam_ids(list: &FriendListReply) -> BTreeSet<u64> {
    list.friendslist
        .friends
        .iter()
        .filter_map(|friend| friend.steamid.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_is_not_letters_and_digits_is_refused() {
        assert!(matches!(
            SteamFriendsApi::new("key&steamid=1".to_owned()),
            Err(SteamFriendsError::BadKey)
        ));
        assert!(SteamFriendsApi::new("0123456789ABCDEF0123456789ABCDEF".to_owned()).is_ok());
    }

    #[test]
    fn the_friend_ids_are_read_from_steam_s_answer() {
        const FRIEND: u64 = 0x0110_0001_0000_0002;
        const OTHER_FRIEND: u64 = 0x0110_0001_0000_0003;
        let answer = format!(
            r#"{{"friendslist":{{"friends":[
                {{"steamid":"{FRIEND}","relationship":"friend","friend_since":1}},
                {{"steamid":"{OTHER_FRIEND}","relationship":"friend","friend_since":2}},
                {{"steamid":"not a number","relationship":"friend","friend_since":3}}
            ]}}}}"#
        );
        let list: FriendListReply = serde_json::from_str(&answer).expect("answer");
        assert_eq!(steam_ids(&list), BTreeSet::from([FRIEND, OTHER_FRIEND]));
        let empty: FriendListReply =
            serde_json::from_str(r#"{"friendslist":{}}"#).expect("empty answer");
        assert!(steam_ids(&empty).is_empty());
    }
}
