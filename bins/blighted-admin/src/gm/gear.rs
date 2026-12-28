// SPDX-License-Identifier: AGPL-3.0-or-later
//! The gear routes of the GM pages: every item a game master can give
//! ([`nw_content::item_catalog::ItemCatalog`]), found by name or id and filtered by category,
//! family, tier, rarity and gear score, a page at a time; the groups for the filters; the item
//! icons that `content-tool item-icons` writes; and what one player wears and carries. A give
//! goes through [`crate::gm::api::GIVE_ITEM_ROUTE`], a remove through
//! [`crate::gm::api::TAKE_ITEM_ROUTE`]. Each route needs the game master rank (a read is not
//! audited).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use axum::{Extension, Router};
use nw_bus::{AdminAction, AdminCommand, AdminReply, CarriedItem, ItemPlace, ItemState};
use nw_content::item_catalog::{CatalogItem, ItemCatalog, is_icon_stem};
use nw_db::{SavedItem, SavedPlace};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::access::session::Actor;
use crate::gm::api::{GM_RANK, answer};
use crate::live::lock;
use crate::server::{AppState, png_response};
use crate::staff::Staff;
use crate::staff::api::{NO_LIVE_LINK, NO_SUCH_CHARACTER, in_game, no_staff};

/// `GET`: one page of the items that match the query ([`ItemQuery`]).
pub const ITEMS_ROUTE: &str = "/api/gm/items";
/// `GET`: the categories, families, tiers, rarities and gear scores of every item.
pub const ITEM_GROUPS_ROUTE: &str = "/api/gm/item-groups";
/// `GET`: the PNG icon of one icon name (`/api/gm/item-icons/<icon>`).
pub const ITEM_ICON_ROUTE: &str = "/api/gm/item-icons/{icon}";
/// `GET`: what one player wears and carries ([`Holder`]).
pub const PLAYER_ITEMS_ROUTE: &str = "/api/gm/player-items";
/// Items a page has when the query names no size.
pub const DEFAULT_PER_PAGE: usize = 60;
/// Most items one page has.
pub const MAX_PER_PAGE: usize = 240;
const PNG_EXTENSION: &str = "png";

/// The gear routes.
pub fn gear_routes() -> Router<AppState> {
    Router::new()
        .route(ITEMS_ROUTE, get(items))
        .route(ITEM_GROUPS_ROUTE, get(item_groups))
        .route(ITEM_ICON_ROUTE, get(item_icon))
        .route(PLAYER_ITEMS_ROUTE, get(player_items))
}

/// What a page of items asks for; an empty or missing value does not filter.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ItemQuery {
    /// A part of the name or the id, any case.
    #[serde(default)]
    pub text: Option<String>,
    /// The category ([`CatalogItem::category`]).
    #[serde(default)]
    pub category: Option<String>,
    /// The family ([`CatalogItem::family`]).
    #[serde(default)]
    pub family: Option<String>,
    /// The tier.
    #[serde(default)]
    pub tier: Option<u32>,
    /// The rarity.
    #[serde(default)]
    pub rarity: Option<u32>,
    /// The lowest gear score; an item with no gear score does not match.
    #[serde(default)]
    pub min_gear_score: Option<u32>,
    /// The highest gear score; an item with no gear score does not match.
    #[serde(default)]
    pub max_gear_score: Option<u32>,
    /// The page, from 0.
    #[serde(default)]
    pub page: Option<usize>,
    /// Items per page, from 1 to [`MAX_PER_PAGE`] ([`DEFAULT_PER_PAGE`] when missing).
    #[serde(default)]
    pub per_page: Option<usize>,
}

/// One page of the items that match a query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemPage {
    /// Items that match, on every page.
    pub total: usize,
    /// This page, from 0.
    pub page: usize,
    /// Items per page.
    pub per_page: usize,
    /// Pages in all (at least 1).
    pub pages: usize,
    /// The items of this page: those with a name in the game first, each part in the sim's
    /// index order.
    pub items: Vec<CatalogItem>,
}

impl ItemPage {
    /// The same page, where an item whose icon file is not in `icons` (or with no icon folder)
    /// names no icon, so the page asks for no icon this host lacks. Each failed icon fetch is a
    /// `404`, and a page of them looks like a scan: on 2026-12-13 the outside firewall banned a
    /// game master for 24 hours (game connection too) after 13 icon `404`s in 16 s, on a host
    /// with no icon folder.
    pub async fn with_icons_on_disk(mut self, icons: Option<&Path>) -> Self {
        for item in &mut self.items {
            item.icon = icon_on_disk(icons, item.icon.take()).await;
        }
        self
    }
}

