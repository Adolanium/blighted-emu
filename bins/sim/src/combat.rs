// SPDX-License-Identifier: AGPL-3.0-or-later
//! Combat in a `sim` (M6-A spec sections 7 and 8).

use std::sync::Arc;

use nw_bus::{BusId, Hit};
use nw_content::combat::CombatData;

use crate::mob_ai::MobAi;
use crate::mobs::VitalsSpawn;
use crate::player_scripts::PlayerScripts;

/// Why an attack did not happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AttackRefusal {
    /// The connection has no player in the world.
    #[error("no player on this connection")]
    NotInWorld,
    /// The attacker is dead.
    #[error("the attacker is dead")]
    Dead,
    /// No such target here (players are no targets: there is no PvP in M6-A).
    #[error("no such target")]
    UnknownTarget,
    /// The target is dead.
    #[error("the target is dead")]
    TargetDead,
    /// The target takes no hits now (a boss in its intro, [`crate::mobs::Mobs::set_invulnerable`]).
    #[error("the target takes no hits")]
    Invulnerable,
    /// The target walks back to its spawn and takes no damage.
    #[error("the target is returning")]
    Returning,
    /// The attack is not one of the weapon's.
    #[error("not an attack of the weapon")]
    NotWeaponAttack,
    /// The target is out of reach (parent spec section 9: range).
    #[error("out of reach")]
    OutOfReach,
    /// Attacks come faster than the weapon allows (parent spec section 9: attack rate).
    #[error("faster than the weapon allows")]
    TooFast,
    /// The shot has no aim: the client sent no view and holds no lock-on.
    #[error("no aim")]
    NoAim,
    /// The weapon has no shot loaded.
    #[error("no shot loaded")]
    NoAmmo,
    /// The target fights on the attacker's side: an Outpost Rush summon of the attacker's team
    /// ([`crate::mob_ai::TreeMind::spares`]).
    #[error("the target is on the attacker's side")]
    OwnSide,
}

impl AttackRefusal {
    /// The metric label.
    pub const fn reason(&self) -> &'static str {
        match self {
            Self::NotInWorld => "not_in_world",
            Self::Dead => "dead",
            Self::UnknownTarget => "unknown_target",
            Self::TargetDead => "target_dead",
            Self::Invulnerable => "target_invulnerable",
            Self::Returning => "returning",
            Self::NotWeaponAttack => "not_weapon_attack",
            Self::OutOfReach => "out_of_reach",
            Self::TooFast => "too_fast",
            Self::NoAim => "no_aim",
            Self::NoAmmo => "no_ammo",
            Self::OwnSide => "own_side",
        }
    }
}

/// Why a respawn request did not respawn (M6-B spec section 8.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RespawnRefusal {
    /// The connection has no player in the world.
    #[error("no player on this connection")]
    NotInWorld,
    /// The player is alive.
    #[error("the player is not dead")]
    NotDead,
    /// The player died less than `min_respawn_ms` ago.
    #[error("too soon after the death")]
    TooSoon,
    /// The player is in an arena match: the match stands the dead up between rounds (Inferred:
    /// no retail arena death respawned).
    #[error("the arena match stands the player up")]
    InArenaMatch,
}

impl RespawnRefusal {
    /// The metric label.
    pub const fn reason(&self) -> &'static str {
        match self {
            Self::NotInWorld => "not_in_world",
            Self::NotDead => "not_dead",
            Self::TooSoon => "too_soon",
            Self::InArenaMatch => "in_arena_match",
        }
    }
}

/// A hit for the sim that owns the target (M6-A spec section 7.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteHit {
    /// The sim that owns the target.
    pub owner: BusId,
    /// The hit.
    pub hit: Hit,
}

/// What a hit did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttackOutcome {
    /// The target lost `amount` of health.
    Hit {
        /// The target.
        target: u64,
        /// Health taken.
        amount: u32,
    },
    /// The hit killed the target.
    Killed {
        /// The target.
        target: u64,
    },
    /// The target belongs to another sim; the hit goes there.
    Remote(RemoteHit),
    /// The attack happened and hit nothing: a melee swing whose damage window closed with no
    /// living, not returning mob in its shapes, or a shot whose line met none. It is still a
    /// swing: the client's action goes to its own state and to the other players' views, and
    /// attacks cost no stamina (run 13: 34 swings at nothing were counted as refused).
    Missed,
}

