// SPDX-License-Identifier: AGPL-3.0-or-later
//! The own camp: the player puts it down, puts the resources in, and it burns. Retail
//! `12a_msq_12_camptutorial`: the placement at 1790520028299 ms, the resources (kind 16, held)
//! from 1790520029897 ms, the quest event `BindCamp` at 1790520035049 ms.

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::{GuideCamp, QuestGuide};
use nw_messages::client_input::APPLY_ALL_RESOURCES_KIND;
use nw_messages::travel::PLACE_STRUCTURE_TYPE_INDEX;

use crate::brain::distance;
use crate::errand::{Errands, ObjectUse, Scene};
use crate::quest::{FIRST_DEPTH, GO_REACH_M, QuestNext};
use crate::sends::{Choices, Fill};
use crate::tour::{STRUCTURE_NORTH_M, STRUCTURE_ROTATION, own_id, own_place};
use crate::world::World;

/// The recipe that puts a camp down.
pub const CAMP_RECIPE: &str = "camp";
/// The skill whose rank opens the camps.
const CAMPING: &str = "Camping";
/// The skin of a character that chose none.
const NO_SKIN: u32 = 0;
/// How long the bot waits for what a part of the work gives, ms: a placed camp comes into view and
/// a camp with its resources ends the task (retail uses the camp 1.6 s after its placement; the
/// rest is a margin).
const CAMP_ANSWER_MS: u64 = 10_000;
/// The use that puts every resource of the bag into a structure.
pub const GIVE_RESOURCES: ObjectUse<'static> = ObjectUse {
    recipe: "give_resources",
    kind: APPLY_ALL_RESOURCES_KIND,
    name: "",
    gatherable: None,
    hold_ms: BUILD_HOLD_MS,
};
/// How long its key is held, ms: the server takes a part of the resources 1.35 s after the press
/// and then one each 0.75 s, and the longest retail build took this long (`opr_match_4`
/// 642.053 s, 60 hides).
const BUILD_HOLD_MS: u64 = 5_300;

/// The best camp the character of `world` can put down.
fn best<'g>(guide: &'g QuestGuide, world: &World) -> Result<&'g GuideCamp, String> {
    let (rank, _) = world.growth().skill(CAMPING);
    guide
        .camp(rank.into())
        .ok_or_else(|| format!("rank {rank} of {CAMPING} opens no camp"))
}

/// The camp skin in use, or with none the camp of the own rank (Observed: retail placements name
/// `CampT1` to `CampT5`).
///
/// # Errors
///
/// Returns why the bot has no camp to put down.
pub fn skin(guide: &QuestGuide, world: &World) -> Result<u32, String> {
    match world.holdings().camp_skin().filter(|skin| *skin != NO_SKIN) {
        Some(skin) => Ok(skin),
        None => best(guide, world).map(|camp| lowercase_crc32(&camp.id)),
    }
}

/// The placement of the own camp ([`skin`]) north of the bot.
///
/// # Errors
///
/// Returns why the bot has no camp to put down.
pub fn placement(guide: &QuestGuide, scene: &Scene<'_>) -> Result<(u64, Fill), String> {
    let [x, y, z] = own_place(scene)?;
    let what = skin(guide, scene.world)?;
    Ok((
        PLACE_STRUCTURE_TYPE_INDEX,
        Fill::Structure {
            place: [x, y + STRUCTURE_NORTH_M, z],
            rotation: STRUCTURE_ROTATION,
            what,
            slot: None,
            own_id: own_id(scene)?,
        },
    ))
}

