-- SPDX-License-Identifier: AGPL-3.0-or-later
-- The live world map points (corrupted breaches and the other open world encounters whose slice
-- names a map type): retail sends one list for the whole server (808 of 811 retail ledger pairs
-- less than 10 minutes apart share it). Each sim writes the points of its own cells, all of them
-- again each time; every sim reads every point written lately and sends the list to its clients.

CREATE TABLE world_map_point (
    -- The point's key (a u64 stored as its two's complement bits).
    point_key BIGINT PRIMARY KEY,
    -- The sim that runs the point.
    sim TEXT NOT NULL,
    x REAL NOT NULL,
    y REAL NOT NULL,
    kind INTEGER NOT NULL CHECK (kind BETWEEN 0 AND 65535),
    number BIGINT NOT NULL CHECK (number BETWEEN 0 AND 4294967295),
    engaged BOOLEAN NOT NULL,
    -- When its sim wrote it last; a point not written again is stale (its sim stopped).
    written TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX world_map_point_by_sim ON world_map_point (sim);
