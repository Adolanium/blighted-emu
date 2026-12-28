// SPDX-License-Identifier: AGPL-3.0-or-later
//! What each start beach holds for a player who leaves the tutorial: its friends and the players
//! there, for the tutorial sim's beach pick ([`nw_sim_core::choose_start_beach`]).
//!
//! Retail counts the player's platform (Steam) friends in each beach sector (client
//! `FUN_1445b2320`, beach note A.3). Here a friend is a player whose Steam id is in the player's
//! Steam friend list ([`SocialWorld::steam_friends_found`], read once each time it comes online
//! when the service has a Steam web key), or an in-game friend of any character of the player's
//! account. The in-game friends are our own addition: they let a player without Steam land near
//! its friends too.

use std::collections::BTreeSet;

use nw_bus::{StartBeachLoads, StartBeachQuery, StartBeachSpot};
use nw_sim_core::BeachLoad;
use uuid::Uuid;

use crate::world::{Person, SocialWorld};

impl SocialWorld {
    /// The friends and the players on each beach of `query`, in its order.
    pub fn start_beach_loads(&self, query: &StartBeachQuery) -> StartBeachLoads {
        let asker = self.people.get(&query.character);
        let account = asker.and_then(|person| person.account);
        let friends = self.account_friends(query.character, account);
        let steam_friends = asker
            .and_then(|person| person.steam_id)
            .and_then(|steam_id| self.steam_friends.get(&steam_id));
        let is_friend = |character: &Uuid, person: &Person| {
            friends.contains(character)
                || person
                    .steam_id
                    .zip(steam_friends)
                    .is_some_and(|(steam_id, list)| list.contains(&steam_id))
        };
        let others: Vec<(&Uuid, &Person)> = self
            .people
            .iter()
            .filter(|(character, person)| {
                **character != query.character && (account.is_none() || person.account != account)
            })
            .collect();
        let loads = query
            .beaches
            .iter()
            .map(|spot| {
                others
                    .iter()
                    .filter(|(_, person)| on_beach(person, spot))
                    .fold(BeachLoad::default(), |load, (character, person)| {
                        BeachLoad {
                            friends: load.friends + u32::from(is_friend(character, person)),
                            players: load.players + 1,
                        }
                    })
            })
            .collect();
        StartBeachLoads { loads }
    }

    /// The Steam friend list of the Steam account `steam_id`, as Steam gave it
    /// ([`crate::Effect::FindSteamFriends`]).
    pub fn steam_friends_found(&mut self, steam_id: u64, friends: BTreeSet<u64>) {
        self.steam_friends.insert(steam_id, friends);
    }

    /// The in-game friends of `character` and of every other character of `account`.
    fn account_friends(&self, character: Uuid, account: Option<Uuid>) -> BTreeSet<Uuid> {
        self.people
            .iter()
            .filter(|(other, person)| {
                **other == character || (account.is_some() && person.account == account)
            })
            .flat_map(|(_, person)| person.friends.iter().copied())
            .collect()
    }
}

/// Whether `person` is online in the open world on the beach `spot`: on its layer and inside its
/// area.
fn on_beach(person: &Person, spot: &StartBeachSpot) -> bool {
    let Ok(area) = u16::try_from(spot.area) else {
        return false;
    };
    person.online.as_ref().is_some_and(|online| {
        !online.instanced && online.layer == spot.layer && online.territories.contains(&area)
    })
}

#[cfg(test)]
mod tests {
    use nw_bus::{LayerId, SocialInput, SocialPlayer};
    use nw_db::{SocialCharacter, SocialRecords};

    use super::*;
    use crate::world::tests::{NOW_MS, character, characters, layer, player, sim, world_of};

    /// The Monarch's Bluffs beach area.
    const MONARCHS_BLUFFS: u32 = 0x2331;
    /// The Windsward beach area.
    const WINDSWARD: u32 = 0x2333;
    /// Made-up Steam ids of the asking player and of a Steam friend.
    const ASKER_STEAM: u64 = 0x0110_0001_0000_0001;
    const FRIEND_STEAM: u64 = 0x0110_0001_0000_0002;
    /// The asking player's other character, on the same account as character 1.
    const OTHER_CHARACTER: u128 = 4;
    /// A player that is no friend.
    const STRANGER: u128 = 5;

    fn on_area(number: u128, name: &str, area: u32, steam_id: Option<u64>) -> SocialInput {
        SocialInput::Joined(SocialPlayer {
            territories: vec![u16::try_from(area).expect("area"), 1],
            steam_id,
            ..player(number, name, "sim-a")
        })
    }

    #[test]
    fn friends_of_the_account_and_steam_friends_are_counted_on_each_beach() {
        let mut records = characters();
        let account = records[0].account;
        records.push(SocialCharacter {
            id: character(OTHER_CHARACTER),
            account,
            name: "Dee".to_owned(),
            appearance: serde_json::json!({}),
        });
        let mut world = world_of(SocialRecords {
            characters: records,
            ..SocialRecords::default()
        });
        world
            .people
            .get_mut(&character(OTHER_CHARACTER))
            .expect("the other character")
            .friends
            .insert(character(2));
        let tutorial = SocialPlayer {
            instanced: true,
            steam_id: Some(ASKER_STEAM),
            ..player(1, "Ann", "tut-1")
        };
        world.input(&sim("tut-1"), SocialInput::Joined(tutorial), NOW_MS);
        world.steam_friends_found(ASKER_STEAM, BTreeSet::from([FRIEND_STEAM]));
        for input in [
            on_area(2, "Bob", WINDSWARD, None),
            on_area(3, "Cid", MONARCHS_BLUFFS, Some(FRIEND_STEAM)),
            on_area(STRANGER, "Eve", MONARCHS_BLUFFS, None),
        ] {
            world.input(&sim("sim-a"), input, NOW_MS);
        }
        let spot = |area, layer| StartBeachSpot { area, layer };
        let query = StartBeachQuery {
            character: character(1),
            beaches: vec![
                spot(MONARCHS_BLUFFS, LayerId::FIRST),
                spot(WINDSWARD, LayerId::FIRST),
                spot(WINDSWARD, layer(2)),
            ],
        };
        assert_eq!(
            world.start_beach_loads(&query).loads,
            [
                BeachLoad {
                    friends: 1,
                    players: 2
                },
                BeachLoad {
                    friends: 1,
                    players: 1
                },
                BeachLoad::default(),
            ],
            "the Steam friend and the stranger, the other character's friend, another layer"
        );
    }

    #[test]
    fn a_player_with_steam_asks_for_its_steam_friends_when_it_comes_online() {
        let mut world = world_of(SocialRecords {
            characters: characters(),
            ..SocialRecords::default()
        });
        let effects = world.input(
            &sim("sim-a"),
            on_area(1, "Ann", WINDSWARD, Some(ASKER_STEAM)),
            NOW_MS,
        );
        assert!(effects.contains(&crate::Effect::FindSteamFriends {
            steam_id: ASKER_STEAM
        }));
        let again = world.input(
            &sim("sim-a"),
            on_area(1, "Ann", WINDSWARD, Some(ASKER_STEAM)),
            NOW_MS,
        );
        assert!(
            !again.contains(&crate::Effect::FindSteamFriends {
                steam_id: ASKER_STEAM
            }),
            "only when it comes online"
        );
        let without = world.input(&sim("sim-a"), on_area(2, "Bob", WINDSWARD, None), NOW_MS);
        assert!(
            !without
                .iter()
                .any(|effect| matches!(effect, crate::Effect::FindSteamFriends { .. })),
            "no Steam, no list"
        );
    }
}
