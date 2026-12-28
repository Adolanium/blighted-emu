// SPDX-License-Identifier: AGPL-3.0-or-later
//! Drives a player of the installed content through its keys: what the player's Slayer script does
//! with each, as the client would see it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use bevy_ecs::entity::Entity;
use nw_content::ContentBundle;
use nw_content::character_points::PointRule;
use nw_content::combat::CombatData;
use nw_content::gameplay_config::{GameplayConfig, KeyStack};
use nw_content::kill_rewards::KillRewards;
use nw_content::layout::repo_layout;
use nw_content::player_abilities::PlayerAbilities;
use nw_content::player_attacks::PlayerAttacks;
use nw_content::player_slayer::PlayerSlayer;
use nw_formats::objectstream::lowercase_crc32;
use nw_messages::alc::LookDir;
use nw_messages::mount::MountClientMsg;
use nw_messages::paperdoll::slot;
use nw_messages::{
    BundleMember, COOLDOWNS_COMPONENT, ClientControls, ClientInputMsg, ClientKey, EntitySlots,
    FacetHeader, InputDevice, InputRecord, MOUNT_FACET, MemberState, ReplicatedList, SlotRead,
    SlotUpdate,
};
use nw_sim_core::movement::{Ground, Position};
use nw_sim_core::slayer_script::components::{ComponentTables, PlayerHit};
use nw_world::WorldFile;

use super::gathering::tests::{place_nodes, request};
use super::gear::ItemReason;
use super::level_flow::AchievementRules;
use super::members::own_state_counter;
use super::progression::Masteries;
use super::status_effects::{OwnRecord, PLAIN_POTENCY};
use super::tests::{
    CELL_M, MANY, MAX_PLAYERS, NOW, bundle_in, camera_record, connection, join, own_members,
    settings, table, test_spawn, world_with_combat,
};
use super::{
    Body, HandoffStart, Outgoing, Player, REPLICATION_CHANNEL, SimWorld, Vitals, WorldSettings,
    gear,
};
use crate::combat::CombatSettings;
use crate::mob_ai::MobAi;
use crate::mobs::VitalsSpawn;
use crate::player_content::PlayerContent;
use crate::player_scripts::{PlayerScripts, ScriptSource};

mod cut_input;
mod horse;
mod movement_replay;
mod side_by_side;
mod sim_line;
mod trial_floor;
mod vampire_meal;

const PLAYER: u64 = 1;
/// Where a mob stands, on x: in a cell of this sim, far from its borders; and the player that
/// looks at it.
const MOB_X: f32 = CELL_M / 2.0;
const PLAYER_X: f32 = MOB_X + 2.0;
const MOB: &str = "Wolf_Timber_12MB10c";
/// A level at which its bites do not kill the player.
const MOB_LEVEL: u32 = 1;
/// Toward the mob.
const VIEW: LookDir = LookDir {
    yaw: std::f32::consts::FRAC_PI_2,
    pitch: 0.0,
};
const FLOOR_M: f32 = 50.0;
const FRAME_MS: u64 = 33;
const FRAME_S: f32 = 0.033;
/// How far the server clock (ms since 2000-01-01) is past the sim's, which starts with the sim: the
/// first record of a retail cooldown (`nw_messages::cooldowns`).
const SERVER_AHEAD_MS: u64 = 846_279_677_606;
/// The records of a tap of a key, and of a hold that charges.
const TAP: usize = 4;
const HOLD: usize = 40;
/// The records in which any action ends.
const REST: usize = 90;
const POINT_LEVEL: u16 = 1;
/// The record's flags of a player who calls a mount, and of one who rides.
const SUMMONING_FLAG_BIT: u32 = 21;
const RIDING_FLAG_BIT: u32 = 22;
/// The mount of a new rider.
const HORSE: &str = "Mount_Horse_1";
/// The light attacks of a chain, and the records between two.
const CHAIN: usize = 4;
const CHAIN_REST: usize = 14;

/// A flat floor at a height, with road everywhere or nowhere.
struct Floor {
    height_m: f32,
    road_share: f32,
}

impl Floor {
    const fn at(height_m: f32) -> Self {
        Self {
            height_m,
            road_share: 0.0,
        }
    }
}

impl Ground for Floor {
    fn height_at(&self, _: f32, _: f32) -> Option<f32> {
        Some(self.height_m)
    }

    fn road_share(&self, _: f32, _: f32) -> f32 {
        self.road_share
    }

    fn blocked(&self, _: Position, _: Position) -> bool {
        false
    }
}

/// A floor that rises along x.
#[derive(Clone, Copy)]
struct Slope {
    rise: f32,
}

impl Slope {
    fn height_m(self, x: f32) -> f32 {
        FLOOR_M + self.rise * (x - PLAYER_X)
    }
}

impl Ground for Slope {
    fn height_at(&self, x: f32, _: f32) -> Option<f32> {
        Some(self.height_m(x))
    }
}

/// The installed content, as the sim loads it.
struct Installed {
    data: Arc<CombatData>,
    content: Arc<PlayerContent>,
    scripts: Arc<PlayerScripts>,
    /// The first item of each player weapon class, with its class cell.
    weapons: Vec<(String, String)>,
}

fn installed() -> &'static Installed {
    static INSTALLED: OnceLock<Installed> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        let layout = repo_layout();
        let bundle = ContentBundle::load(&layout).expect("bundle");
        let abilities = PlayerAbilities::load(&layout).expect("abilities");
        let slayer = Arc::new(PlayerSlayer::load(&layout).expect("slayer"));
        let scripts = Arc::new(PlayerScripts::new(ScriptSource {
            layout: layout.clone(),
            inputs: abilities.inputs.clone(),
            stack_config: KeyStack::default(),
            tables: Arc::new(ComponentTables::from_tables(&bundle.tables)),
        }));
        let rows = crate::config::tests::committed().combat.rows();
        let data = CombatData::from_tables(&bundle.tables, &rows)
            .expect("combat")
            .with_player_attacks(PlayerAttacks::load(&layout).expect("attacks"))
            .with_player_abilities(abilities)
            .with_player_slayer(slayer);
        let rewards = KillRewards::from_tables(&bundle.tables);
        let mut weapons: Vec<(String, String)> = Vec::new();
        for weapon in crate::combat::test_support::WEAPONS {
            let item = bundle
                .tables
                .master_item_definitions
                .iter()
                .flat_map(|table| &table.rows)
                .find(|row| {
                    rewards.weapon_mastery(&row.item_id).is_some()
                        && row.item_stats_ref.is_some()
                        && row
                            .item_class
                            .as_deref()
                            .is_some_and(|class| class.eq_ignore_ascii_case(weapon.item_class))
                });
            let item = item.unwrap_or_else(|| panic!("no item of {}", weapon.item_class));
            weapons.push((item.item_id.clone(), weapon.item_class.to_owned()));
        }
        let content = PlayerContent::new(
            &bundle.tables,
            Default::default(),
            Default::default(),
            Default::default(),
            &WorldFile::default(),
            GameplayConfig::default(),
            crate::config::tests::committed().resets,
        );
        Installed {
            data: Arc::new(data),
            content: Arc::new(content),
            scripts,
            weapons,
        }
    })
}

/// A world of the installed content with a floor and no player, with a mob at each x of `mobs`,
/// and with the settings that `set` changes.
fn installed_world(mobs: &[f32], set: impl FnOnce(&mut WorldSettings)) -> SimWorld {
    let mut combat = installed_combat(crate::mob_ai::test_support::test_ai(&[MOB]));
    combat.spawns = mobs
        .iter()
        .map(|x| VitalsSpawn {
            vitals_id: lowercase_crc32(MOB),
            level: MOB_LEVEL,
            ..test_spawn(*x)
        })
        .collect();
    installed_world_of(combat, set)
}

/// The combat settings of the installed content, without spawns, whose mobs think with `ai`.
fn installed_combat(ai: MobAi) -> CombatSettings {
    let installed = installed();
    crate::config::tests::committed().combat_settings(
        Arc::clone(&installed.data),
        Arc::from([]),
        Arc::new(ai),
        Arc::clone(&installed.scripts),
    )
}

/// A world of the installed content with a floor and no player, with `combat` and with the
/// settings that `set` changes.
fn installed_world_of(combat: CombatSettings, set: impl FnOnce(&mut WorldSettings)) -> SimWorld {
    let mut settings = settings(MANY, MAX_PLAYERS);
    settings.limits = crate::config::tests::committed()
        .move_limits()
        .expect("the server's limits");
    set(&mut settings);
    let mut world = world_with_combat(settings, combat);
    world.content = Arc::clone(&installed().content);
    world.ground = Arc::new(Floor::at(FLOOR_M));
    world.set_table(&table(&["sim-a"])).expect("table");
    world
}

/// Player `number` joins `world` at `x` with `items` in its main hand options.
fn join_with(world: &mut SimWorld, (number, x): (u64, f32), items: &[&str]) -> Entity {
    join(world, number, x);
    let entity = world.player_by_number(number).expect("player");
    let kits = &installed().content.kits;
    let mut worn = gear::Gear::starter(kits, gear::tests::CHARACTER, Some(gear::tests::BACKSTORY))
        .expect("kit");
    for (item, slot_id) in items
        .iter()
        .zip([slot::MAIN_HAND_OPTION_1, slot::MAIN_HAND_OPTION_2])
    {
        let item = kits.item(item).expect("weapon");
        worn.wear_new(item, slot_id).expect("worn");
    }
    world.world.get_mut::<Player>(entity).expect("player").gear = Some(worn);
    entity
}

