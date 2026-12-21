-- SPDX-License-Identifier: AGPL-3.0-or-later
-- The Steam id of an account: the id of the first client Steam ticket that nw-login checked
-- (signed by Valve, New World, not run out). A later ticket with another id is refused, so the
-- first id stays (owner order 2026-12-20). The world sends it to other players as retail does
-- (PlayerComponent platformAccountId, chat, player data, invites). A u64 is stored in BIGINT as
-- the same 64 bits. NULL: no checked ticket yet.

ALTER TABLE account ADD COLUMN steam_id BIGINT;
