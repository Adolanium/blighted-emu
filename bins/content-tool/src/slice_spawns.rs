// SPDX-License-Identifier: AGPL-3.0-or-later
//! What each dynamic slice spawns, and where: the slice spawners of a set of slices and of every
//! slice that those spawn ([`SliceSpawns`]), read once from the game paks on every core. A maker
//! walks it from a level's capitals to the slices it wants.
//!
//! A spawned slice stands at its spawner's place: the root entity's own transform is not used
//! ([`nw_world::level_script::SliceScript::spawned_placement_of`]).
//!
//! The server sends a spawned slice when its spawner persists its spawn
//! ([`nw_world::level_script::Spawner::persists`]), when the spawner waits for a trigger (it does
//! not spawn when its slice starts), or when the server sent the slice that holds the spawner;
//! every other spawn of a level's own slices is the client's. Observed (build
//! 25810808), for the lights, house plots and armories of the open world: all that this rule
//! names came as spawn cards, and no other one did where players stood beside it.

use std::collections::{BTreeSet, HashMap};

use nw_world::level_script::{ScriptEntity, SliceScript, Transform, slice_script};
use nw_world::slice_data::{GUID_LEN, MAX_SPAWN_DEPTH};

use crate::collision::PakIndex;
use crate::dungeon_scripts::{DungeonScriptsBuildError, slice_root};
use crate::error::ToolError;

/// Every folder of the asset catalog.
const ANY_FOLDER: &str = "";

/// One server spawner of a slice that names a slice.
#[derive(Debug, Clone, PartialEq)]
pub struct SliceSpawner {
    /// Its entity.
    pub entity: u64,
    /// The pak path of the slice it spawns.
    pub slice: String,
    /// It spawns when its slice starts (`m_spawnOnInitialize`).
    pub on_initialize: bool,
    /// it is on as its slice starts and spawns then (`m_spawnOnInitialize`, `m_spawnOnEnable`)
    pub at_start: bool,
    /// It persists its spawn.
    pub persists: bool,
    /// Where it spawns the slice, from its own slice's spawner: one place, or one for each
    /// location of an area spawner.
    pub places: Vec<Transform>,
}

impl SliceSpawner {
    /// Whether the server sends what it spawns, whoever has its own slice (module doc).
    pub const fn is_sent(&self) -> bool {
        self.persists || !self.on_initialize
    }
}

/// The slice spawners of slices, by the slice's pak path.
#[derive(Debug, Default)]
pub struct SliceSpawns {
    spawners: HashMap<String, Vec<SliceSpawner>>,
    /// The paths named but not in the paks.
    pub missing: BTreeSet<String>,
    /// The asset of each slice of the catalog, by pak path.
    assets: HashMap<String, [u8; GUID_LEN]>,
}

/// The pak path of each slice GUID, and which paths the catalog has.
struct SlicePaths {
    by_guid: HashMap<[u8; GUID_LEN], String>,
}

impl SliceSpawns {
    /// Reads the slices at `starts` and every slice that they or their spawns spawn, by a
    /// spawner or by an encounter stage ([`Self::walk`] visits the spawners' alone).
    ///
    /// # Errors
    ///
    /// Returns [`ToolError`] when the asset catalog or a slice cannot be read.
    pub fn read(
        index: &PakIndex,
        starts: impl IntoIterator<Item = String>,
    ) -> Result<Self, ToolError> {
        Self::read_to(index, starts, usize::MAX)
    }

    /// The spawners of the slices at `starts` alone, not of what they spawn.
    ///
    /// # Errors
    ///
    /// Returns [`ToolError`] when the asset catalog or a slice cannot be read.
    pub fn of_starts(
        index: &PakIndex,
        starts: impl IntoIterator<Item = String>,
    ) -> Result<Self, ToolError> {
        Self::read_to(index, starts, 1)
    }

    /// [`Self::read`], at most `rounds` spawns deep.
    fn read_to(
        index: &PakIndex,
        starts: impl IntoIterator<Item = String>,
        rounds: usize,
    ) -> Result<Self, ToolError> {
        let catalog = index.slice_assets(ANY_FOLDER)?.into_iter();
        let mut spawns = Self {
            assets: catalog.map(|(path, (guid, _))| (path, guid)).collect(),
            ..Self::default()
        };
        let by_guid = spawns.assets.iter();
        let paths = SlicePaths {
            by_guid: by_guid.map(|(path, guid)| (*guid, path.clone())).collect(),
        };
        let mut next: BTreeSet<String> = starts.into_iter().collect();
        for _ in 0..rounds {
            if next.is_empty() {
                break;
            }
            let wanted: Vec<String> = std::mem::take(&mut next).into_iter().collect();
            let read = index.read_each(&wanted, |path, bytes| {
                let root = slice_root(path, bytes)?;
                let script =
                    slice_script(&root).map_err(|source| DungeonScriptsBuildError::Script {
                        path: path.to_owned(),
                        source,
                    })?;
                let path_of = |guid: &[u8; GUID_LEN], stored: &str| {
                    if index.has(stored) {
                        stored.to_owned()
                    } else {
                        paths
                            .by_guid
                            .get(guid)
                            .cloned()
                            .unwrap_or_else(|| stored.to_owned())
                    }
                };
                Ok::<_, DungeonScriptsBuildError>((
                    spawners_of(&script, path_of),
                    stage_slices(&script, path_of),
                ))
            });
            for (path, slice) in read {
                let (spawners, of_stages) = slice??;
                next.extend(spawners.iter().map(|spawner| spawner.slice.clone()));
                next.extend(of_stages);
                spawns.spawners.insert(path, spawners);
            }
            spawns.missing.extend(
                wanted
                    .into_iter()
                    .filter(|path| !spawns.spawners.contains_key(path)),
            );
            next.retain(|slice| {
                !spawns.spawners.contains_key(slice) && !spawns.missing.contains(slice)
            });
        }
        Ok(spawns)
    }