/// A world with one player of the installed content.
struct Drive {
    world: SimWorld,
    entity: Entity,
    counter: u16,
    now_ms: u64,
    device: InputDevice,
    before: ClientControls,
    /// Where it looks.
    view: LookDir,
    /// The hand-offs that its sim started.
    handoffs: Vec<HandoffStart>,
    /// The members of its own group in the bundle of each tick, and of each half tick.
    own_groups: Vec<Vec<BundleMember>>,
    /// Half a tick after each input, the sim answers it, as the server's loop does.
    half_ticks: bool,
    /// The messages of the last tick.
    messages: Vec<Outgoing>,
    /// What the layers started since [`Drive::ends`]: the layer and its fragment.
    started: Vec<(u8, String)>,
    /// The script errors so far, each with what the player did then.
    errors: Vec<String>,
}

impl Drive {
    /// The player holds `items` in its main hand options, the first drawn, and a mob stands in
    /// its reach when `mob`.
    fn new(items: &[&str], mob: bool) -> Self {
        let mut world = installed_world(if mob { &[MOB_X] } else { &[] }, |_| {});
        let entity = join_with(&mut world, (PLAYER, PLAYER_X), items);
        Self::of(world, entity)
    }

    /// The drive of player `entity` in `world`.
    fn of(world: SimWorld, entity: Entity) -> Self {
        Self {
            world,
            entity,
            counter: 1,
            now_ms: NOW,
            device: InputDevice::Keys,
            before: ClientControls::new(InputDevice::Keys),
            view: VIEW,
            handoffs: Vec::new(),
            own_groups: Vec::new(),
            half_ticks: false,
            messages: Vec::new(),
            started: Vec::new(),
            errors: Vec::new(),
        }
    }

    /// The player holds the active points `points` on its keys.
    fn learns(&mut self, points: &[&PointRule]) {
        let progression = &self.world.content.progression;
        let saved: Vec<(String, u16)> = points
            .iter()
            .map(|point| (point.id.clone(), POINT_LEVEL))
            .collect();
        let masteries = Masteries::default()
            .with_points(&saved, progression)
            .with_slots(&[], progression);
        self.player_mut().masteries = masteries;
    }

    fn player(&self) -> &Player {
        self.world.world.get::<Player>(self.entity).expect("player")
    }

    fn player_mut(&mut self) -> bevy_ecs::world::Mut<'_, Player> {
        self.world
            .world
            .get_mut::<Player>(self.entity)
            .expect("player")
    }

    fn at(&self) -> Position {
        self.world
            .world
            .get::<Body>(self.entity)
            .expect("body")
            .motion
            .position()
    }

    /// Sends `records` records with `keys` down, each with a tick after it.
    fn hold(&mut self, keys: &[ClientKey], records: usize) {
        for _ in 0..records {
            let controls = ClientControls::new(self.device).with_keys(keys);
            self.send(controls);
        }
    }

    fn send(&mut self, controls: ClientControls) {
        self.send_with(controls, |_| {});
    }

    /// Sends a record of `controls` after `change` wrote its own in it.
    fn send_with(&mut self, controls: ClientControls, change: impl FnOnce(&mut InputRecord)) {
        let mut record = camera_record(
            self.counter,
            self.at(),
            self.view,
            [0.0; 2],
            &controls,
            &self.before,
        );
        record.bit_5 = Some(FRAME_S);
        // The client's record builder tells of the mount (the script's `IsSummoningMount` and
        // `IsMounted`, FUN_14489f450 and FUN_14489ee20, read these bits).
        let mount = &self.player().mount;
        let summoning = u64::from(mount.phase_word() == "summoning") << SUMMONING_FLAG_BIT;
        let riding = u64::from(mount.rides()) << RIDING_FLAG_BIT;
        record.bit_0 = Some(self.device.record_flags() | summoning | riding);
        change(&mut record);
        self.before = controls;
        let layers = self.player().slayer.layers().to_vec();
        let input = ClientInputMsg {
            records: vec![record],
            ..ClientInputMsg::default()
        };
        let _ = self
            .world
            .client_input(&connection(PLAYER), &input, self.now_ms);
        if self.half_ticks {
            let half_ms = self.now_ms + FRAME_MS / 2;
            let half = self.world.states_now(half_ms).expect("half tick");
            self.own_groups
                .push(own_members(&half, &connection(PLAYER)));
        }
        self.now_ms += FRAME_MS;
        let output = self
            .world
            .tick(self.now_ms, SERVER_AHEAD_MS + self.now_ms)
            .expect("tick");
        self.handoffs.extend(output.handoffs);
        self.own_groups
            .push(own_members(&output.messages, &connection(PLAYER)));
        self.messages = output.messages;
        let data = Arc::clone(&self.world.combat.data);
        let slayer = data.player_slayer();
        for layer in self.player().slayer.layers().to_vec() {
            let before = layers.iter().find(|before| before.layer == layer.layer);
            if before.is_none_or(|before| layer.starts_after(before)) {
                let fragment = layer
                    .sequence
                    .and_then(|sequence| slayer.fragment_name(sequence))
                    .unwrap_or("-")
                    .to_owned();
                self.started.push((layer.layer, fragment));
            }
        }
        self.counter = self.counter.wrapping_add(1);
    }

    /// A tap of `key`, then `rest` records with no key.
    fn tap(&mut self, key: ClientKey, rest: usize) {
        self.hold(&[key], TAP);
        self.hold(&[], rest);
    }

    /// The player owns the horse, calls it and gets on; gives what its layers started.
    fn mounts_horse(&mut self) -> Vec<String> {
        const SUMMON_RECORDS: usize = 200;
        let content = &installed().content;
        let rules = AchievementRules::of(&content.achievements, &[]);
        let horse = content
            .mounts
            .mount(lowercase_crc32(HORSE))
            .expect("the horse");
        let kind = content.mounts.mount_type(horse).expect("the horse's type");
        let own = horse.required_achievement.as_deref().expect("its own");
        for achievement in [own, kind.required_achievement.as_str()] {
            self.player_mut().flow.set_achievement(&rules, achievement);
        }
        self.world.achievement_rules = rules;
        self.hold(&[], TAP);
        self.tap(ClientKey::SummonMount, 0);
        for _ in 0..SUMMON_RECORDS {
            if self.player().mount.authorization.authorized {
                break;
            }
            self.hold(&[], 1);
        }
        let header = FacetHeader::of(MOUNT_FACET, PLAYER);
        self.world.mount_call(
            &connection(PLAYER),
            MountClientMsg::CompleteSummon { header },
            self.now_ms,
        );
        self.hold(&[], REST);
        let up = self.ends("mount up");
        assert_no_error(&self.errors);
        up
    }

    /// The player loses all its health.
    fn kill(&mut self) {
        let mut vitals = self
            .world
            .world
            .get_mut::<Vitals>(self.entity)
            .expect("vitals");
        let most = vitals.health.max();
        vitals.health.take(most);
        vitals.dead_since_ms = Some(self.now_ms);
    }

    /// The full body's fragments that started since the last call, after what the player did,
    /// `phase`, whose new script errors are noted.
    fn ends(&mut self, phase: &str) -> Vec<String> {
        const FULL_BODY: u8 = 0;
        let known: Vec<String> = self.player().script.faults().map(str::to_owned).collect();
        for error in known {
            if !self.errors.iter().any(|noted| noted.ends_with(&error)) {
                self.errors.push(format!("{phase}: {error}"));
            }
        }
        std::mem::take(&mut self.started)
            .into_iter()
            .filter(|(layer, _)| *layer == FULL_BODY)
            .map(|(_, fragment)| fragment)
            .collect()
    }
}

/// Fails with every error of `errors`.
fn assert_no_error(errors: &[String]) {
    assert!(errors.is_empty(), "{errors:#?}");
}

/// Plays the player that holds each of the weapons `weapons` of [`installed`] through its keys.
fn plays(weapons: std::ops::Range<usize>) {
    use ClientKey as Key;
    let mut errors = Vec::new();
    for (item, class) in &installed().weapons[weapons] {
        let mut drive = Drive::new(&[item], true);
        drive.hold(&[], TAP);
        drive.hold(&[Key::Forward], REST);
        drive.hold(&[], HOLD);
        drive.hold(&[Key::Back], HOLD);
        drive.hold(&[], HOLD);
        drive.ends("move");
        drive.tap(Key::Jump, REST);
        drive.ends("jump");
        drive.hold(&[Key::Left, Key::Dodge], TAP);
        drive.hold(&[], REST);
        drive.ends("dodge");
        drive.tap(Key::Weapon1, REST);
        drive.ends("draw");
        drive.tap(Key::Attack, REST);
        drive.ends("light");
        for _ in 0..CHAIN {
            drive.tap(Key::Attack, CHAIN_REST);
        }
        drive.hold(&[], REST);
        drive.ends("light chain");
        drive.hold(&[Key::Attack], HOLD);
        drive.hold(&[], REST);
        drive.ends("heavy");
        drive.hold(&[Key::Block], HOLD);
        drive.hold(&[Key::Block, Key::Attack], TAP);
        drive.hold(&[Key::Block], HOLD);
        drive.hold(&[], REST);
        drive.ends("block or aim");
        drive.hold(&[Key::Forward, Key::Attack], TAP);
        drive.hold(&[Key::Forward], CHAIN_REST);
        drive.hold(&[Key::Forward, Key::Dodge], TAP);
        drive.hold(&[Key::Forward], REST);
        drive.hold(&[], REST);
        drive.ends("run, attack, dodge");
        drive.tap(Key::Sheathe, REST);
        drive.ends("sheathe");
        for posture in [Key::Crouch, Key::Prone] {
            drive.tap(posture, REST);
            drive.hold(&[Key::Forward], HOLD);
            drive.tap(posture, REST);
        }
        drive.ends("crouch, prone");
        errors.extend(drive.errors.iter().map(|error| format!("{class}, {error}")));
    }
    assert_no_error(&errors);
}

