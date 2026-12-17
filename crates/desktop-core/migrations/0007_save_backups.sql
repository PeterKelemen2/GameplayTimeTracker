-- M4: local save backups (ADR 0006, ADR 0028, ADR 0029; docs/data/desktop-schema.md).
--
-- A game has zero or one backup config. A snapshot is a manifest of files; each unique content is
-- stored once, as a blob in `<root>/blobs/<aa>/<sha256>` (ADR 0030 decides where the root is).
--
-- No cloud columns: `game_backup_config.cloud_sync` and `backup_snapshot.cloud_synced_at` come with
-- M7 (save sync), the first milestone that uses them.
--
-- ON DELETE rules:
-- - The config belongs to its game: CASCADE.
-- - Snapshots are history, like sessions: RESTRICT. A game with snapshots cannot be hard-deleted;
--   a replace import keeps it as a soft-deleted game (ADR 0028).
-- - The session of an auto snapshot can be deleted (`sessions_delete`): SET NULL.
-- - The files of a snapshot go with it: CASCADE.
-- - A blob that a snapshot file references: RESTRICT. Garbage collection can never delete the row
--   of a blob that a committed snapshot uses (ADR 0029).
--
-- The CHECK constraints repeat the ranges that the core checks (ADR 0028, ADR 0029).

CREATE TABLE game_backup_config (
    game_id             BLOB    NOT NULL PRIMARY KEY CHECK (length(game_id) = 16)
                                REFERENCES game (id) ON DELETE CASCADE,
    -- Absolute; from a native folder picker or an import review.
    save_path           TEXT    NOT NULL CHECK (length(save_path) > 0),
    -- JSON arrays of at most 32 globs. NULL: every file (include), no file (exclude).
    include_globs       TEXT    CHECK (include_globs IS NULL OR (json_valid(include_globs)
                                       AND json_type(include_globs) = 'array'
                                       AND json_array_length(include_globs) <= 32)),
    exclude_globs       TEXT    CHECK (exclude_globs IS NULL OR (json_valid(exclude_globs)
                                       AND json_type(exclude_globs) = 'array'
                                       AND json_array_length(exclude_globs) <= 32)),
    auto_enabled        INTEGER NOT NULL DEFAULT 0 CHECK (auto_enabled IN (0, 1)),
    min_session_minutes INTEGER NOT NULL DEFAULT 60
                                CHECK (min_session_minutes BETWEEN 0 AND 1440),
    -- Retention (ADR 0029). The auto policy covers `auto`; the manual policy covers `manual` and
    -- `pre_restore`. NULL: no limit.
    auto_keep_last      INTEGER CHECK (auto_keep_last IS NULL OR auto_keep_last BETWEEN 1 AND 1000),
    auto_keep_days      INTEGER DEFAULT 30
                                CHECK (auto_keep_days IS NULL OR auto_keep_days BETWEEN 1 AND 3650),
    auto_keep_rule      TEXT    NOT NULL DEFAULT 'or' CHECK (auto_keep_rule IN ('and', 'or')),
    manual_keep_last    INTEGER CHECK (manual_keep_last IS NULL OR manual_keep_last BETWEEN 1 AND 1000),
    manual_keep_days    INTEGER CHECK (manual_keep_days IS NULL OR manual_keep_days BETWEEN 1 AND 3650),
    manual_keep_rule    TEXT    NOT NULL DEFAULT 'or' CHECK (manual_keep_rule IN ('and', 'or')),
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER
) STRICT;

CREATE TABLE backup_blob (
    -- Lower-case hex SHA-256 of the content.
    sha256     TEXT    NOT NULL PRIMARY KEY
                       CHECK (length(sha256) = 64 AND sha256 NOT GLOB '*[^0-9a-f]*'),
    size       INTEGER NOT NULL CHECK (size >= 0),
    created_at INTEGER NOT NULL
) STRICT;

CREATE TABLE backup_snapshot (
    id            BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    game_id       BLOB    NOT NULL CHECK (length(game_id) = 16)
                          REFERENCES game (id) ON DELETE RESTRICT,
    -- The session that triggered an auto snapshot.
    session_id    BLOB    CHECK (session_id IS NULL OR length(session_id) = 16)
                          REFERENCES game_session (id) ON DELETE SET NULL,
    -- `cloud_restore` comes with M7.
    trigger       TEXT    NOT NULL CHECK (trigger IN ('auto', 'manual', 'pre_restore')),
    -- 0 to 200 characters, manual snapshots only.
    note          TEXT    CHECK (note IS NULL OR (trigger = 'manual' AND length(note) <= 200)),
    file_count    INTEGER NOT NULL CHECK (file_count >= 0),
    total_size    INTEGER NOT NULL CHECK (total_size >= 0),
    -- Files the walk skipped: links, special files, invalid paths, case clashes, unreadable files.
    skipped_count INTEGER NOT NULL DEFAULT 0 CHECK (skipped_count >= 0),
    created_at    INTEGER NOT NULL
) STRICT;

CREATE INDEX backup_snapshot_game_created ON backup_snapshot (game_id, created_at);
-- `sessions_delete` sets `session_id` to NULL through the foreign key,
-- and without an index every session delete would read the whole table.
CREATE INDEX backup_snapshot_session ON backup_snapshot (session_id) WHERE session_id IS NOT NULL;

CREATE TABLE backup_snapshot_file (
    snapshot_id   BLOB    NOT NULL CHECK (length(snapshot_id) = 16)
                          REFERENCES backup_snapshot (id) ON DELETE CASCADE,
    -- `/`-separated; passes the cloud's path rules (cloud.md § Snapshots).
    relative_path TEXT    NOT NULL CHECK (length(relative_path) > 0),
    sha256        TEXT    NOT NULL REFERENCES backup_blob (sha256) ON DELETE RESTRICT,
    size          INTEGER NOT NULL CHECK (size >= 0),
    mtime         INTEGER NOT NULL,
    PRIMARY KEY (snapshot_id, relative_path)
) STRICT;

-- Garbage collection looks up the files of a blob (ADR 0029).
CREATE INDEX backup_snapshot_file_sha256 ON backup_snapshot_file (sha256);