    /// The pak path of every slice read.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.spawners.keys().map(String::as_str)
    }

    /// The asset of each slice of the catalog, by pak path.
    pub const fn assets(&self) -> &HashMap<String, [u8; GUID_LEN]> {
        &self.assets
    }

    /// The spawners of the slice at `path`.
    pub fn of(&self, path: &str) -> &[SliceSpawner] {
        self.spawners.get(path).map_or(&[], Vec::as_slice)
    }

    /// Calls `visit` with each spawn the server sends of the slice `path` at `place`, spawned
    /// directly or through others, and its place; `sent` when the server sent the slice itself
    /// (module doc).
    pub fn walk(
        &self,
        path: &str,
        place: &Transform,
        sent: bool,
        visit: &mut impl FnMut(&SliceSpawner, &Transform),
    ) {
        self.walk_to(path, place, (sent, MAX_SPAWN_DEPTH), &|_| true, visit);
    }

    /// Calls `visit` with each spawn of the slice `path` at `place`, spawned directly or through
    /// others, of the spawners that `follows` picks, and its place.
    pub fn walk_where(
        &self,
        path: &str,
        place: &Transform,
        follows: impl Fn(&SliceSpawner) -> bool,
        visit: &mut impl FnMut(&SliceSpawner, &Transform),
    ) {
        self.walk_to(path, place, (true, MAX_SPAWN_DEPTH), &follows, visit);
    }

    fn walk_to(
        &self,
        path: &str,
        place: &Transform,
        (sent, depth): (bool, usize),
        follows: &impl Fn(&SliceSpawner) -> bool,
        visit: &mut impl FnMut(&SliceSpawner, &Transform),
    ) {
        if depth == 0 {
            return;
        }
        for spawner in self.of(path).iter().filter(|spawner| follows(spawner)) {
            let sent = sent || spawner.is_sent();
            for at in &spawner.places {
                let world = place.then(at);
                if sent {
                    visit(spawner, &world);
                }
                self.walk_to(&spawner.slice, &world, (sent, depth - 1), follows, visit);
            }
        }
    }
}

/// The slices that the encounter stages of `script` spawn; `path_of` as in [`spawners_of`].
fn stage_slices(
    script: &SliceScript,
    path_of: impl Fn(&[u8; GUID_LEN], &str) -> String,
) -> Vec<String> {
    script
        .entities
        .iter()
        .filter_map(|entity| entity.stage.as_ref())
        .flat_map(|stage| &stage.spawns)
        .filter_map(|spawn| spawn.slice.as_ref())
        .map(|slice| path_of(&slice.guid, &slice.path))
        .collect()
}

/// The spawners of `script` that name a slice; `path_of` gives the pak path of a slice by its
/// GUID and stored path.
fn spawners_of(
    script: &SliceScript,
    path_of: impl Fn(&[u8; GUID_LEN], &str) -> String,
) -> Vec<SliceSpawner> {
    script
        .entities
        .iter()
        .filter_map(|entity| {
            let spawner = entity
                .spawner
                .as_ref()
                .filter(|spawner| !spawner.client_spawned)?;
            let slice = spawner.slice.as_ref()?;
            Some(SliceSpawner {
                entity: entity.id,
                slice: path_of(&slice.guid, &slice.path),
                on_initialize: spawner.on_initialize,
                at_start: script.is_on_at_load(entity.id)
                    && (spawner.on_initialize
                        || entity.rules.is_some_and(|rules| rules.spawn_on_enable)),
                persists: spawner.persists,
                places: spawn_places(script, entity),
            })
        })
        .collect()
}

/// Where the spawner of `entity` in `script` spawns: its own place, or each of its locations.
pub(crate) fn spawn_places(script: &SliceScript, entity: &ScriptEntity) -> Vec<Transform> {
    let locations = entity
        .spawner
        .as_ref()
        .map(|spawner| &spawner.locations[..]);
    locations
        .filter(|locations| !locations.is_empty())
        .unwrap_or(std::slice::from_ref(&entity.id))
        .iter()
        .map(|id| script.spawned_placement_of(*id))
        .collect()
}

#[cfg(test)]
mod tests {
    use nw_world::level_script::{AssetRef, Spawner};

    use super::*;

