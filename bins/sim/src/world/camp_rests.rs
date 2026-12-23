//! Rests at a camp (interaction kind 48, `ModifyStatusEffect`, whose one option is `RestAtCamp`).
//!
//! The slices with the option hold a status effect interact beside it ([`REST_SLICES`]): its
//! effect comes [`REST_DELAY_MS`] after the start (`m_initialDelaySeconds` 2) and goes with the
//! interaction (`m_removeOnExit`, and the option's `Remove Added Effects On Interaction End`).
//! No player camp slice has the option. Observed: `everfall_war` 80.766 s and 209.711 s, a player
//! of the war rests at a `siege_restcamp` tent.
//!
//! The server holds the player to the interact's range the whole time (`m_interactRangeSq` 25):
//! one that leaves it, or dies, rests no longer.

use bevy_ecs::entity::Entity;
use nw_content::war_forts::StructureRole;
use nw_messages::client_input::InteractionRequest;
use nw_sim_core::Position;

use super::abilities::ahead_of;
use super::travel::INTERACTION_REFUSED;
use super::{Body, INTERACTION_ACCEPTED, Player, SimWorld, Vitals};

/// The time from the start of a rest to its effect, ms.
const REST_DELAY_MS: u64 = 2_000;
/// The range of the interact, metres, and what the server allows on top for a client that is
/// some steps ahead of it (Inferred).
const REST_RANGE_M: f32 = 5.0;
const RANGE_SLACK_M: f32 = 1.0;
/// The potency of the effect.
const REST_POTENCY: f64 = 1.0;

/// A slice with the option.
struct RestSlice {
    /// Its file name.
    name: &'static str,
    /// The `StatusID` its status effect interact adds.
    effect: &'static str,
    /// How far ahead of the slice's place its interact stands, metres.
    ahead_m: f32,
}

/// The slices with the option in the whole asset catalog of build 25810808.
const REST_SLICES: [RestSlice; 3] = [
    RestSlice {
        name: "siege_restcamp",
        effect: "SiegeRest",
        ahead_m: 4.449,
    },
    RestSlice {
        name: "int_hunterscampt1",
        effect: "CampRegenL0",
        ahead_m: 0.0,
    },
    RestSlice {
        name: "int_hunterscampt1_small",
        effect: "CampRegenL0",
        ahead_m: 0.0,
    },
];

/// A place to rest at: the effect it gives and where its interact stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct RestPlace {
    effect: &'static str,
    place: Position,
}

impl RestPlace {
    /// The place to rest at of the slice at pak path `slice` that stands at `place` with facing
    /// `yaw`; `None` for a slice without the option.
    pub(super) fn of_slice(slice: &str, place: Position, yaw: f32) -> Option<Self> {
        let file = slice.rsplit('/').next()?;
        let name = file.strip_suffix(".dynamicslice").unwrap_or(file);
        REST_SLICES
            .iter()
            .find(|rest| rest.name.eq_ignore_ascii_case(name))
            .map(|rest| Self {
                effect: rest.effect,
                place: ahead_of(place, yaw, rest.ahead_m),
            })
    }

    fn reaches(&self, body: &Body) -> bool {
        body.motion.position().horizontal_distance(self.place) <= REST_RANGE_M + RANGE_SLACK_M
    }
}

/// The rest of a player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Rest {
    interaction: u64,
    at: RestPlace,
    /// Sim ms of its effect.
    effect_ms: u64,
}

impl SimWorld {
    /// The place to rest at that `target` names: a camp of the level, or a standing tent of the
    /// side of player `entity` in this sim's war.
    fn rest_place(&self, entity: Entity, target: &[u8; 16]) -> Option<RestPlace> {
        if let Some(place) = self.stations.rest_place(target) {
            return Some(place);
        }
        let side = self.war_side(entity)?;
        let run = self.war_fight()?.structures.iter().find(|run| {
            run.body.structure.gde_ref == *target
                && run.body.structure.side == side
                && !run.body.broken
        })?;
        let kind = self
            .content
            .war_forts
            .structure_kind(&run.body.structure.asset)
            .filter(|kind| kind.role == StructureRole::RestTent)?;
        RestPlace::of_slice(&kind.slice, run.body.place(), run.body.structure.yaw)
    }

