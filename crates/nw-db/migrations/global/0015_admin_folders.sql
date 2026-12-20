-- SPDX-License-Identifier: AGPL-3.0-or-later
-- The folders a staff user picked on the admin site's Settings page: the capture recordings and
-- the retail-bot results. A folder with no row uses the admin config's value. Only a folder
-- path is stored here, never a secret; every change is also in the admin audit log.

CREATE TABLE admin_folder (
    kind TEXT PRIMARY KEY CHECK (kind IN ('captures', 'judge_runs')),
    path TEXT NOT NULL CHECK (path <> ''),
    changed_by TEXT NOT NULL,
    changed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
