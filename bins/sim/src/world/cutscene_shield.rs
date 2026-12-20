// SPDX-License-Identifier: AGPL-3.0-or-later
//! The cutscene shield: a player in a cutscene takes no damage.
//!
//! Retail (Observed, scratch `local-data/scratch-work/bug-1579834367860023417/cutinv-clean.txt`:
//! 225 cutscene starts of the own player in 113 ledgers): the client's cutscene start (6706)
//! gives its player `invulnerability` and `displayImmuneWhenInvulnerable` 1 in its vitals 34 to
//! 90 ms later, and the cutscene's end (6705) gives both 0 30 to 85 ms later, with no other
//! vitals child (Lost Legacy 151.169 s start, 151.218 s 1; 206.867 s end, 206.901 s 0). 163
//! starts have it (125 in the open world; the catacombs, the expedition `DungeonEbonscale00`
//! and 8 trials), 5 more start while an earlier shield is on. These 55 do not:
//!
//! - the tutorial (21 starts of its 4 cutscenes);
//! - the four trials of [`super::trial_scripts`]'s no-shield list (23 starts);
//! - the open world vignette `99d_msq_03_thorpefortwarning_vignette` (3 starts; the other
//!   vignette of the game plays in `QuestIsabella`, which has none either);
//! - a start with no cutscene name, id 0 (8 starts).
//!
//! The client names the participant flag `PlayerCutsceneInvincibility` (bit 33,
//! `FUN_1432d1d20`), but retail sends it in the catacombs only, so it is not what decides it.
//! A shielded player takes no hit, no damage over time and no fall, as in god mode
//! ([`SimWorld::takes_no_damage`]). **Inferred**: it takes no damage at all (retail recorded no
//! hit on a shielded player).

use bevy_ecs::component::Component;
use bevy_ecs::entity::Entity;
use nw_messages::{BundleMember, MemberState, PLAYER_VITALS_COMPONENT, VitalsState};

use super::{Player, SimWorld};

/// The id of a cutscene start with no cutscene name: the CRC-32 of the empty name.
const NAMELESS_CUTSCENE: u32 = 0;
/// The open world vignette that gives no shield: the CRC-32 of
/// `99d_msq_03_thorpefortwarning_vignette`.
const THORPE_FORT_WARNING_VIGNETTE: u32 = 0xbef1_8083;

/// A player whose cutscene shields it (module text).
#[derive(Component, Debug, Clone, Copy)]
pub(super) struct CutsceneShield;

impl SimWorld {
    /// The client of player `entity` started cutscene `cutscene`: the player takes no damage
    /// until it ends, and its client sees it (module text).
    pub(super) fn start_cutscene_shield(&mut self, entity: Entity, cutscene: u32) {
        let shields = !self.is_tutorial()
            && cutscene != NAMELESS_CUTSCENE
            && cutscene != THORPE_FORT_WARNING_VIGNETTE
            && self.mode_shields_cutscenes();
        if shields && self.world.get::<CutsceneShield>(entity).is_none() {
            self.world.entity_mut(entity).insert(CutsceneShield);
            show_shield(self, entity, true);
        }
    }

    /// The cutscene of player `entity` ended: its shield ends too (module text).
    pub(super) fn end_cutscene_shield(&mut self, entity: Entity) {
        if self
            .world
            .entity_mut(entity)
            .take::<CutsceneShield>()
            .is_some()
        {
            show_shield(self, entity, false);
        }
    }

    /// Whether player `entity` takes no damage: god mode or its cutscene's shield.
    pub(super) fn takes_no_damage(&self, entity: Entity) -> bool {
        self.is_god(entity) || self.world.get::<CutsceneShield>(entity).is_some()
    }
}