#[test]
fn a_player_with_a_one_handed_weapon_plays_with_no_script_error() {
    plays(0..4);
}

#[test]
fn a_player_with_a_two_handed_weapon_plays_with_no_script_error() {
    plays(4..8);
}

#[test]
fn a_player_with_a_ranged_weapon_plays_with_no_script_error() {
    plays(8..11);
}

#[test]
fn a_player_with_a_magic_weapon_plays_with_no_script_error() {
    plays(11..15);
}

/// The errors that `play` finds with each weapon, given its item and its class. The weapons play
/// on [`WEAPON_THREADS`] threads.
fn each_weapon(play: impl Fn(&str, &str) -> Vec<String> + Sync) -> Vec<String> {
    const WEAPON_THREADS: usize = 6;
    let weapons = &installed().weapons;
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..WEAPON_THREADS)
            .map(|_| {
                scope.spawn(|| {
                    let mut errors = Vec::new();
                    while let Some((item, class)) =
                        weapons.get(next.fetch_add(1, Ordering::Relaxed))
                    {
                        errors.extend(play(item, class));
                    }
                    errors
                })
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|thread| thread.join().expect("the weapon's test"))
            .collect()
    })
}

/// The points of the weapon tree of `item`.
fn tree_points(item: &str) -> impl Iterator<Item = &'static PointRule> {
    let content = &installed().content;
    let tree = content
        .kill_rewards
        .weapon_mastery(item)
        .and_then(|mastery| content.progression.mastery(mastery))
        .unwrap_or_else(|| panic!("{item} has no weapon tree"));
    content
        .progression
        .points
        .points()
        .filter(|point| point.pool == tree.crc)
}

/// The active points of the weapon tree of `item`.
fn ability_points(item: &str) -> Vec<&'static PointRule> {
    tree_points(item).filter(|point| point.active).collect()
}

/// Each active ability of each weapon tree plays, and an attack after it.
#[test]
fn every_ability_plays_with_no_script_error() {
    use ClientKey as Key;
    const KEYS: [Key; 3] = [Key::Ability1, Key::Ability2, Key::Ability3];
    let errors = each_weapon(|item, _| {
        let mut errors = Vec::new();
        for keys in ability_points(item).chunks(KEYS.len()) {
            let mut drive = Drive::new(&[item], true);
            drive.learns(keys);
            drive.tap(Key::Weapon1, REST);
            for (point, key) in keys.iter().zip(KEYS) {
                drive.tap(key, 2 * REST);
                drive.ends(&point.id);
                drive.tap(Key::Attack, REST);
                drive.ends(&format!("attack after {}", point.id));
            }
            errors.extend(drive.errors);
        }
        errors
    });
    assert_no_error(&errors);
}

/// An ability is refused while it cools and works again after: retail starts the spear's Cyclone
/// again 3.4 s after its cooldown ended (ledger `Playthrough_Part_06`, 10617.785 s). Its cooldown
/// starts at the time of its record's own state (8,383 of 8,492 starts in 46 retail ledgers).
#[test]
fn an_ability_works_again_after_its_cooldown() {
    const ABILITY: u32 = 3_704_119_028;
    const US_PER_MS: u64 = 1_000;
    let is_ability = |point: &&PointRule| lowercase_crc32(&point.id) == ABILITY;
    let (item, point) = installed()
        .weapons
        .iter()
        .find_map(|(item, _)| Some((item, ability_points(item).into_iter().find(is_ability)?)))
        .expect("the weapon of the ability");
    let mut drive = Drive::new(&[item], false);
    drive.learns(&[point]);
    drive.tap(ClientKey::Weapon1, REST);
    let cooldown = |drive: &Drive| {
        let started = drive.player().abilities.carried_cooldowns();
        let own = started.iter().find(|one| one.ability == ABILITY)?;
        Some((own.start_us, own.end_us))
    };
    // presses the key and lets the ability end: the cooldown, checked at its start
    let press = |drive: &mut Drive| {
        for keys in std::iter::repeat_n(&[ClientKey::Ability1][..], TAP).chain([&[][..]; REST]) {
            let before = cooldown(drive);
            drive.hold(keys, 1);
            let now = cooldown(drive);
            if now != before {
                let state = drive.player().state_number.expect("its state");
                assert_eq!(
                    now.map(|(start_us, _)| start_us),
                    Some(state.since_ms * US_PER_MS)
                );
            }
        }
        cooldown(drive)
    };
    let first = press(&mut drive);
    let (_, end_us) = first.expect("the first use");
    assert_eq!(press(&mut drive), first, "it cools");
    while (SERVER_AHEAD_MS + drive.now_ms) * US_PER_MS <= end_us {
        drive.hold(&[], 1);
    }
    let (start_us, _) = press(&mut drive).expect("the second use");
    assert!(start_us >= end_us, "no second use: {:?}", drive.started);
    assert_no_error(&drive.errors);
}

/// After each chain of attacks and each ability in a chain, the player rests, then runs and
/// attacks as after a rest: no attack holds it until a dodge or a weapon swap. An ability that
/// waits for an attack (a readied arrow) may take the first one, and the void blade stays out and
/// strikes: up to 59 s in retail (30 uses). Four abilities hold the player until it ends them, and
/// the test ends them as the retail player does. The ice tomb and the flame thrower end at a
/// second press of the key (5 of 7 tombs, after 5 to 10 s; 1 of 17 flame throwers, 8 end at a
/// dodge), the shooter's stance at its fifth shot (2 of 2). No recording has the mortar: that it
/// ends at its third shot is from the client's data.
#[test]
fn no_chain_of_moves_holds_the_player() {
    use ClientKey as Key;
    const KEYS: [Key; 3] = [Key::Ability1, Key::Ability2, Key::Ability3];
    const RUN: usize = 30;
    const RAN_M: f32 = 1.0;
    const REACTION_LAYER: u8 = 3;
    const BLADE_ATTACK: &str = "Ability_VoidGauntlet_Blade_Attack_Charge";
    enum Ending {
        SecondPress,
        Shots(usize),
    }
    const HOLDING: [(&str, Ending); 4] = [
        ("IceMagic_Entombed", Ending::SecondPress),
        ("Ability_Firestaff_FlameThrower", Ending::SecondPress),
        ("Ability_Musket_ShootersStance", Ending::Shots(5)),
        ("Ability_Blunderbuss_MortarShot", Ending::Shots(3)),
    ];
    const GAPS: [usize; 2] = [2, 10];
    const LONGEST: usize = 4;
    type Chain = Vec<(Vec<Key>, usize)>;
    let tap = |keys: &[Key], rest: usize| -> Chain { vec![(keys.to_vec(), TAP), (vec![], rest)] };
    let (mut chains, mut ability_chains) =
        (Vec::<(String, Option<usize>, Chain)>::new(), Vec::new());
    for gap in GAPS {
        for hits in 1..=LONGEST {
            let chain = vec![tap(&[Key::Attack], gap); hits].concat();
            chains.push((format!("{hits} light, {gap} between"), None, chain));
        }
        for (name, key) in [
            ("block", Key::Block),
            ("jump", Key::Jump),
            ("dodge", Key::Dodge),
        ] {
            let chain = [tap(&[key], gap), tap(&[Key::Attack], gap)].concat();
            chains.push((format!("{name}, {gap}, light"), None, chain));
        }
        let heavy = vec![(vec![Key::Attack], HOLD), (vec![], gap)];
        chains.push((
            format!("heavy, {gap}, light"),
            None,
            [heavy.clone(), tap(&[Key::Attack], gap)].concat(),
        ));
        chains.push((
            format!("light, {gap}, heavy"),
            None,
            [tap(&[Key::Attack], gap), heavy].concat(),
        ));
        for (number, key) in KEYS.into_iter().enumerate() {
            let light = tap(&[Key::Attack], gap);
            ability_chains.push((
                format!("ability {number}, {gap}, light"),
                Some(number),
                [tap(&[key], gap), light.clone()].concat(),
            ));
            ability_chains.push((
                format!("light, {gap}, ability {number}"),
                Some(number),
                [light, tap(&[key], gap)].concat(),
            ));
        }
    }
    let held = each_weapon(|item, class| {
        let mut held = Vec::new();
        for (group, points) in ability_points(item).chunks(KEYS.len()).enumerate() {
            let drawn = || {
                let mut drive = Drive::new(&[item], true);
                drive.learns(points);
                drive.tap(Key::Weapon1, REST);
                drive
            };
            let attack = |drive: &mut Drive| {
                drive.started.clear();
                drive.tap(Key::Attack, REST);
                drive
                    .started
                    .iter()
                    .find(|(layer, fragment)| *layer != REACTION_LAYER && fragment != "-")
                    .cloned()
            };
            let rested = attack(&mut drawn());
            assert!(rested.is_some(), "{class} attacks");
            let held_after = |drive: &mut Drive| {
                let from = drive.at();
                drive.hold(&[Key::Right], RUN);
                let ran_m = drive.at().horizontal_distance(from);
                drive.hold(&[], RUN);
                let again = [attack(drive), attack(drive)];
                let as_rested = again.iter().any(|attack| {
                    let blade = |(_, fragment): &(u8, String)| fragment == BLADE_ATTACK;
                    *attack == rested || attack.as_ref().is_some_and(blade)
                });
                (ran_m < RAN_M || !as_rested).then(|| format!("ran {ran_m} m, then {again:?}"))
            };
            let plain = if group == 0 { &chains[..] } else { &[] };
            for (name, ability, chain) in plain.iter().chain(&ability_chains) {
                let mut drive = drawn();
                for (keys, records) in chain {
                    drive.hold(keys, *records);
                }
                drive.hold(&[], 2 * REST);
                let ending = ability.and_then(|number| {
                    let (_, ending) = HOLDING.iter().find(|(id, _)| *id == points[number].id)?;
                    Some((KEYS[number], ending))
                });
                match ending {
                    Some((key, Ending::SecondPress)) => drive.tap(key, REST),
                    Some((_, Ending::Shots(shots))) => {
                        for _ in 0..*shots {
                            drive.tap(Key::Attack, REST);
                        }
                    }
                    None => {}
                }
                if let Some(how) = held_after(&mut drive) {
                    held.push(format!(
                        "{class} {:?} {name}: {how}, rested {rested:?}",
                        points.iter().map(|point| &point.id).collect::<Vec<_>>()
                    ));
                }
                drive.ends(name);
                held.append(&mut drive.errors);
            }
        }
        held
    });
    assert!(held.is_empty(), "{} held:\n{}", held.len(), held.join("\n"));
}

