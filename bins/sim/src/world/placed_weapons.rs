// SPDX-License-Identifier: AGPL-3.0-or-later
//! The siege weapons players place in a war: an item of the war camp's shop
//! ([`nw_content::war_forts::WeaponItem`]) becomes a turret of the fight.
//!
//! **The place** (Observed, `RS_offensive_war`, a T3 cannon): the client sends the 2236 with the
//! item's CRC-32 as its skin (852.839 s). The weapon spawns in its unbuilt state 3 with no resource
//! committed, its placer as its owner (852.940 s). The 441 answers 0 (853.026 s), then the item
//! leaves the bag and `Builder.placed` counts the weapon (853.056 s). It is built 0.10 to 0.19 s
//! after the spawn: state 5, its whole `SiegeSupply` committed (the bag pays none), its turret,
//! spawner and interact states (853.125 s). The siege data lists it as a weapon from its spawn on,
//! and sends both team limit counts, still 0: no limit row names a shop weapon.
//!
//! **The rules of a place** are the client's own (`FUN_1447b1c80`), checked again here: a war, the
//! attackers, the fort's closed boxes, the deployable limit, water, ground, and another structure
//! in the way. A refusal answers 441 with 1 and keeps the item.
//!
//! **The end** (Observed, 881.487 s): an interaction of kind [`PICKUP_BUILDABLE_KIND`] is accepted
//! (3743), the count falls and the weapon leaves; the bag gets nothing back. Inferred: only its
//! placer may do it. A broken weapon leaves [`BROKEN_STAY_MS`] later (its slice's `Ruin` timer
//! starts `DestroySlice`; no capture holds one).

use bevy_ecs::entity::Entity;
use nw_content::war_forts::{SIDE_ATTACKER, StructureKind, TurretKind, WeaponItem};
use nw_messages::travel::StructurePlacement;
use nw_messages::{InteractionRequest, OwnershipState, RAW_ID_LEN};
use nw_sim_core::{Ground, Position};
use uuid::Uuid;

use super::attack::Vitals;
use super::camps::placed_deployables;
use super::gear::ItemReason;
use super::siege_structures::{Placed, Spot, built_structure};
use super::turrets::{TurretRun, USE_ACCEPTED, USE_REFUSED};
use super::war_fight::{WarFight, WarPhase};
use super::{Body, Player, SimWorld, gather_answer};

/// How long a placed weapon stands unbuilt, ms (Observed: 99 and 185 ms).
const BUILD_MS: u64 = 100;
/// How long a broken one stays, ms (the slice's `Ruin` timer).
const BROKEN_STAY_MS: u64 = 3_000;
/// The sync reason of the item that leaves the bag (Observed, 853.056 s).
const SYNC_PLACED: u8 = 5;
/// `Max Build Distance From Player` of the player base attributes, metres.
const MAX_BUILD_DISTANCE_M: f32 = 4.5;
/// The slices' `m_slicePhysicalGridRadius`, metres: how far a weapon's body reaches. Inferred: the
/// build and interact ranges count from the body (retail placed one 7.8 m away and took it down
/// from 9.0 m).
const BODY_RADIUS_M: f32 = 6.09;
/// The interact range of the slices (`m_interactRangeSq` 25), metres.
const INTERACT_RANGE_M: f32 = 5.0;
/// `m_maxVerticalDeltaToPlacingEntity` of the slices, metres.
const MAX_RISE_M: f32 = 3.0;
/// How far the place may be over or under the ground, metres (the `Placing Settings` point
/// thresholds of the player base attributes).
const GROUND_SLACK_M: f32 = 1.0;
/// Half the side of the slices' obstruction box, metres.
const HALF_SIDE_M: f32 = 2.0;
/// `Base Deployable Limit` of the player base attributes.
const DEPLOYABLE_LIMIT: usize = 25;

/// A weapon a player placed, by its turret.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlacedWeapon {
    gde_ref: [u8; RAW_ID_LEN],
    /// The character that placed it.
    placer: Uuid,
    /// Sim ms it is built, while it is not.
    built_ms: Option<u64>,
    /// Sim ms it leaves, once it broke.
    gone_ms: Option<u64>,
}