/// The next step to a built camp at the place of the task in `scene`: the resources, the way, the
/// placement, then the resources go in. `acted_ms` is when the bot last did a part of it.
///
/// # Errors
///
/// Returns why the bot cannot build one.
pub fn build(
    guide: &QuestGuide,
    errands: &mut Errands,
    scene: &Scene<'_>,
    acted_ms: &mut Option<u64>,
) -> Result<QuestNext, String> {
    let Scene {
        world,
        here,
        now_ms,
        near,
    } = *scene;
    let foundation = world.unbuilt_camp(here);
    let usable = foundation
        .as_ref()
        .is_some_and(|foundation| errands.may_use(scene, foundation));
    if !usable && acted_ms.is_some_and(|acted| now_ms < acted + CAMP_ANSWER_MS) {
        return Ok(QuestNext::Stand);
    }
    let camp = best(guide, world)?;
    for cost in &camp.cost {
        for item in &cost.items {
            if let Some(next) = errands.obtain(scene, item, cost.quantity, &[], FIRST_DEPTH)? {
                return Ok(next);
            }
        }
    }
    let next = if let Some(foundation) = foundation {
        errands.use_object(scene, &foundation, GIVE_RESOURCES, Vec::new())?
    } else {
        let away = |place: &[f32; 2]| distance(here, *place);
        let site = near.iter().min_by(|a, b| away(a).total_cmp(&away(b)));
        if let Some(site) = site.filter(|site| away(site) > GO_REACH_M) {
            return Ok(QuestNext::Walk {
                to: (*site).into(),
                arrive_m: GO_REACH_M,
            });
        }
        QuestNext::Play {
            recipe: CAMP_RECIPE,
            choices: Choices {
                fills: vec![placement(guide, scene)?],
                ..Choices::default()
            },
            face: here,
            hold_ms: None,
        }
    };
    if matches!(next, QuestNext::Play { .. }) {
        *acted_ms = Some(now_ms);
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_formats::quest_guide::{GuideIngredient, GuideItem, GuideSource};

    use super::*;

    const WOOD: &str = "WoodT1";
    const WOOD_INDEX: u32 = 7;
    const SITE: [f32; 2] = [50.0, 0.0];

    fn guide() -> Arc<QuestGuide> {
        let camp = |rank: u32| GuideCamp {
            rank,
            id: format!("CampT{rank}"),
            cost: vec![GuideIngredient {
                items: vec![WOOD.to_owned()],
                quantity: 5,
            }],
        };
        Arc::new(QuestGuide {
            camps: vec![camp(1), camp(2)],
            items: vec![GuideItem {
                id: WOOD.to_owned(),
                index: Some(WOOD_INDEX),
                ..GuideItem::default()
            }],
            ..QuestGuide::default()
        })
    }

    fn step(
        errands: &mut Errands,
        world: &World,
        near: &[[f32; 2]],
        now_ms: u64,
    ) -> Result<QuestNext, String> {
        let scene = Scene {
            world,
            here: [0.0, 0.0],
            now_ms,
            near,
        };
        errands.work(&scene, &GuideSource::Camp, 1, FIRST_DEPTH)
    }

    #[test]
    fn a_camp_is_put_down_at_the_place_of_the_task_and_gets_its_resources() {
        let bag = [(WOOD_INDEX, 5)];
        let mut errands = Errands::new(guide(), 1);
        let ready = World::of_camper(CAMPING, 2, &bag, false);
        assert_eq!(
            step(&mut errands, &ready, &[SITE], 0),
            Ok(QuestNext::Walk {
                to: SITE.into(),
                arrive_m: GO_REACH_M
            })
        );
        let Ok(QuestNext::Play {
            recipe, choices, ..
        }) = step(&mut errands, &ready, &[], 1)
        else {
            panic!("the camp is put down");
        };
        assert_eq!(recipe, CAMP_RECIPE);
        assert!(matches!(
            choices.fill(PLACE_STRUCTURE_TYPE_INDEX),
            Some(Fill::Structure { what, .. }) if *what == lowercase_crc32("CampT2")
        ));
        assert_eq!(
            step(&mut errands, &ready, &[], 2),
            Ok(QuestNext::Stand),
            "it waits for the camp"
        );
        let camped = World::of_camper(CAMPING, 2, &bag, true);
        assert!(matches!(
            step(&mut errands, &camped, &[], 3),
            Ok(QuestNext::Play { recipe, .. }) if recipe == GIVE_RESOURCES.recipe
        ));
        let given = World::of_camper(CAMPING, 2, &[], true);
        assert_eq!(
            step(&mut errands, &given, &[], 4),
            Ok(QuestNext::Stand),
            "it waits for the end of the task"
        );
    }

    #[test]
    fn a_character_with_no_rank_or_no_wood_says_so() {
        let mut errands = Errands::new(guide(), 1);
        let new = World::of_camper(CAMPING, 0, &[(WOOD_INDEX, 5)], false);
        assert_eq!(
            step(&mut errands, &new, &[], 0),
            Err("rank 0 of Camping opens no camp".to_owned())
        );
        let poor = World::of_camper(CAMPING, 1, &[], false);
        assert!(step(&mut errands, &poor, &[], 0).is_err());
    }
}
