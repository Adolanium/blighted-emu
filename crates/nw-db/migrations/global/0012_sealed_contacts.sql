-- SPDX-License-Identifier: AGPL-3.0-or-later
-- Sealed contact data, login bans and authenticator logins.
--
-- A sealed value is AES-256-GCM text that only a holder of the machine's contact key file
-- opens (edge-http and the admin site). Its key column is a keyed hash (HMAC-SHA256) of the
-- normal form of the value, so a ban or a staff search finds it without the plain text.
--
-- discord_login.email stays until `edge-http migrate` has sealed every plain email; migration
-- 0013 then drops it.

ALTER TABLE discord_login
    ADD COLUMN email_sealed BYTEA NULL,
    ADD COLUMN email_key BYTEA NULL;

CREATE INDEX discord_login_email_key_idx ON discord_login (email_key);

-- The address of the account's last launcher login or Play.
ALTER TABLE account
    ADD COLUMN last_address_sealed BYTEA NULL,
    ADD COLUMN last_address_key BYTEA NULL,
    ADD COLUMN last_address_at TIMESTAMPTZ NULL;

CREATE INDEX account_last_address_key_idx ON account (last_address_key);

-- A refused address, email or Discord user. value_key is the keyed hash of the address or the
-- email, and the user id itself for a Discord user (ids are stored plain in discord_login).
-- value_sealed is the sealed value, for the staff list.
CREATE TABLE login_ban (
    kind TEXT NOT NULL CHECK (kind IN ('address', 'email', 'discord')),
    value_key BYTEA NOT NULL,
    value_sealed BYTEA NOT NULL,
    reason TEXT NOT NULL CHECK (reason <> ''),
    banned_by UUID NULL,
    banned_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (kind, value_key)
);

-- The authenticator (RFC 6238) of an account. confirmed_at is NULL until the player gave a
-- first good code; last_step is the newest time step used, so a code works once.
CREATE TABLE account_totp (
    account_id UUID PRIMARY KEY REFERENCES account (account_id) ON DELETE CASCADE,
    secret_sealed BYTEA NOT NULL,
    confirmed_at TIMESTAMPTZ NULL,
    last_step BIGINT NULL
);

-- The keyed hashes of an account's recovery codes. A used code keeps its row with used_at.
CREATE TABLE account_recovery_code (
    account_id UUID NOT NULL REFERENCES account (account_id) ON DELETE CASCADE,
    code_key BYTEA NOT NULL,
    used_at TIMESTAMPTZ NULL,
    PRIMARY KEY (account_id, code_key)
);