/// Why a place is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WeaponRefusal {
    /// The player is dead or has no body.
    Dead,
    /// No war runs here for the player, or it has its result.
    NoWar,
    /// A weapon of the attackers only.
    Side,
    /// The bag holds none.
    NotCarried,
    /// The table holds no such weapon.
    Unknown,
    Limit,
    Far,
    Water,
    Ground,
    /// In a closed box of the fort.
    Restricted,
    /// Another structure stands there.
    Obstructed,
}

impl SimWorld {
    /// The 2236 `placement` of player `entity` at sim ms `now_ms` when its skin names a siege
    /// weapon (module doc): whether it was placed; `None` for another structure.
    pub(super) fn place_siege_weapon(
        &mut self,
        entity: Entity,
        placement: &StructurePlacement,
        now_ms: u64,
    ) -> Option<bool> {
        let content = std::sync::Arc::clone(&self.content);
        let weapon = content.siege_blueprints.weapon(placement.skin)?;
        let placed = self
            .with_turrets(|world, fight| {
                world.stand_siege_weapon(fight, entity, (weapon, placement), now_ms)
            })
            .unwrap_or(Err(WeaponRefusal::NoWar));
        tracing::info!(item = %weapon.item_id, ?placed, "siege weapon placement");
        if placed.is_ok() {
            self.show_deployables(entity);
        }
        Some(placed.is_ok())
    }

    fn stand_siege_weapon(
        &mut self,
        fight: &mut WarFight,
        entity: Entity,
        (weapon, placement): (&WeaponItem, &StructurePlacement),
        now_ms: u64,
    ) -> Result<(), WeaponRefusal> {
        let content = std::sync::Arc::clone(&self.content);
        let (kind, turret) = content
            .war_forts
            .weapon_kind(weapon)
            .ok_or(WeaponRefusal::Unknown)?;
        let (placer, side) = self.may_place(fight, entity, weapon, placement.position)?;
        let ownership = OwnershipState {
            owner: self.owner_of(entity),
            ..self.structure_ownership(fight, side)
        };
        let run = self
            .unbuilt_weapon(fight, (kind, turret), placement, side, ownership)
            .ok_or(WeaponRefusal::Unknown)?;
        let paid = self
            .world
            .get_mut::<Player>(entity)
            .and_then(|mut player| {
                Some(player.gear.as_mut()?.take_as(
                    &weapon.item_id,
                    (1, SYNC_PLACED),
                    ItemReason::Pvp,
                ))
            })
            .unwrap_or(false);
        if !paid {
            self.stations.remove_camp(run.body.number);
            return Err(WeaponRefusal::NotCarried);
        }
        fight.placed_weapons.push(PlacedWeapon {
            gde_ref: run.body.structure.gde_ref,
            placer,
            built_ms: Some(now_ms.saturating_add(BUILD_MS)),
            gone_ms: None,
        });
        fight.weapon_was_placed = true;
        fight.turrets.push(run);
        Ok(())
    }

    /// Whether player `entity` may place `weapon` at `at` (module doc): its character and side.
    fn may_place(
        &self,
        fight: &WarFight,
        entity: Entity,
        weapon: &WeaponItem,
        at: [f32; 3],
    ) -> Result<(Uuid, u8), WeaponRefusal> {
        let feet = self.living_feet(entity).ok_or(WeaponRefusal::Dead)?;
        let player = self
            .world
            .get::<Player>(entity)
            .ok_or(WeaponRefusal::Dead)?;
        if fight.phase() == WarPhase::Ended {
            return Err(WeaponRefusal::NoWar);
        }
        let side = self.side_in(fight, entity).ok_or(WeaponRefusal::NoWar)?;
        if weapon.attackers_only && side != SIDE_ATTACKER {
            return Err(WeaponRefusal::Side);
        }
        if player
            .gear
            .as_ref()
            .is_none_or(|gear| gear.bag_count(&weapon.item_id) == 0)
        {
            return Err(WeaponRefusal::NotCarried);
        }
        let camps = usize::from(player.travel.camp.is_some());
        if camps + fight.weapons_of(player.character) >= DEPLOYABLE_LIMIT {
            return Err(WeaponRefusal::Limit);
        }
        let [x, y, z] = at;
        let place = Position { x, y, z };
        let near = feet.horizontal_distance(place) <= MAX_BUILD_DISTANCE_M + BODY_RADIUS_M
            && (feet.z - z).abs() <= MAX_RISE_M;
        if !near {
            return Err(WeaponRefusal::Far);
        }
        let ground: &dyn Ground = &*self.ground;
        if ground
            .water_surface(x, y, self.settings.ocean_level_m)
            .is_some_and(|surface| surface > z)
        {
            return Err(WeaponRefusal::Water);
        }
        if ground
            .floor_at(x, y, z + GROUND_SLACK_M)
            .is_none_or(|floor| (floor - z).abs() > GROUND_SLACK_M)
        {
            return Err(WeaponRefusal::Ground);
        }
        if weapon.restricted && fight.fort().closed_to_attackers(at) {
            return Err(WeaponRefusal::Restricted);
        }
        if fight.stands_in_the_way(place) {
            return Err(WeaponRefusal::Obstructed);
        }
        Ok((player.character, side))
    }

