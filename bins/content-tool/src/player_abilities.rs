// SPDX-License-Identifier: AGPL-3.0-or-later
//! `player-abilities`: builds the player ability table (`combat/player-abilities.json`, read by
//! `nw_content::player_abilities`) from the game paks and the content bundle: the client's input
//! action names, and what the action lists of the player's grid say of the hits, the spells, the
//! cooldowns and the weapon accuracy of its fragments.
//!
//! A list with `WeaponRequirements` goes with the weapon stances whose items have one of those
//! item classes ([`stances_of`]). It gives the hit (as a basic attack's,
//! [`crate::player_attacks`]) and the cast spells of each entry of each fragment its actions play
//! that the weapon's tag states can pick ([`possible_tags`]), the `SpellData` row of each cast of
//! an action, and the `Cooldowns_Player` times its actions and fragment entries name. The
//! striking fragments that neither a list nor a stance has give their hits too
//! ([`unlisted_hits`]).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use nw_content::generated::{SpellData, Tables};
use nw_content::player_abilities::{
    FragmentAccuracy, FragmentHit, PlayerAbilities, SpellProjectile, SpellRain, SpellRow,
    SpellTrail, WeaponCooldowns, rain_shot,
};
use nw_content::player_attacks::{AttackHit, Flight, Stance, stance_tags};
use nw_content::spell_throws::SpellThrow;
use nw_content::tree_things::tree_thing_rows;
use nw_formats::input_profile::input_actions;
use nw_formats::mannequin::{
    Action, ActionList, Condition, Fragment, GridList, TagChange, shared_condition,
    shared_conditions,
};

use crate::melee_shapes::WeaponBody;
use crate::player_attacks::{
    AnimationSources, BundleRows, CAST_CLIP, ClipPlay, DAMAGE_CLIP, WeaponStance, build_stances,
    fragment_attack, weapon_body,
};
use crate::spell_throws::{is_of_a_mob, throw_of};
use crate::spell_volumes::SlicePulses;

/// Milliseconds per second.
const MS_PER_S: u64 = 1_000;
/// A root that turns less than this, rad, does not turn the body (`crate::player_script`'s root turns).
pub(crate) const STILL_ROOT_YAW_RAD: f32 = 0.001;
/// The client's input profile: the actions of every input number.
const INPUT_PROFILE: &str = "libs/config/defaultprofile.xml";
/// The clip that moves a running action on to another, and its parameters.
pub(crate) const TRANSITION_CLIP: &str = "CAGE-TransitionInstant";
const TRANSITION_ACTION: &str = "NewAction";
const TRANSITION_FRAGMENT: &str = "NewFragment";
const TRANSITION_CONDITION: &str = "Condition";
/// player spells whose new life no retail recording shows ([`SpellRow::keeps_old_life`])
const HELD_LIVES: [&str; 65] = [
    "AI_MSQ_Empress_Cannon_BallProjectile",
    "AI_Season_04_IceGuardian_IcicleProjectile",
    "Blunderbuss_ASB_Bomb",
    "Blunderbuss_SplittingGrenade",
    "Celestial_Heal_Self",
    "Elemental_Fire_Staff_Heavy",
    "FireStaff_PillarOfFire_DMG_Upgrade",
    "FireStaff_PillarOfFire_Mana_Gain_Upgrade",
    "FireStaff_Siege_ScorchedEarth",
    "FireStaff_Siege_Shoot_Explosion",
    "FireStaff_Siege_Shoot_Explosion_Damage",
    "FireStaff_Speed_Bombs",
    "FireStaff_Speed_Bombs_DMG_Upgrade",
    "FireStaff_Speed_Bombs_Range_Upgrade",
    "FireStaff_Speed_Intro",
    "IceMagic_Spell_IceStorm_Damage",
    "IceMagic_Spell_Pylon",
    "IceMagic_Spell_PylonBurst",
    "LifeStaff_HealingWave",
    "LifeStaff_HealingWave_CastRange_Upgrade",
    "LifeStaff_HealingWave_CastRange_Upgrade_Self",
    "LifeStaff_HealingWave_Mana_Upgrade",
    "LifeStaff_HealingWave_Mana_Upgrade_Self",
    "LifeStaff_HealingWave_Self",
    "LifeStaff_HealingWave_SpellPower_Upgrade",
    "LifeStaff_HealingWave_SpellPower_Upgrade_Self",
    "LifeStaff_Heavy_Heal",
    "LifeStaff_Speed_Intro",
    "LifeStaff_TouchOfLight",
    "LifeStaff_TouchOfLight_Buff_Upgrade",
    "LifeStaff_TouchOfLight_Buff_Upgrade_Self",
    "LifeStaff_TouchOfLight_Mana_Upgrade",
    "LifeStaff_TouchOfLight_Mana_Upgrade_Self",
    "LifeStaff_TouchOfLight_Self",
    "LightningFields_Throwable_Base_Projectile",
    "Raid_CutlassKeys00_Water_Throwable_Projectile",
    "Rune_StoneForm_Dominator_AoE",
    "Siphon_Healing_Check_To_Cast",
    "Spell_Ability_Bow_Explosive_Base",
    "Spell_Ability_Bow_Explosive_Upgrade",
    "Spell_Ability_Firestaff_Fireball_ScorchedEarth",
    "Spell_Ability_Firestaff_Fireball_ScorchedEarth_Upgrade",
    "Spell_Ability_LifeStaff_OrbofProtection_AOE",
    "Spell_Ability_LifeStaff_OrbofProtection_HOT_AOE",
    "Spell_Catacombs_Powerup_HollowedEyes",
    "Spell_Catacombs_Powerup_ImmortalRally",
    "Spell_Catacombs_Powerup_Lifestaff_SplashofLight",
    "Spell_Catacombs_Powerup_Netherbloom",
    "Spell_Dagger_AuraBlast_AOE",
    "Spell_Dagger_AuraBlast_AOE_Upgraded",
    "Spell_Flail_Slam_Barrage_AOE",
    "Spell_Flail_Slam_Barrage_Enemy",
    "Spell_Flail_Slam_Barrage_Friendly",
    "Spell_LifeStaff_DivineEmbrace",
    "Spell_LifeStaff_DivineEmbrace_Self",
    "Spell_LifeStaff_Heavy_Projectile_Aoe",
    "Spell_LifeStaff_Light_Projectile_Aoe",
    "Spell_LifeStaff_LightsEmbrace_Revive",
    "Spell_LifeStaff_LightsEmbrace_Revive_DD",
    "Throwable_Base_Projectile",
    "Torch_Throwable_Base_Projectile",
    "WarHammer_Spell_MightyGavel",
    "WarHammer_Spell_MightyGavel_Upg",
    "WarHammer_Spell_WreckingBall",
    "War_Hammer_Special",
];
/// What the build made and left out.
#[derive(Debug, Default)]
pub struct PlayerAbilitiesReport {
    /// Input action names written.
    pub inputs: usize,
    /// Hits and shots of ability fragments written.
    pub hits: usize,
    /// Spells written.
    pub spells: usize,
    /// Cooldown times written, over the weapons.
    pub cooldowns: usize,
    /// Weapon accuracy entries written.
    pub accuracy: usize,
    /// Each list or part left out, and why.
    pub skipped: Vec<(String, String)>,
}

/// The rows of the data tables an ability list reads.
pub(crate) struct AbilityRows<'a> {
    /// `Cooldowns_Player` time, ms, by lowercase ability id.
    cooldowns: HashMap<String, (String, u64)>,
    /// `ManaCosts_Player` cost by lowercase cost id.
    mana: HashMap<String, f32>,
    /// `SpellData` rows by lowercase spell id.
    spells: HashMap<String, &'a SpellData>,
}

impl<'a> AbilityRows<'a> {
    pub(crate) fn of(tables: &'a Tables) -> Self {
        Self {
            cooldowns: tables
                .cooldown_data
                .iter()
                .flat_map(|table| &table.rows)
                .map(|row| {
                    (
                        row.ability_id.to_lowercase(),
                        (
                            row.ability_id.clone(),
                            u64::try_from(row.time).unwrap_or_default() * MS_PER_S,
                        ),
                    )
                })
                .collect(),
            mana: tables
                .mana_data
                .iter()
                .flat_map(|table| &table.rows)
                // A mana cost is a small number.
                .map(|row| (row.cost_id.to_lowercase(), row.mana_cost as f32))
                .collect(),
            spells: tables
                .spell_data
                .iter()
                .flat_map(|table| &table.rows)
                .chain(tree_thing_rows())
                .map(|row| (row.spell_id.to_lowercase(), row))
                .collect(),
        }
    }

    fn mana_of(&self, cost: &str) -> Option<f32> {
        self.mana.get(&cost.to_lowercase()).copied()
    }

