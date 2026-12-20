-- SPDX-License-Identifier: AGPL-3.0-or-later
-- The plot of the character's own house it was inside at its last save: the 16-byte raw id of
-- the house plot entity (character_home.plot). Observed (retail capture
-- login_into_an_expired_upkeep_house): a character that logs out inside its house logs in inside
-- it (3951 and 3696 at 0.4 to 0.7 s). NULL outside a house, and in another player's house. It is
-- part of the travel state of migration 0010 and is saved with it. Only sim writes this column.

ALTER TABLE player_character
    ADD COLUMN inside_home BYTEA CHECK (octet_length(inside_home) = 16);
