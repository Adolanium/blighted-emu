// SPDX-License-Identifier: AGPL-3.0-or-later
//! A bot at a siege turret of a war, as a player uses one (retail `CAP-0062` 1800.7 s a ballista
//! and 1862.7 s a repeater): it gets on, aims at the nearest foe, fires, and gets off when no
//! foe is left. The aim is a yaw from the turret's facing and a pitch; the server turns the
//! turret and fires the shot.

use std::f32::consts::{PI, TAU};

use nw_messages::RAW_ID_LEN;
use nw_messages::client_input::INPUT_FRAME_S;
use nw_messages::turrets::{
    TURRET_FIRE_PROJECTILE_TYPE_INDEX, TURRET_INPUT_TYPE_INDEX, TURRET_REPEATER_INPUT_TYPE_INDEX,
};

use crate::brain::distance;
use crate::camera::yaw_toward;
use crate::errand::{Errands, ObjectUse, Scene};
use crate::quest::{QuestNext, flat};
use crate::sends::{Choices, Fill};
use crate::world::{Turret, TurretFire, TurretSlice, TurretUser};

/// The interaction kind of a turret.
const TURRET_KIND: u8 = 52;
/// How near the bot gets on a turret, m.
const GET_ON_M: f32 = 2.0;
/// How far the bot walks to a turret, m.
const TURRET_WALK_M: f32 = 30.0;
/// The foes a turret fires at, m (Observed: retail hits fell 55 to 92 m from the turret).
const FOE_M: f32 = 90.0;
/// How long the bot waits for the server to name it as the user of the turret, ms.
const GET_ON_WAIT_MS: u64 = 3_000;
/// How long it stays with no foe, ms.
const NO_FOE_MS: u64 = 10_000;

/// The recipes of one kind of turret.
struct TurretRecipes {
    get_on: &'static str,
    aim: &'static str,
    fire: &'static str,
    leave: &'static str,
}

/// The recipes of the turrets that fire as `fire` says.
const fn recipes_of(fire: TurretFire) -> TurretRecipes {
    match fire {
        TurretFire::Projectile => TurretRecipes {
            get_on: "turret_use",
            aim: "turret_aim",
            fire: "turret_fire",
            leave: "turret_leave",
        },
        TurretFire::Repeater => TurretRecipes {
            get_on: "repeater_use",
            aim: "repeater_aim",
            fire: "repeater_fire",
            leave: "repeater_leave",
        },
    }
}

/// The turret a bot is at.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AtTurret {
    /// The raw id of the turret.
    id: [u8; RAW_ID_LEN],
    /// The interaction that holds it.
    choices: Choices,
    /// When the bot got on, and when it last saw a foe, ms.
    since_ms: u64,
    foe_ms: u64,
    /// When it may fire again, ms.
    ready_ms: u64,
}

/// The turret work of one bot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gunner {
    at: Option<AtTurret>,
    /// The number of the last shot.
    shot: u8,
    /// How many shots the bot fired.
    fired: u32,
    /// Whether the bot built its weapon of this war.
    pub(crate) built: bool,
}

impl Gunner {
    /// How many shots the bot fired.
    pub const fn fired(&self) -> u32 {
        self.fired
    }

    /// The next step at a turret of the bot's side (`own_raid`); `None` when the bot is at none
    /// and none is worth it.
    pub fn step(
        &mut self,
        errands: &mut Errands,
        scene: &Scene<'_>,
        slices: &[TurretSlice],
        own_raid: u64,
    ) -> Option<QuestNext> {
        let turrets = scene.world.turrets(slices);
        let Some(at) = self.at.as_mut() else {
            return self.get_on(errands, scene, &turrets, own_raid);
        };
        let Some(turret) = turrets.iter().find(|turret| turret.object.id == at.id) else {
            self.at = None;
            return None;
        };
        if turret.user != TurretUser::Own {
            if scene.now_ms.saturating_sub(at.since_ms) < GET_ON_WAIT_MS {
                let recipe = recipes_of(turret.fire).aim;
                return Some(hold(scene, turret, at, recipe, [0.0; 2], self.shot));
            }
            self.at = None;
            return None;
        }
        let foe = nearest_foe(scene, turret);
        if foe.is_some() {
            at.foe_ms = scene.now_ms;
        }
        let recipes = recipes_of(turret.fire);
        let aim = foe.and_then(|foe| aim_of(turret, foe)).unwrap_or_default();
        if scene.now_ms.saturating_sub(at.foe_ms) >= NO_FOE_MS {
            let next = hold(scene, turret, at, recipes.leave, aim, self.shot);
            self.at = None;
            return Some(next);
        }
        if foe.is_none() || turret.overheated || turret.blocked || scene.now_ms < at.ready_ms {
            return Some(hold(scene, turret, at, recipes.aim, aim, self.shot));
        }
        at.ready_ms = scene.now_ms + turret.shot_wait_ms;
        self.shot = self.shot % turret.shots + 1;
        self.fired += 1;
        Some(hold(scene, turret, at, recipes.fire, aim, self.shot))
    }

