// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the sim needs of the soul trials and the raid trials that their level scripts do not
//! tell: which cutscenes shield the player. The tasks, the boss fight flag and the run's end come
//! from the compiled script itself ([`super::level_scripts`]).
//!
//! **The cutscene shield** ([`super::cutscene_shield`]): a cutscene of most trials shields
//! the player, but not one of [`NO_CUTSCENE_SHIELD`] (Observed, scratch `cut-modes.txt` and
//! `cutinv-clean.txt`: no `invulnerability` 1 at any of 14 `QuestDracula`, 3 `QuestIsabella`,
//! 1 `QuestAdiana` and 5 `QuestVarlaam` cutscene starts, while every start of `QuestGawain`,
//! `QuestMedusa`, `QuestMedea`, `QuestWolf`, `QuestMorgaine`, `QuestHeartforge`,
//! `QuestEmpressZhou` and `RaidCutlassKeys00` has it). No client
//! data tells them apart: not the cutscene slices, the level script slices, the
//! `GameModeData` row, the map, the participant flags or the combat state. **Inferred**: the
//! trials with no recorded cutscene shield as most recorded ones (8 of 12), and a daily twin
//! as its quest twin.

/// The trials whose cutscenes do not shield the player (module text).
const NO_CUTSCENE_SHIELD: [&str; 4] = [
    "QuestAdiana",
    "QuestDracula",
    "QuestIsabella",
    "QuestVarlaam",
];

/// Whether the cutscenes of game mode `game_mode` shield the player (module text).
pub(super) fn shields_cutscenes(game_mode: &str) -> bool {
    !NO_CUTSCENE_SHIELD
        .iter()
        .any(|name| name.eq_ignore_ascii_case(game_mode))
}
