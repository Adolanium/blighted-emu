// SPDX-License-Identifier: AGPL-3.0-or-later
//! The recipes of `bins/client-bot/recipes` (plan step 3): every plan action has one, each one
//! reads, and (with the `local-data` feature) each built one equals its retail stretch.

use std::collections::BTreeSet;
use std::path::Path;

use client_bot::brain::ACTIONS;
use client_bot::recipe::{RECIPES_DIR, RecipeStatus, read_recipes};

#[test]
fn every_plan_action_has_a_recipe_and_each_unknown_one_says_why() {
    let recipes = read_recipes(Path::new(RECIPES_DIR)).expect("the recipes read");
    let actions: BTreeSet<&str> = recipes
        .iter()
        .map(|recipe| recipe.action.as_str())
        .collect();
    for action in ACTIONS {
        assert!(actions.contains(action), "no recipe of {action}");
    }
    for recipe in &recipes {
        assert!(
            ACTIONS.contains(&recipe.action.as_str()),
            "{}: not a plan action",
            recipe.name
        );
        match recipe.status {
            RecipeStatus::Built => assert!(!recipe.steps.is_empty(), "{}: no step", recipe.name),
            RecipeStatus::Unknown => assert!(
                recipe.unknown.as_deref().is_some_and(|why| !why.is_empty()),
                "{}: an unknown recipe names what is Unknown",
                recipe.name
            ),
        }
    }
}

/// The gate of every built recipe, and of the fields of its messages, against the retail
/// captures of `NW_CAPTURES_DIR` (default: the main checkout's `local-data/captures`).
#[cfg(feature = "local-data")]
#[test]
fn every_built_recipe_equals_its_retail_stretch() {
    use client_bot::recipe::check_against_capture;

    const CAPTURES_DIR_ENV: &str = "NW_CAPTURES_DIR";
    const DEFAULT_CAPTURES_DIR: &str =
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../local-data/captures");
    let captures = std::env::var_os(CAPTURES_DIR_ENV)
        .map_or_else(|| DEFAULT_CAPTURES_DIR.into(), std::path::PathBuf::from);
    let recipes = read_recipes(Path::new(RECIPES_DIR)).expect("the recipes read");
    for recipe in recipes
        .iter()
        .filter(|recipe| recipe.status == RecipeStatus::Built)
    {
        let mismatches = check_against_capture(recipe, &captures).expect("the proof reads");
        assert!(mismatches.is_empty(), "{}: {mismatches:?}", recipe.name);
    }
    client_bot::sends::PreparedSends::prepare(&recipes, &captures)
        .expect("every message of the built recipes has known fields");
}
