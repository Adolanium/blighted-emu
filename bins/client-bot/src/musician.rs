// SPDX-License-Identifier: AGPL-3.0-or-later
//! The songs of a bot, as a player plays them: an instrument is put on, the music screen opens a
//! performance, a song and a sheet are chosen, the song starts, each note of the sheet is played
//! at its time, and the screen with the result is closed. The performance's own state
//! ([`PerformanceStage`], replicated on its entity) says which of the steps is due.

use nw_formats::objectstream::lowercase_crc32;
use nw_formats::quest_guide::{GuideSheet, GuideSong};
use nw_messages::music::{
    PerformanceStage, SET_REWARD_TYPE_INDEX, SET_SHEET_TYPE_INDEX, SET_SONG_TYPE_INDEX,
    START_PERFORMANCE_TYPE_INDEX, VALIDATE_INPUT_TYPE_INDEX,
};

use crate::errand::{Errands, Scene};
use crate::matches::play;
use crate::quest::{FIRST_DEPTH, ItemAct, QuestNext};
use crate::sends::Fill;

const CREATE_RECIPE: &str = "song_create";
const PICK_RECIPE: &str = "song_pick";
const SHEET_RECIPE: &str = "song_sheet";
const REWARD_RECIPE: &str = "song_reward";
/// The reward the bot picks (`RewardId`): the first buff of the reward table.
const REWARD: &str = "MusicBuff_01";
const START_RECIPE: &str = "song_start";
const END_RECIPE: &str = "song_end";
/// The recipes of the keys 1 to 7.
const NOTE_RECIPES: [&str; 7] = [
    "song_note_1",
    "song_note_2",
    "song_note_3",
    "song_note_4",
    "song_note_5",
    "song_note_6",
    "song_note_7",
];
/// The time from the start of a note's recipe to its key press, ms (its three frames before).
const PRESS_AFTER_MS: u64 = 100;
/// The time between two steps before the song plays, ms: the answer of the first must come.
const STEP_MS: u64 = 2_000;
/// The latest a note is still played, s: a later one is missed, as a player misses it.
const LATE_S: f32 = 0.25;

/// The music of one bot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Musician {
    /// Since when the song plays, ms.
    playing_ms: Option<u64>,
    /// The next note of the sheet.
    note: usize,
    /// Whether the sheet of this performance was chosen.
    sheet_chosen: bool,
    /// Whether its reward was chosen.
    reward_chosen: bool,
    /// When the last step before or after the song was played, ms.
    stepped_ms: Option<u64>,
}

impl Musician {
    /// The next move of a bot that plays `song` where it stands.
    ///
    /// # Errors
    ///
    /// Returns why the song cannot be played: no part of it has an instrument the bot can get.
    pub fn next(
        &mut self,
        errands: &mut Errands,
        scene: &Scene<'_>,
        song: &GuideSong,
    ) -> Result<QuestNext, String> {
        let sheet = sheet_for(scene, song)
            .ok_or_else(|| format!("no part of song {} has an instrument to get", song.id))?;
        let performance = scene.world.own_performance();
        let stage = performance.and_then(|performance| performance.stage);
        if stage == Some(PerformanceStage::Playing) {
            return Ok(self.play(scene, sheet));
        }
        self.playing_ms = None;
        self.note = 0;
        if performance.is_none() {
            self.sheet_chosen = false;
            self.reward_chosen = false;
            if let Some(next) = instrument(errands, scene, sheet)? {
                return Ok(next);
            }
        }
        if self
            .stepped_ms
            .is_some_and(|stepped| scene.now_ms.saturating_sub(stepped) < STEP_MS)
        {
            return Ok(QuestNext::Stand);
        }
        let chosen = performance.and_then(|performance| performance.song);
        let song_id = lowercase_crc32(&song.id);
        let (recipe, fills) = match stage {
            None if performance.is_none() => (CREATE_RECIPE, Vec::new()),
            Some(PerformanceStage::PreShow) if chosen != Some(song_id) => (
                PICK_RECIPE,
                vec![(SET_SONG_TYPE_INDEX, Fill::Song(song_id))],
            ),
            Some(PerformanceStage::PreShow) if !self.sheet_chosen => {
                self.sheet_chosen = true;
                (
                    SHEET_RECIPE,
                    vec![(
                        SET_SHEET_TYPE_INDEX,
                        Fill::Sheet(lowercase_crc32(&sheet.id)),
                    )],
                )
            }
            Some(PerformanceStage::PreShow) if !self.reward_chosen => {
                self.reward_chosen = true;
                (
                    REWARD_RECIPE,
                    vec![(
                        SET_REWARD_TYPE_INDEX,
                        Fill::SongReward(lowercase_crc32(REWARD)),
                    )],
                )
            }
            Some(PerformanceStage::PreShow) => (
                START_RECIPE,
                vec![(
                    START_PERFORMANCE_TYPE_INDEX,
                    Fill::SongLength(song.duration_s),
                )],
            ),
            Some(PerformanceStage::Results | PerformanceStage::PostShow) => {
                (END_RECIPE, Vec::new())
            }
            _ => return Ok(QuestNext::Stand),
        };
        self.stepped_ms = Some(scene.now_ms);
        Ok(play(recipe, fills, scene.here))
    }

