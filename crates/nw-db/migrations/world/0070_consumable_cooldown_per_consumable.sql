-- SPDX-License-Identifier: AGPL-3.0-or-later
-- A consumable cooldown is one row per consumable, not per group: a use puts the used
-- consumable on its whole CooldownDuration and each other held consumable of its CooldownId on
-- 80% of its own (retail 2932 ccdmap lists: 725 of 725 entries of another consumable without a
-- cooldown reduction ran 0.8 of their own CooldownDuration from the use). started_by is the
-- CRC-32 of the lowercase ConsumableID whose use started the entry; a row saved before this
-- migration was started by its own consumable.

ALTER TABLE character_consumable_cooldown
    ADD COLUMN started_by BIGINT CHECK (started_by >= 0 AND started_by <= 4294967295);
UPDATE character_consumable_cooldown SET started_by = consumable;
ALTER TABLE character_consumable_cooldown ALTER COLUMN started_by SET NOT NULL;
ALTER TABLE character_consumable_cooldown DROP CONSTRAINT character_consumable_cooldown_pkey;
ALTER TABLE character_consumable_cooldown ADD PRIMARY KEY (character_id, consumable);