impl AttackOutcome {
    /// The metric label.
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Hit { .. } => "hit",
            Self::Killed { .. } => "killed",
            Self::Remote(_) => "remote",
            Self::Missed => "missed",
        }
    }
}

/// What combat needs from the configuration and the datasheets.
#[derive(Debug, Clone)]
pub struct CombatSettings {
    /// The combat rows.
    pub data: Arc<CombatData>,
    /// The vitals spawns of the level.
    pub spawns: Arc<[VitalsSpawn]>,
    /// The mob AI: the trees and slices of the game's own data.
    pub ai: Arc<MobAi>,
    /// The script of every player.
    pub scripts: Arc<PlayerScripts>,
    /// A player this near wakes a mob.
    pub wake_radius_m: f32,
    /// An awake mob without a target and with no player near for this long falls asleep.
    pub sleep_after_ms: u64,
    /// A player's melee reach in an attack request without a swing (`SimWorld::attack`).
    pub attack_reach_m: f32,
    /// Time from a mob's death to its respawn.
    pub mob_respawn_ms: u64,
    /// Whether a dead world mob comes back after its respawn time: `true` from the config, set
    /// to `false` for an expedition's instance sim at its start
    /// ([`crate::config::SimConfig::world_mobs_respawn`]).
    pub world_mobs_respawn: bool,
    /// Share of a player's damage that mob armor takes off.
    pub armor_share: f64,
    /// Extra reach allowed for lag.
    pub reach_margin_m: f32,
    /// Shortest time between two attacks of a player.
    pub min_attack_interval_ms: u64,
    /// Shortest time from a player's death to a respawn on its request.
    pub min_respawn_ms: u64,
    /// Seed of the combat dice.
    pub seed: u64,
    /// The `u32` of a mob's spawn card `AssetId` (M6-B spec section 5.4).
    pub asset_sub_id: u32,
    /// Times a mob type's `LootDropChance` ([`crate::config::CombatConfig::loot_drop_multiplier`]).
    pub loot_drop_multiplier: f64,
    /// The share of dropped items that keep each rarity
    /// ([`crate::config::CombatConfig::rarity_scales`]).
    pub loot_rarity_scales: nw_content::perks::RarityScales,
    /// The block of entity numbers of the mobs this sim makes beside its level spawns
    /// ([`crate::config::SimConfig::mob_id_block`]).
    pub mob_id_block: u16,
}

/// Hand-made combat rows for tests (feature `test-util`).
#[cfg(any(test, feature = "test-util"))]
pub mod test_support {
    use std::sync::{Arc, OnceLock};

    use nw_content::combat::{
        AttackRow, CombatData, CombatRows, CombatSource, DamageCategory, Impact, ImpactRow,
        LevelRow, MobType, WeaponRow,
    };
    use nw_content::fragment_states::FragmentStates;
    use nw_content::gameplay_config::KeyStack;
    use nw_content::player_abilities::{FragmentShield, PlayerAbilities};
    use nw_content::player_attacks::{AttackKind, PlayerAttacks, stance_key};
    use nw_content::player_cage::PlayerCage;
    use nw_content::player_slayer::PlayerSlayer;

    use crate::player_content::TUTORIAL_SWORD;
    use crate::player_scripts::{PlayerScripts, ScriptSource};