    /// The spell row `id`, with its projectile from `sources`, its slice's lasting and its
    /// secondary and tertiary spells (when `with_inner`); a ranged spell without its ranged
    /// attack or flight, and an inner spell without a row, go into `skipped`.
    /// [`AbilityRows::spell`] with its inner spells, for the flying spells of the cast clips
    /// that make a fragment's hit ([`crate::player_attacks::SpellOf`]); what it leaves out goes
    /// into `notes`.
    pub(crate) fn spell_of<'s>(
        &'s self,
        sources: &'s AnimationSources,
        notes: &'s RefCell<Vec<(String, String)>>,
    ) -> impl Fn(&str) -> Option<SpellRow> + 's {
        move |id| self.spell(id, sources, &mut notes.borrow_mut(), true)
    }

    fn spell(
        &self,
        id: &str,
        sources: &AnimationSources,
        skipped: &mut Vec<(String, String)>,
        with_inner: bool,
    ) -> Option<SpellRow> {
        let row = self.spells.get(&id.to_lowercase())?;
        let prefab = row.spell_prefab_path.as_deref();
        Some(self.spell_on((row, prefab), sources, skipped, with_inner))
    }

    /// [`AbilityRows::spell`] of the row `row` on the slice of `prefab`
    fn spell_on(
        &self,
        (row, prefab): (&SpellData, Option<&str>),
        sources: &AnimationSources,
        skipped: &mut Vec<(String, String)>,
        with_inner: bool,
    ) -> SpellRow {
        let mut inner = |kind: &str, inner_id: Option<&str>| {
            let inner_id = inner_id.filter(|own| with_inner && !own.is_empty())?;
            let spell = self.spell(inner_id, sources, skipped, false);
            if spell.is_none() {
                skipped.push((
                    row.spell_id.clone(),
                    format!("{kind} spell {inner_id}: no row"),
                ));
            }
            spell
        };
        let inner_spells = [
            inner("secondary", row.secondary_spell_id.as_deref()),
            inner("tertiary", row.tertiary_spell_id.as_deref()),
        ];
        let prefab = prefab.map(str::to_lowercase);
        let slice_lasting_ms = prefab
            .as_ref()
            .and_then(|prefab| sources.slice_lastings.get(prefab))
            .copied();
        let blasts = prefab
            .as_ref()
            .and_then(|prefab| sources.slice_blasts.get(prefab))
            .into_iter()
            .flatten()
            .filter_map(|blast| blast.clone().for_spell(row))
            .collect();
        let volumes = prefab
            .as_ref()
            .and_then(|prefab| sources.slice_pulses.get(prefab));
        let pulses = volumes.map_or_else(Vec::new, |volumes| volumes.for_spell(row));
        let projectile = match (&row.ranged_attack_profile, &row.ranged_attack_name) {
            (Some(profile), Some(name)) => {
                let projectile = spell_projectile(sources, profile, name, row);
                if projectile.is_none() {
                    skipped.push((
                        row.spell_id.clone(),
                        format!("no ranged attack {profile}/{name} or no flight"),
                    ));
                }
                projectile
            }
            _ => None,
        };
        let spell = SpellRow::of_data(
            row,
            row.mana_cost.as_deref().and_then(|cost| self.mana_of(cost)),
            projectile,
            inner_spells,
            (slice_lasting_ms, blasts, pulses),
        );
        let own_row_hits = !volumes.is_some_and(SlicePulses::idles_own_row);
        let casts = volumes.map_or_else(Vec::new, |volumes| volumes.casts().to_vec());
        for cast in &casts {
            if !self.spells.contains_key(&cast.spell.to_lowercase()) {
                let why = format!("casts {} by itself: no row", cast.spell);
                skipped.push((row.spell_id.clone(), why));
            }
        }
        SpellRow {
            damage_row: spell.damage_row.clone().filter(|_| own_row_hits),
            slice_life_ms: volumes.and_then(SlicePulses::life_ms),
            gifts: volumes.map_or_else(Vec::new, |volumes| volumes.gifts(row)),
            areas_from_ms: volumes.and_then(|volumes| volumes.areas_from_ms(row)),
            casts,
            trail: self.trail(row, sources, skipped).map(Box::new),
            keeps_old_life: HELD_LIVES.contains(&row.spell_id.as_str()),
            structures: prefab.is_some_and(|prefab| sources.structure_slices.contains(&prefab)),
            spares_downed: volumes
                .zip(row.damage_table_row.as_deref())
                .is_some_and(|(volumes, own_row)| volumes.spares_downed(own_row)),
            rain: rain_of(row, sources).map(Box::new),
            touch: volumes.and_then(|volumes| volumes.touch(row)).map(Box::new),
            thrown: self.thrown(row, sources, skipped).map(Box::new),
            ..spell
        }
    }

    /// what the spell `row` leaves on its way; `None` for one that leaves nothing
    fn trail(
        &self,
        row: &SpellData,
        sources: &AnimationSources,
        skipped: &mut Vec<(String, String)>,
    ) -> Option<SpellTrail> {
        let dropped = self
            .spells
            .get(&row.secondary_spell_id.as_ref()?.to_lowercase())?;
        let step_m = SpellTrail::step_of(row, dropped)?;
        let dropped = self.second_of(row, dropped, sources, skipped);
        Some(SpellTrail {
            step_m,
            dropped: Box::new(dropped),
        })
    }

    /// the spell `second` that the spell `row` of a creature casts
    fn second_of(
        &self,
        row: &SpellData,
        second: &SpellData,
        sources: &AnimationSources,
        skipped: &mut Vec<(String, String)>,
    ) -> SpellRow {
        let own = second.spell_prefab_path.as_deref();
        let prefab = row.secondary_prefab_path.as_deref().or(own);
        SpellRow {
            // the blasts of the table are those of the players
            blasts: Vec::new(),
            slice_lasting_ms: None,
            ..self.spell_on((second, prefab), sources, skipped, false)
        }
    }

    /// how a mob throws the spell `row`; `None` for one that does not fly
    fn thrown(
        &self,
        row: &SpellData,
        sources: &AnimationSources,
        skipped: &mut Vec<(String, String)>,
    ) -> Option<SpellThrow> {
        let named = (
            row.ranged_attack_profile.clone()?,
            row.ranged_attack_name.clone()?,
        );
        let attack = *sources.thrown.attacks.get(&named)?;
        let shot = *sources.ranged.get(&named)?;
        let prefab = row.spell_prefab_path.as_deref()?.to_lowercase();
        let flight = *sources.flights.get(&prefab)?;
        let second = row
            .secondary_spell_id
            .as_ref()
            .and_then(|second| self.spells.get(&second.to_lowercase()))
            .map(|second| self.second_of(row, second, sources, skipped));
        let split = sources.thrown.splits.get(&prefab).cloned();
        Some(throw_of(row, (attack, shot), flight, (second, split)))
    }

    /// Every spell of the game data by id: a player's script can cast any of them, also ones no
    /// action list of a weapon names. A flying spell with no flight goes into `skipped`; it stays in
    /// the table for the volumes of its slice, its rain or its trail, and when its profile is that of
    /// a mob: a mob casts it, and takes what its slice does from here.
    fn every_spell(
        &self,
        sources: &AnimationSources,
        skipped: &mut Vec<(String, String)>,
    ) -> Vec<SpellRow> {
        self.spells
            .iter()
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .filter_map(|(id, row)| {
                let spell = self.spell(id, sources, skipped, true)?;
                let stays = row.ranged_attack_profile.as_deref().is_none_or(is_of_a_mob);
                let acts = spell.has_volumes() || spell.rain.is_some() || spell.trail.is_some();
                (spell.projectile.is_some() || stays || acts).then_some(spell)
            })
            .collect()
    }
}

/// the rain of the spell `row`; its shots hit in the volumes of their own slice
fn rain_of(row: &SpellData, sources: &AnimationSources) -> Option<SpellRain> {
    let (id, prefab) = rain_shot(row)?;
    let prefab = prefab.to_lowercase();
    let volumes = sources.slice_pulses.get(&prefab);
    // the `Radius` is that of the rain
    let own = SpellData {
        radius: None,
        ..row.clone()
    };
    let shot = SpellRow {
        structures: sources.structure_slices.contains(&prefab),
        touch: volumes
            .and_then(|volumes| volumes.touch(&own))
            .map(Box::new),
        ..SpellRow::of_shot(
            id,
            volumes.and_then(SlicePulses::life_ms),
            volumes.map_or_else(Default::default, |volumes| {
                (volumes.for_spell(&own), volumes.shot_gifts(&own))
            }),
        )
    };
    SpellRain::of_data(row, shot)
}

/// The projectile of the spell `row`: its ranged attack `profile` / `name` and its prefab's
/// flight (none for a hit scan).
fn spell_projectile(
    sources: &AnimationSources,
    profile: &str,
    name: &str,
    row: &SpellData,
) -> Option<SpellProjectile> {
    let shot = *sources.ranged.get(&(profile.to_owned(), name.to_owned()))?;
    let flight = if shot.hit_scan {
        None
    } else {
        let prefab = row.spell_prefab_path.as_deref()?.to_lowercase();
        Some(Flight {
            launch: shot.launch,
            ..*sources.flights.get(&prefab)?
        })
    };
    Some(SpellProjectile {
        range_m: shot.range_m,
        radius_m: shot.radius_m,
        drop_after_m: shot.drop_after_m,
        flight,
        falloff: shot.falloff,
        bounce: shot.bounce,
    })
}

/// The weapon stance of each item class of `classes` (any case), in their order, each once: the
/// first whose `MannequinTag` cell names the class (`1H_Melee,Sword` for `Sword`), else the first
/// whose items have it (`2HAxe` items are `2H_Melee,GreatAxe`). The tag comes first because tools
/// carry weapon classes too (the fleshing knife items are of class `Sword`, Observed in the
/// bundle). A list of several classes has the stance of each: the firearms list
/// (`playeractions_firearms.actionlist`, `Musket` and `Blunderbuss`) plays the musket's shots
/// and the blunderbuss's.
fn stances_of<'a>(rows: &'a BundleRows, classes: &[String]) -> Vec<&'a String> {
    let mut stances: Vec<&String> = Vec::new();
    for class in classes {
        let named = |own: &str| own.eq_ignore_ascii_case(class);
        let stance = rows
            .weapon_classes
            .keys()
            .find(|cell| stance_tags(cell).iter().any(|tag| named(tag)))
            .or_else(|| {
                rows.weapon_classes
                    .iter()
                    .find(|(_, own)| own.iter().any(|own| named(own)))
                    .map(|(cell, _)| cell)
            });
        if let Some(stance) = stance
            && !stances.contains(&stance)
        {
            stances.push(stance);
        }
    }
    stances
}

/// A weapon stance of an action list ([`stances_of`]): its `MannequinTag` cell, its rows and its
/// body.
struct ListStance<'a> {
    cell: &'a str,
    weapon: &'a WeaponStance,
    body: Result<Option<WeaponBody<'a>>, String>,
}

impl ListStance<'_> {
    /// The entry of tags `entry` holds every tag of this stance's cell.
    fn held_by(&self, entry: &[&str]) -> bool {
        stance_tags(self.cell)
            .iter()
            .all(|tag| entry.iter().any(|own| own.eq_ignore_ascii_case(tag)))
    }
}

/// The stances of the `MannequinTag` cells `cells` that the weapon rows of `rows` have.
fn list_stances<'a>(
    sources: &'a AnimationSources,
    rows: &'a BundleRows,
    cells: impl IntoIterator<Item = &'a String>,
) -> Vec<ListStance<'a>> {
    cells
        .into_iter()
        .filter_map(|cell| {
            let weapon = rows.weapons.get(cell)?;
            Some(ListStance {
                cell,
                weapon,
                body: weapon_body(&sources.bodies, weapon),
            })
        })
        .collect()
}

/// The stance of `stances` whose cell tags the entry of tags `entry` holds, of those the one of
/// the most tags; the cell of no tag, which every entry holds, names no stance of the entry.
fn named_stance<'s, 'a>(
    stances: &'s [ListStance<'a>],
    entry: &[&str],
) -> Option<&'s ListStance<'a>> {
    stances
        .iter()
        .filter(|stance| !stance_tags(stance.cell).is_empty() && stance.held_by(entry))
        .max_by_key(|stance| stance_tags(stance.cell).len())
}

