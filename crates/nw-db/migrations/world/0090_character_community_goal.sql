-- SPDX-License-Identifier: AGPL-3.0-or-later
-- The town board state of a character per territory: the client's MissionOptionData of
-- PersistentObjectiveInteractorData m_communityGoalData (FUN_14495cd40, FUN_14495d200). The
-- seed of the refresh period the list is of (m_missionSeed, a u32) and the CRC-32 of the
-- lowercase MissionID of each town project mission the character took in that period
-- (m_unavailableMissions, in the order taken; retail refuses a take of one of them,
-- FUN_1449550d0). position keeps the order of the territories. They belong to the progression
-- of migration 0006 and are saved with it. Only sim writes this table.

CREATE TABLE character_community_goal (
    character_id UUID NOT NULL REFERENCES player_character (character_id) ON DELETE CASCADE,
    territory INTEGER NOT NULL CHECK (territory >= 0 AND territory <= 65535),
    position SMALLINT NOT NULL CHECK (position >= 0),
    mission_seed BIGINT NOT NULL CHECK (mission_seed >= 0 AND mission_seed <= 4294967295),
    unavailable_missions BIGINT[] NOT NULL
        CHECK (0 <= ALL (unavailable_missions) AND 4294967295 >= ALL (unavailable_missions)),
    PRIMARY KEY (character_id, territory),
    UNIQUE (character_id, position)
);