/// A hit of each power level shakes the player with no script error, met by a block or not;
/// one that no block meets plays a reaction of the full body from level 3 on
/// ([`super::hit_reaction`]).
#[test]
fn a_hit_player_plays_its_reaction_with_no_script_error() {
    const REACTION: &str = "r_";
    const FULL_BODY_LEVEL: i32 = 3;
    const POWER_LEVELS: std::ops::RangeInclusive<i32> = 0..=6;
    let errors = each_weapon(|item, class| {
        let mut drive = Drive::new(&[item], false);
        drive.tap(ClientKey::Weapon1, REST);
        drive.ends("draw");
        for power_level in POWER_LEVELS {
            for blocked in [false, true] {
                let keys: &[ClientKey] = if blocked { &[ClientKey::Block] } else { &[] };
                drive.hold(keys, HOLD);
                drive.ends("block");
                drive.player_mut().script.hit = Some(PlayerHit {
                    power_level,
                    blocked,
                    ..PlayerHit::default()
                });
                drive.hold(keys, 2 * REST);
                let what = format!("{class}, hit of level {power_level}, blocked {blocked}");
                let played = drive.ends(&what);
                assert_no_error(&drive.errors);
                if !blocked && power_level >= FULL_BODY_LEVEL {
                    assert!(
                        played.iter().any(|fragment| fragment.starts_with(REACTION)),
                        "{what}: {played:?}"
                    );
                }
            }
        }
        drive.errors
    });
    assert_no_error(&errors);
}

/// The records of a run from rest to the full sprint.
const TO_FULL_SPEED: usize = 200;

/// A long sprint goes faster on a road, by the share of the road's effect.
#[test]
fn a_sprint_on_a_road_is_faster() {
    /// `SprintSpeedMod` of `Traversal_RoadSprintBoost_Haste`
    /// (`javelindata_statuseffects_common.datasheet`)
    const ROAD_SPRINT_SPEED_MOD: f32 = 0.15;
    const SHARE_NEAR: f32 = 0.01;
    let sprint_m = |road_share: f32| {
        let mut drive = Drive::new(&[], false);
        drive.world.ground = Arc::new(Floor {
            road_share,
            ..Floor::at(FLOOR_M)
        });
        drive.hold(&[ClientKey::Forward], TO_FULL_SPEED);
        let from = drive.at();
        drive.hold(&[ClientKey::Forward], REST);
        drive.ends("sprint");
        assert_no_error(&drive.errors);
        from.horizontal_distance(drive.at())
    };
    let (on, off) = (sprint_m(1.0), sprint_m(0.0));
    let faster = on / off - 1.0;
    assert!(
        (faster - ROAD_SPRINT_SPEED_MOD).abs() < SHARE_NEAR,
        "{on} m on a road, {off} m off it"
    );
}

/// The autorun goes like the held forward key, turns with the view and stops at its second press.
/// Retail (`brim_runtoggle_spam`): a press of input 88 with no move key turns `ForwardNav` (14) on
/// in the records behind it, the next press turns it off.
#[test]
fn the_autorun_runs_turns_and_stops() {
    const AUTORUN_PRESS: [u32; 1] = [88];
    const AUTORUN_ON: [u32; 1] = [14];
    const TURN: f32 = 1.0;
    const NEAR_M: f32 = 0.01;
    const NEAR_RAD: f32 = 0.02;
    let inputs = |drive: &mut Drive, inputs: &[u32], records: usize| {
        for _ in 0..records {
            drive.send(ClientControls::new(InputDevice::Keys).with_recorded(inputs));
        }
    };
    let ran_m = |drive: &Drive, from: Position| from.horizontal_distance(drive.at());
    let heading = |drive: &Drive, from: Position| {
        let at = drive.at();
        (at.y - from.y).atan2(at.x - from.x)
    };
    let (weapon, _) = &installed().weapons[0];
    for draws in [false, true] {
        let start = || {
            let mut drive = Drive::new(&[weapon], false);
            drive.hold(&[], REST);
            if draws {
                drive.tap(ClientKey::Weapon1, REST);
            }
            inputs(&mut drive, &AUTORUN_PRESS, 1);
            let from = drive.at();
            (drive, from)
        };
        let (mut held, from) = start();
        held.hold(&[ClientKey::Forward], REST);
        let held_m = ran_m(&held, from);
        let (mut drive, from) = start();
        inputs(&mut drive, &AUTORUN_ON, REST);
        let autorun_m = ran_m(&drive, from);
        assert!(
            autorun_m > 1.0 && (autorun_m - held_m).abs() < NEAR_M,
            "drawn {draws}: the autorun went {autorun_m} m, the key {held_m} m"
        );
        let before = heading(&drive, from);
        // away from the edge of the test world
        drive.view.yaw -= TURN;
        inputs(&mut drive, &AUTORUN_ON, REST);
        let from = drive.at();
        inputs(&mut drive, &AUTORUN_ON, TAP);
        let turned = (before - heading(&drive, from)).rem_euclid(std::f32::consts::TAU);
        assert!((turned - TURN).abs() < NEAR_RAD, "drawn {draws}: {turned}");
        inputs(&mut drive, &AUTORUN_PRESS, 1);
        drive.hold(&[], REST);
        let from = drive.at();
        drive.hold(&[], REST);
        let after_m = ran_m(&drive, from);
        assert!(
            after_m < NEAR_M,
            "drawn {draws}: {after_m} m after the stop"
        );
        drive.ends("autorun");
        assert_no_error(&drive.errors);
    }
}

/// Another player gets the height of the body in each state, off its floor in a jump and on it from
/// the landing on: a client draws another player at the height that the server sends while the
/// floor bit is on (`FUN_142a256a0`), so a body over its floor would float there. Retail: the body
/// of another player sinks 0.03 m or less after the bit in 90 % of 871 landings.
#[test]
fn another_player_sees_the_body_on_its_floor_on_a_slope() {
    const VIEWER: u64 = 2;
    const DATA_BITS: usize = 41;
    const ON_FLOOR: u8 = 0x10;
    const RISES: [f32; 4] = [0.0, 0.4, -0.4, 0.8];
    /// A height on the wire goes in steps of 0.032 m.
    const HEIGHT_STEP_M: f32 = 0.033;
    const ON_FLOOR_M: f32 = 0.01;
    let viewer = connection(VIEWER);
    for (rise, runs) in RISES
        .into_iter()
        .flat_map(|rise| [(rise, false), (rise, true)])
    {
        let mut drive = Drive::new(&[], false);
        let slope = Slope { rise };
        drive.world.ground = Arc::new(slope);
        join(&mut drive.world, VIEWER, PLAYER_X);
        let keys: &[ClientKey] = if runs { &[ClientKey::Forward] } else { &[] };
        let mut slots = EntitySlots::default();
        let mut seen_after = |drive: &mut Drive, keys: &[ClientKey]| -> Option<SlotUpdate> {
            drive.hold(keys, 1);
            drive
                .messages
                .iter()
                .filter(|out| out.connection == viewer && out.channel == REPLICATION_CHANNEL)
                .flat_map(|out| &out.envelopes)
                .flat_map(|bytes| {
                    let mut read = SlotRead::of(&bundle_in(bytes)).expect("read");
                    slots.resolve(&mut read);
                    read.updates
                })
                .filter(|update| update.entity == Some(PLAYER))
                .last()
        };
        for _ in 0..HOLD {
            seen_after(&mut drive, keys);
        }
        let (mut on_floor, mut left, mut landed) = (true, false, false);
        for record in 0..REST {
            let mut held = keys.to_vec();
            held.extend((record < TAP).then_some(ClientKey::Jump));
            let seen = seen_after(&mut drive, &held).expect("a state of the player");
            let body = drive.at();
            let height = seen.position.expect("a place").z();
            assert!(
                (height - body.z).abs() < HEIGHT_STEP_M,
                "rise {rise}, runs {runs}, record {record}: sent {height}, the body {}",
                body.z
            );
            let bits = seen.members.iter().find_map(|member| match &member.state {
                MemberState::Alc(alc) => alc
                    .slot0_children()
                    .ok()?
                    .into_iter()
                    .find(|(child, _)| *child == DATA_BITS),
                _ => None,
            });
            if let Some((_, bits)) = bits {
                on_floor = bits[0] & ON_FLOOR != 0;
                left |= !on_floor;
                landed |= left && on_floor;
            }
            let over_m = body.z - slope.height_m(body.x);
            assert!(
                !landed || !on_floor || over_m < ON_FLOOR_M,
                "rise {rise}, runs {runs}, record {record}: {over_m} m over its floor"
            );
        }
        assert!(landed, "rise {rise}, runs {runs}: no landing");
        drive.ends("slope");
        assert_no_error(&drive.errors);
    }
}

