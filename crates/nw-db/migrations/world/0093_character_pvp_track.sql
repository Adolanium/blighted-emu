-- SPDX-License-Identifier: AGPL-3.0-or-later
-- The PvP rank and reward track of a character: the rank of its PvP_XP progression, the rewards
-- drawn for the track (with the item each one rolled) and the slots it took. The points of the
-- rank are a mastery of the progression of migration 0006; this belongs to that progression and
-- is saved with it, as the sim carries it between sims. Only sim writes this table.

CREATE TABLE character_pvp_track (
    character_id UUID PRIMARY KEY REFERENCES player_character (character_id) ON DELETE CASCADE,
    track JSONB NOT NULL
);
