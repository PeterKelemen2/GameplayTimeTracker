-- M1 schema: the tables the tracking core uses (docs/data/desktop-schema.md).
--
-- Conventions (docs/architecture/overview.md § Cross-cutting conventions):
-- - Every table is STRICT, so SQLite rejects a value of the wrong type instead of converting it.
-- - IDs are UUIDs made in Rust and stored as 16-byte BLOBs. Each ID column checks its length.
-- - Timestamps are INTEGER, UTC Unix epoch milliseconds.
-- - Booleans are INTEGER 0 or 1.
-- - Enum columns are TEXT. Each CHECK list matches the snake_case names in src/model.rs.
--
-- ON DELETE rules:
-- - Games are soft-deleted (`game.is_deleted`), and a later "purge" deletes a game for real.
--   - Configuration that belongs to a game (launch configs, process matchers) goes with it: CASCADE.
--   - Sessions are play history: RESTRICT. A purge must delete a game's sessions itself, in the same
--     transaction, so that it can also do the work that goes with deleting a session (for example the
--     sync outbox, later). A stray DELETE on `game` then cannot drop playtime without notice.
-- - Local users are never deleted for real (`local_users.is_deleted`).
--   - History and games that refer to a user: RESTRICT.
--   - The user's own preferences (`user_settings`): CASCADE.
-- RESTRICT (not NO ACTION) makes SQLite check at once, even inside a transaction.
--
-- Not in this migration: `local_users.active_theme_profile_id` and `theme_profile` (M2), and the
-- backup and cloud tables (later milestones).

CREATE TABLE local_users (
    id                BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    username          TEXT    UNIQUE,
    -- Relative to the images directory.
    avatar_path       TEXT,
    avatar_updated_at INTEGER,
    is_deleted        INTEGER NOT NULL DEFAULT 0 CHECK (is_deleted IN (0, 1)),
    last_startup_at   INTEGER,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER
) STRICT;

CREATE TABLE game (
    id               BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    sgdb_id          INTEGER UNIQUE,
    name             TEXT    NOT NULL,
    -- Relative to the images directory.
    icon_path        TEXT,
    hero_path        TEXT,
    -- Legacy v2 playtime with no sessions behind it (ADR 0009). Counts in totals only.
    imported_seconds INTEGER NOT NULL DEFAULT 0 CHECK (imported_seconds >= 0),
    -- UUIDv5 from the v2 entry (legacy-import.md).
    legacy_key       BLOB    UNIQUE CHECK (legacy_key IS NULL OR length(legacy_key) = 16),
    is_deleted       INTEGER NOT NULL DEFAULT 0 CHECK (is_deleted IN (0, 1)),
    added_by_id      BLOB    NOT NULL CHECK (length(added_by_id) = 16)
                             REFERENCES local_users (id) ON DELETE RESTRICT,
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER
) STRICT;

CREATE TABLE game_session (
    id               BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    game_id          BLOB    NOT NULL CHECK (length(game_id) = 16)
                             REFERENCES game (id) ON DELETE RESTRICT,
    local_user_id    BLOB    NOT NULL CHECK (length(local_user_id) = 16)
                             REFERENCES local_users (id) ON DELETE RESTRICT,
    started_at       INTEGER NOT NULL,
    -- NULL while the session runs. A session never has a negative length.
    ended_at         INTEGER CHECK (ended_at IS NULL OR ended_at >= started_at),
    -- Heartbeat, used by crash recovery. The tracker computes it as started_at + elapsed time on a
    -- clock that a wall-clock change does not move, so it is never before started_at.
    last_activity_at INTEGER CHECK (last_activity_at IS NULL OR last_activity_at >= started_at),
    source           TEXT    NOT NULL DEFAULT 'tracked'
                             CHECK (source IN ('tracked', 'manual', 'imported')),
    -- Snapshot of the privacy mode at session start.
    visibility       TEXT    NOT NULL DEFAULT 'public' CHECK (visibility IN ('public', 'private')),
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER
) STRICT;

CREATE INDEX game_session_user_started ON game_session (local_user_id, started_at);
CREATE INDEX game_session_game_started ON game_session (game_id, started_at);
-- Running sessions only: crash recovery and `sessions_active`.
CREATE INDEX game_session_running ON game_session (ended_at) WHERE ended_at IS NULL;

CREATE TABLE application_settings (
    key        TEXT    NOT NULL PRIMARY KEY,
    -- JSON. The settings registry in src/settings.rs validates it; secrets never go here.
    value      TEXT    NOT NULL CHECK (json_valid(value)),
    updated_at INTEGER
) STRICT;

CREATE TABLE user_settings (
    local_user_id BLOB    NOT NULL CHECK (length(local_user_id) = 16)
                          REFERENCES local_users (id) ON DELETE CASCADE,
    key           TEXT    NOT NULL,
    -- JSON, as in application_settings.
    value         TEXT    NOT NULL CHECK (json_valid(value)),
    updated_at    INTEGER,
    PRIMARY KEY (local_user_id, key)
) STRICT;

CREATE TABLE game_launch_config (
    id                BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    game_id           BLOB    NOT NULL CHECK (length(game_id) = 16)
                              REFERENCES game (id) ON DELETE CASCADE,
    name              TEXT    NOT NULL,
    kind              TEXT    NOT NULL DEFAULT 'executable' CHECK (kind IN ('executable', 'uri')),
    -- An executable path or a URI, depending on kind.
    target            TEXT    NOT NULL,
    -- As the user typed them; split by platform rules at launch (desktop.md § Launcher).
    launch_arguments  TEXT,
    working_directory TEXT,
    is_default        INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER
) STRICT;

-- Not in desktop-schema.md: the foreign key needs an index on game_id that covers every row, and the
-- partial index below covers only the default config.
CREATE INDEX game_launch_config_game ON game_launch_config (game_id);
-- At most one default launch config per game.
CREATE UNIQUE INDEX game_launch_config_one_default ON game_launch_config (game_id) WHERE is_default = 1;

-- One row per process matcher (desktop.md § Tracking).
CREATE TABLE game_processes (
    id         BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    game_id    BLOB NOT NULL CHECK (length(game_id) = 16)
                    REFERENCES game (id) ON DELETE CASCADE,
    match_kind TEXT NOT NULL DEFAULT 'exe_name'
                    CHECK (match_kind IN ('exe_name', 'exe_path', 'cmdline_contains')),
    value      TEXT NOT NULL
) STRICT;

CREATE UNIQUE INDEX game_processes_game_kind_value ON game_processes (game_id, match_kind, value);

-- Totals per game (ADR 0009): the seconds of every ended session plus `imported_seconds`. This view is
-- the one place that computes a total; every total query reads it.
-- - Running sessions (ended_at IS NULL) do not count. The UI adds the running time from its own clock.
-- - Session milliseconds are summed first and then truncated to whole seconds once, so many short
--   sessions do not each lose a fraction of a second.
-- - Every game is listed, soft-deleted ones too. Callers filter on game.is_deleted.
-- - Time-windowed stats never use this view: imported_seconds has no date.
CREATE VIEW game_totals AS
SELECT
    g.id                                             AS game_id,
    coalesce(s.session_ms, 0)                        AS session_ms,
    g.imported_seconds                               AS imported_seconds,
    coalesce(s.session_ms, 0) / 1000 + g.imported_seconds AS total_seconds
FROM game AS g
LEFT JOIN (
    SELECT game_id, sum(ended_at - started_at) AS session_ms
    FROM game_session
    WHERE ended_at IS NOT NULL
    GROUP BY game_id
) AS s ON s.game_id = g.id;
