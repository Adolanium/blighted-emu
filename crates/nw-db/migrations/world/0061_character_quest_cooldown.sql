-- SPDX-License-Identifier: AGPL-3.0-or-later
-- The end of the cooldown of a finished repeatable objective whose ScheduleId is a reset point
-- (Daily, Weekly, Hourly, Minutely; client setting enable-repeatable-quest-cooldowns 1): unix
-- ms of the first reset after its completion. Until then the player may not take it again; at
-- it the objective's AchievementId clears (retail: set at the completion, clear in the first
-- state after the reset). NULL for any other row.

ALTER TABLE character_quest ADD COLUMN cooldown_ends_ms BIGINT
    CHECK (cooldown_ends_ms IS NULL OR (state = 'done' AND cooldown_ends_ms >= 0));
