-- SPDX-License-Identifier: AGPL-3.0-or-later
-- The layers of the world: whole copies of the open world with their own players and mobs. The
-- characters, companies and territories are one for all layers; only the state of a place gets
-- the layer of the place here. Layers count from 1. 0 is a sim that all layers share (an
-- instance or the tutorial). Every row from before was made by the only layer of its time, 1.

-- A layer's own depleted gather nodes: a node that is empty on one layer still grows on the
-- others.
ALTER TABLE world_gather_node
    ADD COLUMN layer INTEGER NOT NULL DEFAULT 1 CHECK (layer BETWEEN 0 AND 256);
ALTER TABLE world_gather_node DROP CONSTRAINT world_gather_node_pkey;
ALTER TABLE world_gather_node ADD PRIMARY KEY (level, layer, gde_ref);

-- A layer's own live map points: a breach on one layer is not on the map of the others.
ALTER TABLE world_map_point
    ADD COLUMN layer INTEGER NOT NULL DEFAULT 1 CHECK (layer BETWEEN 1 AND 256);
ALTER TABLE world_map_point DROP CONSTRAINT world_map_point_pkey;
ALTER TABLE world_map_point ADD PRIMARY KEY (layer, point_key);

-- The layer a character was on last, and when it last moved to another layer by hand (Unix ms;
-- 0: never). NULL for a character that was on none since this migration.
ALTER TABLE player_character
    ADD COLUMN layer INTEGER CHECK (layer BETWEEN 1 AND 256),
    ADD COLUMN layer_moved_ms BIGINT NOT NULL DEFAULT 0 CHECK (layer_moved_ms >= 0);

-- The captures that run now, for each layer: players take a fort on their own layer. The owner
-- of a fort or tower stays one for all layers.
CREATE TABLE faction_control_capture (
    layer INTEGER NOT NULL CHECK (layer BETWEEN 1 AND 256),
    point_index SMALLINT NOT NULL CHECK (point_index BETWEEN 0 AND 57),
    -- The faction whose capture runs.
    faction SMALLINT NOT NULL CHECK (faction BETWEEN 1 AND 3),
    PRIMARY KEY (layer, point_index)
);
INSERT INTO faction_control_capture (layer, point_index, faction)
    SELECT 1, point_index, capturing_faction FROM faction_control_point
    WHERE capturing_faction > 0;
ALTER TABLE faction_control_point DROP COLUMN capturing_faction;
