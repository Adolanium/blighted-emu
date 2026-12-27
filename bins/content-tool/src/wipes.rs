// SPDX-License-Identifier: AGPL-3.0-or-later
//! the moves that end a fight: a hit of theirs has [`WIPE_FACTOR`] times the damage or more. an
//! encounter orders them or a tree of the game has a condition for them, so a tree that we built
//! ourselves picks none.
//!
//! Observed (retail, `ION---FULL-RUN-201b7a933118afb5`): two of the four `AI_Manager_Sacrifice_Spell`
//! were not stopped, and each killed the whole group 0.5 s after it (1790440456323 and
//! 1790440968083 unix ms); its row has 999 times the damage

use std::collections::{HashMap, HashSet};

use nw_ai::AiData;
use nw_ai::data::{Archetype, CageAction, OutOfReach, ProcWindow};
use nw_ai::keys::EngineKey;
use nw_ai::node::NodeKind;
use nw_ai::value::{Blackboard, CompareOp, KeyId, NameId};
use nw_content::combat::{CombatSource, mob_row_ids};
use nw_content::player_abilities::{PlayerAbilities, PulseTargets, SpellRow};

use crate::ai_data::{task_of, tree_nodes};
use crate::player_attacks::{CAST_CLIP, SPELL_NAME};
use crate::stand_in_trees::{PARAM_DAMAGE_ROW, WINDOW_DAMAGE, WINDOW_RANGED};

/// game data: 10 is the highest factor of an attack (`Spell_ExtinguishingPyre_Core`), then comes 99.99
/// (Typhon's `Hungry_Howl_Finisher`)
const WIPE_FACTOR: f64 = 50.0;
/// the `TargetTypes` of the spells whose own row hits the foes of the caster
const ENEMY_TARGETS: [&str; 2] = ["Enemy", "All"];
/// the clip hits the mob that plays it, and nobody else
const PARAM_DAMAGE_SELF: &str = "DamageSelf";
const PARAM_TRUE: &str = "true";
/// the effects of a mob that walks home out of a fight
const HOME_EFFECTS: [&str; 2] = ["ResetAI", "ResetAINoHeal"];

/// a hit of a spell: its damage table, `None` for that of its caster, and its row
type SpellHit = (Option<String>, String);

/// the hits that end a fight
#[derive(Debug, Default)]
pub struct Wipes {
    /// (damage table, row), in lower case
    rows: HashSet<(String, String)>,
    /// the hits of each spell by its lowercase id
    spells: HashMap<String, Vec<SpellHit>>,
    /// the spells that each thrown spell splits into, by lowercase ids
    splits: HashMap<String, Vec<String>>,
}

impl Wipes {
    /// the wipes of the rows of `combat`, with the volumes of the spells of `abilities`
    pub fn of(combat: &CombatSource, abilities: &PlayerAbilities) -> Self {
        let rows = combat
            .attacks
            .iter()
            .filter(|row| row.coefficient >= WIPE_FACTOR)
            .map(|row| (row.table.to_lowercase(), row.damage_id.to_lowercase()))
            .collect();
        let mut spells: HashMap<String, Vec<SpellHit>> = HashMap::new();
        for spell in &combat.mob_spells {
            let hits = spells.entry(spell.row.id.to_lowercase()).or_default();
            let targets = spell.row.target_types.as_deref().unwrap_or_default();
            let own = spell.row.damage_row.as_ref();
            if let Some(row) = own.filter(|_| ENEMY_TARGETS.contains(&targets)) {
                // its row is in the caster's table or in its own
                hits.push((None, row.clone()));
                hits.push((spell.table.clone(), row.clone()));
            }
        }
        let mut splits: HashMap<String, Vec<String>> = HashMap::new();
        for spell in &abilities.spells {
            let id = spell.id.to_lowercase();
            for part in parts_of(spell) {
                let hits = spells.entry(id.clone()).or_default();
                hits.extend(volume_hits(part));
                let split = part.thrown.as_ref().and_then(|throw| throw.split.as_ref());
                let pieces = split.map(|split| split.spell.to_lowercase());
                splits.entry(id.clone()).or_default().extend(pieces);
            }
        }
        Self {
            rows,
            spells,
            splits,
        }
    }

    /// whether the row `row` of `table` ends a fight
    fn row(&self, table: Option<&str>, row: &str) -> bool {
        table.is_some_and(|table| {
            let table = table.to_lowercase();
            mob_row_ids(row).any(|row| self.rows.contains(&(table.clone(), row.to_lowercase())))
        })
    }