    /// The unbuilt weapon of `kind` at `placement` for `side`, shown in the world.
    fn unbuilt_weapon(
        &mut self,
        fight: &mut WarFight,
        (kind, turret): (&StructureKind, &TurretKind),
        placement: &StructurePlacement,
        side: u8,
        ownership: OwnershipState,
    ) -> Option<TurretRun> {
        let template = kind.template.as_ref()?;
        let spot = Spot::of_place(template, placement.position, placement.rotation, side)?;
        let gde_ref = self.next_built_ref(fight);
        let structure = built_structure(kind, template, spot, gde_ref);
        self.place_unbuilt_turret(structure, turret.clone(), ownership, fight.running())
    }

    /// The feet of player `entity` while it lives.
    pub(super) fn living_feet(&self, entity: Entity) -> Option<Position> {
        let alive = !self.world.get::<Vitals>(entity)?.health.is_dead();
        alive.then_some(self.world.get::<Body>(entity)?.motion.position())
    }

    /// Player `entity`'s builder state counts its camp and its placed weapons.
    fn show_deployables(&mut self, entity: Entity) {
        let Some(character) = self
            .world
            .get::<Player>(entity)
            .map(|player| player.character)
        else {
            return;
        };
        let weapons = self
            .war_fight()
            .map_or(0, |fight| fight.weapons_of(character));
        if let Some(mut player) = self.world.get_mut::<Player>(entity) {
            let placed = usize::from(player.travel.camp.is_some()) + weapons;
            player
                .travel
                .builder_changed(placed_deployables(u8::try_from(placed).unwrap_or(u8::MAX)));
        }
    }

    /// The interaction `request` of kind [`PICKUP_BUILDABLE_KIND`] of player `entity` (`number`):
    /// its 3743, and the weapon leaves when it is the player's own (module doc); `false` when it
    /// names no placed weapon.
    ///
    /// [`PICKUP_BUILDABLE_KIND`]: nw_messages::client_input::PICKUP_BUILDABLE_KIND
    pub(super) fn take_down_weapon(
        &mut self,
        entity: Entity,
        number: u64,
        request: InteractionRequest,
        name: &[u8],
    ) -> bool {
        let feet = self.living_feet(entity);
        let character = self
            .world
            .get::<Player>(entity)
            .map(|player| player.character);
        let taken = self
            .with_turrets(|world, fight| {
                let placer = fight
                    .placed_weapons
                    .iter()
                    .find(|weapon| weapon.gde_ref == request.target)?
                    .placer;
                let place = fight.turret_place(&request.target)?;
                let own = Some(placer) == character
                    && feet.is_some_and(|feet| {
                        feet.horizontal_distance(place) <= INTERACT_RANGE_M + BODY_RADIUS_M
                    });
                if own {
                    world.remove_placed_weapon(fight, &request.target);
                }
                Some(own)
            })
            .flatten();
        let Some(taken) = taken else {
            return false;
        };
        let status = if taken { USE_ACCEPTED } else { USE_REFUSED };
        self.send_to(entity, &[gather_answer(number, request, status, name)]);
        if taken {
            self.show_deployables(entity);
        }
        true
    }