/// With the sprint delay on, a walk with a drawn weapon is slow: the client clears `IfCanSprint`
/// for each `NoSprint` effect (`FUN_142a2e1a0`) and its walk (`FUN_1423fd8e0`) then goes at 3.25
/// m/s (live client trace 2026-12-23, bow records 1199 to 1202, forward and left), else at 4.0
/// (records 1137 to 1144, back: with no delay the way forward is a sprint).
#[test]
fn the_sprint_delay_slows_a_walk_with_a_drawn_weapon() {
    const TO_WALK: usize = 10;
    const WALKED: usize = 5;
    const NEAR_MPS: f32 = 0.05;
    /// whether the delay is on, the keys held and the client's speed, m/s
    const CASES: [(bool, &[ClientKey], f32); 2] = [
        (true, &[ClientKey::Forward, ClientKey::Left], 3.25),
        (false, &[ClientKey::Back], 4.0),
    ];
    let bow = installed()
        .weapons
        .iter()
        .find(|(_, class)| class.contains("Bow"))
        .expect("a bow");
    for (delayed, keys, client_mps) in CASES {
        let mut drive = Drive::new(&[&bow.0], false);
        drive.tap(ClientKey::Weapon1, REST);
        drive.ends("draw");
        if delayed {
            let server_ms = SERVER_AHEAD_MS + drive.now_ms;
            let rules = &installed().content.status_effects;
            let on = drive.player_mut().status_effects.add_by_id(
                rules,
                "Sprint_Delay_Timer",
                PLAIN_POTENCY,
                PLAYER,
                server_ms,
            );
            assert!(on, "the delay is on");
        }
        drive.hold(keys, TO_WALK);
        let from = drive.at();
        drive.hold(keys, WALKED);
        drive.ends("walk");
        assert_no_error(&drive.errors);
        // A few records.
        #[allow(clippy::cast_precision_loss)]
        let mps = from.horizontal_distance(drive.at()) / (WALKED as f32 * FRAME_S);
        assert!(
            (mps - client_mps).abs() < NEAR_MPS,
            "{mps} m/s, delayed {delayed}"
        );
    }
}

/// The script's sprint delay (0.85 s) is over in the 26th record after the one that put it on, but
/// that record's keys still tell of it: the sprint starts in the 27th (client trace of 2026-12-24,
/// put on in record 1806, the client still walked in 1832).
#[test]
fn a_sprint_starts_in_the_record_after_the_delay_is_over() {
    const RECORDS_PER_S: u64 = 30;
    const WALKS: u16 = 26;
    const FULL_BODY: u8 = 0;
    const SPRINT: u32 = 25;
    let mut drive = Drive::new(&[&installed().weapons[0].0], false);
    drive.tap(ClientKey::Weapon1, REST);
    let server_ms = SERVER_AHEAD_MS + drive.now_ms;
    // the script counts by its own state numbers
    let lead = drive.world.settings.own_state_lead;
    let put_on = own_state_counter(lead, drive.counter.wrapping_sub(1));
    let on = drive.player_mut().status_effects.add_own(
        &installed().content.status_effects,
        lowercase_crc32("Sprint_Delay_Timer"),
        (PLAIN_POTENCY, PLAYER),
        (
            OwnRecord {
                counter: put_on,
                per_second: RECORDS_PER_S,
            },
            server_ms,
        ),
    );
    assert!(on, "the delay is on");
    let sprints = |drive: &Drive| {
        let layers = drive.player().slayer.layers();
        layers
            .iter()
            .any(|layer| layer.layer == FULL_BODY && layer.state == Some(SPRINT))
    };
    for after in 1..=WALKS {
        drive.hold(&[ClientKey::Forward], 1);
        assert!(!sprints(&drive), "record {after} after the delay came");
    }
    drive.hold(&[ClientKey::Forward], 1);
    assert_no_error(&drive.errors);
    assert!(sprints(&drive), "the record after the delay is over");
}

/// The stance and the movement accuracy of the guns and the bow follow what the script plays: the
/// retail values at rest, with an aim, crouched and in an ability.
#[test]
fn the_accuracy_of_a_gun_and_a_bow_follows_the_script() {
    use ClientKey as Key;
    const AT_REST: f32 = 12.25;
    const CROUCHED: f32 = 12.5;
    let item = |class: &str| {
        let mut weapons = installed().weapons.iter();
        let (item, _) = weapons.find(|(_, own)| own.contains(class)).expect(class);
        item.as_str()
    };
    let weapons = [
        ("Musket", AT_REST, 13.0, -5.0),
        ("Blunderbuss", 12.0, 25.0, 0.0),
        ("Bow", AT_REST, 25.0, -5.0),
    ];
    for (class, drawn, aimed, run) in weapons {
        let mut drive = Drive::new(&[item(class)], false);
        let stance = |drive: &mut Drive, phase: &str| {
            let played = drive.ends(phase);
            assert_no_error(&drive.errors);
            (drive.player().slayer.stance_accuracy(), played)
        };
        drive.hold(&[], REST);
        assert_eq!(stance(&mut drive, "log in").0, AT_REST, "{class} away");
        drive.tap(Key::Weapon1, REST);
        assert_eq!(stance(&mut drive, "draw").0, drawn, "{class} drawn");
        drive.hold(&[Key::Block], HOLD);
        let (value, played) = stance(&mut drive, "aim");
        assert_eq!(value, aimed, "{class} aimed: {played:?}");
        drive.hold(&[], REST);
        assert_eq!(stance(&mut drive, "aim ends").0, drawn, "{class} lowered");
        drive.hold(&[Key::Forward], REST);
        let movement = drive.player().slayer.remote_movement_accuracy();
        assert_eq!(movement, run, "{class} runs");
        drive.hold(&[Key::Forward], TO_FULL_SPEED);
        assert_eq!(stance(&mut drive, "sprint").0, drawn, "{class} sprints");
        drive.hold(&[], REST);
        drive.tap(Key::Sheathe, REST);
        drive.tap(Key::Crouch, REST);
        assert_eq!(stance(&mut drive, "crouch").0, CROUCHED, "{class} away");
    }
    // the stance and the movement of each ability, and whether it gives them for one tick only
    let abilities = [
        ("Bow", "Ability_Bow_RapidShot", (AT_REST, 10.0), false),
        (
            "Blunderbuss",
            "Ability_Blunderbuss_ClawShot",
            (0.0, 75.0),
            true,
        ),
    ];
    for (class, ability, own, one_tick) in abilities {
        let weapon = item(class);
        let mut drive = Drive::new(&[weapon], true);
        let points = ability_points(weapon);
        let point = points
            .iter()
            .find(|point| point.id.eq_ignore_ascii_case(ability))
            .expect("the point of the ability");
        drive.learns(&[point]);
        drive.tap(Key::Weapon1, REST);
        drive.ends("draw");
        let accuracy = |drive: &Drive| {
            let slayer = &drive.player().slayer;
            (slayer.stance_accuracy(), slayer.remote_movement_accuracy())
        };
        let before = accuracy(&drive);
        let mut ticks = 0;
        for keys in std::iter::repeat_n(&[Key::Ability1][..], TAP).chain([&[][..]; 2 * REST]) {
            drive.hold(keys, 1);
            ticks += usize::from(accuracy(&drive) == own);
        }
        let played = drive.ends(ability);
        assert_no_error(&drive.errors);
        assert!(ticks > 0, "{ability} gave none: {played:?}");
        assert_eq!(ticks == 1, one_tick, "{ability} gave it {ticks} ticks");
        assert_eq!(accuracy(&drive), before, "{ability} ends: {played:?}");
    }
}

