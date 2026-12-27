// SPDX-License-Identifier: AGPL-3.0-or-later
//! The things of spells that walk: the swarms, the sun disk, the sands, the seraph's torrent and
//! the rolling balls ([`SliceWalk`]). The area of the spell goes with its thing.
//!
//! A thing with a tree walks by it, as a mob does; one without runs straight ahead by its own
//! action. Observed (retail): the swarm of a ghost walks to its player at 2.33 m/s and stops 0.7 to
//! 1.3 m away (`CAP-0047`, unix ms 1793926430576); the sun disk of Horus wanders at 2.5 m/s and
//! goes to no player (`Ennead-c910e40c5591780f`, 1793391818319); the ball of an ogre rolls straight
//! ahead, 1.5 m/s in its first quarter of a second and 11 to 13 m/s after the first second
//! (`Tempest-f1c82522f0d1fb7d`, 1793387511687).

use nw_content::spell_slices::{SliceRun, SpellSlice};
use nw_messages::{
    AlcState, BundleMember, FRAG_TAGS_LEN, InputPosition, MemberState, MessageError,
};
use nw_sim_core::{Ground, Position, Seen};

use super::SimWorld;
use super::members::carded_alc;
use super::mob_timeline::{MobPose, MobTrack, TreePose};
use super::spell_areas::MS_PER_S;
use crate::mob_ai::{TreeMind, ahead, floor_move, placed};

/// a thing of a spell that walks
#[derive(Debug)]
pub(super) struct SpellWalker {
    /// its slot key
    number: u64,
    /// the component of its movement state, and that state at rest
    component: u64,
    rest: AlcState,
    pace: Pace,
    at: Position,
    yaw: f32,
    track: MobTrack,
    stepped_ms: u64,
}

/// how a thing walks
#[derive(Debug)]
enum Pace {
    Tree(Box<TreeMind>),
    /// straight ahead, at `mps` now
    Run {
        run: SliceRun,
        mps: f32,
    },
}

impl SpellWalker {
    /// it runs straight ahead over the floors for the time since its last step; what stands in its
    /// way stops it
    fn run_ahead(&mut self, ground: &dyn Ground, now_ms: u64) {
        let Pace::Run { run, mps } = &mut self.pace else {
            return;
        };
        // a tick or a few
        #[allow(clippy::cast_precision_loss)]
        let dt_s = now_ms.saturating_sub(self.stepped_ms) as f32 / MS_PER_S;
        let from_mps = *mps;
        *mps = run.accel_mps2.mul_add(dt_s, from_mps).min(run.speed_mps);
        let to = ahead(self.at, self.yaw, f32::midpoint(from_mps, *mps) * dt_s);
        match floor_move(ground, self.at, to, None, None) {
            Some(step) if step.straight => self.at = step.end,
            _ => *mps = 0.0,
        }
    }

    fn pose(&self) -> MobPose {
        let fighting = matches!(&self.pace, Pace::Tree(mind) if mind.target().is_some());
        MobPose {
            position: self.at,
            fighting,
            dead: false,
            target: None,
            phase_two: false,
            // its actions name no fragment
            tree: Some(TreePose {
                entry: None,
                tags: [0; FRAG_TAGS_LEN],
                facing: Some(self.yaw),
                stood_up: false,
                turn_rad: None,
                ends_reaction: false,
            }),
        }
    }

    /// its state for a new viewer, and the one of this tick for the others
    fn states(
        &mut self,
        server_ms: u64,
    ) -> Result<(Option<BundleMember>, Option<BundleMember>), MessageError> {
        let frame = self.track.advance(server_ms, &self.pose(), None);
        let member = |alc| BundleMember {
            component: self.component,
            state: MemberState::Alc(alc),
        };
        let card = carded_alc(&self.rest, self.at, &frame)?.map(member);
        let step = frame.step.as_ref().map(AlcState::mob_step).transpose()?;
        Ok((card, step.map(member)))
    }
}

/// the movement state of the thing of `slice` as it opens at `at`, looking along `yaw`
pub(super) fn born_walk(slice: &SpellSlice, at: Position, yaw: f32) -> Option<BundleMember> {
    let at = InputPosition::from_metres(at.x, at.y, at.z)?;
    Some(BundleMember {
        component: slice.walk?.component,
        state: MemberState::Alc(AlcState::mob_at_rest(None).mob_spawn_card(at, Some(yaw))?),
    })
}