/// `icon` when its file is in icon folder `icons`, else none.
pub(crate) async fn icon_on_disk(icons: Option<&Path>, icon: Option<String>) -> Option<String> {
    let (dir, icon) = (icons?, icon?);
    tokio::fs::try_exists(icon_file(dir, &icon))
        .await
        .unwrap_or_default()
        .then_some(icon)
}

/// The file of icon `icon` in icon folder `dir`.
fn icon_file(dir: &Path, icon: &str) -> PathBuf {
    dir.join(icon.to_ascii_lowercase())
        .with_extension(PNG_EXTENSION)
}

fn is_set(value: Option<&String>) -> Option<&str> {
    value
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
}

impl ItemQuery {
    /// Whether `item` matches every filter of the query.
    pub fn matches(&self, item: &CatalogItem) -> bool {
        let text = is_set(self.text.as_ref()).map(str::to_lowercase);
        let text_matches = text.is_none_or(|text| {
            item.name.to_lowercase().contains(&text) || item.id.to_lowercase().contains(&text)
        });
        let category = is_set(self.category.as_ref());
        let family = is_set(self.family.as_ref());
        let gear_score_bounded = self.min_gear_score.is_some() || self.max_gear_score.is_some();
        let gear_score_matches = !gear_score_bounded
            || item.gear_score.is_some_and(|score| {
                self.min_gear_score.is_none_or(|lowest| score >= lowest)
                    && self.max_gear_score.is_none_or(|highest| score <= highest)
            });
        text_matches
            && category.is_none_or(|category| item.category == category)
            && family.is_none_or(|family| item.family.as_deref() == Some(family))
            && self.tier.is_none_or(|tier| item.tier == Some(tier))
            && self.rarity.is_none_or(|rarity| item.rarity == rarity)
            && gear_score_matches
    }

    /// The page of `catalog` the query asks for; a page past the last gives the last one.
    pub fn page(&self, catalog: &ItemCatalog) -> ItemPage {
        let per_page = self
            .per_page
            .unwrap_or(DEFAULT_PER_PAGE)
            .clamp(1, MAX_PER_PAGE);
        let mut matching: Vec<&CatalogItem> = catalog
            .items()
            .iter()
            .filter(|item| self.matches(item))
            .collect();
        // unnamed ones are mostly mob weapons with no icon, they filled page 1
        matching.sort_by_key(|item| !item.named);
        let total = matching.len();
        let pages = total.div_ceil(per_page).max(1);
        let page = self.page.unwrap_or_default().min(pages - 1);
        let items = matching
            .into_iter()
            .skip(page * per_page)
            .take(per_page)
            .cloned()
            .collect();
        ItemPage {
            total,
            page,
            per_page,
            pages,
            items,
        }
    }
}

/// A category and its item count, with its families.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CategoryGroup {
    /// The category.
    pub name: String,
    /// Its items.
    pub count: usize,
    /// Its families with their item counts, in name order.
    pub families: Vec<(String, usize)>,
}

/// The groups of every item, for the filters of the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemGroups {
    /// Every item.
    pub total: usize,
    /// The categories in name order.
    pub categories: Vec<CategoryGroup>,
    /// The tiers items have, lowest first.
    pub tiers: Vec<u32>,
    /// The rarities items have, lowest first.
    pub rarities: Vec<u32>,
    /// The lowest gear score of an item.
    pub min_gear_score: Option<u32>,
    /// The highest gear score of an item.
    pub max_gear_score: Option<u32>,
}

impl ItemGroups {
    /// The groups of `catalog`.
    pub fn of(catalog: &ItemCatalog) -> Self {
        let mut categories: BTreeMap<&str, (usize, BTreeMap<&str, usize>)> = BTreeMap::new();
        let mut tiers = BTreeSet::new();
        let mut rarities = BTreeSet::new();
        for item in catalog.items() {
            let (count, families) = categories.entry(item.category.as_str()).or_default();
            *count += 1;
            if let Some(family) = &item.family {
                *families.entry(family.as_str()).or_default() += 1;
            }
            tiers.extend(item.tier);
            rarities.insert(item.rarity);
        }
        let gear_scores = catalog.items().iter().filter_map(|item| item.gear_score);
        Self {
            total: catalog.items().len(),
            categories: categories
                .into_iter()
                .map(|(name, (count, families))| CategoryGroup {
                    name: name.to_owned(),
                    count,
                    families: families
                        .into_iter()
                        .map(|(family, count)| (family.to_owned(), count))
                        .collect(),
                })
                .collect(),
            tiers: tiers.into_iter().collect(),
            rarities: rarities.into_iter().collect(),
            min_gear_score: gear_scores.clone().min(),
            max_gear_score: gear_scores.max(),
        }
    }
}

