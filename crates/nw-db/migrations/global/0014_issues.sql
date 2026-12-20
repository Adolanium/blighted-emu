-- SPDX-License-Identifier: AGPL-3.0-or-later
-- The issue list of the admin site (admin tabs review 2026-12-19, Issues and coverage).
--
-- One row per known problem: a title, a short text, where it stands, who took it, and links
-- (a commit, a Discord thread, a GitHub issue). An imported row names its source and its id
-- there, so a second import changes the same row and does not add one.

CREATE TABLE issue (
    id BIGSERIAL PRIMARY KEY,
    title TEXT NOT NULL CHECK (title <> ''),
    body TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL CHECK (status IN ('new', 'confirmed', 'fixing', 'fixed', 'wont_fix')),
    taken_by TEXT NULL,
    links TEXT[] NOT NULL DEFAULT '{}',
    source TEXT NULL,
    source_id TEXT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (source, source_id),
    CHECK ((source IS NULL) = (source_id IS NULL))
);
