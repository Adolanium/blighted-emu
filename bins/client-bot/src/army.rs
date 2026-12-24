// SPDX-License-Identifier: AGPL-3.0-or-later
//! The army of a war, as its leader or an officer makes it on the army screen: a signed-up
//! player gets a place on the roster (2779) and a right (2782), goes to another group (1676) and
//! changes places with the bot (1871), leaves the roster (2781), and the free places fill up
//! (2777). The own roster state (1880) shows each result.

use nw_messages::war_roster::{
    GROUP_SLOTS, PERMISSION_LEADER, PERMISSION_MEMBER, PERMISSION_OFFICER, ROSTER_GROUPS,
    RosterPlayer,
};
use nw_messages::war_signup::{
    REQUEST_ADD_TO_ROSTER_TYPE_INDEX, REQUEST_KICK_PLAYER_TYPE_INDEX,
    REQUEST_MOVE_PLAYER_TYPE_INDEX, REQUEST_REMOVE_FROM_ROSTER_TYPE_INDEX,
    REQUEST_SET_BACKFILL_TYPE_INDEX, REQUEST_SET_PERMISSIONS_TYPE_INDEX,
    REQUEST_SWAP_PLAYERS_TYPE_INDEX, RosterPlace, WarPlayer,
};

use crate::errand::Scene;
use crate::sends::Fill;
use crate::tour::{Doing, Notes, play, result};

/// The own place on the roster and the own right, which lets the bot change the roster.
fn lead<'a>(scene: &Scene<'a>) -> Result<(RosterPlace, &'a RosterPlayer), String> {
    let world = scene.world;
    let own = world
        .social()
        .own()
        .ok_or("the own character is not known")?;
    let (place, player) = world
        .holdings()
        .roster_place(own)
        .ok_or("the bot is on no war roster")?;
    if matches!(player.permission, PERMISSION_OFFICER | PERMISSION_LEADER) {
        Ok((place, player))
    } else {
        Err("the bot may not change the war roster".to_owned())
    }
}

/// The recruit of the bot and its place.
fn recruit<'a>(
    scene: &Scene<'a>,
    notes: &Notes,
) -> Result<(RosterPlace, &'a RosterPlayer), String> {
    lead(scene)?;
    let recruit = notes.recruit.as_deref().ok_or("the bot added no player")?;
    scene
        .world
        .holdings()
        .roster_place(recruit)
        .ok_or_else(|| "the player the bot added is not on the roster".to_owned())
}

/// A group with a free place that is not `but`.
fn free_group(scene: &Scene<'_>, but: Option<u32>) -> Result<u32, String> {
    let held = scene.world.holdings();
    (0..ROSTER_GROUPS)
        .filter(|group| Some(u32::from(*group)) != but)
        .find(|group| (0..GROUP_SLOTS).any(|slot| held.roster_player(*group, slot).is_none()))
        .map(u32::from)
        .ok_or_else(|| "the roster has no free place".to_owned())
}

fn change(player: &WarPlayer, place: RosterPlace, group: u32, permission: u8) -> Fill {
    Fill::RosterChange {
        player: player.clone(),
        place,
        group,
        permission,
    }
}

/// Adds the first signed-up player that has no place.
pub(crate) fn roster_add(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let (own, _) = lead(scene)?;
    let held = scene.world.holdings();
    let player = held
        .applicants()
        .iter()
        .find(|player| held.roster_place(&player.character).is_none())
        .ok_or("no signed-up player waits for a place")?;
    let group = free_group(scene, None)?;
    notes.recruit = Some(player.character.clone());
    let add = change(player, own, group, PERMISSION_MEMBER);
    Ok(play(
        "war_roster_add",
        vec![(REQUEST_ADD_TO_ROSTER_TYPE_INDEX, add)],
    ))
}

/// Waits until the player the bot added shows on the roster.
pub(crate) fn roster_added(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let recruit = notes.recruit.as_deref().ok_or("the bot added no player")?;
    let on = scene.world.holdings().roster_place(recruit).is_some();
    Ok(result(
        scene,
        notes,
        on,
        "the player the bot added is not on the roster",
    ))
}

fn give_right(scene: &Scene<'_>, notes: &Notes, permission: u8) -> Result<Doing, String> {
    let (place, own) = recruit(scene, notes)?;
    let right = change(&own.player, place, place.group, permission);
    Ok(play(
        "war_permission",
        vec![(REQUEST_SET_PERMISSIONS_TYPE_INDEX, right)],
    ))
}

pub(crate) fn roster_officer(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    give_right(scene, notes, PERMISSION_OFFICER)
}

pub(crate) fn roster_member(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    give_right(scene, notes, PERMISSION_MEMBER)
}

pub(crate) fn roster_move(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let (place, own) = recruit(scene, notes)?;
    let group = free_group(scene, Some(place.group))?;
    let to = change(&own.player, place, group, own.permission);
    Ok(play("war_move", vec![(REQUEST_MOVE_PLAYER_TYPE_INDEX, to)]))
}