/// The catalog rows of the item ids `ids` (any case), by lowercase id.
pub(crate) fn catalog_rows<'a, 'b>(
    catalog: &'a ItemCatalog,
    ids: impl IntoIterator<Item = &'b str>,
) -> HashMap<String, &'a CatalogItem> {
    let wanted: HashSet<String> = ids.into_iter().map(str::to_ascii_lowercase).collect();
    catalog
        .items()
        .iter()
        .filter_map(|item| {
            let id = item.id.to_ascii_lowercase();
            wanted.contains(&id).then_some((id, item))
        })
        .collect()
}

/// Which player's items a request means: a player in the game by its entity number, or a
/// character by its id, in the game or not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    /// The player's entity number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity: Option<u64>,
    /// The character.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<Uuid>,
}

/// Where a holder's items are.
pub(crate) enum ItemsAt<'a> {
    /// In the game, on the sim of this entity.
    Game(u64),
    /// Saved: the character is not in the game.
    Saved(&'a Staff, Uuid),
}

impl Holder {
    /// The holder in the audit log.
    pub(crate) fn target(&self) -> String {
        match (self.entity, self.character) {
            (Some(entity), _) => format!("player {entity}"),
            (None, Some(character)) => format!("character {character}"),
            (None, None) => "no player".to_owned(),
        }
    }

    /// Where the holder's items are now.
    pub(crate) async fn locate<'a>(&self, state: &'a AppState) -> Result<ItemsAt<'a>, Response> {
        if let Some(entity) = self.entity {
            return Ok(ItemsAt::Game(entity));
        }
        let Some(character) = self.character else {
            return Err((StatusCode::BAD_REQUEST, "no player named").into_response());
        };
        let Some(staff) = &state.staff else {
            return Err(no_staff());
        };
        let saved = match staff.saved_character(character).await {
            Ok(Some(saved)) => saved,
            Ok(None) => return Err((StatusCode::NOT_FOUND, NO_SUCH_CHARACTER).into_response()),
            Err(error) => return Err(database_failed(&error)),
        };
        match in_game(state, &saved.name) {
            Some(Some(entity)) => Ok(ItemsAt::Game(entity)),
            Some(None) => Ok(ItemsAt::Saved(staff, character)),
            None => Err((StatusCode::BAD_GATEWAY, NO_LIVE_LINK).into_response()),
        }
    }
}

fn database_failed(error: &nw_db::DbError) -> Response {
    tracing::warn!(%error, "saved items");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("failed: {error}"),
    )
        .into_response()
}

/// The place of a saved item as the sims name it.
const fn item_place(place: SavedPlace) -> ItemPlace {
    match place {
        SavedPlace::Worn(slot) => ItemPlace::Worn(slot),
        SavedPlace::Bag(slot) => ItemPlace::Bag(slot),
    }
}

/// A place the sims name, as a saved item's.
pub(crate) const fn saved_place(place: ItemPlace) -> SavedPlace {
    match place {
        ItemPlace::Worn(slot) => SavedPlace::Worn(slot),
        ItemPlace::Bag(slot) => SavedPlace::Bag(slot),
    }
}

/// A saved item as a player in the game carries it, with what the pages show of it.
fn carried(saved: SavedItem) -> CarriedItem {
    CarriedItem {
        place: item_place(saved.place),
        state: ItemState {
            locked: saved.locked,
            gear_score: saved.rolls.gear_score,
            ..ItemState::default()
        },
        item_id: saved.item_id,
        quantity: saved.quantity,
    }
}