/// Client data: the action list `playeractions_global`, action `Block_Stamina_Spam_Reduction`,
/// holds `Block_Spam_Reduction_Tracker` while a block is up. a second blocked hit is cheaper
/// through it ([`super::attack`])
#[test]
fn a_block_holds_the_tracker_of_a_second_blocked_hit() {
    use ClientKey as Key;
    let tracked = |drive: &Drive| {
        let tracker = lowercase_crc32("Block_Spam_Reduction_Tracker");
        drive.player().status_effects.holds(tracker)
    };
    let mut drive = Drive::new(&[installed().weapons[0].0.as_str()], false);
    drive.tap(Key::Weapon1, REST);
    assert!(!tracked(&drive), "no block yet");
    drive.hold(&[Key::Block], HOLD);
    assert!(tracked(&drive), "the block is up");
    drive.hold(&[], REST);
    assert!(!tracked(&drive), "the block is over");
    let played = drive.ends("block");
    assert_no_error(&drive.errors);
    assert!(!played.is_empty());
}

/// The client applies the members of its own group in their order and counts a cooldown from the
/// clock of the state (16) it has then: with the state behind the cooldown (45) and the hit counts
/// (46), it counts more time left than the whole cooldown, and its icon shows no number. In retail
/// the state brings the clock to the start in 10,010 of 10,013 changes.
#[test]
fn an_own_group_goes_in_component_order() {
    let (weapon, point) = installed()
        .weapons
        .iter()
        .find_map(|(item, _)| Some((item, ability_points(item).into_iter().next()?)))
        .expect("a weapon with an ability");
    for half_ticks in [false, true] {
        let mut drive = Drive::new(&[weapon], true);
        drive.learns(&[point]);
        drive.tap(ClientKey::Weapon1, REST);
        drive.own_groups.clear();
        drive.half_ticks = half_ticks;
        drive.tap(ClientKey::Ability1, REST);
        let groups = &drive.own_groups;
        for group in groups {
            let components: Vec<u64> = group.iter().map(|member| member.component).collect();
            assert!(components.is_sorted(), "{components:?}");
        }
        let cooldown = groups
            .iter()
            .find(|group| {
                group
                    .iter()
                    .any(|member| member.component == COOLDOWNS_COMPONENT)
            })
            .expect("the cooldown");
        assert!(
            cooldown
                .iter()
                .any(|member| matches!(member.state, MemberState::Alc(_))),
            "the state goes with it, half ticks {half_ticks}"
        );
        assert_no_error(&drive.errors);
    }
}

/// A weapon with the active point `id` on its tree, and that point.
fn weapon_with(id: &str) -> (&'static str, &'static PointRule) {
    installed()
        .weapons
        .iter()
        .find_map(|(item, _)| {
            let point = tree_points(item).find(|point| point.id.eq_ignore_ascii_case(id))?;
            Some((item.as_str(), point))
        })
        .expect("a weapon with the ability")
}

/// The point `id` of any tree.
fn point(id: &str) -> &'static PointRule {
    installed()
        .content
        .progression
        .points
        .points()
        .find(|point| point.id.eq_ignore_ascii_case(id))
        .expect("a point")
}

/// Whether `member` is an action list, and if it is, whether it has the ability `ability`.
fn lists(member: &BundleMember, ability: u32) -> Option<bool> {
    match &member.state {
        MemberState::Abilities(state) => state
            .action_abilities
            .as_ref()
            .and_then(ReplicatedList::full)
            .map(|list| list.elements.contains(&ability)),
        _ => None,
    }
}

/// The passive of the orb is under way from the start of the orb's play to the next attack
/// without it: retail lists it at that start in 35 of 35 casts, and takes it off with the first
/// shot of another play.
#[test]
fn the_orb_lists_its_passive_until_the_next_shot() {
    let (staff, orb) = weapon_with("Ability_Lifestaff_OrbofProtection");
    let shares = point("Upgrade_Lifestaff_OrbofProtection_ShareBuffs");
    let mut drive = Drive::new(&[staff], true);
    drive.learns(&[orb, shares]);
    drive.tap(ClientKey::Weapon1, REST);
    let listed = |drive: &mut Drive, key| {
        drive.own_groups.clear();
        drive.tap(key, REST);
        let groups = std::mem::take(&mut drive.own_groups);
        groups
            .iter()
            .flatten()
            .find_map(|member| lists(member, shares.crc))
    };
    assert_eq!(listed(&mut drive, ClientKey::Ability1), Some(true));
    assert_eq!(listed(&mut drive, ClientKey::Attack), Some(false));
    assert_no_error(&drive.errors);
}

/// The attack of an ability takes the passives whose cooldown is over off the action list, in the
/// group of its own cooldown. In retail the first group of a flail cooldown has the list at each
/// of 50 starts that change it and at none of 18 that do not.
#[test]
fn a_flail_blast_sends_its_cooldown_with_the_changed_list() {
    let (flail, blast) = weapon_with("Ability_Flail_Blast");
    let cooled = point("Passive_Flail_Eldritch_Passive4");
    let cooldown_groups = |drive: &mut Drive| -> Vec<Option<bool>> {
        drive.own_groups.clear();
        drive.tap(ClientKey::Ability1, REST);
        drive
            .own_groups
            .iter()
            .filter(|group| {
                group
                    .iter()
                    .any(|member| member.component == COOLDOWNS_COMPONENT)
            })
            .map(|group| group.iter().find_map(|member| lists(member, cooled.crc)))
            .collect()
    };
    let blast_after = |fired: bool| {
        let mut drive = Drive::new(&[flail], true);
        drive.learns(&[blast, cooled]);
        drive.tap(ClientKey::Weapon1, REST);
        if fired {
            let content = Arc::clone(&drive.world.content);
            let ability = content
                .passive_abilities
                .get(&cooled.id)
                .expect("the passive");
            drive.player_mut().action_list.fired(ability, 0);
        }
        drive.hold(&[], TAP);
        let groups = cooldown_groups(&mut drive);
        assert_no_error(&drive.errors);
        groups.first().copied().expect("the cooldown")
    };
    assert_eq!(blast_after(true), Some(false));
    assert_eq!(blast_after(false), None);
}

/// The script ends the hit count of a passive that shortens cooldowns as its attack ends (ctx
/// `0xf98`), and that of an active ability with the ability (ctx `0xf90`). In 264 retail
/// recordings both went with the start of the next play of the body, in 270 of 270 and in 183 of
/// 183.
#[test]
fn a_hit_count_ends_with_its_attack() {
    const LIGHTS: [ClientKey; 2] = [ClientKey::Attack; 2];
    const BETWEEN: usize = 14;
    const FULL_BODY: u8 = 0;
    const LATE: usize = 1;
    for (id, keys) in [
        ("Ability_Spear_CDROnLight", &LIGHTS[..]),
        ("PassiveRapier02", &LIGHTS[..]),
        ("Ability_Sword_WhirlingBlade", &[ClientKey::Ability1][..]),
    ] {
        let (weapon, counts) = weapon_with(id);
        let mut drive = Drive::new(&[weapon], true);
        drive.learns(&[counts]);
        drive.tap(ClientKey::Weapon1, REST);
        let records = keys
            .iter()
            .flat_map(|key| {
                let key = std::slice::from_ref(key);
                std::iter::repeat_n(key, TAP).chain(std::iter::repeat_n(&[][..], BETWEEN))
            })
            .chain(std::iter::repeat_n(&[][..], REST));
        let (mut counted, mut next_play, mut ended) = (None, None, None);
        for (record, held) in records.enumerate() {
            drive.started.clear();
            drive.hold(held, 1);
            let has = drive
                .player()
                .plays
                .hits_in_a_row()
                .contains_key(&counts.crc);
            let starts = drive.started.iter().any(|(layer, _)| *layer == FULL_BODY);
            if has {
                counted.get_or_insert(record);
            } else if counted.is_some() {
                ended.get_or_insert(record);
            }
            if starts && counted.is_some_and(|counted| counted < record) {
                next_play.get_or_insert(record);
            }
        }
        let next_play = next_play.expect("a play after the hit");
        let ended = ended.unwrap_or_else(|| panic!("{id}: counted {counted:?}, no end"));
        assert!(
            (next_play..=next_play + LATE).contains(&ended),
            "{id}: counted {counted:?}, next play {next_play}, ended {ended}"
        );
        assert_no_error(&drive.errors);
    }
}

/// A hit of another damage row of the same move ends the hit count of a row that does not name it:
/// retail's counts of these two went 16 to 104 ms after their own hit, in 73 of 74 and in 10 of 14.
#[test]
fn another_damage_row_of_the_move_ends_its_hit_count() {
    const LATEST: usize = 4;
    const PLAY: usize = 60;
    for (ability, id) in [
        ("Ability_Flail_Slam", "Upgrade_Flail_Slam_Upgrade1"),
        ("Ability_Greataxe_Reap", "Upgrade_Greataxe_Reap_Lifesteal"),
    ] {
        let (weapon, counts) = weapon_with(id);
        let (_, move_point) = weapon_with(ability);
        let mut drive = Drive::new(&[weapon], true);
        drive.learns(&[move_point, counts]);
        drive.tap(ClientKey::Weapon1, REST);
        let counted: Vec<bool> = (0..PLAY)
            .map(|record| {
                let held: &[ClientKey] = if record < TAP {
                    &[ClientKey::Ability1]
                } else {
                    &[]
                };
                drive.hold(held, 1);
                let hits = drive.player().plays.hits_in_a_row();
                hits.contains_key(&counts.crc)
            })
            .collect();
        let first = counted.iter().position(|counted| *counted);
        let first = first.unwrap_or_else(|| panic!("{id}: no hit counted"));
        let records = counted[first..]
            .iter()
            .take_while(|counted| **counted)
            .count();
        assert!(records <= LATEST, "{id}: counted for {records} records");
        assert_no_error(&drive.errors);
    }
}