/// The bot and its recruit change places.
pub(crate) fn roster_swap(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let (own_place, own) = lead(scene)?;
    let (place, other) = recruit(scene, notes)?;
    let swap = Fill::RosterSwap {
        first: (own.player.clone(), own_place),
        second: (other.player.clone(), place),
    };
    Ok(play(
        "war_swap",
        vec![(REQUEST_SWAP_PLAYERS_TYPE_INDEX, swap)],
    ))
}

pub(crate) fn roster_remove(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let (place, own) = recruit(scene, notes)?;
    let off = change(&own.player, place, place.group, own.permission);
    Ok(play(
        "war_roster_remove",
        vec![(REQUEST_REMOVE_FROM_ROSTER_TYPE_INDEX, off)],
    ))
}

/// The players on standby take the free places.
pub(crate) fn roster_fill(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    lead(scene)?;
    Ok(play("war_roster_fill", Vec::new()))
}

/// Turns on or off that the standby players take a place that gets free in the war.
pub(crate) fn roster_backfill(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    lead(scene)?;
    let on = !scene.world.holdings().backfill().unwrap_or_default();
    Ok(play(
        "war_backfill",
        vec![(REQUEST_SET_BACKFILL_TYPE_INDEX, Fill::Backfill(on))],
    ))
}

/// Kicks the recruit out of the war.
pub(crate) fn roster_kick(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let (place, own) = recruit(scene, notes)?;
    let out = change(&own.player, place, place.group, own.permission);
    Ok(play(
        "war_kick",
        vec![(REQUEST_KICK_PLAYER_TYPE_INDEX, out)],
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use nw_messages::RAW_ID_LEN;

    use super::*;
    use crate::holdings::Holdings;
    use crate::world::World;

    const OWN: &str = "own";
    const OTHER: &str = "other";
    const OWN_AT: (u8, u8) = (0, 0);
    const OTHER_AT: (u8, u8) = (0, 1);

    fn player(character: &str) -> WarPlayer {
        WarPlayer {
            character: character.to_owned(),
            name: character.to_owned(),
            kind: 0,
        }
    }

    fn on_roster(character: &str, permission: u8) -> RosterPlayer {
        RosterPlayer {
            player: player(character),
            company: [0; RAW_ID_LEN],
            gear_score: 0,
            permission,
            flag: 0,
        }
    }

    /// `act` of a bot with the right `permission`, its recruit on the roster or signed up only.
    fn act(
        act: fn(&Scene<'_>, &mut Notes) -> Result<Doing, String>,
        permission: u8,
        recruited: bool,
    ) -> Result<Doing, String> {
        let mut roster = BTreeMap::from([(OWN_AT, on_roster(OWN, permission))]);
        let mut waiting = Vec::new();
        if recruited {
            roster.insert(OTHER_AT, on_roster(OTHER, PERMISSION_MEMBER));
        } else {
            waiting.push(player(OTHER));
        }
        let scene = Scene {
            world: &World::of_character(OWN, Holdings::with_army(roster, waiting)),
            here: [0.0, 0.0],
            now_ms: 0,
            near: &[],
        };
        let mut notes = Notes::default();
        if recruited {
            notes.recruit = Some(OTHER.to_owned());
        }
        act(&scene, &mut notes)
    }

    fn sent(doing: Result<Doing, String>, type_index: u64) -> Option<Fill> {
        match doing {
            Ok(Doing::Play(act)) => act.choices.fill(type_index).cloned(),
            _ => None,
        }
    }

    #[test]
    fn a_leader_adds_the_player_that_waits() {
        let added = act(roster_add, PERMISSION_LEADER, false);
        let Some(Fill::RosterChange { player: who, .. }) =
            sent(added, REQUEST_ADD_TO_ROSTER_TYPE_INDEX)
        else {
            panic!("the player is added");
        };
        assert_eq!(who, player(OTHER));
        assert!(act(roster_add, PERMISSION_MEMBER, false).is_err());
        assert!(act(roster_add, PERMISSION_LEADER, true).is_err());
    }

    #[test]
    fn a_move_goes_to_another_group_and_a_swap_names_both_places() {
        let moved = act(roster_move, PERMISSION_OFFICER, true);
        let Some(Fill::RosterChange { place, group, .. }) =
            sent(moved, REQUEST_MOVE_PLAYER_TYPE_INDEX)
        else {
            panic!("the player moves");
        };
        assert_eq!(place, RosterPlace { group: 0, slot: 1 });
        assert_ne!(group, place.group);
        let swapped = act(roster_swap, PERMISSION_LEADER, true);
        assert_eq!(
            sent(swapped, REQUEST_SWAP_PLAYERS_TYPE_INDEX),
            Some(Fill::RosterSwap {
                first: (player(OWN), RosterPlace { group: 0, slot: 0 }),
                second: (player(OTHER), RosterPlace { group: 0, slot: 1 }),
            })
        );
    }
}