    /// The vitals id of the test mob type.
    pub const TEST_MOB: &str = "Test_Boar";
    /// The level of the test spawns.
    pub const TEST_LEVEL: u32 = 20;
    /// The test player's max health.
    pub const TEST_PLAYER_HEALTH: u32 = 856;
    /// Base health of the test level.
    pub const TEST_LEVEL_HEALTH: f64 = 1000.0;
    /// Base damage of the test level.
    pub const TEST_LEVEL_DAMAGE: f64 = 100.0;
    /// Base damage of the test sword.
    pub const TEST_SWORD_DAMAGE: f64 = 64.0;
    /// The test sword's stance (its retail `MannequinTag`).
    pub const TEST_SWORD_STANCE: &str = "1H_Melee,Sword";
    /// A mob weapon item with the test ranged profile (`mob_ai::test_support`).
    pub const TEST_RANGED_ITEM: &str = "Test_Mob_Crossbow";
    /// The weapon row of [`TEST_RANGED_ITEM`].
    const TEST_RANGED_WEAPON: &str = "Test_Mob_CrossbowT1";
    /// The player attack table of the retail paks (`content-tool player-attacks`, build
    /// 25810808).
    pub const TEST_PLAYER_ATTACKS: &str =
        include_str!("world/testdata/player-attacks-25810808.json");
    /// The slayer sequence table mined from the same build's ledgers.
    pub const TEST_PLAYER_SEQUENCES: &str =
        include_str!("world/testdata/player-sequences-25810808.json");

    /// The retail player attack table.
    pub fn test_player_attacks() -> PlayerAttacks {
        PlayerAttacks::parse(TEST_PLAYER_ATTACKS).expect("player attack table")
    }

    /// The retail slayer sequence table.
    pub fn test_player_sequences() -> nw_content::player_sequences::PlayerSequences {
        nw_content::player_sequences::PlayerSequences::parse(TEST_PLAYER_SEQUENCES)
            .expect("player sequence table")
    }

    /// The installed tables of the player script runner, read once for all tests.
    struct RunnerTables {
        cage: Arc<PlayerCage>,
        states: Arc<FragmentStates>,
        abilities: PlayerAbilities,
        slayer: Arc<PlayerSlayer>,
    }

    /// The fragment that a layer's `sequence` plays; empty for a layer at rest or a sequence of no
    /// known fragment.
    pub fn fragment_of(sequence: Option<u32>) -> String {
        sequence
            .and_then(|sequence| runner_tables().slayer.fragment_name(sequence))
            .unwrap_or_default()
            .to_owned()
    }