    fn remove_placed_weapon(&mut self, fight: &mut WarFight, gde_ref: &[u8; RAW_ID_LEN]) {
        if let Some(placed) = fight.placed(gde_ref) {
            self.take_down(fight, placed);
        }
        fight
            .placed_weapons
            .retain(|weapon| &weapon.gde_ref != gde_ref);
    }

    /// One tick of the placed weapons at sim ms `now_ms` (module doc): their build and the end of
    /// a broken one.
    pub(super) fn tick_placed_weapons(&mut self, now_ms: u64) {
        let gone = self
            .with_turrets(|world, fight| {
                let mut gone = Vec::new();
                let mut weapons = std::mem::take(&mut fight.placed_weapons);
                for weapon in &mut weapons {
                    let Some(Placed::Turret(index)) = fight.placed(&weapon.gde_ref) else {
                        gone.push((weapon.gde_ref, weapon.placer));
                        continue;
                    };
                    let run = &mut fight.turrets[index];
                    if weapon.built_ms.is_some_and(|built| now_ms >= built) {
                        weapon.built_ms = None;
                        world.finish_turret(run);
                    }
                    weapon.gone_ms = run.body.broken.then(|| {
                        weapon
                            .gone_ms
                            .unwrap_or(now_ms.saturating_add(BROKEN_STAY_MS))
                    });
                    if weapon.gone_ms.is_some_and(|at| now_ms >= at) {
                        gone.push((weapon.gde_ref, weapon.placer));
                    }
                }
                fight.placed_weapons = weapons;
                for (gde_ref, _) in &gone {
                    world.remove_placed_weapon(fight, gde_ref);
                }
                gone
            })
            .unwrap_or_default();
        for (_, placer) in gone {
            let entity = self.by_connection.values().copied().find(|entity| {
                self.world
                    .get::<Player>(*entity)
                    .is_some_and(|player| player.character == placer)
            });
            if let Some(entity) = entity {
                self.show_deployables(entity);
            }
        }
    }
}

impl WarFight {
    /// How many weapons `character` placed that stand.
    fn weapons_of(&self, character: Uuid) -> usize {
        self.placed_weapons
            .iter()
            .filter(|weapon| weapon.placer == character)
            .count()
    }

    fn turret_place(&self, gde_ref: &[u8; RAW_ID_LEN]) -> Option<Position> {
        match self.placed(gde_ref)? {
            Placed::Turret(index) => Some(self.turrets[index].body.place()),
            Placed::Other(_) => None,
        }
    }