/// The hits counted for a passive of the hatchet stay while its holder stands with it in the hand,
/// and go once it is put away (retail: 169 of 171).
#[test]
fn a_put_away_weapon_loses_its_hit_counts() {
    let (hatchet, counts) = weapon_with("Passive_Hatchet_Berserk_3LightsToHeavyDMG");
    let mut drive = Drive::new(&[hatchet], true);
    drive.learns(&[counts]);
    drive.tap(ClientKey::Weapon1, REST);
    drive.tap(ClientKey::Attack, REST);
    let has = |drive: &Drive| {
        let hits = drive.player().plays.hits_in_a_row();
        hits.contains_key(&counts.crc)
    };
    assert!(has(&drive), "a light counts");
    drive.tap(ClientKey::Sheathe, REST);
    assert!(!has(&drive), "no hatchet in the hand");
    assert_no_error(&drive.errors);
}

/// A dodge breaks out of a stagger from the second one in a row on, and only while it plays
/// (client trace 2026-12-26: records 34697 and 35526 in the stagger, 26511 and 35452 after it, where
/// ours broke out too and went another way).
#[test]
fn a_dodge_breaks_out_of_the_second_stagger_in_a_row() {
    const LEVEL: i32 = 3;
    const BREAKS_OUT: &str = "Dodge_Stunlock";
    let dodges = |breakout: f32, after: usize| {
        let mut drive = Drive::new(&[], false);
        drive.hold(&[], REST);
        drive.player_mut().script.hit = Some(PlayerHit {
            breakout,
            power_level: LEVEL,
            ..PlayerHit::default()
        });
        drive.hold(&[], after);
        drive.ends("stagger");
        drive.hold(&[ClientKey::Left, ClientKey::Dodge], TAP);
        let played = drive.ends("dodge");
        assert_no_error(&drive.errors);
        played
    };
    assert_eq!(dodges(2.0, TAP), [BREAKS_OUT]);
    assert!(dodges(1.0, TAP).is_empty(), "the first stagger holds it");
    let after = dodges(2.0, REST);
    assert!(
        after.iter().any(|fragment| fragment.starts_with("Dodge"))
            && !after.iter().any(|fragment| fragment == BREAKS_OUT),
        "{after:?}"
    );
}

/// The push of a hit moves the player its way by most of its metres, once, and a hit with no
/// push does not.
#[test]
fn the_push_of_a_hit_moves_the_player_once() {
    const PUSH_M: f32 = 3.0;
    const DECAY: f32 = 0.8;
    const LEVEL: i32 = 3;
    const STUN_FRAMES: f32 = 30.0;
    const NEAR_M: f32 = 0.5;
    let went_m = |along_m: f32| {
        let mut drive = Drive::new(&[], false);
        drive.hold(&[], REST);
        let from = drive.at();
        drive.player_mut().script.hit = Some(PlayerHit {
            power_level: LEVEL,
            way: [1.0, 0.0, 0.0],
            push_m: [0.0, along_m, 0.0],
            push_decay: DECAY,
            stun_frames: STUN_FRAMES,
            ..PlayerHit::default()
        });
        drive.hold(&[], 2 * REST);
        drive.ends("push");
        assert_no_error(&drive.errors);
        drive.at().x - from.x
    };
    let pushed_m = went_m(PUSH_M) - went_m(0.0);
    assert!(
        (pushed_m - PUSH_M).abs() < NEAR_M,
        "pushed {pushed_m} m of {PUSH_M}"
    );
}

/// A player who dies plays on with no script error until it stands again.
#[test]
fn a_dead_player_plays_with_no_script_error() {
    let (item, _) = &installed().weapons[0];
    let mut drive = Drive::new(&[item], true);
    drive.tap(ClientKey::Weapon1, REST);
    drive.hold(&[ClientKey::Attack], TAP);
    drive.kill();
    drive.hold(&[ClientKey::Forward, ClientKey::Attack], REST);
    drive.ends("dead");
    assert_no_error(&drive.errors);
}

/// Retail (176 of 176 give ups): the key `give_up` (531) ends a downed player from 3 s after the
/// fall on, and the dead block names the door's full time.
#[test]
fn a_downed_player_gives_up_by_its_key() {
    const GIVE_UP_PRESS: [u32; 1] = [531];
    const DELAY_MS: u64 = 1_000;
    /// 2 s and then 3 s more.
    const EARLY: usize = 60;
    const LATE: usize = 90;
    let (item, _) = &installed().weapons[0];
    let mut drive = Drive::new(&[item], false);
    drive.hold(&[], REST);
    let fell_ms = drive.now_ms;
    super::attack::tests::put_at_door(&mut drive.world, PLAYER, (fell_ms, DELAY_MS));
    let ends = |drive: &Drive| {
        let vitals = drive.world.world.get::<Vitals>(drive.entity);
        let vitals = vitals.expect("vitals");
        (vitals.downed(), vitals.deaths_door_ms)
    };
    let press = ClientControls::new(InputDevice::Keys).with_recorded(&GIVE_UP_PRESS);
    drive.hold(&[], EARLY);
    drive.send(press.clone());
    drive.hold(&[], TAP);
    assert_eq!(ends(&drive), (true, None), "too soon");
    drive.hold(&[], LATE);
    drive.send(press);
    drive.hold(&[], TAP);
    let door_ms = drive.world.content.deaths_door.time_ms;
    assert_eq!(ends(&drive), (false, Some(door_ms)));
    drive.ends("give up");
    assert_no_error(&drive.errors);
}

/// A player who owns the horse calls it, rides, jumps and dashes with it, and gets off, with no
/// script error.
#[test]
fn a_rider_plays_with_no_script_error() {
    use ClientKey as Key;
    for device in [InputDevice::Keys, InputDevice::Pad] {
        let mut drive = Drive::new(&[], false);
        drive.device = device;
        drive.before = ClientControls::new(device);
        let up = drive.mounts_horse();
        assert!(drive.player().mount.rides(), "{device:?}: it rides, {up:?}");
        assert!(
            up.iter().any(|fragment| fragment.contains("Mount")),
            "{device:?}: {up:?}"
        );
        drive.hold(&[Key::Forward], REST);
        drive.hold(&[Key::Forward, Key::Dodge], TAP);
        drive.hold(&[Key::Forward], REST);
        drive.tap(Key::Jump, REST);
        drive.ends("ride");
        drive.tap(Key::SummonMount, 2 * REST);
        let down = drive.ends("get off");
        assert!(
            !drive.player().mount.rides(),
            "{device:?}: it is off, {down:?}"
        );
        assert_no_error(&drive.errors);
    }
}

/// A player gathers one object of each `GatheringAction` that needs no tool, with no script
/// error.
#[test]
fn a_gatherer_plays_with_no_script_error() {
    let content = &installed().content;
    let mut by_action: BTreeMap<&str, &str> = BTreeMap::new();
    for gatherable in content.gatherables.iter() {
        let Some(action) = gatherable.action.as_deref() else {
            continue;
        };
        if gatherable.by_hand() && !gatherable.tool_required && !gatherable.skinning() {
            let first = by_action.entry(action).or_insert(&gatherable.id);
            *first = (*first).min(&gatherable.id);
        }
    }
    let mut errors = Vec::new();
    let mut gathered = 0;
    for (target, (action, id)) in (1..).zip(&by_action) {
        let mut drive = Drive::new(&[], false);
        drive.hold(&[], TAP);
        place_nodes(&mut drive.world, PLAYER, &[id]);
        let request = request(u64::from(target), target, id);
        let (entity, now_ms) = (drive.entity, drive.now_ms);
        drive
            .world
            .gather_open_world(entity, PLAYER, request, &[], now_ms);
        gathered += drive.world.open_gathers.len();
        drive.hold(&[], 2 * REST);
        drive.ends(&format!("{action}, {id}"));
        errors.extend(drive.errors);
    }
    assert!(gathered > 0, "nothing was gathered of {by_action:?}");
    assert_no_error(&errors);
}