/// The melee hits of the player database fragments that strike and whose names (lower case) are
/// not in `taken`: the Slayer script plays them, and no action list or stance gives their shapes
/// (the dagger's abilities, which no list names; the heart runes, whose list has no weapon). An
/// entry whose tags name no weapon stance has no weapon: its shapes hang on the body.
fn unlisted_hits(
    (sources, rows, data): (&AnimationSources, &BundleRows, &AbilityRows<'_>),
    taken: &BTreeSet<String>,
    possible: &[String],
    skipped: &mut Vec<(String, String)>,
) -> Vec<FragmentHit> {
    let names: BTreeMap<String, &str> = sources
        .player
        .iter()
        .flat_map(|adb| &adb.fragments)
        .filter(|entry| entry.clips_of(DAMAGE_CLIP).next().is_some())
        .map(|entry| (entry.name.to_lowercase(), entry.name.as_str()))
        .filter(|(name, _)| !taken.contains(name))
        .collect();
    let stances = list_stances(sources, rows, rows.weapons.keys());
    let no_weapon = WeaponStance::default();
    let bare = ListStance {
        cell: "",
        weapon: &no_weapon,
        body: Ok(None),
    };
    let spell_notes = RefCell::new(Vec::new());
    let spell_of = data.spell_of(sources, &spell_notes);
    let mut hits = Vec::new();
    for fragment in names.into_values() {
        for entry_tags in entry_tags_of(sources, fragment, possible) {
            let entry: Vec<&str> = entry_tags.iter().map(String::as_str).collect();
            let stance = named_stance(&stances, &entry).unwrap_or(&bare);
            let built = fragment_attack(
                sources,
                (rows, &spell_of),
                stance.weapon,
                stance.body.as_ref(),
                &entry,
                // no action list names it
                "",
                fragment,
            );
            match built {
                Ok(attack) if matches!(&attack.hit, AttackHit::Melee { shapes } if !shapes.is_empty()) =>
                {
                    hits.push(FragmentHit {
                        tags: entry_tags.clone(),
                        attack,
                    });
                }
                Ok(_) => {}
                Err(why) => skipped.push((format!("{fragment} hit"), why)),
            }
        }
    }
    skipped.extend(spell_notes.take());
    hits
}

/// Where the `CAGE-TransitionInstant` clips of `fragments` lead: the fragments that the running
/// action goes on with (a clip with a `NewFragment` and no `NewAction`, also when an action of the
/// list plays that fragment), and the conditions of all of them: that of `list` with the clip's
/// name, else the one of the character's one table `shared` ([`shared_condition`]).
fn transitions_of(
    fragments: &[&Fragment],
    list: &ActionList,
    shared: &[(String, Condition)],
) -> (Vec<String>, Vec<Condition>) {
    let mut next = Vec::new();
    let mut conditions = Vec::new();
    for clip in fragments
        .iter()
        .flat_map(|fragment| fragment.clips_of(TRANSITION_CLIP))
    {
        let named = |key| clip.param(key).filter(|value| !value.is_empty());
        if named(TRANSITION_ACTION).is_none() {
            let Some(fragment) = named(TRANSITION_FRAGMENT) else {
                continue;
            };
            next.push(fragment.to_owned());
        }
        conditions.extend(named(TRANSITION_CONDITION).and_then(|name| {
            list.resolved_condition(name)
                .or_else(|| shared_condition(shared, name))
        }));
    }
    (next, conditions)
}

/// The conditions of the `CAGE-CastSpell` clips of `fragments` that can play for `tags`.
fn cast_conditions<'a>(
    sources: &'a AnimationSources,
    fragments: &'a [&Fragment],
    tags: &'a [&str],
) -> impl Iterator<Item = Condition> + 'a {
    fragments
        .iter()
        .flat_map(|fragment| fragment.clips_of(CAST_CLIP))
        .filter_map(|clip| match sources.clip_play(clip, tags) {
            ClipPlay::When(condition) => Some(condition),
            ClipPlay::Always | ClipPlay::Never => None,
        })
}

/// The Mannequin tags that an action of `list` sets: as it starts, as it stops or in a branch
/// (an `OnEnter` or `OnExit` of `Set`, in its default or a named case). A fragment entry that
/// needs a tag no stance and no action of the weapon's lists gives never plays for the weapon.
fn tags_set_in(list: &ActionList) -> Vec<String> {
    let mut tags: Vec<String> = list
        .actions
        .iter()
        .flat_map(|action| &action.tag_activities)
        .flat_map(|activity| {
            activity
                .default
                .iter()
                .chain(activity.cases.iter().map(|(_, case)| case))
        })
        .filter(|case| case.on_enter == TagChange::Set || case.on_exit == TagChange::Set)
        .map(|case| case.tag.clone())
        .collect();
    tags.sort();
    tags.dedup();
    tags
}

/// The tag sets of the entries of fragment `name` (any case) of the player databases that a
/// character whose tags are among `possible` can play, each once, in database and file order:
/// the entries without fragment tags whose every tag is in `possible` (any case).
fn entry_tags_of(sources: &AnimationSources, name: &str, possible: &[String]) -> Vec<Vec<String>> {
    let has = |tag: &String| possible.iter().any(|own| own.eq_ignore_ascii_case(tag));
    let mut found: Vec<Vec<String>> = Vec::new();
    for entry in sources
        .player
        .iter()
        .flat_map(|adb| &adb.fragments)
        .filter(|entry| entry.name.eq_ignore_ascii_case(name) && entry.frag_tags.is_empty())
        .filter(|entry| entry.tags.iter().all(has))
    {
        let same = |own: &Vec<String>| {
            own.len() == entry.tags.len()
                && own.iter().all(|tag| {
                    entry
                        .tags
                        .iter()
                        .any(|other| other.eq_ignore_ascii_case(tag))
                })
        };
        if !found.iter().any(same) {
            found.push(entry.tags.clone());
        }
    }
    found
}

/// The tags a character can hold while the lists of the grid list `list` run: the stance tags
/// of every weapon stance whose tags or items name one of its weapon classes (the bow's `Bow` and
/// `Bow,LongBow`: Observed, `WeaponItemDefinitions` of build 25810808 gives `Bow,LongBow` to the
/// player bows `BowT1` to `BowT5` and `Bow` to the tutorial and mob bows), and the tags that an
/// action of a grid list on for one of those classes sets ([`tags_set_in`]: the lists of a weapon
/// run as one).
fn possible_tags(sources: &AnimationSources, rows: &BundleRows, list: &GridList) -> Vec<String> {
    let names = |class: &String| {
        list.weapon_classes
            .iter()
            .any(|own| own.eq_ignore_ascii_case(class))
    };
    let mut tags: Vec<String> = rows
        .weapon_classes
        .iter()
        .filter(|(cell, classes)| stance_tags(cell).iter().any(names) || classes.iter().any(names))
        .flat_map(|(cell, _)| stance_tags(cell))
        .collect();
    let own_path = list.pak_path();
    for path in sources
        .grid
        .iter()
        .filter(|grid| grid.weapon_classes.iter().any(names))
        .map(GridList::pak_path)
        .chain(std::iter::once(own_path))
    {
        if let Some(index) = sources.action_paths.iter().position(|own| *own == path) {
            tags.extend(tags_set_in(&sources.actions[index]));
        }
    }
    tags.sort();
    tags.dedup();
    tags
}

/// The cooldown ids `condition` tests, into `cooldowns`.
fn tested_cooldowns(condition: &Condition, cooldowns: &mut Vec<String>) {
    match condition {
        Condition::All(parts) | Condition::Any(parts) => {
            for part in parts {
                tested_cooldowns(part, cooldowns);
            }
        }
        Condition::Not(part) => tested_cooldowns(part, cooldowns),
        Condition::Cooldown(test) => cooldowns.push(test.ability.clone()),
        _ => {}
    }
}

/// The cooldown ids that `action` starts or tests: those its ability parts name and those of each
/// of its conditions (activation, deactivation, casts, tag and state activities with their cases,
/// tag group clears, fragment cases, the heart rune charge).
fn action_cooldowns(action: &Action) -> Vec<String> {
    let tag_branches = action
        .tag_activities
        .iter()
        .flat_map(|activity| activity_conditions(&activity.condition, &activity.cases));
    let state_branches = action
        .state_activities
        .iter()
        .flat_map(|activity| activity_conditions(&activity.condition, &activity.cases));
    let conditions = action
        .activation
        .iter()
        .chain(&action.deactivation)
        .chain(action.casts.iter().map(|cast| &cast.condition))
        .chain(tag_branches)
        .chain(state_branches)
        .chain(action.group_clears.iter().map(|clear| &clear.condition))
        .chain(action.fragment_cases.iter().map(|case| &case.condition))
        .chain(action.charge_take.iter().map(|take| &take.condition));
    let mut cooldowns = Vec::new();
    for condition in conditions {
        tested_cooldowns(condition, &mut cooldowns);
    }
    if let Some(ability) = &action.ability {
        for cooldown in &ability.cooldowns {
            tested_cooldowns(&cooldown.condition, &mut cooldowns);
            cooldowns.push(cooldown.ability.clone());
        }
        cooldowns.extend(
            ability
                .fragment_cooldowns
                .iter()
                .map(|cooldown| cooldown.ability.clone()),
        );
        cooldowns.extend(ability.needs_ready.iter().cloned());
    }
    cooldowns
}

/// The condition of the branches an activity is in, `branch`, and those of its `<Conditional>`
/// cases `cases`.
fn activity_conditions<'a, Case>(
    branch: &'a Condition,
    cases: &'a [(Condition, Case)],
) -> impl Iterator<Item = &'a Condition> {
    std::iter::once(branch).chain(cases.iter().map(|(condition, _)| condition))
}

/// What the fragment rows of one action list are read from: the animation sources, the bundle
/// rows, the ability rows, and the list with the character's named conditions it reads.
type FragmentSources<'a> = (
    &'a AnimationSources,
    &'a BundleRows,
    &'a AbilityRows<'a>,
    (&'a ActionList, &'a [(String, Condition)]),
);

