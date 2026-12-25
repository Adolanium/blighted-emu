// SPDX-License-Identifier: AGPL-3.0-or-later
//! The territory work of a company: its governor pays the upkeep at the desk of the town (2738)
//! from the treasury (Observed: pay-territory-tax 1783335287110 ms, the treasury falls 136 ms later),
//! and an officer declares a war on the owner of a territory in conflict (2920).

use std::time::{SystemTime, UNIX_EPOCH};

use nw_messages::facet::CANCEL_INTERACTION_TYPE_INDEX;
use nw_messages::social::SocialCall;
use nw_messages::social::war_requests::{DECLARE_WAR_TYPE_INDEX, WarCall, WarPush};
use nw_messages::territory_upkeep::PAY_UPKEEP_COST_TYPE_INDEX;

use crate::errand::{BOARD_CLOSE_RECIPE, Scene};
use crate::sends::Fill;
use crate::tour::{
    DESK_TERRITORY, Doing, GOVERNOR_DESK, Notes, desk_access, play, result, use_level_object,
};

/// The upkeep of a claim: `UpkeepCost` 1,000,000 of every level times the `UpkeepModifier` 0.1 of
/// every claim (build 25810808), hundredths of a coin.
const UPKEEP_COST: u64 = 100_000;
/// The cost of a war with [`FIRST_CAMP`]: the first `War Cost` of the client's
/// `playerbaseattributes.pbadb` (Observed: the retail declaration, CAP-0088 1793940323767 ms, and
/// 84 of the 89 retail wars with that camp; the other 5 cost a fifth, for an Unknown reason).
/// The refusal 941 names the server's cost and hour, and the client keeps them for the next try.
const WAR_COST: u64 = 750_000;
/// The siege window start hour of that declaration.
const WAR_HOUR: f32 = 5.0;
/// The first war camp, as in that declaration.
const FIRST_CAMP: u8 = 0;

/// Pays the upkeep of the desk's territory. The desk stays open.
pub(crate) fn upkeep_pay(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let world = scene.world;
    desk_access(world)?;
    let own = world.holdings().company_id();
    if own.is_none() || world.claims().owner(DESK_TERRITORY).map(|of| of.guild_id) != own {
        return Err(format!(
            "the bot's company does not own territory {DESK_TERRITORY}"
        ));
    }
    let payable_ns = world
        .claims()
        .upkeep_payable_ns()
        .ok_or("the desk showed no upkeep time")?;
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    if u128::from(payable_ns) > now_ns {
        return Err("the upkeep is paid already".to_owned());
    }
    let treasury = world.holdings().treasury();
    if treasury < UPKEEP_COST {
        return Err(format!(
            "the upkeep costs {UPKEEP_COST}, and the treasury has {treasury}"
        ));
    }
    let pay = Fill::Upkeep {
        territory: DESK_TERRITORY,
        cost: UPKEEP_COST,
    };
    let pay = vec![(PAY_UPKEEP_COST_TYPE_INDEX, pay)];
    let mut doing = use_level_object(scene, "upkeep_pay", GOVERNOR_DESK, pay)?;
    if let Doing::Play(act) = &mut doing {
        let fills = &mut act.choices.fills;
        let end = fills
            .iter()
            .position(|(message, _)| *message == CANCEL_INTERACTION_TYPE_INDEX)
            .ok_or("the use of the desk has no end")?;
        notes.desk_end = Some(fills.remove(end).1);
    }
    Ok(doing)
}

/// Closes the desk after the payment.
pub(crate) fn desk_leave(_: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let end = notes.desk_end.take().ok_or("the desk is not open")?;
    Ok(play(
        BOARD_CLOSE_RECIPE,
        vec![(CANCEL_INTERACTION_TYPE_INDEX, end)],
    ))
}

