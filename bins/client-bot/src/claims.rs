// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the server tells of the territories: the owner and the conflict of each claim (3086,
//! the land claim manager) and the upkeep time of the town whose desk or board is open (1746).

use nw_messages::list_delta::ReplicatedList;
use nw_messages::territory_governance::TerritoryGovernanceData;
use nw_messages::{ClaimOwner, LandClaimManagerState, RAW_ID_LEN};

/// The faction of a claim that no faction may declare a war on.
const NO_FACTION: u8 = 0;

/// The claims, by claim index.
#[derive(Debug, Default)]
pub struct Claims {
    territories: Vec<u16>,
    owners: Vec<ClaimOwner>,
    /// The faction that may declare a war on each claim.
    conflicts: Vec<u8>,
    upkeep_payable_ns: Option<u64>,
}

impl Claims {
    /// Reads the state of the land claim manager.
    pub fn read(&mut self, state: &LandClaimManagerState) {
        take(state.claim_keys.as_ref(), &mut self.territories, &0);
        take(state.owners.as_ref(), &mut self.owners, &ClaimOwner::NONE);
        let conflicts = state.conflict_faction.as_ref();
        take(conflicts, &mut self.conflicts, &NO_FACTION);
    }

    /// Reads the governance data of a town.
    pub const fn read_governance(&mut self, data: &TerritoryGovernanceData) {
        self.upkeep_payable_ns = Some(data.upkeep_payable_ns);
    }

    /// The owner of `territory`; `None` for one that no company owns.
    pub fn owner(&self, territory: u16) -> Option<&ClaimOwner> {
        let index = self.territories.iter().position(|own| *own == territory)?;
        self.owners
            .get(index)
            .filter(|owner| owner.guild_id != [0; RAW_ID_LEN])
    }

    /// A territory on which `faction` may declare a war, and its owner.
    pub fn in_conflict(&self, faction: u8) -> Option<(u16, &ClaimOwner)> {
        if faction == NO_FACTION {
            return None;
        }
        self.territories
            .iter()
            .zip(&self.conflicts)
            .filter(|(_, own)| **own == faction)
            .find_map(|(territory, _)| Some((*territory, self.owner(*territory)?)))
    }

    /// From when on the upkeep of the town that showed it last can be paid, Unix ns.
    pub const fn upkeep_payable_ns(&self) -> Option<u64> {
        self.upkeep_payable_ns
    }
}

/// Takes `sent` into `list`; `none` fills the claims before a new one.
fn take<T: Clone>(sent: Option<&ReplicatedList<T>>, list: &mut Vec<T>, none: &T) {
    match sent {
        None => {}
        Some(ReplicatedList::Full(full)) => list.clone_from(&full.elements),
        Some(ReplicatedList::Changes(changes)) => {
            for change in changes {
                let Ok(index) = usize::try_from(change.index) else {
                    continue;
                };
                if index >= list.len() {
                    list.resize(index + 1, none.clone());
                }
                list[index] = change.value.clone();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::items::FullList;
    use nw_messages::list_delta::ListChange;

    use super::*;

    const TERRITORY: u16 = 14;
    const OTHER: u16 = 6;
    const FACTION: u8 = 2;

    fn full<T>(elements: Vec<T>) -> Option<ReplicatedList<T>> {
        Some(ReplicatedList::Full(FullList {
            version: None,
            elements,
        }))
    }

    #[test]
    fn a_conflict_names_the_territory_and_its_owner() {
        let owner = ClaimOwner {
            guild_id: [7; RAW_ID_LEN],
            ..ClaimOwner::NONE
        };
        let mut claims = Claims::default();
        claims.read(&LandClaimManagerState {
            claim_keys: full(vec![OTHER, TERRITORY]),
            conflict_faction: full(vec![NO_FACTION, NO_FACTION]),
            owners: full(vec![ClaimOwner::NONE, owner.clone()]),
            ..LandClaimManagerState::default()
        });
        assert_eq!(claims.in_conflict(FACTION), None);
        assert_eq!(claims.in_conflict(NO_FACTION), None);
        assert_eq!(claims.owner(OTHER), None);
        claims.read(&LandClaimManagerState {
            conflict_faction: Some(ReplicatedList::Changes(vec![ListChange {
                index: 1,
                version: 0,
                value: FACTION,
            }])),
            ..LandClaimManagerState::default()
        });
        assert_eq!(claims.in_conflict(FACTION), Some((TERRITORY, &owner)));
    }
}
