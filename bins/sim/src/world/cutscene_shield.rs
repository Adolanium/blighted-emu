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
//! ([`SimWorld::takes_no_damage`]). **Inferred**: it takes no damage (retail recorded no hit on a
//! shielded player) but that of the effects whose row has `IgnoreInvulnerable`, such as
//! `Dungeon_FallToDeath`.

use bevy_ecs::entity::Entity;

use super::{Player, SimWorld};

/// The id of a cutscene start with no cutscene name: the CRC-32 of the empty name.
const NAMELESS_CUTSCENE: u32 = 0;
/// The open world vignette that gives no shield: the CRC-32 of
/// `99d_msq_03_thorpefortwarning_vignette`.
const THORPE_FORT_WARNING_VIGNETTE: u32 = 0xbef1_8083;

impl SimWorld {
    /// The client of player `entity` started cutscene `cutscene`: the player takes no damage
    /// until it ends, and its vitals count the shield (module text; the counts go to its client
    /// and to the players that see it with its other invulnerability sources).
    pub(super) fn start_cutscene_shield(&mut self, entity: Entity, cutscene: u32) {
        let shields = !self.is_tutorial()
            && cutscene != NAMELESS_CUTSCENE
            && cutscene != THORPE_FORT_WARNING_VIGNETTE
            && self.mode_shields_cutscenes();
        if shields && let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.cutscene_shielded = true;
        }
    }

    /// The cutscene of player `entity` ended: its shield ends too (module text).
    pub(super) fn end_cutscene_shield(&mut self, entity: Entity) {
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.cutscene_shielded = false;
        }
    }

    /// Whether player `entity` takes no damage: god mode, or its cutscene's shield but for damage
    /// that `ignores_shields` (`IgnoreInvulnerable`: the kill pits). God mode is our own tool for
    /// a game master, not a retail shield: nothing goes through it.
    pub(super) fn takes_no_damage(&self, entity: Entity, ignores_shields: bool) -> bool {
        self.is_god(entity)
            || !ignores_shields
                && self
                    .world
                    .get::<Player>(entity)
                    .is_some_and(|player| player.cutscene_shielded)
    }

    /// whether player `entity` takes nothing of damage that comes now: [`SimWorld::takes_no_damage`],
    /// or an invulnerable clip of its actions (a dodge), but for damage that `ignores_shields`.
    /// retail 3601: the burns and poisons of effects with `IgnoreInvulnerable` hurt in a dodge, no
    /// other did (a fire naga's 0 of 265 near one; 126 chains of ticks miss only the one in it)
    pub(super) fn is_shielded(&self, entity: Entity, ignores_shields: bool) -> bool {
        self.takes_no_damage(entity, ignores_shields)
            || !ignores_shields
                && self
                    .world
                    .get::<Player>(entity)
                    .is_some_and(|player| player.shields().any())
    }
}

#[cfg(test)]
mod tests {
    use nw_formats::objectstream::lowercase_crc32;
    use nw_messages::{ClientFacetMsg, FacetHeader, Shields, facet::component};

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

    /// The player's invulnerability sources.
    fn shields(world: &mut SimWorld) -> Shields {
        let entity = world.player_by_number(PLAYER).expect("player");
        world.world.get::<Player>(entity).expect("player").shields()
    }

    #[test]
    fn the_thorpe_vignette_is_its_crc() {
        assert_eq!(
            lowercase_crc32("99d_msq_03_thorpefortwarning_vignette"),
            THORPE_FORT_WARNING_VIGNETTE
        );
    }

    /// Retail Lost Legacy 151.169 s to 206.867 s: an open world cutscene shields its player
    /// from its start to its end, and its vitals count it, 1 and 1 then 0 and 0.
    #[test]
    fn an_open_world_cutscene_shields_its_player_until_it_ends() {
        let mut world = world();
        join(&mut world, PLAYER, 0.0);
        start(&mut world, GAWAIN_PRE_FIGHT);
        assert_eq!(shields(&mut world), Shields::one(true));
        assert_eq!(
            world.apply_hit(PLAYER, PLAYER, LETHAL, 0, NOW),
            None,
            "no hit"
        );
        start(&mut world, GAWAIN_PRE_FIGHT);
        assert_eq!(
            shields(&mut world),
            Shields::one(true),
            "one cutscene, one source"
        );
        end(&mut world);
        assert_eq!(shields(&mut world), Shields::NONE);
        assert!(
            world.apply_hit(PLAYER, PLAYER, LETHAL, 0, NOW).is_some(),
            "the hit lands after the cutscene"
        );
    }

    /// a pit's damage goes through the shield of a cutscene, a plain burn's does not, and god
    /// mode stops both
    #[test]
    fn a_pit_goes_through_the_shield_but_not_through_god_mode() {
        use crate::world::admin::GodMode;
        let mut world = world();
        join(&mut world, PLAYER, 0.0);
        start(&mut world, GAWAIN_PRE_FIGHT);
        let entity = world.player_by_number(PLAYER).expect("player");
        assert!(world.takes_no_damage(entity, false));
        assert!(!world.takes_no_damage(entity, true));
        world.world.entity_mut(entity).insert(GodMode);
        assert!(world.takes_no_damage(entity, true));
    }

    /// The tutorial, the Thorpe vignette and a nameless cutscene give no shield (module text).
    #[test]
    fn the_tutorial_the_vignette_and_a_nameless_cutscene_give_no_shield() {
        let mut tutorial = tutorial_world();
        join(&mut tutorial, PLAYER, 0.0);
        start(&mut tutorial, GAWAIN_PRE_FIGHT);
        assert_eq!(shields(&mut tutorial), Shields::NONE, "tutorial");
        for cutscene in [THORPE_FORT_WARNING_VIGNETTE, NAMELESS_CUTSCENE] {
            let mut world = world();
            join(&mut world, PLAYER, 0.0);
            start(&mut world, cutscene);
            assert_eq!(shields(&mut world), Shields::NONE, "{cutscene:08x}");
        }
    }
}