    const TOWN: &str = "slices/town.dynamicslice";
    const LAMP: &str = "slices/lamp.dynamicslice";
    const NO_TURN: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

    fn at(x: f32) -> Transform {
        Transform::placed([x, 0.0, 0.0], NO_TURN, 1.0)
    }

    #[test]
    fn a_spawner_gives_its_slice_a_place_for_each_location() {
        let slice = Some(AssetRef {
            path: LAMP.to_owned(),
            ..AssetRef::default()
        });
        let script = SliceScript {
            entities: vec![
                ScriptEntity {
                    id: 1,
                    spawner: Some(Spawner {
                        slice,
                        locations: vec![2, 3],
                        ..Spawner::default()
                    }),
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: 2,
                    parent: Some(1),
                    local: at(4.0),
                    ..ScriptEntity::default()
                },
                ScriptEntity {
                    id: 3,
                    parent: Some(1),
                    local: at(6.0),
                    ..ScriptEntity::default()
                },
            ],
        };
        let found = spawners_of(&script, |_, path| path.to_owned());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].places, [at(4.0), at(6.0)]);
    }

    #[test]
    fn a_slice_that_the_client_spawns_is_left_out() {
        let spawner = |client_spawned| SliceScript {
            entities: vec![ScriptEntity {
                spawner: Some(Spawner {
                    slice: Some(AssetRef::default()),
                    client_spawned,
                    ..Spawner::default()
                }),
                ..ScriptEntity::default()
            }],
        };
        let count = |script| spawners_of(&script, |_, path| path.to_owned()).len();
        assert_eq!(count(spawner(false)), 1);
        assert_eq!(count(spawner(true)), 0);
    }

    #[test]
    fn a_walk_goes_through_spawned_slices_and_stops_in_a_ring() {
        let spawner = |slice: &str, x| SliceSpawner {
            entity: 1,
            slice: slice.to_owned(),
            on_initialize: true,
            at_start: true,
            persists: false,
            places: vec![at(x)],
        };
        let spawns = SliceSpawns {
            spawners: HashMap::from([
                (TOWN.to_owned(), vec![spawner(LAMP, 2.0)]),
                (LAMP.to_owned(), vec![spawner(TOWN, 3.0)]),
            ]),
            ..SliceSpawns::default()
        };
        let mut lamps = Vec::new();
        spawns.walk(TOWN, &at(10.0), true, &mut |spawner, place| {
            if spawner.slice == LAMP {
                lamps.push(place.translation[0]);
            }
        });
        assert_eq!(lamps, [12.0, 17.0, 22.0, 27.0]);
    }

    #[test]
    fn a_walk_from_the_start_leaves_out_the_spawners_that_wait() {
        const HOUSE: &str = "slices/house.dynamicslice";
        let entity = |id, inactive_at_load, slice: &str, on_initialize| ScriptEntity {
            id,
            inactive_at_load,
            spawner: Some(Spawner {
                slice: Some(AssetRef {
                    path: slice.to_owned(),
                    ..AssetRef::default()
                }),
                on_initialize,
                ..Spawner::default()
            }),
            ..ScriptEntity::default()
        };
        let town = SliceScript {
            entities: vec![
                entity(1, false, LAMP, true),
                entity(2, true, HOUSE, true),
                entity(3, false, HOUSE, false),
            ],
        };
        let spawns = SliceSpawns {
            spawners: HashMap::from([(
                TOWN.to_owned(),
                spawners_of(&town, |_, path| path.to_owned()),
            )]),
            ..SliceSpawns::default()
        };
        let mut started = Vec::new();
        spawns.walk_where(
            TOWN,
            &at(0.0),
            |spawner| spawner.at_start,
            &mut |spawner, _| started.push(spawner.entity),
        );
        assert_eq!(started, [1], "one is off, one waits for a trigger");
    }

    #[test]
    fn a_spawn_is_sent_when_it_persists_or_waits_or_its_slice_was_sent() {
        const HOUSE: &str = "slices/house.dynamicslice";
        let spawner = |slice: &str, persists| SliceSpawner {
            entity: 1,
            slice: slice.to_owned(),
            on_initialize: true,
            at_start: true,
            persists,
            places: vec![at(0.0)],
        };
        let spawns = SliceSpawns {
            spawners: HashMap::from([
                (
                    TOWN.to_owned(),
                    vec![spawner(LAMP, false), spawner(HOUSE, true)],
                ),
                (HOUSE.to_owned(), vec![spawner(LAMP, false)]),
            ]),
            ..SliceSpawns::default()
        };
        let sent = |town_sent| {
            let mut slices = Vec::new();
            spawns.walk(TOWN, &at(0.0), town_sent, &mut |spawner, _| {
                slices.push(spawner.slice.clone());
            });
            slices
        };
        assert!(
            SliceSpawner {
                on_initialize: false,
                ..spawner(LAMP, false)
            }
            .is_sent()
        );
        assert_eq!(sent(false), [HOUSE, LAMP]);
        assert_eq!(sent(true), [LAMP, HOUSE, LAMP]);
    }
}