    /// The runner tables of the repo layout (`player-cage`, `fragment-states`,
    /// `player-abilities`, `player-slayer`), as the sim reads them at its start.
    fn runner_tables() -> &'static RunnerTables {
        static TABLES: OnceLock<RunnerTables> = OnceLock::new();
        TABLES.get_or_init(|| {
            let layout = nw_content::layout::repo_layout();
            RunnerTables {
                cage: Arc::new(PlayerCage::load(&layout).expect("player grid")),
                states: Arc::new(FragmentStates::load(&layout).expect("fragment states")),
                abilities: PlayerAbilities::load(&layout).expect("player abilities"),
                slayer: Arc::new(PlayerSlayer::load(&layout).expect("player slayer")),
            }
        })
    }

    /// The players' script of the installed table, shared by all tests of a process: with the
    /// input names of the retail ability table, no remote config and no component rows.
    pub fn test_scripts() -> Arc<PlayerScripts> {
        static SCRIPTS: OnceLock<Arc<PlayerScripts>> = OnceLock::new();
        Arc::clone(SCRIPTS.get_or_init(|| {
            Arc::new(PlayerScripts::new(ScriptSource {
                layout: nw_content::layout::repo_layout(),
                inputs: runner_tables().abilities.inputs.clone(),
                stack_config: KeyStack::default(),
                tables: Arc::default(),
            }))
        }))
    }

    /// `data` with the installed runner tables ([`runner_tables`]): its players play the game's
    /// action lists, as in the sim. Its sequence table keeps its rows.
    pub fn with_runner_tables(data: CombatData) -> CombatData {
        let tables = runner_tables();
        let sequences = data
            .player_sequences()
            .clone()
            .with_slayer(Arc::clone(&tables.slayer));
        data.with_player_abilities(tables.abilities.clone())
            .with_player_cage(Arc::clone(&tables.cage), Arc::clone(&tables.states))
            .with_player_sequences(sequences)
    }

    /// The fragments of the dodge rolls.
    const ROLL_FRAGMENT_PREFIX: &str = "Dodge_Roll";
    /// The end of a roll's `Invulnerability` clip, ms after the roll starts.
    pub const ROLL_SHIELD_END_MS: u64 = 500;

    /// `data` whose roll rows (`Dodge_Roll`, `_Fast` and `_Slow`) carry the roll's
    /// `Invulnerability` clip of the client data, 0 to 0.5 s with the immune text (`player.adb`,
    /// build 25810808; [`FragmentShield`]): an installed table built by a content tool that kept
    /// no such clip has none.
    pub fn with_roll_shields(data: CombatData) -> CombatData {
        let mut cage = PlayerCage::clone(data.player_cage());
        for row in cage
            .lists
            .iter_mut()
            .flat_map(|list| list.list.fragments.iter_mut())
            .filter(|row| row.name.starts_with(ROLL_FRAGMENT_PREFIX))
        {
            row.shields = vec![FragmentShield {
                start_ms: 0,
                end_ms: Some(ROLL_SHIELD_END_MS),
                shows_immune: true,
            }];
        }
        let states = Arc::clone(data.fragment_states());
        data.with_player_cage(Arc::new(cage), states)
    }

    /// Rows with the default config ids: one plain mob type, one level, the sword, the player,
    /// and a row of coefficient 1 in the player's table for every basic attack of the retail
    /// stances ([`test_player_attacks`]); its players run through the installed script runner
    /// tables, as in the sim ([`with_runner_tables`]).
    pub fn test_data() -> CombatData {
        test_data_of(test_source())
    }

    /// [`test_data`] of the rows of `source` ([`test_source`] with rows added).
    pub fn test_data_of(source: CombatSource) -> CombatData {
        with_runner_tables(
            CombatData::build(source, &CombatRows::default())
                .expect("test combat data")
                .with_player_attacks(test_player_attacks()),
        )
    }

    /// The impact of a row that pulls `metres`, whatever the hit's outcome.
    pub fn pulling(metres: f64) -> ImpactRow {
        let pull = Impact {
            push_m: [0.0, -metres, 0.0],
            ..Impact::default()
        };
        ImpactRow {
            index: 0,
            hit: pull,
            blocked: pull,
            crit: pull,
        }
    }

    /// The source of [`test_data`], for tests that add rows. The starter sword that every test
    /// player wears ([`TUTORIAL_SWORD`]) is a [`SWORD`] of the test sword's row: its item class
    /// puts the sword's action lists on.
    pub fn test_source() -> CombatSource {
        let rows = CombatRows::default();
        CombatSource {
            base_types: vec![(TEST_MOB.to_owned(), MobType::PLAIN)],
            levels: vec![(
                TEST_LEVEL,
                LevelRow {
                    base_max_health: TEST_LEVEL_HEALTH,
                    base_damage: TEST_LEVEL_DAMAGE,
                    physical_armor_rating: 0.0,
                    elemental_armor_rating: 0.0,
                    gear_score: 0,
                },
            )],
            weapons: vec![(
                rows.weapon_id.clone(),
                WeaponRow {
                    base_damage: TEST_SWORD_DAMAGE,
                    crit_chance: 0.0,
                    crit_multiplier: 1.0,
                    scaling: [0.0; nw_content::character_points::ATTRIBUTE_COUNT],
                    spread_shot: false,
                    max_loaded_ammo: 0,
                    reload_ms: 0,
                    stance: stance_key(TEST_SWORD_STANCE),
                    block_stamina_damage: 0.0,
                    block_stability: 0.0,
                    ranged_block: None,
                    stagger_damage: 0.0,
                },
            )],
            attacks: test_attack_rows(&rows.damage_table)
                .into_iter()
                .chain([test_mob_row()])
                .collect(),

            player_health: vec![(rows.player_vitals_id.clone(), TEST_PLAYER_HEALTH)],
            item_stats: vec![
                (TEST_RANGED_ITEM.to_owned(), TEST_RANGED_WEAPON.to_owned()),
                (TUTORIAL_SWORD.to_owned(), rows.weapon_id.clone()),
            ],
            item_classes: vec![(TUTORIAL_SWORD.to_owned(), SWORD.item_class.to_owned())],
            weapon_tags: vec![(rows.weapon_id.clone(), TEST_SWORD_STANCE.to_owned())],
            ranged_profiles: vec![(
                TEST_RANGED_WEAPON.to_owned(),
                crate::mob_ai::test_support::TEST_RANGED_PROFILE.to_owned(),
            )],
            ..CombatSource::default()
        }
    }

    /// The row of the test mob's damage window, of coefficient 1 (`mob_ai::test_support`).
    fn test_mob_row() -> AttackRow {
        AttackRow {
            damage_id: crate::mob_ai::test_support::TEST_MOB_ROW.to_owned(),
            coefficient: 1.0,
            can_crit: false,
            threat: 0,
            damage_type: None,
            table: crate::mob_ai::test_support::TEST_MOB_TABLE.to_owned(),
            block_stamina_mod: 0.0,
            blockable: true,
            category: DamageCategory::Physical,
            affix: None,
            backstab: true,
            headshot: true,
            rune_charge: nw_content::combat::RuneChargeRow::default(),
            power_level: 0,
            hit_stun: 0,
            creature_hit_stun: 0,
            stagger_mod: 0.0,
            stun_breakout: 0.0,
            forced: false,
            impact: ImpactRow::default(),
        }
    }

    /// A row of coefficient 1 in `table` for the damage row of every basic attack of the retail
    /// stances.
    fn test_attack_rows(table: &str) -> Vec<AttackRow> {
        let stances: Vec<nw_content::player_attacks::Stance> =
            serde_json::from_str(TEST_PLAYER_ATTACKS).expect("player attack table");
        let mut ids: Vec<String> = stances
            .iter()
            .flat_map(|stance| {
                [AttackKind::Light, AttackKind::Heavy, AttackKind::Charged]
                    .into_iter()
                    .filter_map(|kind| Some(stance.attack(kind)?.damage_row.clone()))
            })
            .collect();
        ids.sort();
        ids.dedup();
        ids.into_iter()
            .map(|damage_id| AttackRow {
                damage_id,
                coefficient: 1.0,
                // The test sword never crits by its chance (0); a hit from behind does.
                can_crit: true,
                threat: 0,
                damage_type: None,
                table: table.to_owned(),
                block_stamina_mod: 0.0,
                blockable: true,
                category: DamageCategory::Physical,
                affix: None,
                backstab: true,
                headshot: true,
                rune_charge: nw_content::combat::RuneChargeRow::default(),
                power_level: 0,
                hit_stun: 0,
                creature_hit_stun: 0,
                stagger_mod: 0.0,
                stun_breakout: 0.0,
                forced: false,
                impact: ImpactRow::default(),
            })
            .collect()
    }

    /// A player weapon of the tests: the `ItemClass` cell of its items (`MasterItemDefinitions`:
    /// its action lists are on for its classes), the `MannequinTag` of its stance, the shots it
    /// holds loaded with their reload time (none for a weapon without ammo), and whether it fires
    /// spread shots.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Weapon {
        /// The `ItemClass` cell (`Weapon+EquippableMainHand+Sword+Melee`).
        pub item_class: &'static str,
        /// The stance tags (`MannequinTag`: `1H_Melee`, `Sword`).
        pub tags: &'static [&'static str],
        /// The shots it holds loaded (`MaxLoadedAmmo`).
        pub shots: u8,
        /// When it is loaded again after its last shot, ms (`AutoReloadAmmoSeconds`).
        pub reload_ms: u64,
        /// It fires spread shots by their own request, not by its attack key
        /// (`RangedAttackProfile` `Blunderbuss`: [`nw_content::combat::WeaponRow::spread_shot`]).
        pub spread_shot: bool,
    }

    impl Weapon {
        /// A weapon of `item_class` and stance `tags`, with no ammo and no spread shots.
        pub const fn new(item_class: &'static str, tags: &'static [&'static str]) -> Self {
            Self {
                item_class,
                tags,
                shots: 0,
                reload_ms: 0,
                spread_shot: false,
            }
        }

        /// This weapon with `shots` loaded, loaded again `reload_ms` after the last shot.
        pub const fn loaded(self, shots: u8, reload_ms: u64) -> Self {
            Self {
                shots,
                reload_ms,
                ..self
            }
        }

        /// This weapon firing spread shots ([`Weapon::spread_shot`]).
        pub const fn with_spread_shots(self) -> Self {
            Self {
                spread_shot: true,
                ..self
            }
        }

        /// Its weapon tree: the weapon kind of its item class cell (`LifeStaff`).
        pub fn tree(&self) -> &'static str {
            self.item_class.split('+').nth(2).unwrap_or_default()
        }

        /// Its item classes, as the lists name them.
        pub fn classes(&self) -> Vec<String> {
            self.item_class.split('+').map(str::to_owned).collect()
        }

        /// Its stance's key in the player attack table ([`stance_key`]).
        pub fn stance(&self) -> u32 {
            stance_key(&self.tags.join(","))
        }

        /// The player weapon of the stance `tags` (a `MannequinTag` cell, any case and order).
        pub fn of_stance(tags: &str) -> Option<Self> {
            let wanted = stance_key(tags);
            WEAPONS.into_iter().find(|weapon| weapon.stance() == wanted)
        }
    }

    /// The player weapons: the `ItemClass` cell of their items and the `MannequinTag` of their
    /// stances. Observed (content bundle 25810808, `MasterItemDefinitions` and
    /// `WeaponItemDefinitions`; the bows `BowT1` to `BowT5`: `Bow,LongBow`).
    pub const SWORD: Weapon = Weapon::new(
        "Weapon+EquippableMainHand+Sword+Melee",
        &["1H_Melee", "Sword"],
    );
    /// The rapier.
    pub const RAPIER: Weapon = Weapon::new(
        "Weapon+EquippableMainHand+Rapier+Melee",
        &["1H_Melee", "Rapier"],
    );
    /// The hatchet: one load and no reload time (retail hatchets: `MaxLoadedAmmo` 1, no
    /// `AutoReloadAmmoSeconds`).
    pub const HATCHET: Weapon = Weapon::new(
        "Weapon+EquippableMainHand+Hatchet+Melee",
        &["1H_Melee", "Axe", "Throwable"],
    )
    .loaded(1, 0);
    /// The flail.
    pub const FLAIL: Weapon = Weapon::new(
        "Weapon+EquippableMainHand+Flail+Melee",
        &["1H_Melee", "Flail"],
    );
    /// The spear.
    pub const SPEAR: Weapon = Weapon::new(
        "Weapon+EquippableTwoHand+Spear+Melee",
        &["2H_Melee", "Spear", "Throwable"],
    );
    /// The great axe.
    pub const GREAT_AXE: Weapon = Weapon::new(
        "Weapon+EquippableTwoHand+2HAxe+Melee",
        &["2H_Melee", "GreatAxe"],
    );
    /// The war hammer.
    pub const WAR_HAMMER: Weapon = Weapon::new(
        "Weapon+EquippableTwoHand+2HHammer+Melee",
        &["2H_Melee", "Warhammer"],
    );
    /// The great sword.
    pub const GREAT_SWORD: Weapon = Weapon::new(
        "Weapon+EquippableTwoHand+GreatSword+Melee",
        &["2H_Melee", "GreatSword"],
    );
    /// The bow.
    pub const BOW: Weapon = Weapon::new("Weapon+EquippableTwoHand+Bow+Ranged", &["Bow", "LongBow"]);
    /// The musket: one load and no reload time (retail `MusketT2` to `MusketT5`:
    /// `MaxLoadedAmmo` 1, no `AutoReloadAmmoSeconds`); its action list's reload holds its next
    /// shot (`ReloadRequired`, `playeractions_firearms.actionlist`).
    pub const MUSKET: Weapon = Weapon::new(
        "Weapon+EquippableTwoHand+Musket+Ranged",
        &["2H_Ranged", "Rifle"],
    )
    .loaded(1, 0);
    /// The blunderbuss: two loads, loaded again 1.46 s after the second shot, and spread shots
    /// (retail `BlunderbussT2`: `RangedAttackProfile` `Blunderbuss`).
    pub const BLUNDERBUSS: Weapon = Weapon::new(
        "Weapon+EquippableTwoHand+Blunderbuss+Ranged",
        &["2H_Ranged", "Blunderbuss"],
    )
    .loaded(2, 1_460)
    .with_spread_shots();
    /// The fire staff.
    pub const FIRE_STAFF: Weapon = Weapon::new(
        "Weapon+EquippableMainHand+FireStaff+Magic",
        &["MagicStaff", "Fire"],
    );
    /// The life staff.
    pub const LIFE_STAFF: Weapon = Weapon::new(
        "Weapon+EquippableMainHand+LifeStaff+Magic",
        &["MagicStaff", "Heal"],
    );
    /// The ice gauntlet.
    pub const ICE_GAUNTLET: Weapon = Weapon::new(
        "Weapon+EquippableMainHand+IceMagic+Magic",
        &["MagicGauntlet", "Ice"],
    );
    /// The void gauntlet.
    pub const VOID_GAUNTLET: Weapon = Weapon::new(
        "Weapon+EquippableMainHand+VoidGauntlet+Magic",
        &["MagicGauntlet", "VoidGauntlet"],
    );
    /// Every player weapon.
    pub const WEAPONS: [Weapon; 15] = [
        SWORD,
        RAPIER,
        HATCHET,
        FLAIL,
        SPEAR,
        GREAT_AXE,
        WAR_HAMMER,
        GREAT_SWORD,
        BOW,
        MUSKET,
        BLUNDERBUSS,
        FIRE_STAFF,
        LIFE_STAFF,
        ICE_GAUNTLET,
        VOID_GAUNTLET,
    ];
}