    /// The next note of `sheet` while the song plays.
    fn play(&mut self, scene: &Scene<'_>, sheet: &GuideSheet) -> QuestNext {
        let since = *self.playing_ms.get_or_insert(scene.now_ms);
        let at_s = seconds(scene.now_ms.saturating_sub(since) + PRESS_AFTER_MS);
        while let Some(note) = sheet.notes.get(self.note) {
            if at_s < note.time_s {
                break;
            }
            let index = self.note;
            self.note += 1;
            let recipe = NOTE_RECIPES.get(usize::from(note.key).wrapping_sub(1));
            if let Some(recipe) = recipe.filter(|_| at_s - note.time_s <= LATE_S) {
                return play(
                    recipe,
                    vec![(
                        VALIDATE_INPUT_TYPE_INDEX,
                        Fill::Note {
                            note: u32::try_from(index).unwrap_or(u32::MAX),
                            key: note.key,
                            time_s: at_s,
                        },
                    )],
                    scene.here,
                );
            }
        }
        QuestNext::Stand
    }
}

/// The part of `song` the bot plays: of an instrument it wears, else of one it has, else the
/// first.
fn sheet_for<'a>(scene: &Scene<'_>, song: &'a GuideSong) -> Option<&'a GuideSheet> {
    let of = |has: &dyn Fn(u32) -> bool| {
        song.sheets
            .iter()
            .find(|sheet| sheet.instrument.indexes.iter().any(|index| has(*index)))
    };
    of(&|index| scene.world.wears(index))
        .or_else(|| of(&|index| scene.world.owns(index)))
        .or_else(|| song.sheets.first())
}

/// The step that gets or puts on the instrument of `sheet`; `None` when the bot wears it.
fn instrument(
    errands: &mut Errands,
    scene: &Scene<'_>,
    sheet: &GuideSheet,
) -> Result<Option<QuestNext>, String> {
    let kinds = &sheet.instrument.indexes;
    if kinds.iter().any(|index| scene.world.wears(*index)) {
        return Ok(None);
    }
    if let Some(index) = kinds.iter().find(|index| scene.world.owns(**index)) {
        return Ok(Some(QuestNext::Item {
            act: ItemAct::Wear,
            index: *index,
        }));
    }
    errands.obtain(scene, &sheet.instrument.item, 1, &[], FIRST_DEPTH)
}

/// `ms` in seconds.
#[allow(clippy::cast_precision_loss, reason = "a song is minutes long")]
fn seconds(ms: u64) -> f32 {
    ms as f32 / 1_000.0
}

#[cfg(test)]
mod tests {
    use nw_formats::quest_guide::GuideNote;

    use super::*;
    use crate::world::World;

    #[test]
    fn each_note_is_played_at_its_time_and_a_late_one_is_missed() {
        let note = |key, time_s| GuideNote { key, time_s };
        let sheet = GuideSheet {
            notes: vec![note(3, 1.0), note(2, 1.1), note(7, 3.0)],
            ..GuideSheet::default()
        };
        let world = World::default();
        let mut musician = Musician::default();
        let mut played = Vec::new();
        for now_ms in [0, 900, 1_500, 2_900] {
            let scene = Scene {
                world: &world,
                here: [0.0, 0.0],
                now_ms,
                near: &[],
            };
            if let QuestNext::Play { recipe, .. } = musician.play(&scene, &sheet) {
                played.push((now_ms, recipe));
            }
        }
        assert_eq!(played, [(900, NOTE_RECIPES[2]), (2_900, NOTE_RECIPES[6])]);
    }
}