    /// whether the spell `id` of a creature with the damage table `table` ends a fight, itself or by a
    /// spell that it splits into
    fn spell(&self, table: Option<&str>, id: &str) -> bool {
        let (mut open, mut seen) = (vec![id.to_lowercase()], HashSet::new());
        while let Some(id) = open.pop() {
            let mut hits = self.spells.get(&id).into_iter().flatten();
            if hits.any(|(own, row)| self.row(own.as_deref().or(table), row)) {
                return true;
            }
            let pieces = self.splits.get(&id).into_iter().flatten();
            open.extend(pieces.filter(|piece| !seen.contains(*piece)).cloned());
            seen.insert(id);
        }
        false
    }

    /// whether a clip of `windows` ends a fight for a creature with the damage table `table`; `name`
    /// gives the text of a name id
    pub fn any_in<'n>(
        &self,
        name: impl Fn(NameId) -> &'n str,
        windows: &[&ProcWindow],
        table: Option<&str>,
    ) -> bool {
        let value = |window: &ProcWindow, wanted: &str| {
            let of_name = |(key, _): &&(NameId, NameId)| name(*key) == wanted;
            let found = window.params.iter().find(of_name);
            found.map(|(_, value)| name(*value))
        };
        windows.iter().any(|window| match name(window.kind) {
            WINDOW_DAMAGE | WINDOW_RANGED => {
                value(window, PARAM_DAMAGE_SELF) != Some(PARAM_TRUE)
                    && value(window, PARAM_DAMAGE_ROW).is_some_and(|row| self.row(table, row))
            }
            CAST_CLIP => value(window, SPELL_NAME).is_some_and(|id| self.spell(table, id)),
            _ => false,
        })
    }

    /// whether the move of `task` ends a fight with `creature`
    fn task(&self, data: &AiData, creature: &Archetype, task: NameId) -> bool {
        let has_tag = |tag: NameId| creature.default_tags.contains(&tag);
        let table = creature.damage_table_id.map(|table| data.name(table));
        data.cage_action(creature, task)
            .and_then(|action| windows_of(action, &has_tag))
            .is_some_and(|windows| self.any_in(|id| data.name(id), &windows, table))
    }

    /// what the tree of `creature` does when its target is out of reach for some time: all that is
    /// under a condition that waits for `Time_Since_Target_Reachable`
    pub fn out_of_reach(&self, data: &AiData, creature: &Archetype) -> OutOfReach {
        let root = creature.trees.iter().find_map(|tree| tree.tree);
        let root = root.and_then(|tree| data.trees[tree as usize].root);
        let clock = data.key(EngineKey::TimeSinceTargetReachable.name());
        let (Some(root), Some(clock)) = (root, clock) else {
            return OutOfReach::NoWipe;
        };
        let under = |root| tree_nodes(&data.nodes, &data.child_ids, root);
        let late: Vec<&NodeKind> = under(root)
            .into_iter()
            .filter(|gate| waits_for(gate, creature, clock))
            .filter_map(NodeKind::child)
            .flat_map(under)
            .collect();
        let wipes = late
            .iter()
            .filter_map(|kind| task_of(kind, creature))
            .any(|task| self.task(data, creature, task));
        let walks_home = late.iter().any(|kind| {
            matches!(kind, NodeKind::StatusEffect { effect, .. }
                if HOME_EFFECTS.contains(&data.name(*effect)))
        });
        match (wipes, walks_home) {
            (false, _) => OutOfReach::NoWipe,
            (true, false) => OutOfReach::Wipe,
            (true, true) => OutOfReach::WipeAtHome,
        }
    }
}

/// whether `gate` lets its child start only when the time `clock` is over a limit, and no other
/// condition of it is closed for good by the slice of `creature`
fn waits_for(gate: &NodeKind, creature: &Archetype, clock: KeyId) -> bool {
    let NodeKind::BlackboardCondition { gates, .. } = gate else {
        return false;
    };
    let conditions = &gates.entry.conditions;
    let of_the_slice = |key: Option<KeyId>| key.is_some_and(|key| creature.value(key).is_some());
    conditions.iter().any(|condition| {
        condition.left.key == Some(clock)
            && matches!(
                condition.op,
                CompareOp::GreaterThan | CompareOp::GreaterThanOrEqual
            )
    }) && conditions
        .iter()
        .filter(|condition| of_the_slice(condition.left.key))
        .all(|condition| condition.holds(creature))
}