    /// The walk to the nearest free turret with a foe in its reach, and the press that gets on.
    fn get_on(
        &mut self,
        errands: &mut Errands,
        scene: &Scene<'_>,
        turrets: &[Turret],
        own_raid: u64,
    ) -> Option<QuestNext> {
        let away = |turret: &Turret| distance(scene.here, flat(turret.place));
        let turret = turrets
            .iter()
            .filter(|turret| turret.raid == Some(own_raid))
            .filter(|turret| turret.user == TurretUser::Nobody && !turret.blocked)
            .filter(|turret| away(turret) <= TURRET_WALK_M)
            .filter(|turret| nearest_foe(scene, turret).is_some())
            .min_by(|a, b| away(a).total_cmp(&away(b)))?;
        if away(turret) > GET_ON_M {
            return Some(QuestNext::Walk {
                to: flat(turret.place).into(),
                arrive_m: GET_ON_M,
            });
        }
        let how = ObjectUse {
            recipe: recipes_of(turret.fire).get_on,
            kind: TURRET_KIND,
            name: "",
            gatherable: None,
            hold_ms: 0,
        };
        let choices = how.choices(turret.object.id, errands.interaction_id(), Vec::new());
        let at = AtTurret {
            id: turret.object.id,
            choices,
            since_ms: scene.now_ms,
            foe_ms: scene.now_ms,
            ready_ms: scene.now_ms,
        };
        self.shot = 0;
        let next = hold(scene, turret, &at, how.recipe, [0.0; 2], self.shot);
        self.at = Some(at);
        Some(next)
    }
}

/// The foe nearest to `turret` in its reach.
fn nearest_foe(scene: &Scene<'_>, turret: &Turret) -> Option<[f32; 3]> {
    let away = |foe: &[f32; 3]| distance(flat(turret.place), flat(*foe));
    scene
        .world
        .enemies()
        .filter_map(|(_, seen)| seen.place)
        .map(|foe| [foe.x, foe.y, foe.z()])
        .filter(|foe| away(foe) <= FOE_M && reaches(turret, *foe))
        .min_by(|a, b| away(a).total_cmp(&away(b)))
}

/// Whether `turret` can turn and look to `foe`, and its shot comes that far.
fn reaches(turret: &Turret, foe: [f32; 3]) -> bool {
    let [down, up] = turret.pitch_range;
    aim_of(turret, foe)
        .is_some_and(|[yaw, pitch]| yaw.abs() <= turret.yaw_max && (down..=up).contains(&pitch))
}

/// The yaw from the facing of `turret`, and the pitch, that bring its shot to `foe`; a negative
/// pitch looks down (Observed: `joining_defending_war_2` 195.4 to 199.3 s). `None` when the shot
/// does not come that far.
fn aim_of(turret: &Turret, foe: [f32; 3]) -> Option<[f32; 2]> {
    let yaw = yaw_toward(flat(turret.place), flat(foe)) - turret.yaw;
    let away = distance(flat(turret.place), flat(foe));
    let rise = foe[2] - turret.place[2];
    let pitch = low_arc(turret.fire_speed_mps, turret.gravity_mps2, away, rise)?;
    Some([(yaw + PI).rem_euclid(TAU) - PI, pitch])
}