#[cfg(test)]
pub(crate) mod tests {
    use super::test_support::test_data;
    use super::*;
    use crate::config::tests::committed;

    /// The committed config's combat settings on the test rows.
    pub(crate) fn test_combat() -> CombatSettings {
        committed().combat_settings(
            Arc::new(test_data()),
            Arc::from([]),
            test_mob_ai(),
            crate::combat::test_support::test_scripts(),
        )
    }

    /// The test AI: the test mob type runs the test tree (`mob_ai::test_support`).
    pub(crate) fn test_mob_ai() -> Arc<crate::mob_ai::MobAi> {
        Arc::new(crate::mob_ai::test_support::test_ai(&[
            super::test_support::TEST_MOB,
        ]))
    }

    /// [`test_mob_ai`] whose slice has the stagger
    /// ([`crate::mob_ai::test_support::test_stagger_ai_data`]).
    pub(crate) fn test_stagger_mob_ai() -> Arc<crate::mob_ai::MobAi> {
        Arc::new(crate::mob_ai::test_support::test_ai_with(
            crate::mob_ai::test_support::test_stagger_ai_data(),
            &[super::test_support::TEST_MOB],
        ))
    }

    use nw_content::player_attacks::{AttackHit, AttackKind, BasicAttack, Stance, stance_key};

