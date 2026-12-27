-- SPDX-License-Identifier: AGPL-3.0-or-later
-- pushed quests the game may not give again, kept after a drop
-- (PushObjectiveOnReqMet with PushObjectiveOnReqRetrigger off)

ALTER TABLE player_character ADD COLUMN pushed_objectives TEXT[] NOT NULL DEFAULT '{}';
