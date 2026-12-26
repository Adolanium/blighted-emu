// SPDX-License-Identifier: AGPL-3.0-or-later
//! `item-icons`: decodes the icon of every catalog item ([`ItemCatalog`]) from the install
//! (`lyshineui/images/icons/**/<icon>.dds`) and writes it as `<out_dir>/<icon>.png` for the
//! admin gear page. The `IconPath` cells name the icon by file name (with or without a folder),
//! so the icon of an item is found by its file name: under `icons/items/<item type>/` first,
//! then anywhere under `icons/items/`, then anywhere under `icons/`. The large copies
//! (`icons/items_hires/`) are left out.
//!
//! Icons are game data: they stay in the git-ignored `local-data/`.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Mutex;

use nw_content::item_catalog::{ItemCatalog, icon_stem};

use crate::error::ToolError;
use crate::map_tiles::write_dds_png;
use crate::source::GameSource;

/// Folder of the icons in the paks.
pub const ICONS_PREFIX: &str = "lyshineui/images/icons/";
/// Folder of the item icons in the paks.
const ITEM_ICONS_PREFIX: &str = "lyshineui/images/icons/items/";
/// Folder of the large item icons, left out.
const HIRES_PREFIX: &str = "lyshineui/images/icons/items_hires/";
const DDS_EXTENSION: &str = ".dds";
const PNG_EXTENSION: &str = "png";

/// How well a pak entry fits the item that wants its icon; lower is better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    /// Under `icons/items/<item type>/`.
    TypeFolder,
    /// Under `icons/items/`.
    ItemFolder,
    /// Anywhere else under `icons/`.
    Elsewhere,
}

/// What `item-icons` did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ItemIconsReport {
    /// Icon names the catalog items use.
    pub wanted: usize,
    /// Icons written.
    pub written: usize,
    /// Icon names no pak entry has, in name order.
    pub missing: Vec<String>,
    /// Icons per pixel format.
    pub formats: BTreeMap<String, u64>,
    /// Icons whose pak entry cannot be read (path and reason); they are left out.
    pub unreadable: Vec<(String, String)>,
}

/// Where an icon entry is: `None` outside `icons/items/`, `Some(None)` in `icons/items/`
/// itself, `Some(Some(folder))` in `icons/items/<folder>/`.
type ItemFolder = Option<Option<String>>;

/// The icon name of the pak entry `path` (lower case, as [`icon_stem`]) and its item folder;
/// `None` for a path that is not an icon.
fn icon_entry(path: &str) -> Option<(String, ItemFolder)> {
    let path = path.to_ascii_lowercase();
    if !path.starts_with(ICONS_PREFIX)
        || path.starts_with(HIRES_PREFIX)
        || !path.ends_with(DDS_EXTENSION)
    {
        return None;
    }
    let folder = path
        .strip_prefix(ITEM_ICONS_PREFIX)
        .map(|rest| rest.rsplit_once('/').map(|(folder, _)| folder.to_owned()));
    Some((icon_stem(&path)?, folder))
}

/// How well an entry in `folder` fits an item of the lower case type `item_type`.
fn fit(folder: &ItemFolder, item_type: Option<&str>) -> Fit {
    match folder {
        Some(Some(folder)) if Some(folder.as_str()) == item_type => Fit::TypeFolder,
        Some(_) => Fit::ItemFolder,
        None => Fit::Elsewhere,
    }
}

/// The pak entries `item-icons` decodes.
#[derive(Debug, Default, PartialEq, Eq)]
struct IconPick {
    /// Icon names the items use.
    wanted: usize,
    /// The icon name of each picked pak entry.
    entries: HashMap<String, String>,
    /// Icon names no entry has, in name order.
    missing: Vec<String>,
}

/// The best pak entry of each icon name the items of `catalog` use, from the entry `paths`: the
/// best [`Fit`] for the first item that wants the name, the first path in walk order among
/// equals.
fn pick_entries<'a>(catalog: &ItemCatalog, paths: impl IntoIterator<Item = &'a str>) -> IconPick {
    let mut wanted: HashMap<String, Option<String>> = HashMap::new();
    for item in catalog.items() {
        if let Some(icon) = &item.icon {
            wanted
                .entry(icon.clone())
                .or_insert_with(|| item.item_type.as_deref().map(str::to_ascii_lowercase));
        }
    }
    let wanted_count = wanted.len();
    let mut best: HashMap<String, (Fit, String)> = HashMap::new();
    for path in paths {
        let Some((stem, folder)) = icon_entry(path) else {
            continue;
        };
        let Some(item_type) = wanted.get(&stem) else {
            continue;
        };
        let rank = fit(&folder, item_type.as_deref());
        match best.get(&stem) {
            Some((held, _)) if *held <= rank => {}
            _ => {
                best.insert(stem, (rank, path.to_owned()));
            }
        }
    }
    let mut missing: Vec<String> = wanted
        .into_keys()
        .filter(|stem| !best.contains_key(stem))
        .collect();
    missing.sort();
    IconPick {
        wanted: wanted_count,
        entries: best
            .into_iter()
            .map(|(stem, (_, path))| (path, stem))
            .collect(),
        missing,
    }
}