/// The player database entry of fragment `fragment_name` for the tag state `entry`, as its root
/// scope among `scopes` looks it up: with that scope's own tags added
/// ([`nw_formats::mannequin::ControllerDef::scope_tags`]). The root scope is the one first in
/// `<ScopeDefs>` (Inferred: Mannequin runs an action's fragment on the lowest scope of its
/// scope mask). Observed (`playermalecontrollerdefs.xml` and `player_rifle.adb`, build
/// 25810808): `Ability_Musket_LoadChargeShot_UB` plays on `OffhandTransition` alone, whose tag
/// is `Offhand`; its `Offhand+2H_Ranged+Rifle` entry holds the clip, and its `2H_Ranged+Rifle`
/// entry holds procedural clips only.
fn root_scope_entry<'a>(
    sources: &'a AnimationSources,
    fragment_name: &str,
    entry: &[&str],
    scopes: &[String],
) -> Option<&'a Fragment> {
    let controller = &sources.controller;
    let root = scopes
        .iter()
        .filter_map(|scope| {
            Some((
                controller.scopes.iter().position(|own| own == scope)?,
                scope,
            ))
        })
        .min()
        .map(|(_, scope)| scope);
    let scoped: Vec<&str> = entry
        .iter()
        .copied()
        .chain(
            root.into_iter()
                .flat_map(|scope| controller.scope_tags(scope))
                .map(String::as_str),
        )
        .collect();
    sources.player_fragment_any_case(fragment_name, &scoped)
}

/// What one entry of a fragment gives.
#[derive(Debug, Default)]
struct FragmentParts {
    hit: Option<FragmentHit>,
    /// The fragments its transitions go on with, and the conditions of its transitions and casts.
    next: Vec<String>,
    conditions: Vec<Condition>,
}

/// The parts of the entry of fragment `fragment_name` for the tag state `entry` (the entry's own
/// tags), which action `action_name` of `action_list` (whose transitions read the character's
/// named conditions `shared`) plays with one of the list's weapon stances `stances`: the stance
/// whose cell tags the entry holds, else the first with a hit for the entry, else the first. Its
/// player database entry on its root scope ([`root_scope_entry`]) and that stance's attach
/// database entry for those tags give them (what the build leaves out goes into `skipped`). `None` when neither database has an
/// entry for them. Observed (build 25810808): the firearms list's `Firearm_Shoot_Primary_UpperBody`
/// entry `2H_Ranged+Aim` holds no stance's cell and hits `MusketAttack1` with the musket
/// stance, the entry `2H_Ranged+Blunderbuss+Aim+TEMP_WeaponMaster` hits
/// `Blunderbuss_ZeroDamage_Mortar` with the blunderbuss stance.
fn fragment_parts(
    (sources, rows, data, (action_list, shared)): FragmentSources<'_>,
    stances: &[ListStance<'_>],
    action_name: &str,
    fragment_name: &str,
    entry: &[&str],
    skipped: &mut Vec<(String, String)>,
) -> Option<FragmentParts> {
    let scopes = sources.controller.scopes_of(fragment_name, entry);
    let player = root_scope_entry(sources, fragment_name, entry, scopes);
    let spell_notes = RefCell::new(Vec::new());
    let spell_of = data.spell_of(sources, &spell_notes);
    let mine = |stance: &ListStance<'_>| {
        fragment_attack(
            sources,
            (rows, &spell_of),
            stance.weapon,
            stance.body.as_ref(),
            entry,
            action_name,
            fragment_name,
        )
    };
    let candidates: Vec<&ListStance<'_>> = match stances.iter().find(|stance| stance.held_by(entry))
    {
        Some(holder) => vec![holder],
        None => stances.iter().collect(),
    };
    let mut mined = candidates.into_iter().map(|stance| (stance, mine(stance)));
    let chosen = match mined.next() {
        Some((first, Err(why))) => mined
            .find(|(_, hit)| hit.is_ok())
            .or(Some((first, Err(why)))),
        first => first,
    };
    let attach = chosen
        .as_ref()
        .and_then(|(stance, _)| stance.weapon.attach.as_ref())
        .and_then(|path| sources.attach.get(path))
        .and_then(|adb| {
            let found = adb
                .fragments
                .iter()
                .find(|own| own.name.eq_ignore_ascii_case(fragment_name))?;
            adb.best(&found.name, entry)
        });
    let found: Vec<&Fragment> = attach.into_iter().chain(player).collect();
    if found.is_empty() {
        return None;
    }
    let hit = chosen.and_then(|(_, hit)| {
        hit.map_err(|why| skipped.push((format!("{action_name} hit"), why)))
            .ok()
    });
    skipped.extend(spell_notes.take());
    let (next, mut conditions) = transitions_of(&found, action_list, shared);
    conditions.extend(cast_conditions(sources, &found, entry));
    Some(FragmentParts {
        hit: hit.map(|attack| FragmentHit {
            tags: entry.iter().map(|tag| (*tag).to_owned()).collect(),
            attack,
        }),
        next,
        conditions,
    })
}

/// What the actions of a grid list and the fragments they play give.
#[derive(Debug, Default)]
struct ListParts {
    hits: Vec<FragmentHit>,
    /// The `Cooldowns_Player` times, ms, by ability id.
    cooldowns_ms: BTreeMap<String, u64>,
}