fn declare(scene: &Scene<'_>, cost: u64, siege_window: f32) -> Result<Doing, String> {
    let world = scene.world;
    let held = world.holdings();
    let own = held.company_id().ok_or("the bot is in no company")?;
    let (territory, owner) = world
        .claims()
        .in_conflict(world.faction())
        .ok_or("no territory is in conflict for the bot's faction")?;
    if owner.guild_id == own {
        return Err("the bot's own company owns the territory in conflict".to_owned());
    }
    let from_treasury = held.treasury() >= cost;
    if !from_treasury && world.coins() < cost {
        return Err(format!("the war costs {cost}, which nobody can pay"));
    }
    let call = SocialCall::War(WarCall::Declare {
        defender: owner.guild_id,
        cost,
        siege_window,
        territory,
        camp: FIRST_CAMP,
        from_treasury,
    });
    Ok(play(
        "war_declare",
        vec![(DECLARE_WAR_TYPE_INDEX, Fill::Social(call))],
    ))
}

/// Declares a war with the numbers of the retail declaration.
pub(crate) fn war_declare(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    declare(scene, WAR_COST, WAR_HOUR)
}

/// Waits for an answer to the declaration.
pub(crate) fn war_answered(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let came = scene.world.social().war_answer().is_some();
    Ok(result(
        scene,
        notes,
        came,
        "no answer to the war declaration came",
    ))
}

/// Declares it again with the cost and the hour of the refusal, as the client's pop-up does.
pub(crate) fn war_declare_again(scene: &Scene<'_>, _: &mut Notes) -> Result<Doing, String> {
    match scene.world.social().war_answer() {
        Some(WarPush::DeclarationFailed {
            cost, siege_window, ..
        }) => declare(scene, *cost, *siege_window),
        _ => Ok(Doing::Seen),
    }
}

/// Waits until the declaration is in the lottery or won it.
pub(crate) fn war_declared(scene: &Scene<'_>, notes: &mut Notes) -> Result<Doing, String> {
    let taken = matches!(
        scene.world.social().war_answer(),
        Some(WarPush::Pending { .. } | WarPush::Successful { .. })
    );
    Ok(result(
        scene,
        notes,
        taken,
        "the server did not take the war declaration",
    ))
}

#[cfg(test)]
mod tests {
    use nw_messages::items::FullList;
    use nw_messages::list_delta::ReplicatedList;
    use nw_messages::{ClaimOwner, LandClaimManagerState, RAW_ID_LEN};

    use super::*;
    use crate::world::World;

    const TERRITORY: u16 = 2;
    const FACTION: u8 = 3;
    const OWN: [u8; RAW_ID_LEN] = [1; RAW_ID_LEN];
    const DEFENDER: [u8; RAW_ID_LEN] = [2; RAW_ID_LEN];

    fn full<T>(element: T) -> Option<ReplicatedList<T>> {
        Some(ReplicatedList::Full(FullList {
            version: None,
            elements: vec![element],
        }))
    }

    /// The declaration of a bot of [`FACTION`] with `coins` on the claim of `owner`, which is in
    /// conflict for `conflict`.
    fn declared(coins: u64, owner: [u8; RAW_ID_LEN], conflict: u8) -> Result<Doing, String> {
        let claims = LandClaimManagerState {
            claim_keys: full(TERRITORY),
            conflict_faction: full(conflict),
            owners: full(ClaimOwner {
                guild_id: owner,
                ..ClaimOwner::NONE
            }),
            ..LandClaimManagerState::default()
        };
        let scene = Scene {
            world: &World::with_claims(FACTION, OWN, coins, &claims),
            here: [0.0, 0.0],
            now_ms: 0,
            near: &[],
        };
        war_declare(&scene, &mut Notes::default())
    }

    #[test]
    fn a_war_goes_to_the_owner_of_a_territory_in_conflict() {
        let Ok(Doing::Play(played)) = declared(WAR_COST, DEFENDER, FACTION) else {
            panic!("the war is declared");
        };
        let call = SocialCall::War(WarCall::Declare {
            defender: DEFENDER,
            cost: WAR_COST,
            siege_window: WAR_HOUR,
            territory: TERRITORY,
            camp: FIRST_CAMP,
            from_treasury: false,
        });
        assert_eq!(
            played.choices.fill(DECLARE_WAR_TYPE_INDEX),
            Some(&Fill::Social(call))
        );
    }

    #[test]
    fn no_war_without_a_conflict_the_coins_or_a_foe() {
        assert!(declared(WAR_COST, DEFENDER, FACTION - 1).is_err());
        assert!(declared(WAR_COST - 1, DEFENDER, FACTION).is_err());
        assert!(declared(WAR_COST, OWN, FACTION).is_err());
    }
}