    fn stance(tags: &str) -> Stance {
        super::test_support::test_player_attacks()
            .stance(stance_key(tags))
            .cloned()
            .unwrap_or_else(|| panic!("stance {tags}"))
    }

    fn attack(tags: &str, kind: AttackKind) -> BasicAttack {
        stance(tags)
            .attack(kind)
            .cloned()
            .unwrap_or_else(|| panic!("{tags} {kind:?}"))
    }

    fn window(tags: &str, kind: AttackKind) -> [u64; 2] {
        match attack(tags, kind).hit {
            AttackHit::Melee { window_ms, .. } => window_ms,
            hit => panic!("{tags} {kind:?}: {hit:?}"),
        }
    }

    #[test]
    fn the_retail_table_has_the_damage_windows_of_the_attach_databases() {
        // `playermaleanims_{1h,2h}_meleeattach.adb`, `CAGE-Damage` clips (combat audit).
        assert_eq!(window("1H_Melee,Sword", AttackKind::Light), [333, 433]);
        assert_eq!(window("1H_Melee,Flail", AttackKind::Light), [167, 233]);
        assert_eq!(window("2H_Melee,GreatAxe", AttackKind::Heavy), [433, 567]);
        assert_eq!(window("2H_Melee,GreatSword", AttackKind::Heavy), [233, 333]);
        assert_eq!(window("1H_Melee,Rapier", AttackKind::Charged), [200, 500]);
        assert_eq!(window("2H_Melee,Warhammer", AttackKind::Light), [400, 533]);
        assert_eq!(
            attack("2H_Melee,GreatSword", AttackKind::Charged).damage_row,
            "GreatSword_HeavyAttack1"
        );
        assert_eq!(
            attack("1H_Melee,Sword", AttackKind::Charged).damage_row,
            "1H_Sword_Attack2_Charged"
        );
        // The homing of the greatsword's light attack (`player_greatsword.adb`).
        let AttackHit::Melee {
            homing: Some(homing),
            ..
        } = attack("2H_Melee,GreatSword", AttackKind::Light).hit
        else {
            panic!("a homing melee attack");
        };
        assert_eq!(
            (homing.radius_m, homing.max_angle_deg, homing.height_m),
            (4.5, 60.0, 5.0)
        );
    }

