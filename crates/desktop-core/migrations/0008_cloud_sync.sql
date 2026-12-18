-- M6: the cloud account, game mapping and the session sync outbox (ADR 0044, ADR 0045, ADR 0047;
-- docs/data/desktop-schema.md, docs/architecture/sync.md).
--
-- The refresh token is not here: it is the secret `cloud_refresh.<cloud_account_id>` (ADR 0044).
-- In M6 only one `cloud_accounts` row may exist; the core enforces it (`cloud.account_exists`), so
-- that a later version can allow more without a migration.
--
-- ON DELETE rules:
-- - The account belongs to the local user, who is never deleted for real: RESTRICT.
-- - A mapping goes with its game (a purge) and with its account (Forget server): CASCADE.
-- - Outbox rows and rejections go with their account (Forget server): CASCADE.
-- - `sync_outbox.entity_id` and `sync_rejection.entity_id` have no foreign key: a `session.delete`
--   must outlive its session, and a rejection names a row that may be gone.
--
-- `kind` lists every outbox kind of desktop-schema.md, also those that later milestones write
-- (`snapshot.upload` in M7, `profile.update` and `privacy.update` in M8), so they need no migration.

CREATE TABLE cloud_accounts (
    id                      BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    local_user_id           BLOB    NOT NULL CHECK (length(local_user_id) = 16)
                                    REFERENCES local_users (id) ON DELETE RESTRICT,
    -- Normalized by the core (ADR 0044): scheme + host + port, no path, no trailing slash.
    server_url              TEXT    NOT NULL CHECK (length(server_url) BETWEEN 1 AND 2048),
    remote_user_id          BLOB    NOT NULL CHECK (length(remote_user_id) = 16),
    remote_device_id        BLOB    NOT NULL CHECK (length(remote_device_id) = 16),
    display_name            TEXT    NOT NULL,
    status                  TEXT    NOT NULL DEFAULT 'active'
                                    CHECK (status IN ('active', 'needs_reauth', 'disconnected')),
    plain_http_acknowledged INTEGER NOT NULL DEFAULT 0 CHECK (plain_http_acknowledged IN (0, 1)),
    -- `off`: no session goes into the outbox (the backfill choice None, ADR 0047). Tombstones do.
    session_sync            TEXT    NOT NULL DEFAULT 'on' CHECK (session_sync IN ('on', 'off')),
    last_connected_at       INTEGER,
    last_synced_at          INTEGER,
    created_at              INTEGER NOT NULL,
    updated_at              INTEGER
) STRICT;

CREATE UNIQUE INDEX cloud_accounts_user_server ON cloud_accounts (local_user_id, server_url);
CREATE UNIQUE INDEX cloud_accounts_server_remote_user ON cloud_accounts (server_url, remote_user_id);

CREATE TABLE game_cloud_mapping (
    cloud_account_id    BLOB    NOT NULL CHECK (length(cloud_account_id) = 16)
                                REFERENCES cloud_accounts (id) ON DELETE CASCADE,
    game_id             BLOB    NOT NULL CHECK (length(game_id) = 16)
                                REFERENCES game (id) ON DELETE CASCADE,
    remote_user_game_id BLOB    NOT NULL CHECK (length(remote_user_game_id) = 16),
    mapped_at           INTEGER NOT NULL,
    PRIMARY KEY (cloud_account_id, game_id)
) STRICT;

-- Not in desktop-schema.md: deleting a game (a purge) looks up its mappings through the foreign
-- key, and the primary key starts with the account.
CREATE INDEX game_cloud_mapping_game ON game_cloud_mapping (game_id);

CREATE TABLE sync_outbox (
    id               BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    cloud_account_id BLOB    NOT NULL CHECK (length(cloud_account_id) = 16)
                             REFERENCES cloud_accounts (id) ON DELETE CASCADE,
    kind             TEXT    NOT NULL CHECK (kind IN ('session.upsert', 'session.delete',
                                                      'snapshot.upload', 'game.resolve',
                                                      'profile.update', 'privacy.update')),
    -- The session, game or snapshot the row is about. No foreign key (see above).
    entity_id        BLOB    NOT NULL CHECK (length(entity_id) = 16),
    -- JSON. NULL for the M6 kinds: their payload is read from the database at send time.
    payload          TEXT    CHECK (payload IS NULL OR json_valid(payload)),
    attempts         INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    next_attempt_at  INTEGER NOT NULL,
    last_error       TEXT,
    created_at       INTEGER NOT NULL
) STRICT;

CREATE INDEX sync_outbox_account_due ON sync_outbox (cloud_account_id, next_attempt_at);
-- Coalesces duplicate work: one row per account, kind and entity.
CREATE UNIQUE INDEX sync_outbox_coalesce ON sync_outbox (cloud_account_id, kind, entity_id);

-- What the server refused, for the sync details, after the outbox row is gone (ADR 0047). The core
-- keeps the newest 200 rows per account.
CREATE TABLE sync_rejection (
    id               BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    cloud_account_id BLOB    NOT NULL CHECK (length(cloud_account_id) = 16)
                             REFERENCES cloud_accounts (id) ON DELETE CASCADE,
    kind             TEXT    NOT NULL CHECK (kind IN ('session.upsert', 'session.delete',
                                                      'snapshot.upload', 'game.resolve',
                                                      'profile.update', 'privacy.update')),
    entity_id        BLOB    NOT NULL CHECK (length(entity_id) = 16),
    -- The server's code, such as `sessions.too_long`.
    code             TEXT    NOT NULL CHECK (length(code) > 0),
    message          TEXT,
    rejected_at      INTEGER NOT NULL
) STRICT;

CREATE INDEX sync_rejection_account_rejected ON sync_rejection (cloud_account_id, rejected_at);