    /// Whether a structure stands where a weapon would go: another placed weapon whose box must
    /// meet it, or a structure of the fort within its box.
    fn stands_in_the_way(&self, place: Position) -> bool {
        let turrets = self.turrets.iter().map(|run| &run.body);
        let structures = self.structures.iter().map(|run| &run.body);
        turrets.chain(structures).any(|body| {
            let placed = self
                .placed_weapons
                .iter()
                .any(|weapon| weapon.gde_ref == body.structure.gde_ref);
            let reach = if placed {
                HALF_SIDE_M + HALF_SIDE_M
            } else {
                HALF_SIDE_M
            };
            body.place().distance(place) < reach
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_content::war_forts::{SIDE_DEFENDER, SiegeBlueprints, WarForts};
    use nw_formats::objectstream::lowercase_crc32;
    use nw_messages::client_input::PICKUP_BUILDABLE_KIND;
    use nw_messages::keyed_list::KeyedList;
    use nw_messages::{BundleMember, MemberState};
    use nw_sim_core::test_support::FlatGround;

    use super::*;
    use crate::player_content::PlayerContent;
    use crate::world::gear::tests::kits_with;
    use crate::world::siege_structures::{BUILT_STATE, StructureBody};
    use crate::world::tests::NOW;
    use crate::world::turrets::tests::{
        DEFENDER, TABLE, answer_status, bag_count, give, use_request, war_world_with,
    };

    const ITEM: &str = "PlatformCannonT3AutoBuild";
    /// Its `ItemClass` and `PrefabPath` of the item table.
    const CLASS: &str = "Blueprint+SiegeWarOnly+SiegeWarBoundByTeamLimit+\
        SiegeWarAttackersPlacementRestricted+SiegeWarAttackersOnly";
    const PREFAB: &str = "Structures/Siege/Platform/Platform_T3_Cannon_AutoBuild";
    /// The skin, place and rotation of the 2236 of `RS_offensive_war` 852.839 s.
    const SKIN: u32 = 0x63b9_f98a;
    const PLACE: [f32; 3] = [14_037.159, 4_946.044, 54.964_52];
    const ROTATION: [f32; 4] = [0.0, 0.0, 0.988_91, -0.148_5];
    /// How far from it the player stood when it placed it.
    const RETAIL_REACH_M: f32 = 7.83;
    /// Past the build range.
    const FAR_M: f32 = 12.0;
    /// Its health, and the state and `max_health` before and after its build (852.940, 853.125 s).
    const HEALTH: f32 = 90_000.0;
    const UNBUILT: u8 = 3;
    const UNBUILT_MAX: u16 = 1;
    const BUILT_MAX: u16 = 0x5f90;
    /// The T3 platform cannon's kind with its retail members (`RS_offensive_war` 852.940 and
    /// 853.125 s, the war forts table).
    const CANNON: &str = r#", "structure_kinds": [{"asset": "4e41fea1158d570397ce292035800042",
        "slice": "slices/structures/siege/platform/platform_t3_cannon_autobuild.dynamicslice",
        "template": {"asset": "4e41fea1158d570397ce292035800042", "card_component": 0,
          "gde_ref": "c8e5b15b50b29d5867767e3572dd4a63", "container_component": 7,
          "interact_component": 13, "ownership_component": 5, "spawner_component": 15,
          "turret_component": 16, "members": [
             "01ba1801070500000106010b5369656765537570706c79573a91800000000000c800ffffffff00000033000000000000",
             "020d0103465b53e14599307e132943ff42",
             "030f01ff47afc80000000000000b9832d2f4c3e6e50000000000000000ff0347afc80000003f8000004300001eaefb735f90",
             "04b81701030000000020",
             "079b1b01140000000000",
             "088b22010100",
             "0983310103000000",
             "0a83310103000000",
             "0b83310103000000",
             "0c83310103000000",
             "0db22d010200000001",
             "0f390103000f00",
             "10b442017f000000000000466c0000000000000000000000000000000000000000ffffffff0000",
             "11b22d010100"]}}]}"#;

    /// A war of territory 11 with a player on `side` that has `items` cannons in its bag.
    fn world_of(side: u8, items: u32) -> (SimWorld, Entity) {
        let table = format!("{}{CANNON}", &TABLE[..TABLE.len() - 1]);
        let forts = WarForts::parse(&table).expect("table");
        let (mut world, entity) = war_world_with(forts, side, |content| PlayerContent {
            kits: kits_with(&[(ITEM, CLASS)]),
            siege_blueprints: SiegeBlueprints::build([], [])
                .with_weapons(WeaponItem::of_item(ITEM, CLASS, PREFAB)),
            ..content
        });
        let feet = world.living_feet(entity).expect("feet");
        world.ground = Arc::new(FlatGround(feet.z));
        for _ in 0..items {
            give(&mut world, entity, ITEM, 1);
        }
        (world, entity)
    }

    /// The retail call, `away_m` from player `entity`.
    fn placement(world: &SimWorld, entity: Entity, away_m: f32) -> StructurePlacement {
        let feet = world.living_feet(entity).expect("feet");
        StructurePlacement {
            position: [feet.x + away_m, feet.y, feet.z],
            rotation: ROTATION,
            skin: SKIN,
            structure: [0; RAW_ID_LEN],
            owner: [0; RAW_ID_LEN],
            socket: u32::MAX,
            value: 50,
            flag: true,
        }
    }

    fn place(world: &mut SimWorld, entity: Entity, away_m: f32) -> Option<bool> {
        let placement = placement(world, entity, away_m);
        world.place_siege_weapon(entity, &placement, NOW)
    }

    fn weapon(world: &SimWorld) -> &StructureBody {
        let fight = world.war_fight().expect("fight");
        let placed = &fight.placed_weapons.first().expect("a placed weapon");
        let Some(Placed::Turret(index)) = fight.placed(&placed.gde_ref) else {
            panic!("a turret");
        };
        &fight.turrets[index].body
    }