/// Puts the vitals `invulnerability` of player `entity` into its next own state.
fn show_shield(sim: &mut SimWorld, entity: Entity, shielded: bool) {
    if let Some(mut player) = sim.world.get_mut::<Player>(entity) {
        player.extra_members.push(BundleMember {
            component: PLAYER_VITALS_COMPONENT,
            state: MemberState::Vitals(VitalsState::player_invulnerability(shielded)),
        });
    }
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::lowercase_crc32;
    use nw_messages::{ClientFacetMsg, FacetHeader, MemberState, facet::component};

    use super::*;
    use crate::world::tests::{connection, join, tutorial_world, world};

    const PLAYER: u64 = 1;
    /// `12A_MSQ_24_GawainLochnirPreFight_IGC`.
    const GAWAIN_PRE_FIGHT: u32 = 0x28bc_7cb3;
    /// A hit that would kill.
    const LETHAL: u32 = 1_000_000;
    const NOW: u64 = 1_000;

    fn cutscene_header() -> FacetHeader {
        FacetHeader::of(component::PLAYER_CUTSCENE, 1)
    }

    fn start(world: &mut SimWorld, cutscene: u32) {
        let started = ClientFacetMsg::CutsceneStarted {
            header: cutscene_header(),
            cutscene,
        };
        world
            .facet_message(&connection(PLAYER), started, NOW)
            .expect("start");
    }

    fn end(world: &mut SimWorld) {
        let ended = ClientFacetMsg::CutsceneEnded {
            header: cutscene_header(),
        };
        world
            .facet_message(&connection(PLAYER), ended, NOW)
            .expect("end");
    }

    /// The `invulnerability` children of the vitals members the player's next own state holds.
    fn shown(world: &mut SimWorld) -> Vec<u8> {
        let entity = world.player_by_number(PLAYER).expect("player");
        let mut player = world.world.get_mut::<Player>(entity).expect("player");
        player
            .extra_members
            .drain(..)
            .filter_map(|member| match member.state {
                MemberState::Vitals(vitals) => vitals.slot_0.and_then(|slot| slot.invulnerability),
                _ => None,
            })
            .collect()
    }

    fn shielded(world: &mut SimWorld) -> bool {
        let entity = world.player_by_number(PLAYER).expect("player");
        world.world.get::<CutsceneShield>(entity).is_some()
    }

    #[test]
    fn the_thorpe_vignette_is_its_crc() {
        assert_eq!(
            lowercase_crc32("99d_msq_03_thorpefortwarning_vignette"),
            THORPE_FORT_WARNING_VIGNETTE
        );
    }

    /// Retail Lost Legacy 151.169 s to 206.867 s: an open world cutscene shields its player
    /// from its start to its end, and the client sees 1 then 0.
    #[test]
    fn an_open_world_cutscene_shields_its_player_until_it_ends() {
        let mut world = world();
        join(&mut world, PLAYER, 0.0);
        start(&mut world, GAWAIN_PRE_FIGHT);
        assert!(shielded(&mut world));
        assert_eq!(shown(&mut world), [1]);
        assert_eq!(
            world.apply_hit(PLAYER, PLAYER, LETHAL, 0, NOW),
            None,
            "no hit"
        );
        start(&mut world, GAWAIN_PRE_FIGHT);
        assert!(shown(&mut world).is_empty(), "a second start sends nothing");
        end(&mut world);
        assert!(!shielded(&mut world));
        assert_eq!(shown(&mut world), [0]);
        end(&mut world);
        assert!(shown(&mut world).is_empty(), "a second end sends nothing");
        assert!(
            world.apply_hit(PLAYER, PLAYER, LETHAL, 0, NOW).is_some(),
            "the hit lands after the cutscene"
        );
    }

    /// The tutorial, the Thorpe vignette and a nameless cutscene give no shield (module text).
    #[test]
    fn the_tutorial_the_vignette_and_a_nameless_cutscene_give_no_shield() {
        let mut tutorial = tutorial_world();
        join(&mut tutorial, PLAYER, 0.0);
        start(&mut tutorial, GAWAIN_PRE_FIGHT);
        assert!(!shielded(&mut tutorial), "tutorial");
        for cutscene in [THORPE_FORT_WARNING_VIGNETTE, NAMELESS_CUTSCENE] {
            let mut world = world();
            join(&mut world, PLAYER, 0.0);
            start(&mut world, cutscene);
            assert!(!shielded(&mut world), "{cutscene:08x}");
            assert!(shown(&mut world).is_empty(), "{cutscene:08x}");
        }
    }
}
