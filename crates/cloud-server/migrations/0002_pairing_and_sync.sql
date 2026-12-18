-- M6: desktop pairing (devices, authorization codes, the refresh retry grace), game identity and mapping, session
-- sync and the SGDB proxy cache (ADR 0036, 0043, 0045, 0046, 0047; docs/data/cloud-schema.md).
--
-- One migration per milestone, so every M6 table is here, also the ones that later M6 tasks fill. No seed data.
--
-- IDs are UUIDv7, made in Rust. Every time is timestamptz.
--
-- ON DELETE rules: the DBML's. A reference without a rule is NO ACTION: M6 deletes no user, device, game or user
-- game, so nothing cascades by accident. The exceptions: the grace row goes with its session (CASCADE).
--
-- Postgres does not index foreign keys on its own; each foreign key column has an index, or is the first column of
-- one. The CHECK constraints repeat the server's own input rules where a bad row would be a bug: enums, ranges and
-- name lengths (in characters, `char_length`).

-- Paired desktops (ADR 0043). A device has exactly one session; revoking either revokes both.
CREATE TABLE devices (
    id             uuid        PRIMARY KEY,
    user_id        uuid        NOT NULL REFERENCES users (id),
    -- 1 to 64 characters after trim and NFC, the display-name rules (ADR 0042).
    name           varchar     NOT NULL CHECK (char_length(name) BETWEEN 1 AND 64),
    platform       varchar     CHECK (platform IN ('windows', 'linux')),
    client_version varchar     CHECK (char_length(client_version) BETWEEN 1 AND 32),
    -- Stored and shown in M6; M7 enforces them.
    can_upload     boolean     NOT NULL DEFAULT true,
    can_download   boolean     NOT NULL DEFAULT true,
    -- Written at most every 5 minutes.
    last_seen      timestamptz,
    revoked_at     timestamptz,
    created_at     timestamptz NOT NULL
);
CREATE INDEX devices_user_id_idx ON devices (user_id);

-- The foreign key that M5 left out (ADR 0036), NO ACTION, and the rule that a device session always has a device:
-- bearer auth and revocation join the device, so a device session without one would escape a device revoke. The
-- M5 check (a web session has no device) stays. M5 never wrote a device session, so every row passes.
ALTER TABLE auth_sessions
    ADD CONSTRAINT auth_sessions_device_id_fkey FOREIGN KEY (device_id) REFERENCES devices (id),
    ADD CONSTRAINT auth_sessions_device_has_device CHECK (session_type <> 'device' OR device_id IS NOT NULL);

-- Single-use PKCE codes (ADR 0043): 60 s, consumed by one conditional UPDATE. A cleanup task deletes the ones that
-- expired more than a day ago; until then a reused code still finds its row and revokes the session it made.
CREATE TABLE oauth_authorization_codes (
    -- sha256 hex of the code; the code itself is never stored.
    code_hash      varchar     PRIMARY KEY,
    user_id        uuid        NOT NULL REFERENCES users (id),
    device_name    varchar     NOT NULL CHECK (char_length(device_name) BETWEEN 1 AND 64),
    -- http://127.0.0.1:<port>/cb or http://[::1]:<port>/cb
    redirect_uri   varchar     NOT NULL CHECK (char_length(redirect_uri) <= 64),
    -- S256 only: base64url(sha256(verifier)), 43 characters.
    code_challenge varchar     NOT NULL CHECK (char_length(code_challenge) = 43),
    expires_at     timestamptz NOT NULL,
    used_at        timestamptz,
    -- The session that the exchange created; revoked if the code is used again. No foreign key, as in the DBML:
    -- the row only names it.
    session_id     uuid,
    created_at     timestamptz NOT NULL
);
CREATE INDEX oauth_authorization_codes_expires_at_idx ON oauth_authorization_codes (expires_at);
CREATE INDEX oauth_authorization_codes_user_id_idx ON oauth_authorization_codes (user_id);

