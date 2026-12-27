// SPDX-License-Identifier: AGPL-3.0-or-later
//! the moves that end a fight: a hit of theirs has [`WIPE_FACTOR`] times the damage or more. an
//! encounter orders them or a tree of the game has a condition for them, so a tree that we built
//! ourselves picks none.
//!
//! Observed (retail, `ION---FULL-RUN-201b7a933118afb5`): two of the four `AI_Manager_Sacrifice_Spell`
//! were not stopped, and each killed the whole group 0.5 s after it (1790440456323 and
//! 1790440968083 unix ms); its row has 999 times the damage

use std::collections::{HashMap, HashSet};

use nw_ai::data::{CageAction, ProcWindow};
use nw_ai::value::NameId;
use nw_content::combat::{CombatSource, mob_row_ids};
use nw_content::player_abilities::{PlayerAbilities, PulseTargets, PulseVolume, SpellRow};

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

/// a hit of a spell: its damage table, `None` for that of its caster, and its row
type SpellHit = (Option<String>, String);

/// the hits that end a fight
#[derive(Debug, Default)]
pub struct Wipes {
    /// (damage table, row), in lower case
    rows: HashSet<(String, String)>,
    /// the hits of each spell by its lowercase id
    spells: HashMap<String, Vec<SpellHit>>,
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
        for spell in &abilities.spells {
            let hits = spells.entry(spell.id.to_lowercase()).or_default();
            volume_hits(spell, hits);
        }
        Self { rows, spells }
    }

    /// whether the row `row` of `table` ends a fight
    fn row(&self, table: Option<&str>, row: &str) -> bool {
        table.is_some_and(|table| {
            let table = table.to_lowercase();
            mob_row_ids(row).any(|row| self.rows.contains(&(table.clone(), row.to_lowercase())))
        })
    }

    /// whether the spell `id` of a creature with the damage table `table` ends a fight
    fn spell(&self, table: Option<&str>, id: &str) -> bool {
        self.spells.get(&id.to_lowercase()).is_some_and(|hits| {
            hits.iter()
                .any(|(own, row)| self.row(own.as_deref().or(table), row))
        })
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

/// the hits of the volumes of `spell` and of all that it sets off, those on mobs and things left out
fn volume_hits(spell: &SpellRow, hits: &mut Vec<SpellHit>) {
    let mut add = |volumes: &[PulseVolume]| {
        hits.extend(
            volumes
                .iter()
                .filter(|volume| matches!(volume.hits, PulseTargets::Players | PulseTargets::Foes))
                .map(|volume| (volume.damage_table.clone(), volume.damage_row.clone())),
        );
    };
    add(&spell.pulses);
    if let Some(touch) = &spell.touch {
        add(&touch.pulses);
    }
    let shot = spell.rain.as_ref().map(|rain| &*rain.shot);
    let second = spell
        .thrown
        .as_ref()
        .and_then(|throw| throw.second.as_ref());
    for part in shot.into_iter().chain(second) {
        volume_hits(part, hits);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOSS_TABLE: &str = "LostThorpeDamageTable";
    const NAMES: [&str; 9] = [
        WINDOW_DAMAGE,
        CAST_CLIP,
        PARAM_DAMAGE_ROW,
        SPELL_NAME,
        PARAM_DAMAGE_SELF,
        PARAM_TRUE,
        "Attack_RelicChannel_03",
        "Attack_SwipeR_01",
        "AI_LostThorpe_RelicChannel_03",
    ];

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
            spells: vec![SpellRow {
                pulses: vec![volume],
                ..SpellRow::of_shot("AI_LostThorpe_RelicChannel_03".to_owned(), None, Vec::new())
            }],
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
}

#[cfg(all(test, feature = "local-data"))]
mod built_table_tests {
    use std::collections::BTreeSet;

    use nw_ai::AiData;
    use nw_ai::node::NodeId;
    use nw_ai::value::Value;
    use nw_content::layout::repo_layout;

    use super::*;
    use crate::stand_in_trees::tests::entries;

    /// the tasks that the tree under `root` can start
    fn tasks_under(data: &AiData, root: NodeId) -> BTreeSet<NameId> {
        let (mut open, mut seen, mut tasks) = (vec![root], HashSet::new(), BTreeSet::new());
        while let Some(id) = open.pop() {
            if !seen.insert(id) {
                continue;
            }
            let kind = &data.node(id).kind;
            if let Some(Value::Text(task)) = kind.task().and_then(|task| task.value) {
                tasks.insert(task);
            }
            open.extend(data.children(id));
            open.extend(kind.child());
        }
        tasks
    }

    /// every creature: a tree that is not in `Server.pak` is ours, whatever its path, and starts no
    /// move that ends a fight. The trees of the game do, each with its own condition; the test prints
    /// them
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
        let (mut built, mut found) = (0, BTreeSet::new());
        for creature in &data.archetypes {
            let Some(grid) = creature.grid.map(|grid| &data.grids[grid as usize]) else {
                continue;
            };
            let table = creature.damage_table_id.map(|table| data.name(table));
            for index in creature.trees.iter().filter_map(|tree| tree.tree) {
                let tree = &data.trees[index as usize];
                let path = data.name(tree.path);
                let is_built = !of_the_game.contains(path);
                built += usize::from(is_built);
                for task in tree
                    .root
                    .map_or_else(BTreeSet::new, |root| tasks_under(&data, root))
                {
                    let action = grid.tasks.iter().find(|(own, _)| *own == task);
                    let windows = action.and_then(|(_, action)| {
                        let has_tag = |tag: NameId| creature.default_tags.contains(&tag);
                        windows_of(&data.cage_actions[*action as usize], &has_tag)
                    });
                    if windows
                        .is_some_and(|windows| wipes.any_in(|id| data.name(id), &windows, table))
                    {
                        found.insert((is_built, data.name(task), path));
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
}
