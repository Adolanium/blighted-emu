-- SPDX-License-Identifier: AGPL-3.0-or-later
-- The lifestyle projects of the territories and the buffs they give (wars and sieges findings
-- "Town projects").
--
-- Observed (client data `javelindata_territoryprogression`): a lifestyle project raises no
-- upgrade; it names a buff (`LifestyleBuffEffectId`, a `*LSB` status effect) and how long the
-- buff runs (`LifestyleBuffEffectDuration`, minutes). The planning board's progression data
-- lists the running buffs of the territory by the CRC-32 of the lowercase effect id with their
-- ends, several at once (`Hivetownboardmissions` 1781378033421: four, by end). Inferred: the
-- buff starts when the project gets its points, and the same buff again runs from then.

ALTER TABLE territory_project ALTER COLUMN upgrade_id DROP NOT NULL;
-- The buff of a lifestyle project: the CRC-32 of its lowercase effect id and how long it runs, ms.
ALTER TABLE territory_project ADD COLUMN buff_crc BIGINT
    CHECK (buff_crc >= 0 AND buff_crc <= 4294967295);
ALTER TABLE territory_project ADD COLUMN buff_ms BIGINT CHECK (buff_ms >= 0);
ALTER TABLE territory_project ADD CONSTRAINT territory_project_upgrade_or_buff
    CHECK ((upgrade_id IS NULL) = (buff_crc IS NOT NULL) AND (buff_crc IS NULL) = (buff_ms IS NULL));

CREATE TABLE territory_lifestyle_buff (
    -- The territory id (the client's TerritoryDefinition TerritoryID).
    territory_id SMALLINT NOT NULL CHECK (territory_id > 0),
    -- The CRC-32 of the lowercase LifestyleBuffEffectId.
    buff_crc BIGINT NOT NULL CHECK (buff_crc >= 0 AND buff_crc <= 4294967295),
    -- When it ends, Unix ms.
    ends_ms BIGINT NOT NULL CHECK (ends_ms >= 0),
    PRIMARY KEY (territory_id, buff_crc)
);