    /// Player `entity` (`number`) asks to rest with `request` (module doc).
    pub(super) fn start_rest(
        &mut self,
        entity: Entity,
        number: u64,
        request: InteractionRequest,
        name: &[u8],
        now_ms: u64,
    ) {
        let at = self.rest_place(entity, &request.target).filter(|at| {
            self.world
                .get::<Body>(entity)
                .is_some_and(|body| at.reaches(body))
        });
        let status = if at.is_some() {
            INTERACTION_ACCEPTED
        } else {
            INTERACTION_REFUSED
        };
        self.end_rest(entity);
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            player.rest = at.map(|at| Rest {
                interaction: request.interaction,
                at,
                effect_ms: now_ms + REST_DELAY_MS,
            });
        }
        let answer = super::gather_answer(number, request, status, name);
        self.send_to(entity, &[answer]);
    }

    /// Interaction `interaction` of player `entity` ended: its rest ends with it.
    pub(super) fn rest_interaction_ended(&mut self, entity: Entity, interaction: u64) {
        let rests = self
            .world
            .get::<Player>(entity)
            .and_then(|player| player.rest)
            .is_some_and(|rest| rest.interaction == interaction);
        if rests {
            self.end_rest(entity);
        }
    }

    /// Ends the rest of player `entity`, with the effect it gave.
    fn end_rest(&mut self, entity: Entity) {
        let rules = &self.content.status_effects;
        if let Some(mut player) = self.world.get_mut::<Player>(entity)
            && let Some(rest) = player.rest.take()
            && let Some(rule) = rules.by_id(rest.at.effect)
        {
            player.status_effects.remove(rule.crc);
        }
    }

    /// The rests at `now_ms` (module doc): each due effect comes, and a player that left the
    /// range or died rests no longer.
    pub(super) fn tick_rests(&mut self, now_ms: u64) {
        let content = std::sync::Arc::clone(&self.content);
        let server_ms = self.server_ms;
        let mut left = Vec::new();
        let mut players = self
            .world
            .query::<(Entity, &mut Player, &Body, Option<&Vitals>)>();
        for (entity, mut player, body, vitals) in players.iter_mut(&mut self.world) {
            let Some(rest) = player.rest else { continue };
            if !rest.at.reaches(body) || vitals.is_some_and(|vitals| vitals.health.is_dead()) {
                left.push(entity);
            } else if now_ms >= rest.effect_ms {
                let rules = &content.status_effects;
                let number = player.number;
                if rules
                    .by_id(rest.at.effect)
                    .is_some_and(|rule| !player.status_effects.holds(rule.crc))
                {
                    player.status_effects.add_by_id(
                        rules,
                        rest.at.effect,
                        REST_POTENCY,
                        number,
                        server_ms,
                    );
                }
            }
        }
        for entity in left {
            self.end_rest(entity);
        }
    }
}

#[cfg(test)]
mod tests {
    use nw_content::status_effects::{EffectSourceRow, StatusEffectRules, StatusEffectSource};
    use nw_content::war_forts::{SIDE_ATTACKER, SIDE_DEFENDER, WarForts};
    use nw_messages::client_input::MODIFY_STATUS_EFFECT_KIND;

    use super::*;
    use crate::player_content::PlayerContent;
    use crate::world::Placement;
    use crate::world::tests::NOW;
    use crate::world::turrets::tests::{
        DEFENDER, TABLE, answer_status, use_request, war_world_with,
    };