impl SimWorld {
    /// the thing `number` of `slice` starts to walk at `at`, looking along `yaw`; one with no tree
    /// and no run stands
    pub(super) fn add_spell_walker(
        &mut self,
        number: u64,
        slice: &SpellSlice,
        (at, yaw): (Position, f32),
        now_ms: u64,
    ) {
        let Some(walk) = slice.walk else {
            return;
        };
        let ai = self.mobs.ai();
        let mind = ai
            .archetype_of(&slice.asset)
            .and_then(|archetype| TreeMind::new(ai, archetype, at, yaw, number, None));
        let pace = match (mind, walk.run) {
            (Some(mind), _) => Pace::Tree(Box::new(mind)),
            (None, Some(run)) => Pace::Run { run, mps: 0.0 },
            (None, None) => return,
        };
        self.spell_walkers.push(SpellWalker {
            number,
            component: walk.component,
            rest: AlcState::mob_at_rest(None),
            pace,
            at: placed(&*self.mob_ground, at),
            yaw,
            track: MobTrack::default(),
            stepped_ms: now_ms,
        });
    }

    /// each walking thing goes its way until `now_ms`, and its viewers hear of it
    pub(super) fn step_spell_walkers(&mut self, now_ms: u64) {
        if self.spell_walkers.is_empty() {
            return;
        }
        let seen = self.players_seen();
        let mut walkers = std::mem::take(&mut self.spell_walkers);
        for walker in &mut walkers {
            self.step_spell_walker(walker, &seen, now_ms);
            match walker.states(self.server_ms) {
                Ok((Some(card), step)) => {
                    self.stations
                        .move_camp(walker.number, walker.at, card, step);
                    self.move_spell_thing(walker.number, walker.at);
                }
                Ok((None, _)) => {}
                Err(error) => {
                    tracing::warn!(thing = walker.number, %error, "a spell thing's place not sent");
                }
            }
        }
        self.spell_walkers = walkers;
    }

    fn step_spell_walker(&self, walker: &mut SpellWalker, seen: &[Seen], now_ms: u64) {
        let ground = &*self.mob_ground;
        if let Pace::Tree(mind) = &mut walker.pace {
            if mind.due(now_ms) {
                let place = (walker.number, &mut walker.at);
                self.mobs.step_apart(mind, place, (ground, seen), now_ms);
            }
            walker.yaw = mind.yaw();
        } else {
            walker.run_ahead(ground, now_ms);
        }
        walker.stepped_ms = now_ms;
    }

    /// where the walking thing `number` is and looks
    pub(super) fn spell_walker_at(&self, number: u64) -> Option<(Position, f32)> {
        let walker = |walker: &&SpellWalker| walker.number == number;
        let walker = self.spell_walkers.iter().find(walker)?;
        Some((walker.at, walker.yaw))
    }