/// The pitch of the lower of the two arcs that bring a shot of `speed` m/s, which falls with
/// `gravity` m/s², to a place `away` m away and `rise` m higher: `None` when it does not come
/// that far. A shot with no speed or no fall goes straight.
fn low_arc(speed: f32, gravity: f32, away: f32, rise: f32) -> Option<f32> {
    let straight = rise.atan2(away);
    let fall = gravity * away;
    if speed <= 0.0 || fall <= 0.0 {
        return Some(straight);
    }
    let square = speed * speed;
    let rest = square * square - gravity * (fall * away + 2.0 * rise * square);
    (rest >= 0.0).then(|| (square - rest.sqrt()).atan2(fall))
}

/// The play of `recipe` on the turret the bot holds, with the aim `[yaw, pitch]`.
fn hold(
    scene: &Scene<'_>,
    turret: &Turret,
    at: &AtTurret,
    recipe: &'static str,
    [yaw, pitch]: [f32; 2],
    shot: u8,
) -> QuestNext {
    let mut choices = at.choices.clone();
    if let Some(clock) = scene.world.synced_clock() {
        let fill = Fill::Turret {
            turret: turret.object,
            yaw,
            pitch,
            clock,
            frame_s: INPUT_FRAME_S,
            shot,
        };
        choices.fills.extend(
            [
                TURRET_INPUT_TYPE_INDEX,
                TURRET_FIRE_PROJECTILE_TYPE_INDEX,
                TURRET_REPEATER_INPUT_TYPE_INDEX,
            ]
            .map(|type_index| (type_index, fill.clone())),
        );
    }
    QuestNext::Play {
        recipe,
        choices,
        face: flat(turret.place),
        hold_ms: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sends::ObjectRef;

    /// A turret at the origin that faces west; its shot goes straight.
    fn turret() -> Turret {
        Turret {
            object: ObjectRef {
                id: [1; RAW_ID_LEN],
                entity: 1,
                target: 2,
            },
            place: [0.0, 0.0, 0.0],
            yaw: PI / 2.0,
            fire: TurretFire::Repeater,
            user: TurretUser::Own,
            overheated: false,
            blocked: false,
            raid: None,
            shots: 1,
            yaw_max: PI / 3.0,
            pitch_range: [-1.0, 1.0],
            fire_speed_mps: 0.0,
            gravity_mps2: 0.0,
            shot_wait_ms: 0,
        }
    }

    #[test]
    fn the_aim_is_from_the_facing_of_the_turret() {
        let turret = turret();
        let aim = |foe| aim_of(&turret, foe).expect("a straight shot reaches it");
        let [west, _] = aim([-50.0, 0.0, 0.0]);
        let [north, _] = aim([0.0, 50.0, 0.0]);
        assert!(west.abs() < 0.001, "{west}");
        assert!((north + PI / 2.0).abs() < 0.001, "{north}");
        let [_, down] = aim([-50.0, 0.0, -20.0]);
        assert!(down < 0.0, "a negative pitch looks down");
        assert!(reaches(&turret, [-50.0, 0.0, 0.0]));
        assert!(!reaches(&turret, [0.0, 50.0, 0.0]), "past its turn");
    }

    /// The T3 cannon platform: 50 m/s, 13 m/s².
    #[test]
    fn the_shot_of_a_cannon_falls_on_the_foe() {
        const SPEED: f32 = 50.0;
        const GRAVITY: f32 = 13.0;
        const FAR_M: f32 = 70.0;
        const LOWER_M: f32 = -6.0;
        let cannon = Turret {
            fire: TurretFire::Projectile,
            fire_speed_mps: SPEED,
            gravity_mps2: GRAVITY,
            ..turret()
        };
        let [_, pitch] = aim_of(&cannon, [-FAR_M, 0.0, LOWER_M]).expect("in its reach");
        let seconds = FAR_M / (SPEED * pitch.cos());
        let height = SPEED * pitch.sin() * seconds - GRAVITY * seconds * seconds / 2.0;
        assert!((height - LOWER_M).abs() < 0.01, "{height}");
        assert!(pitch < PI / 4.0, "the low arc");
        assert_eq!(aim_of(&cannon, [-10.0 * FAR_M, 0.0, 0.0]), None);
    }
}