    #[test]
    fn the_retail_table_has_the_holds_dodges_and_uses_of_the_player_databases() {
        // `Attack_Start_Charge` of `player_<weapon>.adb`: heavy from 333 ms, charged at 667 ms;
        // the flail charges at 500 ms.
        let sword = stance("1H_Melee,Sword");
        assert_eq!(
            (sword.heavy_from_ms, sword.charged_at_ms),
            (Some(333), Some(667))
        );
        assert_eq!(stance("1H_Melee,Flail").charged_at_ms, Some(500));
        // `Use` `UsePaperdollItem`: a potion at 333 ms, a drink, food and a bandage at 1000 ms.
        assert_eq!(sword.use_effect_ms("Potion"), Some(333));
        for tag in ["Drink", "Eat", "Bandage"] {
            assert_eq!(sword.use_effect_ms(tag), Some(1_000), "{tag}");
        }
    }

    #[test]
    fn the_retail_table_has_the_ranged_attacks_of_the_database_and_slices() {
        // `rangedattackdatabase.radb` and the projectile slices.
        let AttackHit::Projectile {
            fire_ms,
            range_m,
            radius_m,
            flight,
        } = attack("Bow,LongBow", AttackKind::Light).hit
        else {
            panic!("an arrow");
        };
        assert_eq!((fire_ms, range_m, radius_m), (400, 100.0, 0.15));
        assert_eq!(
            (
                flight.base_speed_mps,
                flight.gravity_mps2,
                flight.lifetime_s
            ),
            (100.0, 9.8, 10.0)
        );
        let AttackHit::Projectile {
            range_m, flight, ..
        } = attack("2H_Ranged,Rifle", AttackKind::Light).hit
        else {
            panic!("a musket shot");
        };
        assert_eq!((range_m, flight.base_speed_mps), (125.0, 250.0));
        assert_eq!(
            attack("2H_Ranged,Blunderbuss", AttackKind::Light).hit,
            AttackHit::HitScan {
                fire_ms: 200,
                range_m: 14.0
            }
        );
        let AttackHit::Projectile {
            range_m, radius_m, ..
        } = attack("MagicGauntlet,Ice", AttackKind::Light).hit
        else {
            panic!("an ice bolt");
        };
        assert_eq!((range_m, radius_m), (50.0, 0.15));
        assert_eq!(
            attack("MagicStaff,Fire", AttackKind::Light).damage_row,
            "Firestaff_PrimaryAttackC1"
        );
    }
}