/// What a player sees of its actions: the body runs and sprints, dodges, draws and swaps its
/// weapons, falls dead and stands again at its respawn point.
#[test]
fn each_action_of_a_player_shows_its_effect() {
    use ClientKey as Key;
    const SPRINT: usize = 300;
    const RAN_M: f32 = 10.0;
    const SPRINTED_M: f32 = 45.0;
    const STEERED: usize = 8;
    const STEERED_M: f32 = 0.1;
    let weapons = [0, 4].map(|weapon| installed().weapons[weapon].0.as_str());
    let mut drive = Drive::new(&weapons, false);
    let shows = |played: &[String], fragment: &str| {
        assert!(
            played.iter().any(|played| played.starts_with(fragment)),
            "{fragment}: {played:?}"
        );
    };
    let held = |drive: &Drive| {
        let gear = drive.player().gear.as_ref().expect("gear");
        gear.main_weapon().map(|(item, _)| item.to_owned())
    };
    drive.hold(&[], TAP);
    shows(&drive.ends("log in"), "Idle");
    for (records, least_m) in [(REST, RAN_M), (SPRINT, SPRINTED_M)] {
        let from = drive.at();
        drive.hold(&[Key::Forward], records);
        let ran_m = from.horizontal_distance(drive.at());
        assert!(ran_m > least_m, "ran {ran_m} m in {records} records");
    }
    shows(&drive.ends("sprint"), "Sprint");
    drive.hold(&[], REST);
    let from = drive.at();
    drive.tap(Key::Jump, 0);
    drive.hold(&[Key::Left], STEERED);
    let (up_m, aside_m) = (drive.at().z - from.z, from.horizontal_distance(drive.at()));
    assert!(up_m > 0.0, "it is in the air: {up_m} m");
    assert!(aside_m > STEERED_M, "steered {aside_m} m in the air");
    drive.hold(&[], REST);
    shows(&drive.ends("jump"), "Jump");
    let from = drive.at();
    drive.hold(&[Key::Forward], REST);
    drive.hold(&[Key::Forward, Key::Jump], STEERED);
    assert!(drive.at().z > from.z, "it is in the air");
    drive.hold(&[Key::Forward], REST);
    shows(&drive.ends("running jump"), "Jump");
    drive.hold(&[], REST);
    drive.hold(&[Key::Forward, Key::Dodge], TAP);
    drive.hold(&[], REST);
    shows(&drive.ends("dodge"), "Dodge");
    for (key, weapon) in [Key::Weapon1, Key::Weapon2].into_iter().zip(weapons) {
        drive.tap(key, REST);
        drive.ends("draw");
        assert_eq!(held(&drive).as_deref(), Some(weapon));
    }
    drive.kill();
    drive.hold(&[], REST);
    shows(&drive.ends("die"), "r_Death");
    drive.now_ms += drive.world.combat.min_respawn_ms;
    let back = drive
        .world
        .request_respawn(&connection(PLAYER), None, drive.now_ms)
        .expect("respawn");
    drive.world.ground = Arc::new(Floor::at(back.z));
    drive.hold(&[], REST);
    shows(&drive.ends("respawn"), "Idle");
    assert!(back.horizontal_distance(drive.at()) < 1.0);
    drive.hold(&[Key::Forward], REST);
    shows(&drive.ends("run again"), "Sprint");
    let ran_m = back.horizontal_distance(drive.at());
    assert_no_error(&drive.errors);
    assert!(ran_m > RAN_M, "ran {ran_m} m from the respawn point");
}

/// The autorun (retail `brim_runtoggle_spam`): one record presses its key, the records after it hold
/// the forward navigation input alone. It runs as far as the forward key does, and stops with it.
#[test]
fn the_autorun_runs_like_the_forward_key() {
    const RUN: usize = 200;
    const SAME_M: f32 = 0.5;
    const AUTORUN_KEY: (usize, u32) = (1, 24);
    const FORWARD_NAV: (usize, u32) = (0, 14);
    let weapon = installed().weapons[0].0.as_str();
    let ran = |run: &dyn Fn(&mut Drive)| {
        let mut drive = Drive::new(&[weapon], false);
        drive.hold(&[], TAP);
        drive.ends("log in");
        let from = drive.at();
        run(&mut drive);
        let ran_m = from.horizontal_distance(drive.at());
        let played = drive.ends("run");
        assert!(
            played.iter().any(|played| played.starts_with("Sprint")),
            "{played:?}"
        );
        drive.hold(&[], REST);
        let stopped = drive.at();
        drive.hold(&[], REST);
        assert_eq!(stopped, drive.at(), "it stands");
        assert_no_error(&drive.errors);
        ran_m
    };
    let press = |drive: &mut Drive, (value, bit): (usize, u32)| {
        let controls = ClientControls::new(drive.device);
        drive.send_with(controls, |record| record.slots.values[value] |= 1 << bit);
    };
    let by_key_m = ran(&|drive| {
        drive.hold(&[], 1);
        drive.hold(&[ClientKey::Forward], RUN);
    });
    let by_autorun_m = ran(&|drive| {
        press(drive, AUTORUN_KEY);
        for _ in 0..RUN {
            press(drive, FORWARD_NAV);
        }
    });
    assert!(
        (by_key_m - by_autorun_m).abs() < SAME_M,
        "{by_key_m} m by the key, {by_autorun_m} m by the autorun"
    );
}

/// Each boost item (the gemstone dusts and the oakflesh balms, use tag `Boost`) in a quick slot is
/// used by its key: one less in the slot, and its effect is on the player.
#[test]
fn a_boost_item_in_a_quick_slot_is_used_by_its_key() {
    const BOOSTS: [&str; 8] = [
        "GemstoneDustT2",
        "GemstoneDustT3",
        "GemstoneDustT4",
        "GemstoneDustT5",
        "OakfleshBalmT2",
        "OakfleshBalmT3",
        "OakfleshBalmT4",
        "OakfleshBalmT5",
    ];
    const HELD: u32 = 2;
    let weapon = installed().weapons[0].0.as_str();
    for boost in BOOSTS {
        let mut drive = Drive::new(&[weapon], false);
        let item = installed().content.kits.item(boost).expect("boost");
        let gear = drive.player_mut().into_inner().gear.as_mut().expect("gear");
        gear.renew(item, (HELD, slot::QUICK_SLOT_1), 0, ItemReason::GmGive);
        drive.hold(&[], TAP);
        drive.tap(ClientKey::QuickSlot1, REST);
        let played = drive.ends("use");
        assert_no_error(&drive.errors);
        let gear = drive.player().gear.as_ref().expect("gear");
        let left: u32 = gear
            .carried()
            .iter()
            .filter(|stack| stack.item_id == boost)
            .map(|stack| stack.quantity)
            .sum();
        assert_eq!(left, HELD - 1, "{boost}: {played:?}");
        assert!(
            drive.player().status_effects.holds(lowercase_crc32(boost)),
            "{boost}: its effect"
        );
    }
}

/// A tap and a hold of the attack key hurt the mob in reach, with each weapon, and the hold more
/// but for the bow and the guns. A blunderbuss hurts by its client's pellet message
/// ([`super::attack`]), which no key sends.
#[test]
fn the_light_and_the_heavy_attack_of_each_weapon_hurt_a_mob() {
    use ClientKey as Key;
    const RANGED: &str = "Ranged";
    const PELLETS: &str = "Blunderbuss";
    let mut lost = Vec::new();
    let weapons = installed().weapons.iter();
    for (item, class) in weapons.filter(|(_, class)| !class.contains(PELLETS)) {
        let hurt = |keys: &[Key], records: usize| {
            let mut drive = Drive::new(&[item], true);
            drive.tap(Key::Weapon1, REST);
            drive.ends("draw");
            let health = |drive: &Drive| {
                let mob = drive.world.mobs.health(crate::mobs::mob_entity(0));
                mob.unwrap_or_default()
            };
            let full = health(&drive);
            drive.hold(keys, records);
            drive.hold(&[], REST);
            let played = drive.ends(class);
            assert_no_error(&drive.errors);
            (full - health(&drive), played)
        };
        lost.push((class, hurt(&[Key::Attack], TAP), hurt(&[Key::Attack], HOLD)));
    }
    for (class, (light, tapped), (heavy, held)) in &lost {
        let ranged = class.ends_with(RANGED);
        assert!(
            *light > 0 && (heavy > light || ranged && heavy == light),
            "{class}: light {light} {tapped:?}, heavy {heavy} {held:?}"
        );
    }
}

/// The flail's Defensive Strike puts its `OtherApplyStatusEffect` on the friend beside the player
/// (`Ability_Flail_DefensiveStrike_Helper`, row `1H_Flail_Ability_DefensiveStrike_Ally`), and a
/// player far away gets nothing.
#[test]
fn a_friend_hit_puts_its_effect_on_the_friend() {
    const FLAIL: &str = "Flail";
    const STRIKE: &str = "Ability_Flail_DefensiveStrike";
    const FORTIFY: &str = "Status_Flail_DefensiveStrike_Reinforced";
    const FRIENDS: [(u64, f32, bool); 2] = [(2, 1.0, true), (3, 20.0, false)];
    let (item, _) = installed()
        .weapons
        .iter()
        .find(|(_, class)| class.contains(FLAIL))
        .expect("a flail");
    let mut drive = Drive::new(&[item], false);
    for (friend, away_m, _) in FRIENDS {
        join(&mut drive.world, friend, PLAYER_X + away_m);
    }
    let strike: Vec<&PointRule> = ability_points(item)
        .into_iter()
        .filter(|point| point.id.eq_ignore_ascii_case(STRIKE))
        .collect();
    assert_eq!(strike.len(), 1);
    drive.learns(&strike);
    drive.tap(ClientKey::Weapon1, REST);
    drive.tap(ClientKey::Ability1, REST);
    assert_no_error(&drive.errors);
    for (friend, _, gets) in FRIENDS {
        let entity = drive.world.player_by_number(friend).expect("friend");
        let player = drive.world.world.get::<Player>(entity).expect("friend");
        let held = player.status_effects.holds(lowercase_crc32(FORTIFY));
        assert_eq!(held, gets, "friend {friend}: {:?}", drive.started);
    }
}
