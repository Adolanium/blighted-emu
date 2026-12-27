// SPDX-License-Identifier: AGPL-3.0-or-later
//! The doors and objects of the open world's world events (door study 2026-11-12,
//! [`nw_messages::door`]), checked against the content files: each runs as an open world
//! encounter ([`super::dungeon_script`]), shows its root ([`super::encounter_roots`]) and spawns
//! its door objects and supplies as encounter objects. Nothing here runs in the sim: it is the
//! tests of that chain.
//!
//! **The Preiddeu Farms defence** ("Sneed's Revenge", `Enc_WorldEvent_LakesideFarm_LostAttack`;
//! a shared retail capture of the event, record time 1781615888 s on, two runs): a player
//! unloads the cart, `Wave 01 - Defend Three Destructible Supplies` spawns its three supplies
//! (21.296 s, 575.492 s), its sub waves' Lost go for them and break them, and the wave fails
//! when the third one goes (741.585 s); it is survived at its 180 s while one stands, and
//! Farmer Sneed's death takes the whole ones down (206.589 s). The supplies' states are in
//! [`super::encounter_roots`].
//!
//! **The holdout** (Observed, retail `99a_msq_01b_learnsoulwardens`; the slice
//! `slices/pois/ancient/design/holdout/enc_worldevent_holdout_setup`): the spawn group
//! `WorldEvent_SpawnGroup_Single_Master_448598026` spawns it by a path that is out of date (the
//! GUID's path is in the `holdout` folder), so the content tool reads it by its GUID. Its
//! manager runs `Wave_00 - Setup` (3 s), `Wave_01 - Interact` (the glyph
//! `worldevent_holdout_interactobject_master`, gatherable `Holdout_Interact`, and the solid door
//! `worldevent_object_holdout_door_solid`), `Wave_02 - Holdout` (60 s; the door animation
//! `worldevent_object_holdout_door_anim` and the one-way door
//! `worldevent_object_holdout_oneway_setup`; its child `Subwave_AreaSpawner` spawns the guardians
//! for 60 s), `Wave_03 - Get Out` (60 s) and `Wave_04 - Cleanup` (3 s). Its six stage states are
//! the root's components 5 to 10 in the slice's stream order (Cleanup, Interact, Setup, Holdout,
//! Get Out, Subwave): at 180.442 s Setup is done and Interact runs; the glyph is gathered at
//! 242.566 s (3746); at 245.585 s Interact is done and Holdout and Subwave run; at 245.635 s the
//! solid door is gone and the one-way door spawns: variation `01 02 02 aa` (an older build's
//! row), position, gatherable controller 4 and door `Closed` on components 1, 2, 3 and 7, at (8550.913, 4278.253), turned
//! 90 degrees clockwise from the encounter; at 305.600 s Holdout and Subwave are done and Get
//! Out runs. The door's slot stopped at 378.650 s, 10 s after the end the stage times give (the
//! spawner's respawn, [`super::dungeon_script`]).
//!
//! **The stronghold siren** (Observed, retail `Playthrough_Part_18` 4558.190 s; the slice
//! `slices/worldevents/elite_stronghold_siege/siren/enc_worldevent_stronghold_siren`): a siren
//! spawner of the world file spawns it through a container, which the content tool does not follow,
//! so the tool places it at its retail root (`RETAIL_PLACED_ENCOUNTERS`). Its two doors are no entities of their own:
//! they are the slice's `Door_Teleport` entities, members 67 and 71 of the root group, `Closed`,
//! and a player passes them by the door interaction (kind 67, [`super::travel`]).
//!
//! **The glyph's end** (Observed, the same ledger): at the gather's end (242.570 s) the glyph
//! goes `Depleted`, its interact state off and its 3 s delayed event starts; its slot stops at
//! 245.585 s, in the tick that ends the Interact stage. The sim does the same
//! ([`super::encounter_roots::EncounterObjects::gathered`]), so the stage ends and the one-way
//! door spawns 3 s after the gather, as retail.

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use nw_content::ContentBundle;
    use nw_content::layout::{ContentLayout, ENCOUNTER_OBJECTS, ENCOUNTER_ROOTS, repo_layout};
    use nw_content::town_props::TownProps;
    use nw_content::variation_rows::VariationRows;
    use nw_messages::position::{PositionInTheWorldReplicatedState, RotationComponent};
    use nw_messages::variation_state::variation_body;
    use nw_messages::{BundleGroup, MemberState};
    use nw_sim_core::Position;
    use nw_world::dungeon_scripts::{
        DungeonScripts, Encounter, LevelScript, OPEN_WORLD_LEVEL, TargetMob,
    };
    use nw_world::records::PatrolPath;

    use crate::world::dungeon_script::{
        DungeonRun, OBJECT_HEALTH, OpenWorldRules, ScriptHost, ScriptView,
    };
    use crate::world::encounter_roots::{
        ENCOUNTER_OBJECT_ENTITY_BASE, ENCOUNTER_ROOT_ENTITY_BASE, EncounterObjects, EncounterRoots,
    };
    use crate::world::slots::Slot;
    use nw_messages::encounter_state::{STATUS_IN_PROGRESS, STATUS_SUCCEEDED};

    /// The holdout's encounter slice.
    const HOLDOUT_SLICE: &str =
        "slices/pois/ancient/design/holdout/enc_worldevent_holdout_setup.dynamicslice";
    /// The retail root's place and turn (Observed, 180.442 s: x, y and the rotation's z).
    const ROOT_X: f32 = 8536.872;
    const ROOT_Y: f32 = 4277.3486;
    const ROOT_ROTATION_Z: u16 = 34196;
    /// The root's position component (Observed).
    const ROOT_POSITION_COMPONENT: u64 = 3;
    /// The asset ids of the glyph, the solid door, the door animation and the one-way door.
    const GLYPH: &str = "7b34ec22115254cc843a326be210eac6";
    const SOLID_DOOR: &str = "8a2a7910e55f59829aa7ed0e20395355";
    const DOOR_ANIM: &str = "6ab34715226a58ceb7e3f58ceb6c4871";
    const ONE_WAY_DOOR: &str = "3c3da2f604a75c39a2a16e0fdd1add89";
    /// The variation table of the one-way door and its variant in it. The recorded card names row
    /// 682, the row of an older build; this build's table has two more rows before it
    /// ([`nw_content::variation_rows`]).
    const DOOR_VARIATION_TABLE: &str = "Gatherable_Quest";
    const DOOR_VARIANT: &str = "Holdout_OnewayDoor";
    /// The variation's member head: component 1, class 14.
    const DOOR_VARIATION_HEAD: &str = "010e";
    /// The retail one-way door (245.635 s): its gatherable controller and door members, its
    /// place and the rotation's z.
    const RETAIL_GATHERABLE: &str = "030c010104";
    const RETAIL_DOOR: &str = "079a24010101";
    /// The one-way door's components (Observed): variation, position, gatherable, door.
    const DOOR_VARIATION_COMPONENT: u64 = 1;
    const DOOR_POSITION_COMPONENT: u64 = 2;
    const DOOR_GATHERABLE_COMPONENT: u64 = 3;
    const DOOR_COMPONENT: u64 = 7;
    /// The door animation's position component (Observed).
    const ANIM_POSITION_COMPONENT: u64 = 1;
    const DOOR_X: f32 = 8550.913;
    const DOOR_Y: f32 = 4278.253;
    const DOOR_Z_RAW: u16 = 8495;
    /// The door's height in metres (the raw height 8495), where the test player stands.
    const DOOR_Z_M: f32 = 172.22;
    const DOOR_ROTATION_Z: u16 = 10630;
    /// The retail door animation's place and the rotation's z (245.635 s).
    const ANIM_X: f32 = 8553.375;
    const ANIM_Y: f32 = 4278.6416;
    const ANIM_ROTATION_Z: u16 = 56926;
    /// The retail stage states of the root's components 5 to 10 (whole members).
    const STAGES_INTERACT: [&str; 6] = [
        "05952101010200000000000000000000000100000001",
        "069521010103000000000000000000000001000000010000000200000002",
        "0795210101040000000000000000000000010000000100000002000000020000000300000003",
        "08952101010200000000000000000000000100000001",
        "09952101010200000000000000000000000100000001",
        "0a952101010200000000000000000000000100000001",
    ];
    const STAGES_HOLDOUT: [&str; 6] = [
        "05952101010200000000000000000000000100000001",
        "0695210101040000000000000000000000010000000100000002000000020000000300000003",
        "0795210101040000000000000000000000010000000100000002000000020000000300000003",
        "089521010103000000000000000000000001000000010000000200000002",
        "09952101010200000000000000000000000100000001",
        "0a9521010103000000000000000000000001000000010000000200000002",
    ];
    const STAGES_GET_OUT: [&str; 6] = [
        "05952101010200000000000000000000000100000001",
        "0695210101040000000000000000000000010000000100000002000000020000000300000003",
        "0795210101040000000000000000000000010000000100000002000000020000000300000003",
        "0895210101040000000000000000000000010000000100000002000000020000000300000003",
        "099521010103000000000000000000000001000000010000000200000002",
        "0a95210101040000000000000000000000010000000100000002000000020000000300000003",
    ];
    /// The stage times (Observed: the slice's objectives; retail 245.585 to 305.600 s).
    const SETUP_MS: u64 = 3_000;
    const HOLDOUT_MS: u64 = 60_000;
    const GET_OUT_MS: u64 = 60_000;
    const CLEANUP_MS: u64 = 3_000;
    /// The spawner's respawn (the range 10 to 0 s).
    const RESPAWN_MS: u64 = 10_000;
    /// The glyph's delayed event after its gather (Observed: 242.570 to 245.585 s).
    const GLYPH_DELAY_MS: u64 = 3_000;
    /// The glyph's states that its gather changes (Observed, 242.570 s: gatherable `Depleted`,
    /// interact off with no interactor, the delayed event's 3 s).
    const GLYPH_GATHERED: [(u64, &str); 3] = [
        (3, "030c010108"),
        (4, "04b22d01030000000000"),
        (6, "06833101014200"),
    ];
    /// The stronghold siren's encounter slice, its retail root's place (x, y, raw height;
    /// `Playthrough_Part_18` 4558.190 s), its stage count and its two teleport doors (whole
    /// members on the root, components 67 and 71).
    const SIREN_SLICE: &str = "slices/worldevents/elite_stronghold_siege/siren/enc_worldevent_stronghold_siren.dynamicslice";
    const SIREN_X: f32 = 11_490.633;
    const SIREN_Y: f32 = 2_738.581_3;
    const SIREN_Z_RAW: u16 = 4606;
    const SIREN_STAGES: usize = 18;
    const SIREN_DOORS: [(u64, &str); 2] = [(67, "439a24010101"), (71, "479a24010101")];
    /// One sim tick.
    const TICK_MS: u64 = 100;
    const T0: u64 = 1_000;
    /// A view radius and the open world rules of the test.
    const RADIUS_M: f32 = 120.0;
    const RULES: OpenWorldRules = OpenWorldRules {
        near_m: RADIUS_M,
        respawn_ms: 600_000,
    };
    /// The health of a guardian (any living value).
    const MOB_HEALTH: u32 = 1_000;
    /// Metres within which a spawn stands where retail's did.
    const PLACE_M: f32 = 0.05;
    /// Rotation steps within which a turn is retail's.
    const TURN_STEPS: u16 = 8;
    /// Height steps within which a height is retail's.
    const HEIGHT_STEPS: u16 = 2;

    /// The Preiddeu Farms defence on its real content (`--features local-data`).
    #[cfg(feature = "local-data")]
    mod lakeside {
        use super::*;

        /// A supply's position component (Observed).
        const SUPPLY_POSITION_COMPONENT: u64 = 3;

        /// The Preiddeu Farms defence ("Sneed's Revenge"; findings in the module text): its
        /// encounter, the asset of its cart, its supplies' wave and the retail places of its three
        /// supplies, of the first sub wave's risen and of Farmer Sneed (the shared retail capture,
        /// 21.296 s, 31 s and 202.340 s).
        const LAKESIDE: &str = "Enc_WorldEvent_LakesideFarm_LostAttack_Spawngroup";
        const CART: &str = "4ea39ed7ca735506a1b3ceac7d7e5a6c";
        const SUPPLIES_WAVE: &str = "Wave 01 - Defend Three Destructible Supplies";
        const SUPPLY_PLACES: [[f32; 2]; 3] = [
            [7575.751, 2_967.514_2],
            [7591.327, 2_976.619_4],
            [7614.606, 2_980.495_8],
        ];
        const FIRST_RISEN_AT: [f32; 2] = [7540.0, 2996.0];
        const SNEED_AT: [f32; 2] = [7622.302, 2986.004];
        /// The first sub wave's Lost come 10 s after the wave's start (Observed: 31 s).
        const FIRST_LOST_MS: u64 = 10_000;
        /// The wave's time (180 s) and Sneed's delay after it (1 s).
        const SUPPLIES_WAVE_MS: u64 = 181_000;
        /// A broken supply's delayed event (Observed: 3 s).
        const SUPPLY_BREAK_MS: u64 = 3_000;
        /// A Lost's hit on a supply (Observed: 210.463).
        const LOST_HIT: u32 = 210;

        /// The real Preiddeu Farms defence on the test host in its supplies' wave.
        struct Lakeside {
            run: DungeonRun,
            /// The host with the real objects table.
            host: Holdout,
            roots: EncounterRoots,
            /// The encounter's place, where the test player stands.
            farm: Position,
            /// When the wave started.
            wave_ms: u64,
            /// The wave's stage.
            wave: usize,
        }

        impl Lakeside {
            /// Ticks it from `from_ms` to `to_ms`.
            fn run(&mut self, from_ms: u64, to_ms: u64) {
                let view = view_at(self.farm);
                run_until(
                    &mut self.run,
                    &mut self.host,
                    &mut self.roots,
                    &view,
                    (from_ms, to_ms),
                );
            }

            /// The client status of the supplies' wave.
            fn wave_status(&self) -> u32 {
                let (_, stages) = self.run.client_status(0).expect("status");
                stages[self.wave]
            }
        }

        /// The real Preiddeu Farms defence up to its supplies' wave: a player unloads its cart.
        fn lakeside_wave() -> Lakeside {
            use crate::world::encounter_roots::tests::SUPPLY_SLICE;
            let layout = repo_layout();
            let scripts = DungeonScripts::load(&layout).expect("scripts");
            let encounter = scripts
                .game_mode(OPEN_WORLD_LEVEL)
                .expect("open world")
                .encounters
                .iter()
                .find(|encounter| encounter.name == LAKESIDE)
                .expect("the Preiddeu Farms defence")
                .clone();
            let objects_table = TownProps::load(&layout, ENCOUNTER_OBJECTS).expect("objects table");
            let objects = EncounterObjects::build(&objects_table);
            assert!(
                objects.is_kind(SUPPLY_SLICE),
                "the supplies are start objects"
            );
            let [x, y, z] = encounter.position;
            let farm = Position { x, y, z };
            let wave = encounter
                .stages
                .iter()
                .position(|stage| stage.name == SUPPLIES_WAVE)
                .expect("the supplies' wave");
            let script = LevelScript {
                level: OPEN_WORLD_LEVEL.to_owned(),
                encounters: vec![encounter],
                ..LevelScript::default()
            };
            let mut run = DungeonRun::of_open_world(script, RULES, &|slice| objects.is_kind(slice));
            let mut host = Holdout::new(objects);
            let mut roots = EncounterRoots::default();
            let view = view_at(farm);
            run_until(&mut run, &mut host, &mut roots, &view, (T0, T0 + TICK_MS));
            let carts = objects_of(&host.objects, CART, farm);
            assert_eq!(carts.len(), 1, "the cart stands");
            // A player unloads the cart.
            let unloaded_ms = T0 + 2 * TICK_MS;
            host.objects.gathered(carts[0].0, unloaded_ms);
            run_until(
                &mut run,
                &mut host,
                &mut roots,
                &view,
                (unloaded_ms, unloaded_ms + TICK_MS),
            );
            Lakeside {
                run,
                host,
                roots,
                farm,
                wave_ms: unloaded_ms + TICK_MS,
                wave,
            }
        }

        /// The standing supplies near `farm`, in the order of [`SUPPLY_PLACES`].
        fn supplies(host: &Holdout, farm: Position) -> Vec<u64> {
            use crate::world::encounter_roots::tests::SUPPLY_ASSET;
            let mut found: Vec<(usize, u64)> = objects_of(&host.objects, SUPPLY_ASSET, farm)
                .into_iter()
                .map(|(number, group)| {
                    let (x, y, _, _) = place_of(&group, SUPPLY_POSITION_COMPONENT);
                    let index = SUPPLY_PLACES
                        .iter()
                        .position(|[px, py]| (x - px).abs() < PLACE_M && (y - py).abs() < PLACE_M)
                        .unwrap_or_else(|| panic!("a supply at a retail place: {x} {y}"));
                    (index, number)
                })
                .collect();
            found.sort_unstable();
            found.into_iter().map(|(_, number)| number).collect()
        }

        /// The mobs of the test host that spawned at `at`.
        fn mobs_at(host: &Holdout, at: [f32; 2]) -> Vec<u64> {
            host.places
                .iter()
                .filter(|(mob, place)| {
                    host.mobs.contains_key(mob)
                        && (place.x - at[0]).abs() < PLACE_M
                        && (place.y - at[1]).abs() < PLACE_M
                })
                .map(|(mob, _)| *mob)
                .collect()
        }

        /// The real Preiddeu Farms defence: its three supplies stand at their retail places with
        /// their retail vitals when the wave starts, the first sub wave's Lost go for the nearest
        /// supply, and the wave holds while one stands. The third one's break does not fail it at
        /// once: it fails when that supply goes, after its delayed event (Observed: the third
        /// supply at 0 at 738.582 s, its stop and the manager's failed status at 741.585 s), and the
        /// encounter starts again with its cart, with no Farmer Sneed.
        #[test]
        fn the_real_preiddeu_farms_supplies_draw_the_lost_and_fail_their_wave_when_all_three_go() {
            use crate::world::encounter_roots::tests::{SUPPLY_HEALTH, SUPPLY_LEVEL};
            let mut lakeside = lakeside_wave();
            let (farm, wave_ms) = (lakeside.farm, lakeside.wave_ms);
            assert_eq!(lakeside.wave_status(), STATUS_IN_PROGRESS);
            let supplies = supplies(&lakeside.host, farm);
            assert_eq!(supplies.len(), SUPPLY_PLACES.len(), "three supplies");
            for supply in &supplies {
                let objects = &lakeside.host.objects;
                assert_eq!(objects.defended_health(*supply), Some(SUPPLY_HEALTH));
                assert_eq!(objects.defended_level(*supply), Some(SUPPLY_LEVEL));
            }
            let lost_ms = wave_ms + FIRST_LOST_MS + TICK_MS;
            lakeside.run(wave_ms, lost_ms);
            let first_lost = mobs_at(&lakeside.host, FIRST_RISEN_AT);
            assert!(!first_lost.is_empty(), "the first sub wave's risen came");
            for mob in &first_lost {
                assert_eq!(
                    lakeside.host.aimed.get(mob),
                    Some(&Some(supplies[0])),
                    "a risen goes for the nearest supply"
                );
            }
            // A Lost's hit; then the first two break and go: the wave holds.
            let objects = &mut lakeside.host.objects;
            assert!(objects.hurt(supplies[0], LOST_HIT, lost_ms));
            assert_eq!(
                objects.defended_health(supplies[0]),
                Some(SUPPLY_HEALTH - LOST_HIT)
            );
            for supply in &supplies[..2] {
                assert!(objects.hurt(*supply, SUPPLY_HEALTH, lost_ms));
            }
            let gone_ms = lost_ms + SUPPLY_BREAK_MS + 2 * TICK_MS;
            lakeside.run(lost_ms, gone_ms);
            assert!(
                supplies[..2]
                    .iter()
                    .all(|supply| !lakeside.host.objects.stands(*supply))
            );
            assert_eq!(lakeside.wave_status(), STATUS_IN_PROGRESS, "one stands");
            for mob in &first_lost {
                assert_eq!(
                    lakeside.host.aimed.get(mob),
                    Some(&Some(supplies[2])),
                    "the last one"
                );
            }
            // The third breaks: the wave runs on for its delay, then fails as it goes.
            assert!(
                lakeside
                    .host
                    .objects
                    .hurt(supplies[2], SUPPLY_HEALTH, gone_ms)
            );
            let delay_end_ms = gone_ms + SUPPLY_BREAK_MS - TICK_MS;
            lakeside.run(gone_ms, delay_end_ms);
            assert!(lakeside.host.objects.stands(supplies[2]));
            assert_eq!(lakeside.wave_status(), STATUS_IN_PROGRESS);
            lakeside.run(delay_end_ms, delay_end_ms + 3 * TICK_MS);
            assert!(!lakeside.host.objects.stands(supplies[2]));
            assert!(
                lakeside.host.mobs.is_empty(),
                "the failed encounter took its Lost"
            );
            assert_eq!(
                objects_of(&lakeside.host.objects, CART, farm).len(),
                1,
                "it starts again with its cart"
            );
        }

        /// The real Preiddeu Farms defence with two supplies lost: the wave is survived at its
        /// 180 s, Farmer Sneed comes, and his death breaks the whole supply, which goes 3 s later
        /// (Observed: 206.589 to 209.623 s).
        #[test]
        fn the_real_preiddeu_farms_wave_holds_with_one_supply_and_sneed_s_death_breaks_it() {
            let mut lakeside = lakeside_wave();
            let (farm, wave_ms) = (lakeside.farm, lakeside.wave_ms);
            let supplies = supplies(&lakeside.host, farm);
            for supply in &supplies[..2] {
                assert!(lakeside.host.objects.hurt(*supply, u32::MAX, wave_ms));
            }
            let sneed_ms = wave_ms + SUPPLIES_WAVE_MS + TICK_MS;
            lakeside.run(wave_ms, sneed_ms);
            let sneed = mobs_at(&lakeside.host, SNEED_AT);
            assert_eq!(sneed.len(), 1, "Farmer Sneed came");
            assert!(
                lakeside.host.objects.defended_place(supplies[2]).is_some(),
                "whole"
            );
            // The player kills Sneed.
            lakeside.host.mobs.insert(sneed[0], 0);
            let killed_ms = sneed_ms + 2 * TICK_MS;
            lakeside.run(sneed_ms, killed_ms);
            let objects = &lakeside.host.objects;
            assert_eq!(objects.defended_health(supplies[2]), Some(0), "broken");
            assert!(objects.stands(supplies[2]));
            lakeside.run(killed_ms, killed_ms + SUPPLY_BREAK_MS + 2 * TICK_MS);
            assert!(
                !lakeside.host.objects.stands(supplies[2]),
                "gone after its delay"
            );
        }
    }

    /// The test sim: the mobs stand where they spawn, the encounter objects are the table's.
    struct Holdout {
        objects: EncounterObjects,
        mobs: HashMap<u64, u32>,
        next_mob: u64,
        /// Where each mob spawned.
        places: HashMap<u64, Position>,
        /// The attack objective each mob took last ([`ScriptHost::aim`]).
        aimed: HashMap<u64, Option<u64>>,
        /// The time of the tick.
        now_ms: u64,
    }

    impl Holdout {
        fn new(objects: EncounterObjects) -> Self {
            Self {
                objects,
                mobs: HashMap::new(),
                next_mob: 0,
                places: HashMap::new(),
                aimed: HashMap::new(),
                now_ms: 0,
            }
        }
    }

    impl ScriptHost for Holdout {
        fn spawn(
            &mut self,
            _mob: &TargetMob,
            [x, y, z]: [f32; 3],
            _waypoints: Option<&PatrolPath>,
        ) -> Option<u64> {
            self.next_mob += 1;
            self.mobs.insert(self.next_mob, MOB_HEALTH);
            self.places.insert(self.next_mob, Position { x, y, z });
            Some(self.next_mob)
        }

        fn spawn_object(
            &mut self,
            (slice, _): (&str, Option<[u8; nw_world::slice_data::GUID_LEN]>),
            at: [f32; 3],
            yaw_deg: f32,
        ) -> Option<u64> {
            self.objects.spawn(slice, at, yaw_deg)
        }

        fn stands_as_object(&self, slice: &str) -> bool {
            self.objects.stands_as_object(slice)
        }

        fn remove(&mut self, entity: u64) {
            if EncounterObjects::is_object(entity) {
                self.objects.take_down(entity, self.now_ms);
            } else {
                self.mobs.remove(&entity);
            }
        }

        fn defended_place(&self, entity: u64) -> Option<Position> {
            self.objects.defended_place(entity)
        }

        fn aim(&mut self, mob: u64, objectives: &[(u64, Position)]) {
            let Some(at) = self.places.get(&mob).copied() else {
                return;
            };
            let nearest = objectives
                .iter()
                .min_by(|(_, a), (_, b)| a.distance(at).total_cmp(&b.distance(at)))
                .map(|(object, _)| *object);
            self.aimed.insert(mob, nearest);
        }

        // The holdout has no hazard objects: no player takes an area effect here.
        fn afflict(
            &mut self,
            _sphere: ([f32; 3], f32),
            _effects: &[String],
            _source: u64,
            _skip: &[u64],
        ) -> Vec<u64> {
            Vec::new()
        }

        fn end_effects(&mut self, _players: &[u64], _effects: &[String], _: u64) {}

        fn health(&self, entity: u64) -> Option<u32> {
            if EncounterObjects::is_object(entity) {
                return self.objects.stands(entity).then_some(OBJECT_HEALTH);
            }
            self.mobs.get(&entity).copied()
        }

        fn boss_phase(&self, _entity: u64) -> Option<u32> {
            None
        }

        fn pick(&mut self, _below: u32) -> u32 {
            0
        }
    }

    /// The open world encounter of slice `slice` whose root stands at `x`, `y`.
    fn open_world_encounter(layout: &ContentLayout, slice: &str, x: f32, y: f32) -> Encounter {
        let scripts = DungeonScripts::load(layout).expect("scripts");
        scripts
            .game_mode(OPEN_WORLD_LEVEL)
            .expect("open world")
            .encounters
            .iter()
            .find(|encounter| {
                encounter.slice == slice
                    && (encounter.position[0] - x).abs() < 1.0
                    && (encounter.position[1] - y).abs() < 1.0
            })
            .cloned()
            .expect("the retail encounter")
    }

    fn view_at(at: Position) -> ScriptView {
        ScriptView {
            living: vec![at],
            everyone: vec![at],
            present: true,
            ..ScriptView::default()
        }
    }

    const fn new_slot() -> Slot {
        Slot {
            interest: 7,
            new: true,
        }
    }

    fn hex_of(group: &BundleGroup, component: u64) -> String {
        group
            .members
            .iter()
            .find(|member| member.component == component)
            .map(|member| hex::encode(member.encode().expect("encode")))
            .unwrap_or_default()
    }

    /// The root's stage members (components 5 to 10) for a new viewer.
    fn stage_states(roots: &mut EncounterRoots, run: &DungeonRun) -> Vec<String> {
        const FIRST_STAGE_COMPONENT: u64 = 5;
        const LAST_STAGE_COMPONENT: u64 = 10;
        assert!(run.client_status(0).is_some(), "status");
        let group = roots
            .group(ENCOUNTER_ROOT_ENTITY_BASE, new_slot(), &mut HashMap::new())
            .expect("root group");
        (FIRST_STAGE_COMPONENT..=LAST_STAGE_COMPONENT)
            .map(|component| hex_of(&group, component))
            .collect()
    }

    /// The standing objects of asset `asset` near `at`: (number, spawn group).
    fn objects_of(
        objects: &EncounterObjects,
        asset: &str,
        at: Position,
    ) -> Vec<(u64, BundleGroup)> {
        let mut found: Vec<(u64, BundleGroup)> = objects
            .numbers_near(at, RADIUS_M)
            .filter_map(|number| {
                Some((
                    number,
                    objects.group(number, new_slot(), &mut HashMap::new())?,
                ))
            })
            .filter(|(_, group)| {
                matches!(&group.members[0].state, MemberState::GdeMetadata(card)
                    if card.asset.is_some_and(|id| hex::encode(id.id) == asset))
            })
            .collect();
        found.sort_by_key(|(number, _)| *number);
        found
    }

    /// The place and the rotation's z of the position member on `component`.
    fn place_of(group: &BundleGroup, component: u64) -> (f32, f32, u16, u16) {
        let Some(MemberState::Position(PositionInTheWorldReplicatedState {
            position: Some(position),
            rotation: Some(rotation),
            ..
        })) = group
            .members
            .iter()
            .find(|member| member.component == component)
            .map(|member| &member.state)
        else {
            panic!("a position on {component}");
        };
        let RotationComponent::Value(z) = rotation.components[2] else {
            panic!("a turn about the up axis");
        };
        (position.x, position.y, position.z_raw, z)
    }

    /// Ticks `run` from `from_ms` to `to_ms`; each tick shows its statuses on the root, as the
    /// sim's encounter tick does, and ends the gathered objects whose delayed event ended, as
    /// the sim's gather tick does.
    fn run_until(
        run: &mut DungeonRun,
        host: &mut Holdout,
        roots: &mut EncounterRoots,
        view: &ScriptView,
        (from_ms, to_ms): (u64, u64),
    ) {
        let mut now = from_ms;
        while now <= to_ms {
            host.now_ms = now;
            host.objects.tick(now, now);
            run.tick(host, view, &[true], now);
            if let Some((manager, stages)) = run.client_status(0) {
                roots.set(0, true, manager, &stages);
            }
            now += TICK_MS;
        }
    }

    #[test]
    #[ignore = "needs the build 25810808 content files in NW_CONTENT_DIR"]
    fn the_holdout_runs_its_stages_and_spawns_its_one_way_door_as_retail() {
        let layout = repo_layout();
        let encounter = open_world_encounter(&layout, HOLDOUT_SLICE, ROOT_X, ROOT_Y);
        assert_eq!(encounter.stages.len(), STAGES_INTERACT.len());
        let roots_table = TownProps::load(&layout, ENCOUNTER_ROOTS).expect("roots table");
        let objects_table = TownProps::load(&layout, ENCOUNTER_OBJECTS).expect("objects table");
        let mut roots = EncounterRoots::build(&roots_table, std::slice::from_ref(&encounter));
        assert_eq!(roots.len(), 1, "the root of the holdout's slice");
        let root = roots
            .group(ENCOUNTER_ROOT_ENTITY_BASE, new_slot(), &mut HashMap::new())
            .expect("root group");
        let (x, y, _, turn) = place_of(&root, ROOT_POSITION_COMPONENT);
        assert!(
            (x - ROOT_X).abs() < PLACE_M && (y - ROOT_Y).abs() < PLACE_M,
            "{x} {y}"
        );
        assert!(turn.abs_diff(ROOT_ROTATION_Z) <= TURN_STEPS, "{turn}");
        let objects = EncounterObjects::build(&objects_table);
        for slice in [
            "slices/pois/ancient/design/holdout/worldevent_holdout_interactobject_master.dynamicslice",
            "slices/pois/ancient/design/holdout/worldevent_object_holdout_oneway_setup.dynamicslice",
        ] {
            assert!(objects.is_kind(slice), "{slice}");
        }
        let script = LevelScript {
            level: OPEN_WORLD_LEVEL.to_owned(),
            encounters: vec![encounter],
            ..LevelScript::default()
        };
        let mut run = DungeonRun::of_open_world(script, RULES, &|slice| objects.is_kind(slice));
        let mut host = Holdout::new(objects);
        let door_at = Position {
            x: DOOR_X,
            y: DOOR_Y,
            z: DOOR_Z_M,
        };
        let view = view_at(door_at);
        let interact_ms = T0 + SETUP_MS + TICK_MS;
        run_until(&mut run, &mut host, &mut roots, &view, (T0, interact_ms));
        assert_eq!(
            stage_states(&mut roots, &run),
            STAGES_INTERACT,
            "Interact runs"
        );
        let glyphs = objects_of(&host.objects, GLYPH, door_at);
        assert_eq!(glyphs.len(), 1, "the glyph stands");
        assert_eq!(objects_of(&host.objects, SOLID_DOOR, door_at).len(), 1);
        assert!(objects_of(&host.objects, ONE_WAY_DOOR, door_at).is_empty());
        // The player gathers the glyph: it empties and starts its delayed event; a viewer that
        // holds its slot gets the three changed states.
        let glyph = glyphs[0].0;
        host.objects.gathered(glyph, interact_ms);
        let held = Slot {
            interest: new_slot().interest,
            new: false,
        };
        let change = host
            .objects
            .group(glyph, held, &mut HashMap::from([(glyph, 0)]))
            .expect("the gather's change");
        assert_eq!(change.members.len(), GLYPH_GATHERED.len());
        for (component, retail) in GLYPH_GATHERED {
            assert_eq!(hex_of(&change, component), retail, "glyph c{component}");
        }
        let gone_ms = interact_ms + GLYPH_DELAY_MS;
        run_until(
            &mut run,
            &mut host,
            &mut roots,
            &view,
            (interact_ms + TICK_MS, gone_ms - TICK_MS),
        );
        assert!(
            host.objects.stands(glyph),
            "the glyph stands through its delay"
        );
        assert_eq!(
            stage_states(&mut roots, &run),
            STAGES_INTERACT,
            "Interact runs until the glyph goes"
        );
        let holdout_ms = gone_ms + TICK_MS;
        run_until(
            &mut run,
            &mut host,
            &mut roots,
            &view,
            (gone_ms, holdout_ms + TICK_MS),
        );
        assert!(
            !host.objects.stands(glyph),
            "the glyph goes at its delay's end"
        );
        assert_eq!(
            stage_states(&mut roots, &run),
            STAGES_HOLDOUT,
            "Holdout runs"
        );
        assert!(
            objects_of(&host.objects, SOLID_DOOR, door_at).is_empty(),
            "the solid door goes"
        );
        let doors = objects_of(&host.objects, ONE_WAY_DOOR, door_at);
        assert_eq!(doors.len(), 1, "the one-way door spawns");
        let (door, group) = &doors[0];
        assert!(*door >= ENCOUNTER_OBJECT_ENTITY_BASE);
        let bundle = ContentBundle::load(&layout).expect("bundle");
        let row = VariationRows::from_tables(&bundle.tables)
            .row(DOOR_VARIATION_TABLE, DOOR_VARIANT)
            .expect("the door's variant");
        assert_eq!(
            hex_of(group, DOOR_VARIATION_COMPONENT),
            format!("{DOOR_VARIATION_HEAD}{}", hex::encode(variation_body(row)))
        );
        assert_eq!(hex_of(group, DOOR_GATHERABLE_COMPONENT), RETAIL_GATHERABLE);
        assert_eq!(hex_of(group, DOOR_COMPONENT), RETAIL_DOOR);
        let (x, y, z_raw, turn) = place_of(group, DOOR_POSITION_COMPONENT);
        assert!(
            (x - DOOR_X).abs() < PLACE_M && (y - DOOR_Y).abs() < PLACE_M,
            "{x} {y}"
        );
        assert!(z_raw.abs_diff(DOOR_Z_RAW) <= HEIGHT_STEPS, "{z_raw}");
        assert!(turn.abs_diff(DOOR_ROTATION_Z) <= TURN_STEPS, "{turn}");
        let anims = objects_of(&host.objects, DOOR_ANIM, door_at);
        assert_eq!(anims.len(), 1, "the door animation spawns");
        let (x, y, _, turn) = place_of(&anims[0].1, ANIM_POSITION_COMPONENT);
        assert!(
            (x - ANIM_X).abs() < PLACE_M && (y - ANIM_Y).abs() < PLACE_M,
            "{x} {y}"
        );
        assert!(turn.abs_diff(ANIM_ROTATION_Z) <= TURN_STEPS, "{turn}");
        let get_out_ms = holdout_ms + HOLDOUT_MS + TICK_MS;
        run_until(
            &mut run,
            &mut host,
            &mut roots,
            &view,
            (holdout_ms + 2 * TICK_MS, get_out_ms),
        );
        assert_eq!(
            stage_states(&mut roots, &run),
            STAGES_GET_OUT,
            "Get Out runs"
        );
        assert!(host.objects.stands(*door), "the door stays through Get Out");
        let done_ms = get_out_ms + GET_OUT_MS + CLEANUP_MS + TICK_MS;
        run_until(
            &mut run,
            &mut host,
            &mut roots,
            &view,
            (get_out_ms + TICK_MS, done_ms),
        );
        assert_eq!(
            run.client_status(0).map(|(manager, _)| manager),
            Some(STATUS_SUCCEEDED),
            "succeeded"
        );
        assert!(
            host.objects.stands(*door),
            "the door stands until the respawn"
        );
        run_until(
            &mut run,
            &mut host,
            &mut roots,
            &view,
            (done_ms + TICK_MS, done_ms + RESPAWN_MS + TICK_MS),
        );
        assert!(!host.objects.stands(*door), "the door goes at the respawn");
        assert!(
            host.aimed.is_empty(),
            "the holdout's guardians have no structure to attack"
        );
    }

    /// The siren's retail task tree (`Playthrough_Part_18` 4870.045 to 5403.609 s): tasks
    /// 1 and 3 kill objectives, task 5 `EncounterObjectiveSliceSpawned` (0x8745b685, Wave_02)
    /// with container 6 (0xa515dbce), the root at 15, on objectives component 4.
    #[test]
    #[ignore = "needs the build 25810808 content files in NW_CONTENT_DIR"]
    fn the_stronghold_siren_s_objective_has_its_retail_task_tree() {
        const SLICE_SPAWNED: u32 = 0x8745_b685;
        const CONTAINER_6: u32 = 0xa515_dbce;
        const ROOT_INDEX: u8 = 15;
        const OBJECTIVES_COMPONENT: u64 = 4;
        let encounter = open_world_encounter(&repo_layout(), SIREN_SLICE, SIREN_X, SIREN_Y);
        assert_eq!(encounter.objectives_component, Some(OBJECTIVES_COMPONENT));
        let tree = encounter.objective_tasks().expect("tasks");
        assert_eq!(tree.root_index, ROOT_INDEX);
        let third = tree.tasks[2];
        assert_eq!(
            (third.index, third.task, third.container),
            (5, SLICE_SPAWNED, CONTAINER_6)
        );
        assert!(encounter.stages[third.stage].name.starts_with("Wave_02"));
    }

    #[test]
    #[ignore = "needs the build 25810808 content files in NW_CONTENT_DIR"]
    fn the_stronghold_siren_shows_its_root_with_its_two_closed_doors_as_retail() {
        let layout = repo_layout();
        let encounter = open_world_encounter(&layout, SIREN_SLICE, SIREN_X, SIREN_Y);
        assert_eq!(encounter.stages.len(), SIREN_STAGES);
        // its start area has its floor there
        let floor_z = encounter.position[2];
        let roots_table = TownProps::load(&layout, ENCOUNTER_ROOTS).expect("roots table");
        let mut roots = EncounterRoots::build(&roots_table, std::slice::from_ref(&encounter));
        assert_eq!(roots.len(), 1, "the root of the siren's slice");
        let script = LevelScript {
            level: OPEN_WORLD_LEVEL.to_owned(),
            encounters: vec![encounter],
            ..LevelScript::default()
        };
        let mut run = DungeonRun::of_open_world(script, RULES, &|_| false);
        let mut host = Holdout::new(EncounterObjects::default());
        let at = Position {
            x: SIREN_X,
            y: SIREN_Y,
            z: floor_z,
        };
        run_until(
            &mut run,
            &mut host,
            &mut roots,
            &view_at(at),
            (T0, T0 + TICK_MS),
        );
        let (manager, stages) = run.client_status(0).expect("status");
        assert_eq!(manager, STATUS_IN_PROGRESS, "a player near starts it");
        roots.set(0, true, manager, &stages);
        let root = roots
            .group(ENCOUNTER_ROOT_ENTITY_BASE, new_slot(), &mut HashMap::new())
            .expect("root group");
        for (component, retail) in SIREN_DOORS {
            assert_eq!(hex_of(&root, component), retail, "door on {component}");
        }
        let Some(MemberState::Position(PositionInTheWorldReplicatedState {
            position: Some(position),
            ..
        })) = root
            .members
            .iter()
            .find(|member| member.component == ROOT_POSITION_COMPONENT)
            .map(|member| &member.state)
        else {
            panic!("a position");
        };
        assert!((position.x - SIREN_X).abs() < PLACE_M, "{}", position.x);
        assert!((position.y - SIREN_Y).abs() < PLACE_M, "{}", position.y);
        assert!(
            position.z_raw.abs_diff(SIREN_Z_RAW) <= HEIGHT_STEPS,
            "{}",
            position.z_raw
        );
    }
}