/// One stack a player wears or carries, with what the pages show of its item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HeldItem {
    /// Where it is.
    pub place: ItemPlace,
    /// The item id.
    pub item: String,
    /// Stack size.
    pub quantity: u32,
    /// The item's name; its id when the game has no such item.
    pub name: String,
    /// The icon, when this host has its file.
    pub icon: Option<String>,
    /// The category ([`CatalogItem::category`]); empty when the game has no such item.
    pub category: String,
    /// The tier.
    pub tier: Option<u32>,
    /// The stack's own gear score, else the item's.
    pub gear_score: Option<u32>,
    /// Whether its owner locked it.
    pub locked: bool,
}

/// What a player wears and carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HeldItems {
    /// Whether the player is in the game; if not, these are the saved items.
    pub online: bool,
    /// The stacks, worn and in the bag; `None` when none were saved for this character.
    pub items: Option<Vec<HeldItem>>,
}

/// `stacks` with what the pages show of their items.
async fn held(state: &AppState, stacks: Vec<CarriedItem>) -> Vec<HeldItem> {
    let layer = state.world.get();
    let rows = catalog_rows(
        layer.items(),
        stacks.iter().map(|stack| stack.item_id.as_str()),
    );
    let mut items = Vec::with_capacity(stacks.len());
    for stack in &stacks {
        let row = rows.get(&stack.item_id.to_ascii_lowercase()).copied();
        items.push(HeldItem {
            place: stack.place,
            item: stack.item_id.clone(),
            quantity: stack.quantity,
            name: row.map_or_else(|| stack.item_id.clone(), |row| row.name.clone()),
            icon: icon_on_disk(
                state.item_icons.as_deref().map(PathBuf::as_path),
                row.and_then(|row| row.icon.clone()),
            )
            .await,
            category: row.map(|row| row.category.clone()).unwrap_or_default(),
            tier: row.and_then(|row| row.tier),
            gear_score: stack
                .state
                .gear_score
                .or_else(|| row.and_then(|row| row.gear_score)),
            locked: stack.state.locked,
        });
    }
    items
}

/// The items the sim of player `entity` shows, or why not.
async fn items_in_game(
    state: &AppState,
    actor: &Actor,
    entity: u64,
) -> Result<Vec<CarriedItem>, Response> {
    let (Some(commands), Some(live)) = (&state.commands, &state.live) else {
        return Err((StatusCode::BAD_GATEWAY, "no live link to the sims").into_response());
    };
    let Some(sim) = lock(live.state()).sim_of_player(entity) else {
        return Err((
            StatusCode::NOT_FOUND,
            "the player is not in the game any more",
        )
            .into_response());
    };
    let command = AdminCommand {
        request: Uuid::new_v4(),
        actor: actor.account,
        action: AdminAction::ListItems { entity },
    };
    match commands.send(&sim, &command).await {
        Ok(AdminReply::Items { items }) => Ok(items),
        other => Err(answer(other).into_response()),
    }
}

async fn player_items(
    State(state): State<AppState>,
    Extension(actor): Extension<Actor>,
    Query(holder): Query<Holder>,
) -> Response {
    if let Some(refused) = refused(&actor) {
        return refused;
    }
    let found = match holder.locate(&state).await {
        Ok(ItemsAt::Game(entity)) => items_in_game(&state, &actor, entity)
            .await
            .map(|items| (true, Some(items))),
        Ok(ItemsAt::Saved(staff, character)) => staff
            .saved_items(character)
            .await
            .map(|saved| {
                let items = saved.map(|saved| saved.into_iter().map(carried).collect());
                (false, items)
            })
            .map_err(|error| database_failed(&error)),
        Err(response) => Err(response),
    };
    match found {
        Ok((online, stacks)) => {
            let items = match stacks {
                Some(stacks) => Some(held(&state, stacks).await),
                None => None,
            };
            Json(HeldItems { online, items }).into_response()
        }
        Err(response) => response,
    }
}

/// 403 when `actor` is below the game master rank (a read is not audited).
fn refused(actor: &Actor) -> Option<Response> {
    (actor.rank < GM_RANK).then(|| {
        (
            StatusCode::FORBIDDEN,
            format!("this needs the {} rank", GM_RANK.name()),
        )
            .into_response()
    })
}

async fn items(
    State(state): State<AppState>,
    Extension(actor): Extension<Actor>,
    Query(query): Query<ItemQuery>,
) -> Response {
    if let Some(refused) = refused(&actor) {
        return refused;
    }
    let page = query.page(state.world.get().items());
    Json(
        page.with_icons_on_disk(state.item_icons.as_deref().map(PathBuf::as_path))
            .await,
    )
    .into_response()
}