-- The new token pair of the 2-minute refresh retry grace, encrypted under a key that only the old refresh secret
-- gives (ADR 0043). One row per session, replaced by each rotation.
CREATE TABLE oauth_refresh_grace (
    session_id    uuid        PRIMARY KEY REFERENCES auth_sessions (id) ON DELETE CASCADE,
    -- sha256 hex of the refresh secret that the rotation replaced.
    replaced_hash varchar     NOT NULL CHECK (char_length(replaced_hash) = 64),
    -- 96-bit ChaCha20-Poly1305 nonce.
    nonce         bytea       NOT NULL CHECK (octet_length(nonce) = 12),
    ciphertext    bytea       NOT NULL,
    expires_at    timestamptz NOT NULL,
    created_at    timestamptz NOT NULL
);
CREATE INDEX oauth_refresh_grace_expires_at_idx ON oauth_refresh_grace (expires_at);

-- The shared game catalog (ADR 0045). A merged row stays as a redirect.
CREATE TABLE games (
    id                  uuid        PRIMARY KEY,
    -- SGDB's name, or the sent name (at most 200 characters) without a server key. SGDB's own names may be longer.
    name                varchar     NOT NULL CHECK (char_length(name) BETWEEN 1 AND 500),
    release_year        integer     CHECK (release_year BETWEEN 1 AND 9999),
    merged_into_game_id uuid        REFERENCES games (id) CHECK (merged_into_game_id <> id),
    -- NULL: the SGDB ID was not checked yet; such rows stay out of shared stats.
    verified_at         timestamptz,
    created_at          timestamptz NOT NULL,
    updated_at          timestamptz
);
CREATE INDEX games_merged_into_game_id_idx ON games (merged_into_game_id);

CREATE TABLE game_external_ids (
    id          uuid    PRIMARY KEY,
    game_id     uuid    NOT NULL REFERENCES games (id),
    -- sgdb is authoritative. Other providers (steam, gog) come later, with a migration that widens this check.
    provider    varchar NOT NULL CHECK (provider IN ('sgdb')),
    -- An SGDB ID is a positive integer of at most 2^53 - 1 (protocol::MAX_SGDB_ID), as decimal text.
    external_id varchar NOT NULL CHECK (provider <> 'sgdb' OR external_id ~ '^[1-9][0-9]{0,15}$'),
    CONSTRAINT game_external_ids_provider_external_id_key UNIQUE (provider, external_id)
);
CREATE INDEX game_external_ids_game_id_idx ON game_external_ids (game_id);

-- A user's own entry for a game, identified (game_id) or not. The retention columns have the desktop's shape.
CREATE TABLE user_games (
    id               uuid        PRIMARY KEY,
    user_id          uuid        NOT NULL REFERENCES users (id),
    -- NULL: unidentified.
    game_id          uuid        REFERENCES games (id),
    display_name     varchar     NOT NULL CHECK (char_length(display_name) BETWEEN 1 AND 200),
    auto_keep_last   integer     CHECK (auto_keep_last BETWEEN 1 AND 1000),
    auto_keep_days   integer     DEFAULT 30 CHECK (auto_keep_days BETWEEN 1 AND 3650),
    auto_keep_rule   varchar     NOT NULL DEFAULT 'or' CHECK (auto_keep_rule IN ('and', 'or')),
    manual_keep_last integer     CHECK (manual_keep_last BETWEEN 1 AND 1000),
    manual_keep_days integer     CHECK (manual_keep_days BETWEEN 1 AND 3650),
    manual_keep_rule varchar     NOT NULL DEFAULT 'or' CHECK (manual_keep_rule IN ('and', 'or')),
    deleted_at       timestamptz,
    created_at       timestamptz NOT NULL,
    updated_at       timestamptz
);
-- One live user game per identified game and user.
CREATE UNIQUE INDEX user_games_user_id_game_id_key ON user_games (user_id, game_id)
    WHERE game_id IS NOT NULL AND deleted_at IS NULL;
