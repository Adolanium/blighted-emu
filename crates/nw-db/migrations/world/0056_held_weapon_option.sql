-- SPDX-License-Identifier: AGPL-3.0-or-later
-- The main-hand weapon option a character had selected at its last save (paperdoll slot 24, 25
-- or 26), drawn or sheathed. Retail gives that option back, sheathed, to a log in about a minute
-- after the log out, and the first option after a longer break. It belongs to the log out state
-- of migration 0034 and is saved with the progression. Only sim writes it.

ALTER TABLE player_character
    ADD COLUMN held_weapon_option SMALLINT CHECK (held_weapon_option >= 0);