async fn item_groups(
    State(state): State<AppState>,
    Extension(actor): Extension<Actor>,
) -> Response {
    if let Some(refused) = refused(&actor) {
        return refused;
    }
    Json(ItemGroups::of(state.world.get().items())).into_response()
}

async fn item_icon(
    State(state): State<AppState>,
    Extension(actor): Extension<Actor>,
    UrlPath(icon): UrlPath<String>,
) -> Response {
    if let Some(refused) = refused(&actor) {
        return refused;
    }
    let Some(dir) = state.item_icons.as_deref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !is_icon_stem(&icon) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match tokio::fs::read(icon_file(dir, &icon)).await {
        Ok(bytes) => png_response(bytes),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::body::{Body, to_bytes};
    use axum::http::{Request, header};
    use nw_bus::{STACK_CHANGED, StackTake};
    use nw_db::{SavedCharacter, SavedItemRolls};
    use nw_login::test_support::test_contact_keys;
    use tower::ServiceExt;

    use super::*;
    use crate::gm::api::TAKE_ITEM_ROUTE;
    use crate::gm::api::tests::{Fixture, LISTEN, answer_next, fixture, post, results, sent};
    use crate::guard::{ADMIN_HEADER, ADMIN_HEADER_VALUE};
    use crate::server::router;
    use crate::staff::StaffStore;
    use crate::staff::memory::{MemoryStaff, lock as lock_staff};

    const SWORD: &str = "1hSwordT2";
    const POTION: &str = "HealthPotionT1";
    const CHAIR: &str = "House_HousingItem_Chair_A";
    const SWORD_ICON: &str = "1hswordt2";
    const MAX_BODY: usize = 1 << 20;
    const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n";

    fn item(id: &str, name: &str, category: &str) -> CatalogItem {
        CatalogItem {
            id: id.to_owned(),
            name: name.to_owned(),
            named: true,
            category: category.to_owned(),
            family: None,
            group: None,
            item_type: None,
            tier: None,
            gear_score: None,
            max_gear_score: None,
            rarity: 0,
            max_stack: None,
            icon: None,
            perks: Vec::new(),
            stats: Vec::new(),
            housing: false,
        }
    }

    /// A tier 2 sword of gear score 200 with one perk, a potion and a chair.
    fn catalog() -> ItemCatalog {
        ItemCatalog::of_items(vec![
            CatalogItem {
                family: Some("OneHandedWeapons".to_owned()),
                tier: Some(2),
                gear_score: Some(200),
                rarity: 1,
                icon: Some(SWORD_ICON.to_owned()),
                ..item(SWORD, "Iron Sword", "Weapons")
            },
            CatalogItem {
                tier: Some(1),
                max_stack: Some(100),
                ..item(POTION, "Minor Health Potion", "Consumables")
            },
            CatalogItem {
                housing: true,
                ..item(CHAIR, "Settler Chair", "Furniture")
            },
        ])
    }

    fn ids(page: &ItemPage) -> Vec<String> {
        page.items.iter().map(|item| item.id.clone()).collect()
    }

    fn query(value: serde_json::Value) -> ItemQuery {
        serde_json::from_value(value).expect("query")
    }

    #[test]
    fn a_query_finds_items_by_name_or_id_and_by_each_filter() {
        let catalog = catalog();
        let found = |value| ids(&query(value).page(&catalog));
        assert_eq!(found(serde_json::json!({})), [SWORD, POTION, CHAIR]);
        assert_eq!(found(serde_json::json!({ "text": " IRON " })), [SWORD]);
        assert_eq!(found(serde_json::json!({ "text": "potiont1" })), [POTION]);
        assert_eq!(
            found(serde_json::json!({ "category": "Furniture" })),
            [CHAIR]
        );
        assert_eq!(found(serde_json::json!({ "category": "" })).len(), 3);
        assert_eq!(
            found(serde_json::json!({ "family": "OneHandedWeapons" })),
            [SWORD]
        );
        assert_eq!(found(serde_json::json!({ "tier": 1 })), [POTION]);
        assert_eq!(found(serde_json::json!({ "rarity": 0 })), [POTION, CHAIR]);
        assert_eq!(found(serde_json::json!({ "min_gear_score": 150 })), [SWORD]);
        assert!(
            found(serde_json::json!({ "max_gear_score": 150 })).is_empty(),
            "no gear score: no match"
        );
    }

    #[test]
    fn pages_split_the_matches_and_a_page_past_the_end_gives_the_last() {
        let catalog = catalog();
        let page = query(serde_json::json!({ "per_page": 2, "page": 1 })).page(&catalog);
        assert_eq!((page.total, page.pages, page.page), (3, 2, 1));
        assert_eq!(ids(&page), [CHAIR]);
        let past = query(serde_json::json!({ "per_page": 2, "page": 9 })).page(&catalog);
        assert_eq!(past.page, 1);
        let none = query(serde_json::json!({ "text": "nothing" })).page(&catalog);
        assert_eq!((none.total, none.pages, none.page), (0, 1, 0));
        let huge = query(serde_json::json!({ "per_page": 100_000 })).page(&catalog);
        assert_eq!(huge.per_page, MAX_PER_PAGE);
        let zero = query(serde_json::json!({ "per_page": 0 })).page(&catalog);
        assert_eq!(zero.per_page, 1);
    }

    #[test]
    fn the_groups_count_every_category_family_tier_and_rarity() {
        let groups = ItemGroups::of(&catalog());
        assert_eq!(groups.total, 3);
        let names: Vec<&str> = groups
            .categories
            .iter()
            .map(|group| group.name.as_str())
            .collect();
        assert_eq!(names, ["Consumables", "Furniture", "Weapons"]);
        assert_eq!(
            groups.categories[2].families,
            [("OneHandedWeapons".to_owned(), 1)]
        );
        assert_eq!(groups.tiers, [1, 2]);
        assert_eq!(groups.rarities, [0, 1]);
        assert_eq!(
            (groups.min_gear_score, groups.max_gear_score),
            (Some(200), Some(200))
        );
    }

    fn get(uri: &str) -> Request<Body> {
        Request::builder()
            .uri(uri)
            .header(header::HOST, LISTEN)
            .header(ADMIN_HEADER, ADMIN_HEADER_VALUE)
            .body(Body::empty())
            .expect("request")
    }

    async fn send(state: AppState, uri: &str) -> (StatusCode, Vec<u8>) {
        let response = router(state).oneshot(get(uri)).await.expect("response");
        let status = response.status();
        let body = to_bytes(response.into_body(), MAX_BODY)
            .await
            .expect("body");
        (status, body.to_vec())
    }

    fn state_with_items(icons: Option<&std::path::Path>) -> AppState {
        let state = fixture().state;
        state
            .world
            .set(crate::world::tests::test_layer(1).with_items(catalog()));
        match icons {
            Some(dir) => state.with_item_icons(dir.to_path_buf()),
            None => state,
        }
    }

    #[tokio::test]
    async fn the_items_route_answers_a_page_of_the_query() {
        let (status, body) = send(
            state_with_items(None),
            &format!("{ITEMS_ROUTE}?text=chair&category=Furniture&per_page=10"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let page: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(page["total"], 1);
        assert_eq!(page["items"][0]["id"], CHAIR);
        assert_eq!(page["items"][0]["housing"], true);
    }

    /// The items route names an icon only when its file is in the icon folder.
    #[tokio::test]
    async fn the_items_route_names_only_the_icons_on_disk() {
        let sword_icon = |state| async move {
            let (status, body) = send(state, &format!("{ITEMS_ROUTE}?text=sword")).await;
            assert_eq!(status, StatusCode::OK);
            let page: serde_json::Value = serde_json::from_slice(&body).expect("json");
            page["items"][0]["icon"].clone()
        };
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(
            sword_icon(state_with_items(Some(dir.path()))).await,
            serde_json::Value::Null,
            "the file is missing"
        );
        assert_eq!(
            sword_icon(state_with_items(None)).await,
            serde_json::Value::Null,
            "no icon folder"
        );
        std::fs::write(dir.path().join(format!("{SWORD_ICON}.png")), PNG_BYTES).expect("icon");
        assert_eq!(
            sword_icon(state_with_items(Some(dir.path()))).await,
            SWORD_ICON
        );
    }

    #[tokio::test]
    async fn the_groups_route_answers_the_groups() {
        let (status, body) = send(state_with_items(None), ITEM_GROUPS_ROUTE).await;
        assert_eq!(status, StatusCode::OK);
        let groups: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(groups["total"], 3);
        assert_eq!(groups["categories"][0]["name"], "Consumables");
    }

    #[tokio::test]
    async fn an_icon_is_served_from_the_icon_folder_by_a_plain_name_only() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join(format!("{SWORD_ICON}.png")), PNG_BYTES).expect("icon");
        let state = state_with_items(Some(dir.path()));
        let (status, body) = send(state.clone(), "/api/gm/item-icons/1hSwordT2").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, PNG_BYTES);
        for missing in ["/api/gm/item-icons/other", "/api/gm/item-icons/..%2Fx"] {
            assert_eq!(send(state.clone(), missing).await.0, StatusCode::NOT_FOUND);
        }
        let without = state_with_items(None);
        assert_eq!(
            send(without, "/api/gm/item-icons/1hSwordT2").await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn items_with_a_name_in_the_game_come_first() {
        const UNNAMED: &str = "Npc_Weapon_Club";
        let catalog = ItemCatalog::of_items(vec![
            CatalogItem {
                named: false,
                ..item(UNNAMED, UNNAMED, "Weapons")
            },
            item(SWORD, "Iron Sword", "Weapons"),
            item(POTION, "Minor Health Potion", "Consumables"),
        ]);
        let page = ItemQuery::default().page(&catalog);
        assert_eq!(ids(&page), [SWORD, POTION, UNNAMED]);
    }

    const CHARACTER: Uuid = Uuid::from_u128(0x300);
    const ENTITY: u64 = 41;
    /// The name the fixture's sim shows for [`ENTITY`].
    const IN_GAME_NAME: &str = "Bot41";
    const OFFLINE_NAME: &str = "Ada";
    const UNKNOWN_ITEM: &str = "NoSuchItemT1";
    const SWORD_SLOT: u32 = 24;
    const POTIONS: u32 = 5;
    const TAKEN: u32 = 2;
    const OWN_GEAR_SCORE: u32 = 590;

    fn saved(item_id: &str, quantity: u32, place: SavedPlace) -> SavedItem {
        SavedItem {
            item_id: item_id.to_owned(),
            quantity,
            place,
            instance: None,
            locked: false,
            rolls: SavedItemRolls::default(),
        }
    }

    /// The fixture site with the test catalog, the sword's icon file and the staff store of one
    /// character named `name` with a worn sword, potions and an item the game does not have.
    fn with_character(name: &str, icons: &Path) -> (Fixture, Arc<Mutex<MemoryStaff>>) {
        std::fs::write(icons.join(format!("{SWORD_ICON}.png")), PNG_BYTES).expect("icon");
        let mut sword = saved(SWORD, 1, SavedPlace::Worn(SWORD_SLOT));
        sword.rolls.gear_score = Some(OWN_GEAR_SCORE);
        let mut memory = MemoryStaff::default();
        memory.places.push(SavedCharacter {
            character_id: CHARACTER,
            account_id: Uuid::nil(),
            name: name.to_owned(),
            position: None,
        });
        memory.stacks.insert(
            CHARACTER,
            vec![
                sword,
                saved(POTION, POTIONS, SavedPlace::Bag(0)),
                saved(UNKNOWN_ITEM, 1, SavedPlace::Bag(1)),
            ],
        );
        let staff = Arc::new(Mutex::new(memory));
        let mut fixture = fixture();
        fixture.state = fixture
            .state
            .with_item_icons(icons.to_path_buf())
            .with_staff(Staff::new(
                Uuid::nil(),
                StaffStore::Memory(staff.clone()),
                test_contact_keys(),
            ));
        fixture
            .state
            .world
            .set(crate::world::tests::test_layer(1).with_items(catalog()));
        (fixture, staff)
    }

    fn take_body(who: serde_json::Value, quantity: u32) -> serde_json::Value {
        let mut body = who;
        body["item"] = POTION.into();
        body["stack"] = serde_json::to_value(StackTake {
            place: ItemPlace::Bag(0),
            quantity,
        })
        .expect("json");
        body
    }

    async fn posted(state: AppState, body: &serde_json::Value) -> (StatusCode, String) {
        let response = router(state)
            .oneshot(post(TAKE_ITEM_ROUTE, body))
            .await
            .expect("response");
        let status = response.status();
        let text = to_bytes(response.into_body(), MAX_BODY)
            .await
            .expect("body");
        (status, String::from_utf8(text.to_vec()).expect("text"))
    }

    async fn held_by(state: AppState, who: &str) -> serde_json::Value {
        let (status, body) = send(state, &format!("{PLAYER_ITEMS_ROUTE}?{who}")).await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_slice(&body).expect("json")
    }

    #[tokio::test]
    async fn the_items_of_a_character_out_of_the_game_are_its_saved_ones() {
        let dir = tempfile::tempdir().expect("dir");
        let (fixture, _staff) = with_character(OFFLINE_NAME, dir.path());
        let held = held_by(fixture.state.clone(), &format!("character={CHARACTER}")).await;
        assert_eq!(held["online"], false);
        let sword = &held["items"][0];
        assert_eq!(sword["name"], "Iron Sword");
        assert_eq!(sword["icon"], SWORD_ICON);
        assert_eq!(sword["tier"], 2);
        assert_eq!(sword["gear_score"], OWN_GEAR_SCORE);
        assert_eq!(sword["place"]["Worn"], SWORD_SLOT);
        assert_eq!(held["items"][1]["quantity"], POTIONS);
        assert_eq!(held["items"][1]["icon"], serde_json::Value::Null);
        assert_eq!(held["items"][2]["name"], UNKNOWN_ITEM, "its id is its name");
        assert!(sent(&fixture).is_empty());
    }

    #[tokio::test]
    async fn a_stack_is_removed_from_a_character_out_of_the_game() {
        let dir = tempfile::tempdir().expect("dir");
        let (fixture, staff) = with_character(OFFLINE_NAME, dir.path());
        let who = serde_json::json!({ "character": CHARACTER });
        let state = fixture.state.clone();
        assert_eq!(
            posted(state.clone(), &take_body(who.clone(), TAKEN)).await,
            (StatusCode::OK, "done".to_owned())
        );
        assert_eq!(
            lock_staff(&staff).stacks[&CHARACTER][1].quantity,
            POTIONS - TAKEN
        );
        assert_eq!(
            posted(state.clone(), &take_body(who.clone(), POTIONS)).await,
            (StatusCode::CONFLICT, STACK_CHANGED.to_owned())
        );
        let mut every_stack = who;
        every_stack["item"] = POTION.into();
        assert_eq!(
            posted(state, &every_stack).await.0,
            StatusCode::CONFLICT,
            "only one stack at a time leaves a saved character"
        );
        assert!(sent(&fixture).is_empty());
        assert_eq!(results(&fixture)[..2], ["done", STACK_CHANGED]);
    }

    #[tokio::test]
    async fn a_character_in_the_game_is_asked_for_on_its_sim() {
        let dir = tempfile::tempdir().expect("dir");
        let (fixture, staff) = with_character(IN_GAME_NAME, dir.path());
        answer_next(
            &fixture,
            Some(AdminReply::Items {
                items: vec![carried(saved(SWORD, 1, SavedPlace::Worn(SWORD_SLOT)))],
            }),
        );
        answer_next(&fixture, Some(AdminReply::Done));
        let held = held_by(fixture.state.clone(), &format!("character={CHARACTER}")).await;
        assert_eq!(held["online"], true);
        assert_eq!(held["items"][0]["gear_score"], 200, "the item's own");
        let who = serde_json::json!({ "character": CHARACTER });
        let (status, _) = posted(fixture.state.clone(), &take_body(who, TAKEN)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            sent(&fixture),
            [
                AdminAction::ListItems { entity: ENTITY },
                AdminAction::TakeItem {
                    entity: ENTITY,
                    item: POTION.to_owned(),
                    stack: Some(StackTake {
                        place: ItemPlace::Bag(0),
                        quantity: TAKEN,
                    }),
                },
            ]
        );
        assert_eq!(
            lock_staff(&staff).stacks[&CHARACTER][1].quantity,
            POTIONS,
            "the sim holds the items"
        );
    }

    #[tokio::test]
    async fn a_character_needs_the_staff_configuration() {
        let (status, _) = send(
            state_with_items(None),
            &format!("{PLAYER_ITEMS_ROUTE}?character={CHARACTER}"),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[test]
    fn a_rank_below_game_master_is_refused() {
        let moderator = Actor {
            account: None,
            username: "mod".to_owned(),
            rank: crate::staff::MODERATOR,
        };
        let answer = refused(&moderator).expect("refused");
        assert_eq!(answer.status(), StatusCode::FORBIDDEN);
        let game_master = Actor {
            rank: GM_RANK,
            ..moderator
        };
        assert!(refused(&game_master).is_none());
    }
}