    fn members(world: &SimWorld) -> Vec<BundleMember> {
        world
            .stations
            .members(weapon(world).number)
            .expect("shown")
            .to_vec()
    }

    fn components(members: &[BundleMember]) -> Vec<u64> {
        let mut components: Vec<u64> = members.iter().map(|member| member.component).collect();
        components.sort_unstable();
        components
    }

    /// The buildable state and the `max_health` of `members`.
    fn state_of(members: &[BundleMember]) -> (Option<u8>, Option<u16>, usize) {
        let (mut state, mut max_health, mut committed) = (None, None, 0);
        for member in members {
            match &member.state {
                MemberState::BuildableController(buildable) => {
                    state = buildable.current_state;
                    committed = match &buildable.committed_resources {
                        Some(KeyedList::Full(list)) => list.elements.len(),
                        _ => 0,
                    };
                }
                MemberState::Vitals(vitals) => {
                    max_health = vitals.slot_0.and_then(|slot| slot.max_health);
                }
                _ => {}
            }
        }
        (state, max_health, committed)
    }

    /// `RS_offensive_war` 852.839 to 853.125 s: the place state's bytes, the states before and
    /// after the build, the item that leaves; 853.074 s: the counts of the team limits.
    #[test]
    fn a_shop_cannon_is_placed_and_built_as_in_the_retail_war() {
        assert_eq!(lowercase_crc32(ITEM), SKIN);
        let (mut world, entity) = world_of(SIDE_ATTACKER, 1);
        assert_eq!(place(&mut world, entity, RETAIL_REACH_M), Some(true));
        assert_eq!(bag_count(&world, entity, ITEM), 0, "the item is used up");
        let unbuilt = members(&world);
        assert_eq!(state_of(&unbuilt), (Some(UNBUILT), Some(UNBUILT_MAX), 0));
        assert_eq!(
            components(&unbuilt),
            [0, 1, 2, 3, 4, 5, 7, 8, 9, 10, 11, 12],
            "no turret, spawner or interact yet"
        );
        assert!((weapon(&world).health - HEALTH).abs() < f32::EPSILON);
        world.tick_placed_weapons(NOW + BUILD_MS - 1);
        assert_eq!(state_of(&members(&world)).0, Some(UNBUILT));
        world.tick_placed_weapons(NOW + BUILD_MS);
        let built = members(&world);
        assert_eq!(state_of(&built), (Some(BUILT_STATE), Some(BUILT_MAX), 1));
        assert_eq!(components(&built).len(), unbuilt.len() + 4);
        let turn = built.iter().find_map(|member| match &member.state {
            MemberState::Turret(turret) => turret.orientation,
            _ => None,
        });
        // The turret member of the retail cannon: `10b442017f 000000000000 46 64`.
        assert_eq!(
            turn.map(|turn| (turn.flag, turn.bytes[0])),
            Some((0x46, 0x64))
        );
        let fight = world.war_fight().expect("fight");
        assert!(fight.weapon_was_placed);
        assert_eq!(fight.weapons_of(fight.placed_weapons[0].placer), 1);
    }

    /// The place member of the retail cannon, `020d01 03 465b54a3459a905a12e443fe93`.
    #[test]
    fn a_spot_is_the_retail_place_member() {
        const MEMBER: &str = "020d0103465b54a3459a905a12e443fe93";
        let table = format!("{}{CANNON}", &TABLE[..TABLE.len() - 1]);
        let forts = WarForts::parse(&table).expect("table");
        let kind = forts.structure_kinds().next().expect("kind");
        let template = kind.template.as_ref().expect("template");
        let spot = Spot::of_place(template, PLACE, ROTATION, SIDE_ATTACKER).expect("spot");
        let structure = built_structure(kind, template, spot, [1; RAW_ID_LEN]);
        assert!(
            structure
                .members
                .iter()
                .any(|member| hex::encode(member) == MEMBER)
        );
        assert_eq!(structure.side, SIDE_ATTACKER);
    }