    /// the thing `number` is gone
    pub(super) fn drop_spell_walker(&mut self, number: u64) {
        self.spell_walkers.retain(|walker| walker.number != number);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_content::combat::SpellPlace;
    use nw_content::spell_slices::SpellSlices;
    use nw_formats::objectstream::lowercase_crc32;

    use super::super::Body;
    use super::super::slots::Slot;
    use super::super::spell_areas::tests::{MOB_AT, bomb, mob_spell, world_of};
    use super::super::tests::{NOW, join, test_spawn};
    use super::*;
    use crate::combat::test_support::test_source;
    use crate::mob_ai::test_support::TEST_ASSET;
    use crate::mobs::mob_entity;

    const PLAYER: u64 = 7;
    const PLAYER_M: f32 = 12.0;
    const THING: &str = "Dryad_Bomb";
    /// no creature of the test data
    const BALL_ASSET: [u8; 16] = [0x05; 16];
    const COMPONENT: u64 = 5;
    const TICK_MS: u64 = 25;
    /// how long the spell lasts
    const LIFE_MS: u64 = 25_000;
    const QUARTER_MS: u64 = 250;

    /// a world with a thing of a spell on its mob, of the slice `asset` with the run `run`, and a
    /// player [`PLAYER_M`] away
    fn walker_world(asset: [u8; 16], run: Option<SliceRun>) -> (SimWorld, u64) {
        let slices = serde_json::json!({ "spells": [{
            "spell": lowercase_crc32(THING),
            "asset": hex::encode(asset),
            "spell_component": 4,
            "ownership_component": null,
            "position_component": null,
            "members": [],
            "walk": { "component": COMPONENT, "run": run },
            "unfilled": [],
        }]});
        let mut world = world_of(test_source(), test_spawn(MOB_AT.x));
        Arc::make_mut(&mut world.content).spell_slices =
            SpellSlices::parse(&slices.to_string()).expect("slices");
        join(&mut world, PLAYER, MOB_AT.x + PLAYER_M);
        let spell = mob_spell(bomb("Enemy"), false, SpellPlace::default());
        world.cast_mob_spell(mob_entity(0), &spell, None, (MOB_AT, NOW));
        world.tick_spell_areas(NOW);
        let number = world.spell_entities[0].0;
        (world, number)
    }

    /// Retail (the ball of an ogre, `Tempest-f1c82522f0d1fb7d`, unix ms 1793387511687): the speed of
    /// each quarter of a second.
    #[test]
    fn a_ball_rolls_straight_ahead_as_fast_as_in_retail() {
        const RETAIL_MPS: [f32; 6] = [1.5, 5.0, 7.5, 11.5, 12.0, 12.0];
        const CLOSE_MPS: f32 = 1.1;
        let run = SliceRun {
            speed_mps: 12.0,
            accel_mps2: 12.0,
        };
        let (mut world, ball) = walker_world(BALL_ASSET, Some(run));
        let (start, yaw) = world.spell_walker_at(ball).expect("a walker");
        let mut from = start;
        let mut now_ms = NOW;
        for (quarter, retail_mps) in RETAIL_MPS.into_iter().enumerate() {
            for _ in 0..QUARTER_MS / TICK_MS {
                now_ms += TICK_MS;
                world.tick_spell_areas(now_ms);
            }
            let (at, _) = world.spell_walker_at(ball).expect("a walker");
            let mps = from.horizontal_distance(at) * MS_PER_S / QUARTER_MS as f32;
            assert!(
                (mps - retail_mps).abs() < CLOSE_MPS,
                "quarter {quarter}: {mps} m/s, retail {retail_mps}"
            );
            from = at;
        }
        let straight = ahead(start, yaw, start.horizontal_distance(from));
        assert!(straight.horizontal_distance(from) < 0.01, "{from:?}");
        assert_eq!(
            world.area_centre_of(ball),
            Some(from),
            "its area rolls, too"
        );
    }

    #[test]
    fn a_thing_with_a_tree_goes_to_its_player_and_the_viewers_see_it() {
        const WALK_MS: u64 = 5_000;
        const NEAR_M: f32 = 4.0;
        let (mut world, swarm) = walker_world(TEST_ASSET, None);
        let player = world.player_by_number(PLAYER).expect("player");
        let body = world.world.get::<Body>(player).expect("a body");
        let player_at = body.motion.position();
        let (start, _) = world.spell_walker_at(swarm).expect("a walker");
        assert!(start.horizontal_distance(player_at) > NEAR_M);
        let sent = |world: &SimWorld, new: bool| {
            let slot = Slot { interest: 1, new };
            let members = world.stations.group(swarm, slot)?.members;
            let of_walk = |member: &BundleMember| member.component == COMPONENT;
            Some(members.into_iter().filter(of_walk).collect::<Vec<_>>())
        };
        let born = sent(&world, true);
        let mut steps = 0;
        for now_ms in (NOW + TICK_MS..=NOW + WALK_MS).step_by(TICK_MS as usize) {
            world.server_ms += TICK_MS;
            world.tick_spell_areas(now_ms);
            steps += usize::from(sent(&world, false).is_some_and(|members| members.len() == 1));
        }
        assert!(steps > 0, "its viewers hear of its way");
        let (at, _) = world.spell_walker_at(swarm).expect("a walker");
        assert!(at.horizontal_distance(player_at) < NEAR_M, "{at:?}");
        assert_eq!(world.area_centre_of(swarm), Some(at), "its area walks, too");
        let card = sent(&world, true).expect("its card");
        assert_eq!(card.len(), 1);
        assert_ne!(Some(card), born, "a new viewer sees it where it is now");
        world.tick_spell_areas(NOW + LIFE_MS);
        assert!(world.spell_walkers.is_empty(), "it goes with its spell");
    }

    /// Observed: the target of a tether hangs on its owner and has neither a tree nor a run.
    #[test]
    fn a_thing_with_no_way_stands_and_shows() {
        let (world, thing) = walker_world(BALL_ASSET, None);
        assert!(world.spell_walkers.is_empty());
        let members = world.stations.members(thing).expect("its card");
        let alc = |member: &&BundleMember| member.component == COMPONENT;
        assert!(matches!(
            members.iter().find(alc).expect("its movement state").state,
            MemberState::Alc(_)
        ));
    }
}
