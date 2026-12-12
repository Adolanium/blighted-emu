-- SPDX-License-Identifier: AGPL-3.0-or-later
-- The loot tracker entries of a character (the loot tracker component's m_lootTrackerEntries):
-- the bags it may loot and the looted objects it may not open again before their reset. Retail
-- keeps them over a log out: the login state of arvaysa_empyrean_m1_first_time_4 listed a bag
-- rolled 33 s before it (reset 266.7 s after it), and that of learning_a_recipe a bag of dropped
-- items of 176.2 s before it. An entry whose looter was beyond its range is away: off the
-- replicated list, still locked. Positions and the range are the bit patterns of the f32
-- metres the sim keeps (f32::to_bits, in INTEGER as the same 32 bits). Times are unix ns. They
-- belong to the progression of migration 0006 and are saved with it. Only sim writes this
-- table.

CREATE TABLE character_loot_tracker (
    character_id UUID NOT NULL REFERENCES player_character (character_id) ON DELETE CASCADE,
    -- The order of the entry in the tracker.
    position INTEGER NOT NULL CHECK (position >= 0),
    -- The entity id of the bag or object.
    bag BYTEA NOT NULL CHECK (octet_length(bag) = 16),
    state BIGINT NOT NULL CHECK (state >= 0 AND state <= 4294967295),
    kind BIGINT NOT NULL CHECK (kind >= 0 AND kind <= 4294967295),
    reset_ns BIGINT NOT NULL CHECK (reset_ns >= 0),
    looted_ns BIGINT NOT NULL CHECK (looted_ns >= 0),
    privileged BOOLEAN NOT NULL,
    position_bits INTEGER[] NOT NULL
        CHECK (cardinality(position_bits) = 3 AND array_position(position_bits, NULL) IS NULL),
    interact_tag BIGINT NOT NULL CHECK (interact_tag >= 0 AND interact_tag <= 4294967295),
    rarity SMALLINT NOT NULL CHECK (rarity >= 0 AND rarity <= 255),
    away BOOLEAN NOT NULL,
    -- The range by which the entry follows its looter, and whether it ends at the daily reset;
    -- both NULL for an entry with no range.
    range_bits INTEGER,
    daily_reset BOOLEAN,
    PRIMARY KEY (character_id, position),
    CHECK ((range_bits IS NULL) = (daily_reset IS NULL))
);