CREATE INDEX user_games_user_id_idx ON user_games (user_id);
-- Per-game rankings and shared stats.
CREATE INDEX user_games_game_id_idx ON user_games (game_id);

-- Which user game a desktop's local game is (ADR 0045).
CREATE TABLE device_game_mappings (
    id            uuid        PRIMARY KEY,
    device_id     uuid        NOT NULL REFERENCES devices (id),
    local_game_id uuid        NOT NULL,
    user_game_id  uuid        NOT NULL REFERENCES user_games (id),
    created_at    timestamptz NOT NULL,
    CONSTRAINT device_game_mappings_device_id_local_game_id_key UNIQUE (device_id, local_game_id)
);
CREATE INDEX device_game_mappings_user_game_id_idx ON device_game_mappings (user_game_id);

-- Finished play sessions (ADR 0047). Never edited; a tombstone deletes the row.
CREATE TABLE game_sessions (
    id               uuid        PRIMARY KEY,
    user_id          uuid        NOT NULL REFERENCES users (id),
    user_game_id     uuid        NOT NULL REFERENCES user_games (id),
    device_id        uuid        REFERENCES devices (id),
    -- The desktop's idempotency key; a UUIDv5 from the v2 data for imported sessions.
    local_session_id uuid,
    -- The server's checks (sessions.too_old, sessions.invalid_range, sessions.too_long), repeated here.
    started_at       timestamptz NOT NULL CHECK (started_at >= '2000-01-01T00:00:00Z'),
    ended_at         timestamptz NOT NULL,
    source           varchar     NOT NULL DEFAULT 'tracked' CHECK (source IN ('tracked', 'manual', 'imported')),
    -- The effective visibility, which can be stricter than the one sent.
    visibility       varchar     NOT NULL DEFAULT 'private' CHECK (visibility IN ('public', 'private')),
    created_at       timestamptz NOT NULL,
    CHECK (ended_at > started_at),
    CHECK (ended_at <= started_at + interval '7 days'),
    CONSTRAINT game_sessions_device_id_local_session_id_key UNIQUE (device_id, local_session_id)
);
-- The same v2 data counts once per user.
CREATE UNIQUE INDEX game_sessions_user_id_local_session_id_key ON game_sessions (user_id, local_session_id)
    WHERE source = 'imported';
CREATE INDEX game_sessions_user_game_id_started_at_idx ON game_sessions (user_game_id, started_at);
CREATE INDEX game_sessions_user_id_started_at_idx ON game_sessions (user_id, started_at);

-- Legacy v2 playtime without dates (ADR 0009, 0045), deduplicated per user by legacy_key.
CREATE TABLE imported_offsets (
    user_id      uuid        NOT NULL REFERENCES users (id),
    -- UUIDv5 from the v2 entry (legacy-import.md).
    legacy_key   uuid        NOT NULL,
    user_game_id uuid        NOT NULL REFERENCES user_games (id),
    -- The device that sent it first; the offset follows its mapping.
    device_id    uuid        NOT NULL REFERENCES devices (id),
    -- protocol::MAX_IMPORTED_OFFSET_SECONDS
    seconds      bigint      NOT NULL CHECK (seconds BETWEEN 0 AND 360000000),
    created_at   timestamptz NOT NULL,
    PRIMARY KEY (user_id, legacy_key)
);
CREATE INDEX imported_offsets_user_game_id_idx ON imported_offsets (user_game_id);
CREATE INDEX imported_offsets_device_id_idx ON imported_offsets (device_id);

-- The SGDB proxy cache (ADR 0046): `search:<term>` and `game:<id>`. A daily task deletes rows past their TTL.
CREATE TABLE sgdb_cache (
    cache_key  varchar     PRIMARY KEY CHECK (cache_key ~ '^(search|game):'),
    response   jsonb       NOT NULL,
    fetched_at timestamptz NOT NULL
);
CREATE INDEX sgdb_cache_fetched_at_idx ON sgdb_cache (fetched_at);