/// the clips of `action` for a creature with the tags of `has_tag`, of its body and of its weapon;
/// `None` for one that plays none
pub fn windows_of<'a>(
    action: &'a CageAction,
    has_tag: &impl Fn(NameId) -> bool,
) -> Option<Vec<&'a ProcWindow>> {
    let own = &action.variant(has_tag)?.windows;
    let of_weapon = action.weapon_variant(has_tag);
    Some(
        own.iter()
            .chain(of_weapon.into_iter().flat_map(|entry| &entry.windows))
            .collect(),
    )
}

/// `spell` and all that it sets off itself: its rain and the second spell of its throw, with theirs
fn parts_of(spell: &SpellRow) -> Vec<&SpellRow> {
    let mut parts = vec![spell];
    let mut next = 0;
    while let Some(part) = parts.get(next).copied() {
        parts.extend(part.rain.as_ref().map(|rain| &*rain.shot));
        parts.extend(part.trail.as_ref().map(|trail| &*trail.dropped));
        let throw = part.thrown.as_ref();
        parts.extend(throw.and_then(|throw| throw.second.as_ref()));
        next += 1;
    }
    parts
}

/// the hits of the volumes of `spell`, those on mobs and things left out
fn volume_hits(spell: &SpellRow) -> impl Iterator<Item = SpellHit> {
    let of_touch = spell.touch.iter().flat_map(|touch| &touch.pulses);
    spell
        .pulses
        .iter()
        .chain(of_touch)
        .filter(|volume| matches!(volume.hits, PulseTargets::Players | PulseTargets::Foes))
        .map(|volume| (volume.damage_table.clone(), volume.damage_row.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    use nw_ai::build::Build;
    use nw_ai::data::FragmentLength;
    use nw_ai::value::Value;
    use nw_content::player_abilities::PulseVolume;
    use nw_content::player_attacks::Flight;
    use nw_content::spell_throws::{SpellSplit, SpellThrow, ThrowStart};

    const BOSS_TABLE: &str = "LostThorpeDamageTable";
    const NAMES: [&str; 11] = [
        WINDOW_DAMAGE,
        CAST_CLIP,
        PARAM_DAMAGE_ROW,
        SPELL_NAME,
        PARAM_DAMAGE_SELF,
        PARAM_TRUE,
        "Attack_RelicChannel_03",
        "Attack_SwipeR_01",
        "AI_LostThorpe_RelicChannel_03",
        ORB,
        SAFE_ORB,
    ];
    /// splits into the spell with the wipe
    const ORB: &str = "An_Orb";
    /// splits into itself and hits nobody
    const SAFE_ORB: &str = "A_Safe_Orb";

    /// the spell `id`, whose second spell splits into `piece`
    fn orb(id: &str, piece: &str) -> SpellRow {
        let throw = |split: Option<SpellSplit>, second: Option<SpellRow>| SpellThrow {
            attack: 1,
            flight: Flight {
                base_speed_mps: 10.0,
                extra_speed_mps: 0.0,
                time_for_max_speed_s: 0.0,
                gravity_mps2: 0.0,
                lifetime_s: 1.0,
                launch: None,
            },
            range_m: 10.0,
            radius_m: 0.1,
            passes_bodies: true,
            start: ThrowStart::Character([0.0; 3]),
            turn_rad: 0.0,
            unaimed_pitch_rad: None,
            half_box_m: [1.0; 3],
            names_spell: true,
            second,
            split,
        };
        let thrown = |throw: SpellThrow| SpellRow {
            thrown: Some(Box::new(throw)),
            ..SpellRow::of_shot(id.to_owned(), None, Default::default())
        };
        let split = SpellSplit {
            after_ms: 100,
            turns_rad: vec![0.0],
            spell: piece.to_owned(),
        };
        thrown(throw(None, Some(thrown(throw(Some(split), None)))))
    }

    fn id(name: &str) -> NameId {
        let index = NAMES.iter().position(|known| *known == name);
        NameId::try_from(index.expect("a name")).expect("an id")
    }

    fn clip(kind: &str, params: &[(&str, &str)]) -> ProcWindow {
        ProcWindow {
            kind: id(kind),
            start_s: 0.0,
            end_s: None,
            params: params
                .iter()
                .map(|(key, value)| (id(key), id(value)))
                .collect(),
            shapes: Vec::new(),
        }
    }

    /// the factors of the game data
    fn wipes() -> Wipes {
        let volume: PulseVolume = serde_json::from_value(serde_json::json!({
            "every_ms": 5_000, "damage_table": BOSS_TABLE, "damage_row": "Attack_RelicChannel_03",
            "hits": "Players", "shape": "OfItsSpell",
        }))
        .expect("a volume");
        let abilities = PlayerAbilities {
            spells: vec![
                SpellRow::of_shot(
                    "AI_LostThorpe_RelicChannel_03".to_owned(),
                    None,
                    (vec![volume], Vec::new()),
                ),
                orb(ORB, "AI_LostThorpe_RelicChannel_03"),
                orb(SAFE_ORB, SAFE_ORB),
            ],
            ..PlayerAbilities::default()
        };
        Wipes {
            rows: [(
                BOSS_TABLE.to_lowercase(),
                "attack_relicchannel_03".to_owned(),
            )]
            .into(),
            ..Wipes::of(&CombatSource::default(), &abilities)
        }
    }

    #[test]
    fn a_wipe_row_ends_a_fight_and_a_blow_on_itself_does_not() {
        let wipes = wipes();
        let any =
            |clip: &ProcWindow| wipes.any_in(|id| NAMES[id as usize], &[clip], Some(BOSS_TABLE));
        let row = (PARAM_DAMAGE_ROW, "Attack_RelicChannel_03");
        assert!(any(&clip(WINDOW_DAMAGE, &[row])));
        assert!(!any(&clip(
            WINDOW_DAMAGE,
            &[row, (PARAM_DAMAGE_SELF, PARAM_TRUE)]
        )));
        assert!(!any(&clip(
            WINDOW_DAMAGE,
            &[(PARAM_DAMAGE_ROW, "Attack_SwipeR_01")]
        )));
    }

    #[test]
    fn a_spell_with_a_wipe_in_a_volume_of_its_slice_is_one() {
        let cast = clip(CAST_CLIP, &[(SPELL_NAME, "AI_LostThorpe_RelicChannel_03")]);
        assert!(wipes().any_in(|id| NAMES[id as usize], &[&cast], None));
    }

    #[test]
    fn a_wipe_in_a_spell_that_a_thrown_one_splits_into_is_found() {
        let wipes = wipes();
        let casts = |spell: &str| {
            let cast = clip(CAST_CLIP, &[(SPELL_NAME, spell)]);
            wipes.any_in(|id| NAMES[id as usize], &[&cast], None)
        };
        assert!(casts(ORB));
        assert!(!casts(SAFE_ORB), "it splits into itself without end");
    }

    /// what a tree does that waits for a target out of reach: it casts `spell`, and walks home
    /// before that with `walks_home`, but not when its slice gives it a ranged attack
    fn late_moves(spell: &str, walks_home: bool, has_ranged: bool) -> OutOfReach {
        const RANGED: &str = "Has_RangedAttack";
        const LENGTH: FragmentLength = FragmentLength::Seconds(1.0);
        const HOME_S: f32 = 6.0;
        const WIPE_S: f32 = 10.0;
        let clock = EngineKey::TimeSinceTargetReachable.name();
        let mut build = Build::default();
        let cast = ProcWindow {
            kind: build.name(CAST_CLIP),
            start_s: 0.0,
            end_s: None,
            params: vec![(build.name(SPELL_NAME), build.name(spell))],
            shapes: Vec::new(),
        };
        build.action("Victory", LENGTH, Vec::new(), vec![cast]);
        let params = build.cage_params("Victory");
        let victory = build.node(NodeKind::Cage(Box::new(params)));
        let mut late = vec![build.gate(clock, CompareOp::GreaterThan, WIPE_S, victory)];
        if walks_home {
            let walk = build.idle("Reset");
            let reset = build.status_effect(HOME_EFFECTS[0], walk);
            let home = build.gate(clock, CompareOp::GreaterThan, HOME_S, reset);
            let melee_only = build.condition(RANGED, CompareOp::Equal, 0.0);
            if let NodeKind::BlackboardCondition { gates, .. } =
                &mut build.data.nodes[home as usize].kind
            {
                gates.entry.conditions.push(melee_only);
            }
            late.push(home);
        }
        let ranged = build.key(RANGED);
        let root = build.selector(&late);
        let mut data = build.finish(root);
        data.archetypes[0].config = vec![(ranged, Value::Bool(has_ranged))];
        wipes().out_of_reach(&data, &data.archetypes[0])
    }

    #[test]
    fn a_tree_that_wipes_out_of_reach_is_known_by_its_moves() {
        const WIPE: &str = "AI_LostThorpe_RelicChannel_03";
        assert_eq!(late_moves("A_Shout", true, false), OutOfReach::NoWipe);
        assert_eq!(late_moves(WIPE, false, false), OutOfReach::Wipe);
        assert_eq!(late_moves(WIPE, true, false), OutOfReach::WipeAtHome);
        assert_eq!(late_moves(WIPE, true, true), OutOfReach::Wipe);
    }
}

#[cfg(all(test, feature = "local-data"))]
mod built_table_tests {
    use std::collections::BTreeSet;

    use nw_content::layout::repo_layout;

    use super::*;
    use crate::measured_fights::measured_fight;
    use crate::stand_in_trees::{BASEAI_TARGET_DEATH_BOSS, tests::entries};

    /// every creature: a tree that is not in `Server.pak` is ours, whatever its path, and starts no
    /// move that ends a fight, also not as the finisher of a downed player. The trees of the game do,
    /// each with its own condition, and so does their sub-tree for a boss whose foes are all dead
    /// ([`BASEAI_TARGET_DEATH_BOSS`]), that ours hold too; the test prints them. A round that retail
    /// recordings show may end in one (the howl of Typhon at the player that he marked)
    #[test]
    fn no_tree_that_we_built_starts_a_wipe() {
        let layout = repo_layout();
        let data = AiData::load(&layout).expect("the trees");
        let tables = nw_content::ContentBundle::load(&layout)
            .expect("the bundle")
            .tables;
        let abilities = PlayerAbilities::load(&layout).expect("the abilities");
        let wipes = Wipes::of(&CombatSource::from_tables(&tables), &abilities);
        let of_the_game: HashSet<String> = entries().into_iter().map(|(path, _)| path).collect();
        let all_dead = data
            .trees
            .iter()
            .find(|tree| data.name(tree.path) == BASEAI_TARGET_DEATH_BOSS)
            .and_then(|tree| tree.root)
            .expect("the sub-tree of the bosses");
        let all_dead = tree_nodes(&data.nodes, &data.child_ids, all_dead);
        let shown = |path: &str, task: &str| {
            let fight = measured_fight(path.split('#').next().unwrap_or_default(), |_| false);
            let rounds = fight.into_iter().flat_map(|fight| fight.rounds);
            let moves = rounds.flat_map(|round| round.moves);
            let mut ends = moves.filter_map(|own| own.then).flat_map(|then| then.ends);
            ends.any(|(end, _)| *end == task)
        };
        let (mut built, mut found) = (0, BTreeSet::new());
        for creature in &data.archetypes {
            for index in creature.trees.iter().filter_map(|tree| tree.tree) {
                let tree = &data.trees[index as usize];
                let path = data.name(tree.path);
                let is_built = !of_the_game.contains(path);
                built += usize::from(is_built);
                let nodes = tree
                    .root
                    .map(|root| tree_nodes(&data.nodes, &data.child_ids, root));
                for kind in nodes.into_iter().flatten() {
                    if let Some(task) = task_of(kind, creature)
                        && wipes.task(&data, creature, task)
                    {
                        let guarded = all_dead.iter().any(|own| std::ptr::eq(*own, kind));
                        let task = data.name(task);
                        let is_ours = is_built && !guarded && !shown(path, task);
                        found.insert((is_ours, task, path));
                    }
                }
            }
        }
        for (is_built, task, path) in &found {
            println!("{} {task} {path}", if *is_built { "OURS" } else { "game" });
        }
        assert!(built > 0, "no tree of ours in the table");
        let ours: Vec<_> = found.iter().filter(|(is_built, ..)| *is_built).collect();
        assert!(ours.is_empty(), "{ours:?}");
    }

    /// read by hand in the trees of the game: naga_fire waits 5 s, the bog monster for its roots,
    /// and the brute of the open world walks home 4 s before its wipe
    #[test]
    fn the_bosses_that_wipe_out_of_reach_are_in_the_table() {
        let data = AiData::load(&repo_layout()).expect("the trees");
        let of = |file: &str| {
            let path = format!("/{file}.dynamicslice");
            let mut slices = data.archetypes.iter();
            slices
                .find(|creature| data.name(creature.slice).ends_with(&path))
                .map(|creature| creature.out_of_reach)
        };
        assert_eq!(of("naga_fire"), Some(OutOfReach::Wipe));
        assert_eq!(of("base_bog_monster"), Some(OutOfReach::Wipe));
        assert_eq!(of("anubianguardian_brute"), Some(OutOfReach::WipeAtHome));
        assert_eq!(of("anubianguardian_archer"), Some(OutOfReach::NoWipe));
    }
}