    /// The client's own rules (`FUN_1447b1c80`): a refused place keeps the item.
    #[test]
    fn a_weapon_is_refused_against_the_clients_rules() {
        let (mut world, defender) = world_of(SIDE_DEFENDER, 1);
        assert_eq!(place(&mut world, defender, RETAIL_REACH_M), Some(false));
        assert_eq!(bag_count(&world, defender, ITEM), 1, "attackers only");

        let (mut world, entity) = world_of(SIDE_ATTACKER, 0);
        assert_eq!(
            place(&mut world, entity, RETAIL_REACH_M),
            Some(false),
            "none"
        );
        give(&mut world, entity, ITEM, 1);
        assert_eq!(place(&mut world, entity, FAR_M), Some(false), "too far");
        let mut floating = placement(&world, entity, RETAIL_REACH_M);
        floating.position[2] += 2.0 * GROUND_SLACK_M;
        assert_eq!(
            world.place_siege_weapon(entity, &floating, NOW),
            Some(false),
            "in the air"
        );
        let other = StructurePlacement {
            skin: SKIN ^ 1,
            ..floating
        };
        assert_eq!(
            world.place_siege_weapon(entity, &other, NOW),
            None,
            "a camp"
        );
        assert_eq!(bag_count(&world, entity, ITEM), 1);
        assert_eq!(place(&mut world, entity, RETAIL_REACH_M), Some(true));
        give(&mut world, entity, ITEM, 1);
        assert_eq!(
            place(&mut world, entity, RETAIL_REACH_M - HALF_SIDE_M),
            Some(false),
            "in its way"
        );
        assert_eq!(bag_count(&world, entity, ITEM), 1);
    }

    /// `RS_offensive_war` 881.487 s: accepted, the count falls, nothing goes to the bag.
    #[test]
    fn its_placer_takes_a_weapon_down() {
        let (mut world, entity) = world_of(SIDE_ATTACKER, 1);
        assert_eq!(place(&mut world, entity, RETAIL_REACH_M), Some(true));
        world.tick_placed_weapons(NOW + BUILD_MS);
        let gde_ref = weapon(&world).structure.gde_ref;
        let request = InteractionRequest {
            kind: PICKUP_BUILDABLE_KIND,
            ..use_request(gde_ref)
        };
        let set_placer = |world: &mut SimWorld, placer: Uuid| {
            world.with_turrets(|_, fight| {
                std::mem::replace(&mut fight.placed_weapons[0].placer, placer)
            })
        };
        let placer = set_placer(&mut world, Uuid::from_u128(0x99)).expect("fight");
        world.take_messages();
        assert!(world.turret_interaction(entity, DEFENDER, request, &[], NOW));
        assert_eq!(answer_status(&mut world), Some(USE_REFUSED), "another's");
        set_placer(&mut world, placer);
        assert!(world.turret_interaction(entity, DEFENDER, request, &[], NOW));
        assert_eq!(answer_status(&mut world), Some(USE_ACCEPTED));
        let fight = world.war_fight().expect("fight");
        assert!(fight.placed_weapons.is_empty() && fight.placed(&gde_ref).is_none());
        assert_eq!(bag_count(&world, entity, ITEM), 0);
    }

    /// The slice's `Ruin` timer: 3 s, then the weapon goes.
    #[test]
    fn a_broken_weapon_leaves_after_its_ruin_timer() {
        let (mut world, entity) = world_of(SIDE_ATTACKER, 1);
        assert_eq!(place(&mut world, entity, RETAIL_REACH_M), Some(true));
        let built = NOW + BUILD_MS;
        world.tick_placed_weapons(built);
        world.with_turrets(|world, fight| {
            world.turrets_at_start(fight);
            let Some(Placed::Turret(index)) = fight.placed(&fight.placed_weapons[0].gde_ref) else {
                panic!("a turret");
            };
            world.hurt_turret(&mut fight.turrets[index], HEALTH as u32);
        });
        world.tick_placed_weapons(built);
        world.tick_placed_weapons(built + BROKEN_STAY_MS - 1);
        assert!(weapon(&world).broken);
        world.tick_placed_weapons(built + BROKEN_STAY_MS);
        assert!(world.war_fight().expect("fight").placed_weapons.is_empty());
    }
}