/// Writes the icon of every item of `catalog` that the install has as `<out_dir>/<icon>.png`.
/// An icon whose pak entry cannot be read is left out and listed in
/// [`ItemIconsReport::unreadable`].
///
/// # Errors
///
/// Returns [`ToolError`] when the install cannot be read or an icon cannot be written.
pub fn run_item_icons(
    source: &GameSource,
    catalog: &ItemCatalog,
    out_dir: &Path,
) -> Result<ItemIconsReport, ToolError> {
    let paths = Mutex::new(Vec::new());
    source.for_each_entry_read(
        |path| {
            if icon_entry(path).is_some()
                && let Ok(mut paths) = paths.lock()
            {
                paths.push(path.to_owned());
            }
            false
        },
        |_, _| Ok::<(), ToolError>(()),
    )?;
    let paths = paths.into_inner().unwrap_or_default();
    let pick = pick_entries(catalog, paths.iter().map(String::as_str));
    let mut report = ItemIconsReport {
        wanted: pick.wanted,
        missing: pick.missing,
        ..ItemIconsReport::default()
    };
    source.for_each_entry_read(
        |path| pick.entries.contains_key(path),
        |path, bytes| {
            let Some(stem) = pick.entries.get(path) else {
                return Ok(());
            };
            let bytes = match bytes {
                Ok(bytes) => bytes,
                Err(error) => {
                    report.unreadable.push((path.to_owned(), error.to_string()));
                    return Ok(());
                }
            };
            let file = out_dir.join(stem).with_extension(PNG_EXTENSION);
            let format = write_dds_png(file, path.to_owned(), &bytes)?;
            *report.formats.entry(format!("{format:?}")).or_default() += 1;
            report.written += 1;
            Ok::<(), ToolError>(())
        },
    )?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use nw_content::item_catalog::CatalogItem;

    use super::*;

    fn item(id: &str, item_type: &str, icon: &str) -> CatalogItem {
        CatalogItem {
            id: id.to_owned(),
            name: id.to_owned(),
            named: true,
            category: item_type.to_owned(),
            family: None,
            group: None,
            item_type: Some(item_type.to_owned()),
            tier: None,
            gear_score: None,
            max_gear_score: None,
            rarity: 0,
            max_stack: None,
            icon: Some(icon.to_owned()),
            perks: Vec::new(),
            stats: Vec::new(),
            housing: false,
        }
    }

    #[test]
    fn icon_entries_are_dds_files_under_icons_but_not_the_large_copies() {
        assert_eq!(
            icon_entry("lyshineui/images/icons/items/weapon/1hSwordT2.dds"),
            Some(("1hswordt2".to_owned(), Some(Some("weapon".to_owned()))))
        );
        assert_eq!(
            icon_entry("lyshineui/images/icons/items/Bed.dds"),
            Some(("bed".to_owned(), Some(None)))
        );
        assert_eq!(
            icon_entry("lyshineui/images/icons/housing/Bed.dds"),
            Some(("bed".to_owned(), None))
        );
        for other in [
            "lyshineui/images/icons/items_hires/1hSwordT2.dds",
            "lyshineui/images/icons/items/weapon/1hSwordT2.png",
            "lyshineui/worldtiles/a/map_l1_y000_x000.dds",
        ] {
            assert_eq!(icon_entry(other), None, "{other}");
        }
    }

    #[test]
    fn each_icon_takes_the_entry_of_its_items_type_folder_first() {
        let catalog = ItemCatalog::of_items(vec![
            item("Sword", "Weapon", "shared"),
            item("Ore", "Resource", "ore"),
            item("Other", "Resource", "shared"),
            item("Lost", "Resource", "lost"),
        ]);
        let pick = pick_entries(
            &catalog,
            [
                "lyshineui/images/icons/misc/shared.dds",
                "lyshineui/images/icons/items/armor/shared.dds",
                "lyshineui/images/icons/items/weapon/shared.dds",
                "lyshineui/images/icons/misc/ore.dds",
                "lyshineui/images/icons/items/resource/unused.dds",
            ],
        );
        assert_eq!(pick.wanted, 3);
        assert_eq!(pick.missing, ["lost"]);
        assert_eq!(
            pick.entries,
            HashMap::from([
                (
                    "lyshineui/images/icons/items/weapon/shared.dds".to_owned(),
                    "shared".to_owned()
                ),
                (
                    "lyshineui/images/icons/misc/ore.dds".to_owned(),
                    "ore".to_owned()
                ),
            ])
        );
    }
}