    /// The tent of `everfall_war` 51.582 s, its place made up.
    const TENT_REF: [u8; 16] = *b"\x82\xef\x4a\x28\xa9\x7c\x92\x1d\x80\x8b\xb9\xd0\x5a\x22\x14\x11";
    const TENT_PLACE: Position = Position {
        x: 13_650.0,
        y: 6_310.0,
        z: 55.0,
    };
    const TENT: &str = r#""structures": [
        {"asset": "023474ead336532f9edf57efc7b3c252", "gde_ref": "82ef4a28a97c921d808bb9d05a221411",
         "card_component": 0, "interact_component": null, "members": [], "side": 1,
         "place": [13650.0, 6310.0, 55.0], "yaw": 0.0},"#;
    const TENT_KIND: &str = r#", "structure_kinds": [
        {"asset": "023474ead336532f9edf57efc7b3c252",
         "slice": "slices/structures/siege/siege_restcamp.dynamicslice", "template": null}]}"#;
    const TENT_EFFECT: &str = "SiegeRest";
    const START_MS: u64 = 1_000;
    const BESIDE_M: f32 = 2.0;
    const AWAY_M: f32 = 20.0;

    /// A war with the tent, and a player of `side` beside the tent's interact.
    fn tent_world(side: u8) -> (SimWorld, Entity) {
        let table = TABLE.replacen(r#""structures": ["#, TENT, 1);
        let table = format!("{}{TENT_KIND}", &table[..table.len() - 1]);
        let forts = WarForts::parse(&table).expect("table");
        let (mut world, entity) = war_world_with(forts, side, |content| PlayerContent {
            status_effects: StatusEffectRules::build(StatusEffectSource {
                effects: vec![EffectSourceRow {
                    status_id: TENT_EFFECT.to_owned(),
                    ..EffectSourceRow::default()
                }],
                ..StatusEffectSource::default()
            }),
            ..content
        });
        stand(&mut world, entity, BESIDE_M);
        (world, entity)
    }

    /// Puts the player `beside_m` to the side of the tent's interact.
    fn stand(world: &mut SimWorld, entity: Entity, beside_m: f32) {
        let interact = ahead_of(TENT_PLACE, 0.0, REST_SLICES[0].ahead_m);
        let at = Position {
            x: interact.x + beside_m,
            ..interact
        };
        world.place_player(entity, at, None, Placement::Stand, NOW);
    }

    fn rest(world: &mut SimWorld, entity: Entity) -> Option<u8> {
        let request = InteractionRequest {
            kind: MODIFY_STATUS_EFFECT_KIND,
            ..use_request(TENT_REF)
        };
        world.take_messages();
        world.start_rest(entity, DEFENDER, request, &[], START_MS);
        answer_status(world)
    }

    fn rested(world: &SimWorld, entity: Entity) -> bool {
        let player = world.world.get::<Player>(entity).expect("player");
        player
            .status_effects
            .holds(nw_formats::objectstream::lowercase_crc32(TENT_EFFECT))
    }

    /// Retail `everfall_war` 80.766 s and 209.711 s: the request is accepted at once, and the
    /// effect comes 2.04 s after the answer, both times (82.850 and 211.795 s).
    #[test]
    fn a_rest_at_a_war_tent_gives_its_effect_after_two_seconds() {
        let (mut world, entity) = tent_world(SIDE_ATTACKER);
        assert_eq!(rest(&mut world, entity), Some(INTERACTION_ACCEPTED));
        world.tick_rests(START_MS + REST_DELAY_MS - 1);
        assert!(!rested(&world, entity));
        world.tick_rests(START_MS + REST_DELAY_MS);
        assert!(rested(&world, entity));
        let interaction = use_request(TENT_REF).interaction;
        world.rest_interaction_ended(entity, interaction + 1);
        assert!(rested(&world, entity), "another interaction");
        world.rest_interaction_ended(entity, interaction);
        assert!(!rested(&world, entity));
        world.tick_rests(START_MS + REST_DELAY_MS * 2);
        assert!(!rested(&world, entity), "over");
    }

    /// The slice's own rules: `m_interactRangeSq` 25 and `m_removeOnExit`.
    #[test]
    fn a_rest_needs_the_player_at_a_tent_of_its_side() {
        let (mut world, entity) = tent_world(SIDE_ATTACKER);
        assert_eq!(rest(&mut world, entity), Some(INTERACTION_ACCEPTED));
        world.tick_rests(START_MS + REST_DELAY_MS);
        stand(&mut world, entity, AWAY_M);
        world.tick_rests(START_MS + REST_DELAY_MS + 1);
        assert!(!rested(&world, entity), "walked away");
        assert_eq!(rest(&mut world, entity), Some(INTERACTION_REFUSED), "far");
        let (mut world, entity) = tent_world(SIDE_DEFENDER);
        assert_eq!(rest(&mut world, entity), Some(INTERACTION_REFUSED), "foe");
    }

    #[test]
    fn a_hunter_camp_is_a_place_to_rest_and_a_player_camp_is_not() {
        let of = |slice| RestPlace::of_slice(slice, TENT_PLACE, 0.0);
        let hunter = of("slices/pois/int_hunterscampt1.dynamicslice").expect("a camp");
        assert_eq!((hunter.effect, hunter.place), ("CampRegenL0", TENT_PLACE));
        assert_eq!(of("slices/camps/campt1.dynamicslice"), None);
    }
}