/// The parts of the grid list `list`, whose action list is `action_list` and whose
/// transitions read the character's named conditions `shared` ([`shared_conditions`]), in the
/// tag states of the tags `possible`. A list of no weapon class plays no
/// stance, but an entry of it with no hit takes the shot (a projectile or a hit scan, no melee
/// hit: the basic attacks' hits are the stances' own) of the stance whose cell tags it holds
/// ([`ListStance::held_by`]; of those the one of the most tags; the cell of no tag, which every
/// entry holds, names no stance of the entry). Observed
/// (build 25810808): `playeractions_attack.actionlist` names no weapon class and plays the basic
/// attacks of every stance, among them the void gauntlet's `Attack_Primary_Upperbody_C1` entry
/// `MagicGauntlet+VoidGauntlet`, which shoots `VoidGauntlet_Primary`.
fn list_parts(
    (sources, rows, data): (&AnimationSources, &BundleRows, &AbilityRows<'_>),
    list: &GridList,
    (action_list, shared): (&ActionList, &[(String, Condition)]),
    possible: &[String],
    skipped: &mut Vec<(String, String)>,
) -> ListParts {
    let actions = &action_list.actions;
    let label = list.weapon_classes.join("+");
    let of_every_stance = list.weapon_classes.is_empty();
    let listed = stances_of(rows, &list.weapon_classes);
    if listed.is_empty() {
        skipped.push((label, "no weapon stance has these item classes".to_owned()));
    }
    let cells: Vec<&String> = if of_every_stance {
        rows.weapons.keys().collect()
    } else {
        listed
    };
    let stances = list_stances(sources, rows, cells);
    let mut parts = ListParts::default();
    let mut cooldowns: Vec<String> = actions.iter().flat_map(action_cooldowns).collect();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    // Each fragment an action plays (its own and the fragment of each of its fragment cases,
    // `ChangeActionFragment`), then each one a transition switches a running action to, with
    // the action it belongs to.
    let mut wanted: Vec<(String, String)> = actions
        .iter()
        .flat_map(|action| {
            std::iter::once(&action.fragment)
                .chain(action.fragment_cases.iter().map(|case| &case.fragment))
                .filter(|fragment| !fragment.is_empty())
                .map(|fragment| (action.name.clone(), fragment.clone()))
        })
        .collect();
    let mut next = 0;
    while let Some((action_name, fragment_name)) = wanted.get(next).cloned() {
        next += 1;
        if seen.contains(&fragment_name.to_lowercase()) {
            continue;
        }
        for entry_tags in entry_tags_of(sources, &fragment_name, possible) {
            let entry: Vec<&str> = entry_tags.iter().map(String::as_str).collect();
            let parts_with = |stances: &[ListStance<'_>], skipped: &mut Vec<(String, String)>| {
                fragment_parts(
                    (sources, rows, data, (action_list, shared)),
                    stances,
                    &action_name,
                    &fragment_name,
                    &entry,
                    skipped,
                )
            };
            let Some(mut own) = parts_with(if of_every_stance { &[] } else { &stances }, skipped)
            else {
                continue;
            };
            seen.insert(fragment_name.to_lowercase());
            if of_every_stance && own.hit.is_none() {
                own.hit = named_stance(&stances, &entry)
                    .and_then(|stance| parts_with(std::slice::from_ref(stance), &mut Vec::new()))
                    .and_then(|stanced| stanced.hit)
                    .filter(|hit| !matches!(hit.attack.hit, AttackHit::Melee { .. }));
            }
            wanted.extend(
                own.next
                    .into_iter()
                    .map(|fragment| (action_name.clone(), fragment)),
            );
            for condition in &own.conditions {
                tested_cooldowns(condition, &mut cooldowns);
            }
            parts.hits.extend(own.hit);
        }
    }
    for id in cooldowns {
        match data.cooldowns.get(&id.to_lowercase()) {
            Some((name, time_ms)) => {
                parts.cooldowns_ms.insert(name.clone(), *time_ms);
            }
            None => skipped.push((id, "no cooldown row".to_owned())),
        }
    }
    parts
}

/// The weapon accuracy of the fragments that the actions of `lists` play: each value once, with
/// the fragments it is for; a fragment that already has another value goes into `skipped`.
fn accuracy_of(lists: &[ActionList], skipped: &mut Vec<(String, String)>) -> Vec<FragmentAccuracy> {
    let mut found: Vec<FragmentAccuracy> = Vec::new();
    for action in lists.iter().flat_map(|list| &list.actions) {
        let fragments = std::iter::once(&action.fragment)
            .chain(action.fragment_cases.iter().map(|case| &case.fragment))
            .filter(|fragment| !fragment.is_empty());
        for (fragment, activity) in fragments.flat_map(|fragment| {
            action
                .accuracy_activities
                .iter()
                .map(move |own| (fragment, own))
        }) {
            let known = found
                .iter()
                .find(|own| own.fragments.iter().any(|own| own == fragment));
            match known {
                Some(known) if known.activity == *activity => {}
                Some(_) => skipped.push((
                    fragment.clone(),
                    format!("another weapon accuracy in {}", action.name),
                )),
                None => match found.iter_mut().find(|own| own.activity == *activity) {
                    Some(own) => own.fragments.push(fragment.clone()),
                    None => found.push(FragmentAccuracy {
                        fragments: vec![fragment.clone()],
                        activity: activity.clone(),
                    }),
                },
            }
        }
    }
    found
}

/// The tags of every weapon stance of `rows` and every tag an action list of `sources` sets: the
/// tag states a list with no weapon runs in.
fn every_tag(sources: &AnimationSources, rows: &BundleRows) -> Vec<String> {
    let mut tags: Vec<String> = rows
        .weapon_classes
        .keys()
        .flat_map(|cell| stance_tags(cell))
        .chain(sources.actions.iter().flat_map(tags_set_in))
        .collect();
    tags.sort();
    tags.dedup();
    tags
}

/// The ability table of `sources`, the rows `rows` and the data `tables`, with what it left out.
pub fn build_abilities(
    sources: &AnimationSources,
    rows: &BundleRows,
    tables: &Tables,
) -> (PlayerAbilities, PlayerAbilitiesReport) {
    let mut skipped = sources.volume_faults.clone();
    let inputs = input_names(sources, &mut skipped);
    let data = AbilityRows::of(tables);
    let any_weapon = every_tag(sources, rows);
    // The client holds one table of named conditions for all the player's lists: a list's open
    // names read the other lists' conditions.
    let shared = shared_conditions(&sources.actions);
    let mut table = PlayerAbilities {
        inputs,
        ..PlayerAbilities::default()
    };
    let mut lists = Vec::new();
    for grid_list in &sources.grid {
        let path = grid_list.pak_path();
        let Some(index) = sources.action_paths.iter().position(|own| *own == path) else {
            skipped.push((path, "the action list is not in the paks".to_owned()));
            continue;
        };
        let of_every_stance = grid_list.weapon_classes.is_empty();
        let possible = if of_every_stance {
            any_weapon.clone()
        } else {
            possible_tags(sources, rows, grid_list)
        };
        let action_list = sources.actions[index].clone().resolved_with(&shared);
        let mut notes = Vec::new();
        let parts = list_parts(
            (sources, rows, &data),
            grid_list,
            (&action_list, &shared),
            &possible,
            &mut notes,
        );
        // A list with no weapon has no weapon stance: the builder's notes on it are no gaps.
        if !of_every_stance {
            skipped.extend(notes);
        }
        table.hits.extend(parts.hits);
        if !parts.cooldowns_ms.is_empty() {
            table.cooldowns.push(WeaponCooldowns {
                weapon_classes: grid_list.weapon_classes.clone(),
                times_ms: parts.cooldowns_ms,
            });
        }
        lists.push(action_list);
    }
    let (stances, _) = build_stances(sources, rows, tables);
    let taken: BTreeSet<String> = stances
        .iter()
        .flat_map(Stance::attacks)
        .chain(table.hits.iter().map(|hit| &hit.attack))
        .map(|attack| attack.fragment.to_lowercase())
        .collect();
    table.hits.extend(unlisted_hits(
        (sources, rows, &data),
        &taken,
        &any_weapon,
        &mut skipped,
    ));
    table.spells = data.every_spell(sources, &mut skipped);
    table.accuracy = accuracy_of(&lists, &mut skipped);
    skipped.sort();
    skipped.dedup();
    let report = PlayerAbilitiesReport {
        inputs: table.inputs.len(),
        hits: table.hits.len(),
        spells: table.spells.len(),
        cooldowns: table.cooldowns.iter().map(|own| own.times_ms.len()).sum(),
        accuracy: table.accuracy.len(),
        skipped,
    };
    (table, report)
}

/// The client's input action names in input-number order, from the input profile of
/// `sources` ([`nw_formats::input_profile`]); none, with the reason in `skipped`, when it is
/// missing or does not read.
fn input_names(sources: &AnimationSources, skipped: &mut Vec<(String, String)>) -> Vec<String> {
    let Some(profile) = sources.input_files.get(INPUT_PROFILE) else {
        skipped.push((INPUT_PROFILE.to_owned(), "not in the paks".to_owned()));
        return Vec::new();
    };
    input_actions(profile, &|path| sources.input_files.get(path).cloned()).unwrap_or_else(|why| {
        skipped.push((INPUT_PROFILE.to_owned(), why.to_string()));
        Vec::new()
    })
}

#[cfg(test)]
mod tests {
    use nw_content::player_attacks::{DamageFalloff, Flight};

    use super::*;
    use crate::spell_throws::ThrownSources;

    const PROFILE: &str = "FireBall";
    const SIEGE: &str = "Siege";
    const BEAM: &str = "Beam";
    const PREFAB: &str = "Items/Weapons/FireSiege_Projectile_Scorched_Earth";
    const RANGE_M: f32 = 30.0;
    const RADIUS_M: f32 = 0.3;
    /// The test shots' flat indexes in the ranged attack database.
    const SIEGE_SHOT: u64 = 0;
    const BEAM_SHOT: u64 = 1;
    const FALLOFF: DamageFalloff = DamageFalloff {
        start_m: 30.0,
        length_m: 80.0,
        most: 1.0,
    };
    const FLIGHT: Flight = Flight {
        base_speed_mps: 25.0,
        extra_speed_mps: 0.0,
        time_for_max_speed_s: 0.0,
        gravity_mps2: 0.0,
        lifetime_s: 2.0,
        launch: None,
    };

    fn sources() -> AnimationSources {
        AnimationSources {
            player: Vec::new(),
            attach: HashMap::new(),
            actions: Vec::new(),
            action_paths: Vec::new(),
            grid: Vec::new(),
            controller: nw_formats::mannequin::ControllerDef::default(),
            reactions: Vec::new(),
            ranged: HashMap::from([
                (
                    (PROFILE.to_owned(), SIEGE.to_owned()),
                    crate::player_attacks::RangedShot {
                        index: SIEGE_SHOT,
                        range_m: RANGE_M,
                        radius_m: RADIUS_M,
                        drop_after_m: 0.0,
                        hit_scan: false,
                        launch: None,
                        falloff: Some(FALLOFF),
                        bounce: None,
                    },
                ),
                (
                    (PROFILE.to_owned(), BEAM.to_owned()),
                    crate::player_attacks::RangedShot {
                        index: BEAM_SHOT,
                        range_m: RANGE_M,
                        radius_m: 0.0,
                        drop_after_m: 0.0,
                        hit_scan: true,
                        launch: None,
                        falloff: None,
                        bounce: None,
                    },
                ),
            ]),
            flights: HashMap::from([(PREFAB.to_lowercase(), FLIGHT)]),
            slice_lastings: HashMap::new(),
            slice_blasts: HashMap::new(),
            slice_pulses: HashMap::new(),
            volume_faults: Vec::new(),
            structure_slices: BTreeSet::new(),
            thrown: ThrownSources::default(),
            input_files: HashMap::new(),
            bodies: crate::melee_shapes::test_support::bodies(),
        }
    }

    fn row(name: &str, prefab: &str) -> SpellData {
        serde_json::from_value(serde_json::json!({
            "spell_id": "Spell_Ability_Firestaff_Fireball",
            "ranged_attack_profile": PROFILE,
            "ranged_attack_name": name,
            "spell_prefab_path": prefab,
        }))
        .expect("row")
    }

    /// Grasping Vines, cut (`player.adb`, build 25810808): a heart rune's damage clip, which no
    /// weapon's list reads, hits on the body. A fragment that already has a hit gets no other.
    #[test]
    fn a_striking_fragment_without_a_hit_gets_one_from_its_body() {
        use nw_formats::mannequin::AnimDatabase;

        const VINES: &str = "Ability_Rune_GraspingVines";
        const TAKEN: &str = "Attack_Primary";
        const ROW: &str = "Rune_GraspingVines";
        let strike = |name: &str| {
            format!(
                r#"<{name}><Fragment Tags=""><AnimLayer><Blend ExitTime="0" StartTime="0" Duration="0"/><Animation name="swing"/></AnimLayer><ProcLayer>
  <Blend ExitTime="0.33333334"/><Procedural type="CAGE-Damage"><ProceduralParams><DamageTableRow value="{ROW}"/><OffsetX value="0"/><OffsetY value="0"/><OffsetZ value="0.75"/><MeleeAttackShapeCastType value="MeleeAttackShapeCastTypeCylinder"/><MeleeAttackShapeRadius value="4"/><MeleeAttackCapsuleHalfHeight value="1.5"/><JointName value=""/><xRotationOffset value="0"/><yRotationOffset value="0"/><zRotationOffset value="0"/></ProceduralParams></Procedural>
  <Blend ExitTime="0.13333334"/><Procedural type=""/>
 </ProcLayer></Fragment></{name}>"#
            )
        };
        let mut sources = sources();
        sources.player = vec![
            AnimDatabase::parse(&format!(
                "<AnimDB><FragmentList>{}{}</FragmentList></AnimDB>",
                strike(VINES),
                strike(TAKEN)
            ))
            .expect("adb"),
        ];
        let data = AbilityRows {
            cooldowns: HashMap::new(),
            mana: HashMap::new(),
            spells: HashMap::new(),
        };
        let mut skipped = Vec::new();
        let hits = unlisted_hits(
            (
                &sources,
                &BundleRows::with_weapon_classes(BTreeMap::new()),
                &data,
            ),
            &BTreeSet::from([TAKEN.to_lowercase()]),
            &[],
            &mut skipped,
        );
        let built: Vec<(&str, &str)> = hits
            .iter()
            .map(|hit| (hit.attack.fragment.as_str(), hit.attack.damage_row.as_str()))
            .collect();
        assert_eq!(built, [(VINES, ROW)], "{skipped:?}");
    }

    #[test]
    fn a_transition_gives_the_fragment_it_goes_on_with() {
        use nw_formats::mannequin::AnimDatabase;

        /// The life staff's ready fragment, cut (`player_magicstaff_heal.adb`, build 25810808):
        /// it goes on with the aim loop, and with `Cast`, which an action of the list plays,
        /// and by `NewAction` to `CastAction`.
        const ADB: &str = r#"<AnimDB><FragmentList>
 <Ready><Fragment Tags="MagicStaff"><ProcLayer>
  <Blend ExitTime="0.4"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Input value="Test_AlwaysTrue"/><NewFragment value="Aim"/><NewAction value=""/></ProceduralParams></Procedural>
  <Blend ExitTime="0"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Input value="attack_shoot"/><NewFragment value="Cast"/><NewAction value=""/></ProceduralParams></Procedural>
  <Blend ExitTime="0"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Input value="attack_shoot"/><NewFragment value=""/><NewAction value="CastAction"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Ready>
</FragmentList></AnimDB>"#;
        const ACTIONS: &str = r#"<ActionList><Actions>
 <Action Name="ReadyAction" FragmentName="Ready"/>
 <Action Name="CastAction" FragmentName="Cast"/>
</Actions></ActionList>"#;
        let adb = AnimDatabase::parse(ADB).expect("adb");
        let list = ActionList::parse(ACTIONS).expect("actions");
        let ready = adb.best("Ready", &["MagicStaff"]).expect("fragment");
        let (next, conditions) = transitions_of(&[ready], &list, &[]);
        assert_eq!(next, ["Aim", "Cast"]);
        assert!(conditions.is_empty(), "no clip names one");
    }

    /// The table holds each spell of the data, with its flight when it flies; one that flies and
    /// has no flight is left out and named.
    #[test]
    fn the_table_holds_every_spell_that_can_fly_or_lie() {
        const AREA: &str = "FireStaff_Incinerate";
        const FLYING: &str = "FireStaff_Siege_Shoot";
        const LOST: &str = "Spell_Lost";
        let area: SpellData =
            serde_json::from_value(serde_json::json!({ "spell_id": AREA })).expect("row");
        let named = |id: &str, prefab: &str| SpellData {
            spell_id: id.to_owned(),
            ..row(SIEGE, prefab)
        };
        let (flying, lost) = (named(FLYING, PREFAB), named(LOST, "Items/None"));
        let data = AbilityRows {
            cooldowns: HashMap::new(),
            mana: HashMap::new(),
            spells: [&area, &flying, &lost]
                .map(|row| (row.spell_id.to_lowercase(), row))
                .into(),
        };
        let mut skipped = Vec::new();
        let spells = data.every_spell(&sources(), &mut skipped);
        let held: Vec<(&str, bool)> = spells
            .iter()
            .map(|spell| (spell.id.as_str(), spell.projectile.is_some()))
            .collect();
        assert_eq!(held, [(AREA, false), (FLYING, true)]);
        assert_eq!(skipped.len(), 1, "{skipped:?}");
    }

    /// The musket's Powder Burn load, cut (`player_rifle.adb` and `playermalecontrollerdefs.xml`,
    /// build 25810808): the fragment plays on `OffhandTransition` alone, whose own tag is
    /// `Offhand`, so its root scope takes the `Offhand` entry, whose clip its empty clip ends at
    /// 0.167 s, and not the entry with procedural clips only.
    #[test]
    fn a_fragment_takes_the_entry_of_its_root_scope_tags() {
        use nw_formats::mannequin::{AnimDatabase, ControllerDef};

        const LOAD: &str = "Ability_Musket_LoadChargeShot_UB";
        const ADB: &str = r#"<AnimDB><FragmentList>
 <Ability_Musket_LoadChargeShot_UB>
  <Fragment BlendOutDuration="0.2" Tags="Offhand+2H_Ranged+Rifle">
   <AnimLayer><Blend ExitTime="0" StartTime="0" Duration="0"/><Animation name="rifle_spc_charge_ub" weight="0"/><Blend ExitTime="0.16666667" StartTime="0" Duration="0"/><Animation name=""/></AnimLayer>
   <ProcLayer><Blend ExitTime="0"/><Procedural type="ParticleEffect"><ProceduralParams><EffectName value="wFX_Musket_Sharpshooter.Power_Ready_2b"/></ProceduralParams></Procedural></ProcLayer>
  </Fragment>
  <Fragment BlendOutDuration="0.2" Tags="2H_Ranged+Rifle">
   <ProcLayer><Blend ExitTime="0"/><Procedural type="ParticleEffect"><ProceduralParams><EffectName value="wFX_Musket_Sharpshooter.Power_Ready_2b"/></ProceduralParams></Procedural><Blend ExitTime="1.3333334"/><Procedural type="ParticleEffect"><ProceduralParams><EffectName value="wFX_Musket_Sharpshooter.Power_Swipe_1"/></ProceduralParams></Procedural></ProcLayer>
  </Fragment>
 </Ability_Musket_LoadChargeShot_UB>
</FragmentList></AnimDB>"#;
        const CONTROLLER: &str = r#"<ControllerDef>
 <Tags filename="Animations/Mannequin/ADB/Player/PlayerMaleTags.xml"/>
 <FragmentDefs><Ability_Musket_LoadChargeShot_UB scopes="OffhandTransition"/></FragmentDefs>
 <ScopeDefs>
  <FullBody layer="0" numLayers="4" context="Char3P"/>
  <OffhandTransition layer="9" numLayers="1" context="Char3P" Tags="Offhand"/>
 </ScopeDefs>
</ControllerDef>"#;
        let mut sources = sources();
        sources.player = vec![AnimDatabase::parse(ADB).expect("adb")];
        sources.controller = ControllerDef::parse(CONTROLLER).expect("controller");
        let tags = ["2H_Ranged", "Rifle"];
        let scopes = sources.controller.scopes_of(LOAD, &tags);
        assert_eq!(scopes, ["OffhandTransition"]);
        let load = root_scope_entry(&sources, LOAD, &tags, scopes).expect("entry");
        assert_eq!(load.tags, ["Offhand", "2H_Ranged", "Rifle"]);
    }

    /// The musket's Shooter's Stance ready action, cut (`playeractions_ability_musket.actionlist`,
    /// build 25810808): it sets `Crouch` and `HeavyAim` (one in a branch), unsets `Aim` and
    /// sets `Stand` as it stops; another action of the list sets `Prone`.
    #[test]
    fn an_action_list_sets_the_tags_of_its_set_cases() {
        const ACTIONS: &str = r#"<ActionList><Actions>
 <Action Name="Musket_ShootersStance_Ready" FragmentName="Ability_Musket_ShootersStance_Ready">
  <Activities>
   <SetMannequinTag><Default TagName="HeavyAim" OnEnter="Set" OnExit="Unset"/></SetMannequinTag>
   <IfThenElse><IfCondition><IfMannequinTag TagName="Stand"/></IfCondition><ThenActivity><Group>
    <SetMannequinTag><Default TagName="Crouch" OnEnter="Set" OnExit="NoEffect"/></SetMannequinTag>
   </Group></ThenActivity></IfThenElse>
   <SetMannequinTag><Default TagName="Aim" OnEnter="Unset" OnExit="NoEffect"/></SetMannequinTag>
   <SetMannequinTag><Default TagName="Stand" OnEnter="NoEffect" OnExit="Set"/></SetMannequinTag>
  </Activities>
 </Action>
 <Action Name="Other" FragmentName="Other">
  <Activities><SetMannequinTag><Default TagName="Prone" OnEnter="Set"/></SetMannequinTag></Activities>
 </Action>
</Actions></ActionList>"#;
        let list = ActionList::parse(ACTIONS).expect("actions");
        assert_eq!(tags_set_in(&list), ["Crouch", "HeavyAim", "Prone", "Stand"]);
    }

    /// The bow's aim fragment, cut (`player_bow.adb`, build 25810808): a `Bow` entry, a
    /// `Bow+PenetratingAim` one, a crouched one and an oil one. A bow holder whose lists set
    /// `PenetratingAim` but never `Crouch` can play the first two; an entry with fragment tags is
    /// no option of a tag state.
    #[test]
    fn a_fragment_keeps_the_entries_its_weapon_can_play() {
        use nw_formats::mannequin::AnimDatabase;

        const ADB: &str = r#"<AnimDB><FragmentList>
 <Bow_Aim_UpperBody>
  <Fragment Tags="Bow+Crouch+PenetratingAim"/>
  <Fragment Tags="Bow+PenetratingAim"/>
  <Fragment Tags="Bow"/>
  <Fragment Tags="Oil+Bow" FragTags="FireOil"/>
 </Bow_Aim_UpperBody>
</FragmentList></AnimDB>"#;
        let mut sources = sources();
        sources.player = vec![AnimDatabase::parse(ADB).expect("adb")];
        let possible: Vec<String> = ["Bow", "LongBow", "PenetratingAim", "Oil"]
            .map(str::to_owned)
            .to_vec();
        assert_eq!(
            entry_tags_of(&sources, "bow_aim_upperbody", &possible),
            [vec!["Bow", "PenetratingAim"], vec!["Bow"]]
        );
    }

    /// A bow list can hold the tags of both bow stances (`Bow` for the tutorial and mob bows,
    /// `Bow,LongBow` for the player bows `BowT1` to `BowT5`), those its own and the archery
    /// list's actions set, and no tag of another weapon's stance or list.
    #[test]
    fn a_list_can_hold_its_stances_and_its_weapons_list_tags() {
        const ARCHERY: &str = "archery.actionlist";
        const ABILITY: &str = "ability_bow.actionlist";
        const SWORD: &str = "sword.actionlist";
        let classes = |list: &[&str]| -> BTreeSet<String> {
            list.iter().map(|class| (*class).to_owned()).collect()
        };
        let rows = BundleRows::with_weapon_classes(BTreeMap::from([
            ("Bow".to_owned(), classes(&["Bow"])),
            ("Bow,LongBow".to_owned(), classes(&["Bow"])),
            ("1H_Melee,Sword".to_owned(), classes(&["Sword"])),
        ]));
        let setting = |tag: &str| {
            ActionList::parse(&format!(
                r#"<ActionList><Actions><Action Name="A" FragmentName="A"><Activities>
<SetMannequinTag><Default TagName="{tag}" OnEnter="Set" OnExit="Unset"/></SetMannequinTag>
</Activities></Action></Actions></ActionList>"#
            ))
            .expect("actions")
        };
        let grid = |path: &str, class: &str| GridList {
            path: path.to_owned(),
            aliased: Vec::new(),
            weapon_classes: vec![class.to_owned()],
        };
        let mut sources = sources();
        sources.grid = vec![
            grid(ARCHERY, "Bow"),
            grid(ABILITY, "Bow"),
            grid(SWORD, "Sword"),
        ];
        sources.actions = vec![setting("Aim"), setting("PenetratingAim"), setting("Block")];
        sources.action_paths = [ARCHERY, ABILITY, SWORD].map(str::to_owned).to_vec();
        assert_eq!(
            possible_tags(&sources, &rows, &sources.grid[1]),
            ["Aim", "Bow", "LongBow", "PenetratingAim"]
        );
    }

    #[test]
    fn a_ranged_spell_flies_as_its_prefab_and_a_hit_scan_does_not() {
        let sources = sources();
        assert_eq!(
            spell_projectile(&sources, PROFILE, SIEGE, &row(SIEGE, PREFAB)),
            Some(SpellProjectile {
                range_m: RANGE_M,
                radius_m: RADIUS_M,
                drop_after_m: 0.0,
                flight: Some(FLIGHT),
                falloff: Some(FALLOFF),
                bounce: None,
            }),
        );
        let beam = spell_projectile(&sources, PROFILE, BEAM, &row(BEAM, "Items/None"));
        assert_eq!(beam.map(|beam| beam.flight), Some(None), "a hit scan");
        assert_eq!(
            spell_projectile(&sources, PROFILE, SIEGE, &row(SIEGE, "Items/None")),
            None,
            "no flight"
        );
        assert_eq!(
            spell_projectile(&sources, PROFILE, "Unknown", &row("Unknown", PREFAB)),
            None,
            "no ranged attack"
        );
    }

    #[test]
    fn a_spell_keeps_its_clear_rules_and_its_secondary_one_level_deep() {
        const WELL: &str = "Spell_GreatAxe_GravityWell_Projectile";
        const VORTEX: &str = "Spell_GreatAxe_GravityWell_Vortex";
        const LOST: &str = "Spell_Lost";
        let well: SpellData = serde_json::from_value(serde_json::json!({
            "spell_id": WELL,
            "secondary_spell_id": VORTEX,
        }))
        .expect("row");
        let vortex: SpellData = serde_json::from_value(serde_json::json!({
            "spell_id": VORTEX,
            "clear_on_exit": "1",
            "clear_on_end": true,
            "secondary_spell_id": WELL,
        }))
        .expect("row");
        let lost: SpellData = serde_json::from_value(serde_json::json!({
            "spell_id": LOST,
            "secondary_spell_id": "Spell_Nowhere",
        }))
        .expect("row");
        let data = AbilityRows {
            cooldowns: HashMap::new(),
            mana: HashMap::new(),
            spells: HashMap::from([
                (WELL.to_lowercase(), &well),
                (VORTEX.to_lowercase(), &vortex),
                (LOST.to_lowercase(), &lost),
            ]),
        };
        let mut skipped = Vec::new();
        let spell = data
            .spell(WELL, &sources(), &mut skipped, true)
            .expect("spell");
        let secondary = spell.secondary.expect("secondary");
        assert_eq!(secondary.id, VORTEX);
        assert!(secondary.clear_on_exit && secondary.clear_on_end);
        assert!(secondary.secondary.is_none(), "one level");
        assert!(!spell.clear_on_exit && !spell.clear_on_end);
        assert!(skipped.is_empty());
        let lost = data
            .spell(LOST, &sources(), &mut skipped, true)
            .expect("spell");
        assert!(lost.secondary.is_none());
        assert_eq!(skipped.len(), 1, "{skipped:?}");
    }

    /// as `Werewolf_Lord_Rock_Meteor_Player`, which has a ranged attack and no flight
    #[test]
    fn a_rain_stays_in_the_table_with_the_slice_of_its_shots() {
        const ROCK: &str = "Dungeon/Stone_Fall";
        let rain: SpellData = serde_json::from_value(serde_json::json!({
            "spell_id": "Rocks", "casting_types": "Meteor", "duration": 2_000,
            "spawn_rate": 500, "num_to_spawn": 3, "secondary_prefab_path": ROCK,
            "ranged_attack_profile": "AI_Ranged_AOE", "damage_table_row": "Rock_Fall",
        }))
        .expect("row");
        let data = AbilityRows {
            cooldowns: HashMap::new(),
            mana: HashMap::new(),
            spells: HashMap::from([("rocks".to_owned(), &rain)]),
        };
        let mut sources = sources();
        sources.structure_slices.insert(ROCK.to_lowercase());
        let spells = data.every_spell(&sources, &mut Vec::new());
        let [spell] = &spells[..] else {
            panic!("one spell: {spells:?}");
        };
        let rain = spell.rain.as_deref().expect("a rain");
        assert_eq!((rain.every_ms, rain.shots), (500, Some(3)));
        assert_eq!(rain.shot.id, "Rocks/shot");
        assert_eq!(rain.shot.damage_row, None);
        assert!(rain.shot.structures && !spell.structures);
    }

    /// An area spell that does not fly keeps its slice's lasting, and its tertiary spell comes
    /// with its secondary (Oblivion's `VoidGauntlet_NullChamber_AoE`).
    #[test]
    fn an_area_spell_keeps_its_slice_lasting_and_its_tertiary_spell() {
        const AREA: &str = "Spell_Area";
        const ENEMIES: &str = "Spell_Area_Enemies";
        const FRIENDS: &str = "Spell_Area_Friends";
        const PREFAB: &str = "Items/Weapons/Spell_Area";
        const LASTING_MS: u64 = 6_000;
        let area: SpellData = serde_json::from_value(serde_json::json!({
            "spell_id": AREA,
            "duration": -1,
            "spell_prefab_path": PREFAB,
            "secondary_spell_id": ENEMIES,
            "tertiary_spell_id": FRIENDS,
        }))
        .expect("row");
        let row = |id: &str| -> SpellData {
            serde_json::from_value(serde_json::json!({ "spell_id": id, "duration": -1 }))
                .expect("row")
        };
        let (enemies, friends) = (row(ENEMIES), row(FRIENDS));
        let data = AbilityRows {
            cooldowns: HashMap::new(),
            mana: HashMap::new(),
            spells: HashMap::from([
                (AREA.to_lowercase(), &area),
                (ENEMIES.to_lowercase(), &enemies),
                (FRIENDS.to_lowercase(), &friends),
            ]),
        };
        let mut sources = sources();
        sources
            .slice_lastings
            .insert(PREFAB.to_lowercase(), LASTING_MS);
        sources.structure_slices.insert(PREFAB.to_lowercase());
        let mut skipped = Vec::new();
        let spell = data
            .spell(AREA, &sources, &mut skipped, true)
            .expect("spell");
        assert_eq!(spell.lasting_ms(), Some(LASTING_MS));
        assert!(spell.structures);
        assert_eq!(
            spell.secondary.as_ref().map(|own| own.id.as_str()),
            Some(ENEMIES)
        );
        assert_eq!(
            spell.tertiary.as_ref().map(|own| own.id.as_str()),
            Some(FRIENDS)
        );
        assert!(skipped.is_empty(), "{skipped:?}");
    }

    #[test]
    fn a_stance_whose_tags_name_the_class_wins_over_a_tool_of_that_class() {
        let classes = |list: &[&str]| -> BTreeSet<String> {
            list.iter().map(|class| (*class).to_owned()).collect()
        };
        let rows = BundleRows::with_weapon_classes(BTreeMap::from([
            ("1H_FleshingKnife".to_owned(), classes(&["Sword", "Weapon"])),
            ("1H_Melee,Sword".to_owned(), classes(&["Sword", "Weapon"])),
            (
                "2H_Melee,GreatAxe".to_owned(),
                classes(&["2HAxe", "Weapon"]),
            ),
        ]));
        let of = |class: &str| {
            stances_of(&rows, &[class.to_owned()])
                .first()
                .copied()
                .cloned()
        };
        assert_eq!(of("Sword").as_deref(), Some("1H_Melee,Sword"));
        assert_eq!(
            of("2HAxe").as_deref(),
            Some("2H_Melee,GreatAxe"),
            "by item class"
        );
        assert_eq!(of("Dagger"), None);
    }

    /// Observed (build 25810808): the firearms list (`playeractions_firearms.actionlist`) is of
    /// the item classes `Musket` and `Blunderbuss`. The musket's cell `2H_Ranged,Rifle` names no
    /// class (its items are of class `Musket`), the blunderbuss's cell names `Blunderbuss`. The
    /// list has both stances, the musket's first, and an entry plays the stance whose cell tags
    /// it holds.
    #[test]
    fn a_list_of_two_classes_has_the_stance_of_each_and_an_entry_plays_the_one_it_holds() {
        const MUSKET_CELL: &str = "2H_Ranged,Rifle";
        const BLUNDERBUSS_CELL: &str = "2H_Ranged,Blunderbuss";
        let classes = |list: &[&str]| -> BTreeSet<String> {
            list.iter().map(|class| (*class).to_owned()).collect()
        };
        let rows = BundleRows::with_weapon_classes(BTreeMap::from([
            (
                BLUNDERBUSS_CELL.to_owned(),
                classes(&["Blunderbuss", "Weapon"]),
            ),
            (MUSKET_CELL.to_owned(), classes(&["Musket", "Weapon"])),
        ]));
        let cells = stances_of(&rows, &["Musket".to_owned(), "Blunderbuss".to_owned()]);
        assert_eq!(cells, [MUSKET_CELL, BLUNDERBUSS_CELL]);
        let weapon = WeaponStance::default();
        let stance = |cell| ListStance {
            cell,
            weapon: &weapon,
            body: Ok(None),
        };
        assert!(stance(MUSKET_CELL).held_by(&["2H_Ranged", "Rifle", "Aim", "GenericTagA"]));
        assert!(!stance(MUSKET_CELL).held_by(&["2H_Ranged", "Aim"]));
        assert!(!stance(BLUNDERBUSS_CELL).held_by(&["2H_Ranged", "Aim"]));
        assert!(stance(BLUNDERBUSS_CELL).held_by(&[
            "2H_Ranged",
            "Blunderbuss",
            "Aim",
            "TEMP_WeaponMaster"
        ]));
    }

    /// The fire staff's charge, cut (`player_magicstaff_fire.adb` and
    /// `playeractions_ability_firemagic.actionlist`, build 25810808): the charge goes on to
    /// Pillar of Fire from 0.4 s while its cooldown does not run; a branch of the charge's tag
    /// activities tests Burn Out's cooldown. The list holds both.
    #[test]
    fn a_list_holds_the_cooldowns_its_fragment_transitions_and_activities_test() {
        use nw_formats::mannequin::AnimDatabase;

        const PILLAR: &str = "Ability_Firestaff_PillarofFire";
        const PILLAR_MS: u64 = 12_000;
        const BURN_OUT: &str = "Ability_Firestaff_BurnOut";
        const BURN_OUT_MS: u64 = 8_000;
        const ADB: &str = r#"<AnimDB><FragmentList>
 <Charge><Fragment Tags="MagicStaff+Fire"><ProcLayer>
  <Blend ExitTime="0.4"/><Procedural type="CAGE-TransitionInstant"><ProceduralParams><Condition value="CanAttack_Pillar"/><NewFragment value=""/><NewAction value="Pillar"/></ProceduralParams></Procedural>
 </ProcLayer></Fragment></Charge>
</FragmentList></AnimDB>"#;
        const ACTIONS: &str = r#"<ActionList><Actions>
 <Action Name="Charge" FragmentName="Charge"><Activities>
  <IfThenElse><IfCondition><IfCooldownTimer AbilityID="Ability_Firestaff_BurnOut"/></IfCondition><ThenActivity><Group>
   <SetMannequinTag><Default TagName="Fire" OnEnter="Set" OnExit="Unset"/></SetMannequinTag>
  </Group></ThenActivity></IfThenElse>
 </Activities></Action>
</Actions>
<Conditions>
 <And Name="CanAttack_Pillar"><Not><IfCooldownTimer AbilityID="Ability_Firestaff_PillarofFire"/></Not></And>
</Conditions></ActionList>"#;
        let mut sources = sources();
        sources.player = vec![AnimDatabase::parse(ADB).expect("adb")];
        let list = ActionList::parse(ACTIONS).expect("actions");
        let row = |id: &str, time_ms| (id.to_lowercase(), (id.to_owned(), time_ms));
        let data = AbilityRows {
            cooldowns: HashMap::from([row(PILLAR, PILLAR_MS), row(BURN_OUT, BURN_OUT_MS)]),
            mana: HashMap::new(),
            spells: HashMap::new(),
        };
        let grid = GridList {
            path: String::new(),
            aliased: Vec::new(),
            weapon_classes: Vec::new(),
        };
        let possible = ["MagicStaff", "Fire"].map(str::to_owned);
        let mut skipped = Vec::new();
        let built = list_parts(
            (
                &sources,
                &BundleRows::with_weapon_classes(BTreeMap::new()),
                &data,
            ),
            &grid,
            (&list, &[]),
            &possible,
            &mut skipped,
        );
        assert_eq!(
            built.cooldowns_ms,
            BTreeMap::from([
                (BURN_OUT.to_owned(), BURN_OUT_MS),
                (PILLAR.to_owned(), PILLAR_MS)
            ])
        );
    }

    #[test]
    fn a_list_holds_the_cooldowns_of_the_fragment_of_each_fragment_case() {
        use nw_formats::mannequin::AnimDatabase;

        const AIM_LONG: &str = "Ability_IceMagic_WindChill_Aim_Long";
        const CHILL: &str = "Ability_IceMagic_WindChill";
        const CHILL_MS: u64 = 15_000;
        // `IceMagic_WindChill_AimSubState` of the ice gauntlet's action list, trimmed: the
        // perk plays the long aim in place of the aim. The cast's condition is the test's own.
        const ADB: &str = r#"<AnimDB><FragmentList>
 <Ability_IceMagic_WindChill_Aim><Fragment Tags="MagicGauntlet+Ice"><ProcLayer><Blend ExitTime="0"/></ProcLayer></Fragment></Ability_IceMagic_WindChill_Aim>
 <Ability_IceMagic_WindChill_Aim_Long><Fragment Tags="MagicGauntlet+Ice"><ProcLayer><Blend ExitTime="0"/><Procedural type="CAGE-CastSpell"><ProceduralParams><SpellName value="IceMagic_Spell_WindChill"/><Condition value="IsChilling"/></ProceduralParams></Procedural></ProcLayer></Fragment></Ability_IceMagic_WindChill_Aim_Long>
</FragmentList></AnimDB>"#;
        const ACTIONS: &str = r#"<ActionList><Actions>
 <Action Name="IceMagic_WindChill_AimSubState" FragmentName="Ability_IceMagic_WindChill_Aim"><Activities>
  <ChangeActionFragment>
   <Default UseDefaultFragment="true" FragmentName=""/>
   <Conditional Name="EnduringChill" UseDefaultFragment="false" FragmentName="Ability_IceMagic_WindChill_Aim_Long"/>
  </ChangeActionFragment>
 </Activities></Action>
</Actions>
<Conditions>
 <And Name="EnduringChill"><IfAbilityActive AbilityName="WindChillEnduringChill"/></And>
 <And Name="IsChilling"><IfCooldownTimer AbilityID="Ability_IceMagic_WindChill"/></And>
</Conditions></ActionList>"#;
        let mut sources = sources();
        sources.player = vec![AnimDatabase::parse(ADB).expect("adb")];
        let list = ActionList::parse(ACTIONS).expect("actions");
        sources.actions = vec![list.clone()];
        assert_eq!(
            list.actions[0]
                .fragment_cases
                .iter()
                .map(|case| case.fragment.as_str())
                .collect::<Vec<_>>(),
            [AIM_LONG],
            "the action plays the long aim in a case"
        );
        let grid = GridList {
            path: String::new(),
            aliased: Vec::new(),
            weapon_classes: Vec::new(),
        };
        let possible = ["MagicGauntlet", "Ice"].map(str::to_owned);
        let built = list_parts(
            (
                &sources,
                &BundleRows::with_weapon_classes(BTreeMap::new()),
                &AbilityRows {
                    cooldowns: HashMap::from([(
                        CHILL.to_lowercase(),
                        (CHILL.to_owned(), CHILL_MS),
                    )]),
                    mana: HashMap::new(),
                    spells: HashMap::new(),
                },
            ),
            &grid,
            (&list, &[]),
            &possible,
            &mut Vec::new(),
        );
        assert_eq!(
            built.cooldowns_ms,
            BTreeMap::from([(CHILL.to_owned(), CHILL_MS)])
        );
    }

    /// Oblivion's area (`VoidGauntlet_NullChamber_AoE`, `Duration` -1, no projectile) lasts as
    /// long as its slice keeps its detection volume on: 6 s (client data, build 25810808:
    /// `voidgauntlet_spell_aoe_nullchamber.dynamicslice` turns `DetectionVolume` off at 6.0 s and
    /// triggers `Destroy` at 7.0 s). Its damage over time and its empower open in that area for
    /// that time.
    #[cfg(feature = "local-data")]
    #[test]
    fn oblivion_lasts_as_long_as_its_slice_keeps_its_area() {
        const OBLIVION: &str = "VoidGauntlet_NullChamber_AoE";
        const DOT: &str = "VoidGauntlet_NullChamber_DoT";
        const EMPOWER: &str = "VoidGauntlet_NullChamber_Empower";
        const LASTING_MS: u64 = 6_000;
        const RADIUS_M: f32 = 5.0;
        let source = crate::source::GameSource::open(&nw_formats::local_data::game_dir())
            .expect("the install");
        let tables = nw_content::ContentBundle::load(&nw_content::layout::repo_layout())
            .expect("the bundle")
            .tables;
        let sources = crate::player_attacks::read_sources(&source, &BundleRows::of(&tables))
            .expect("the sources");
        let mut skipped = Vec::new();
        let oblivion = AbilityRows::of(&tables)
            .spell(OBLIVION, &sources, &mut skipped, true)
            .expect("the spell");
        assert_eq!(oblivion.lasting_ms(), Some(LASTING_MS));
        let inner: Vec<SpellRow> = oblivion.inner_spells().collect();
        let ids: Vec<&str> = inner.iter().map(|spell| spell.id.as_str()).collect();
        assert_eq!(ids, [DOT, EMPOWER]);
        for spell in &inner {
            assert_eq!(spell.lasting_ms(), Some(LASTING_MS), "{}", spell.id);
            assert_eq!(spell.radius_m, Some(RADIUS_M), "{}", spell.id);
        }
        assert!(skipped.is_empty(), "{skipped:?}");
    }

    /// The table of the install (as `content-tool player-abilities` builds it): the attack list
    /// `playeractions_attack.actionlist`, which names no weapon class, gives the void
    /// gauntlet's four basic attack entries the shots of its stance; and each shot entry of the
    /// firearms list has the hit of the stance that plays it.
    #[cfg(feature = "local-data")]
    #[test]
    fn each_shot_entry_has_the_shot_of_the_stance_that_plays_it() {
        const VOID_GAUNTLET: [&str; 2] = ["MagicGauntlet", "VoidGauntlet"];
        const LIGHT_ROW: &str = "VoidGauntlet_Primary";
        const HEAVY_ROW: &str = "VoidGauntlet_Heavy";
        const GUN_SHOT: &str = "Firearm_Shoot_Primary_UpperBody";
        let source = crate::source::GameSource::open(&nw_formats::local_data::game_dir())
            .expect("the install");
        let tables = nw_content::ContentBundle::load(&nw_content::layout::repo_layout())
            .expect("the bundle")
            .tables;
        let rows = BundleRows::of(&tables);
        let sources = crate::player_attacks::read_sources(&source, &rows).expect("the sources");
        let (table, _) = build_abilities(&sources, &rows, &tables);
        let shot_of = |fragment: &str, tags: &[&str]| {
            let hit = table
                .hits
                .iter()
                .find(|hit| hit.attack.fragment == fragment && hit.tags == tags)
                .unwrap_or_else(|| panic!("{fragment}: a hit"));
            assert!(
                !matches!(hit.attack.hit, AttackHit::Melee { .. }),
                "{fragment}: a shot"
            );
            hit.attack.damage_row.clone()
        };
        assert_eq!(
            [
                "Attack_Primary_Upperbody_C1",
                "Attack_Primary_Upperbody_C2",
                "Attack_Heavy_Upperbody",
                "Attack_Heavy_Upperbody_C2",
            ]
            .map(|fragment| shot_of(fragment, &VOID_GAUNTLET)),
            [LIGHT_ROW, LIGHT_ROW, HEAVY_ROW, HEAVY_ROW]
        );
        assert_eq!(shot_of(GUN_SHOT, &["2H_Ranged", "Aim"]), "MusketAttack1");
        assert_eq!(
            shot_of(
                GUN_SHOT,
                &["2H_Ranged", "Blunderbuss", "Aim", "TEMP_WeaponMaster"]
            ),
            "Blunderbuss_ZeroDamage_Mortar"
        );
        let casts = |id: &str| {
            table
                .spells
                .iter()
                .any(|spell| spell.id == id && spell.projectile.is_some())
        };
        // the server had no row for this one (live 2026-12-23, spell 3158265660)
        assert!(casts("Blunderbuss_Mortar_Charge_Heavy"));
    }

    /// Actions that play the same fragment with the same weapon accuracy give one entry, and a
    /// fragment case's fragment has the accuracy of its action.
    #[test]
    fn the_fragments_of_an_action_have_its_weapon_accuracy() {
        const ACTIONS: &str = r#"<ActionList><Actions>
 <Action Name="Sprint" FragmentName="Sprint"><Activities>
  <SetWeaponAccuracyBonus><Default StanceBonus="12.25"/></SetWeaponAccuracyBonus>
  <ChangeActionFragment><Conditional Name="Aims" FragmentName="Strafe"/></ChangeActionFragment>
 </Activities></Action>
 <Action Name="Nav" FragmentName="Strafe"><Activities>
  <SetWeaponAccuracyBonus><Default StanceBonus="12.25"/></SetWeaponAccuracyBonus>
 </Activities></Action>
 <Action Name="Shot" FragmentName="Shot"><Activities>
  <SetWeaponAccuracyBonus><Default MovementBonus="10.0"/></SetWeaponAccuracyBonus>
 </Activities></Action>
 <Action Name="Stand" FragmentName="Stand"/>
</Actions><Conditions><And Name="Aims"><IfMannequinTag TagName="Aim"/></And></Conditions></ActionList>"#;
        let mut skipped = Vec::new();
        let list = ActionList::parse(ACTIONS).expect("actions");
        let accuracy = accuracy_of(&[list], &mut skipped);
        let fragments: Vec<&[String]> = accuracy
            .iter()
            .map(|own| own.fragments.as_slice())
            .collect();
        assert_eq!(fragments, [&["Sprint", "Strafe"][..], &["Shot"]]);
        assert!(skipped.is_empty(), "{skipped:?}");
    }
}
