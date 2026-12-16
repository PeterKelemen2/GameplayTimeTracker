-- M2: theme profiles and the active theme (docs/data/desktop-schema.md, desktop.md § Themes, ADR 0017).
--
-- Conventions as in 0001: STRICT tables, 16-byte BLOB ids, INTEGER epoch-millisecond timestamps,
-- INTEGER 0/1 booleans.
--
-- The built-in themes (`Dark`, `Light`) are not inserted here. The core seeds them on every start
-- from the JSON files it embeds, under fixed ids, so an upgrade that changes a built-in theme
-- rewrites its row (src/themes).
--
-- ON DELETE rules:
-- - `theme_profile.local_user_id` → `local_users`: CASCADE. Themes are the user's own preferences,
--   like `user_settings`. (Local users are never deleted for real, see 0001.)
-- - `local_users.active_theme_profile_id` → `theme_profile`: SET NULL. Deleting the active theme
--   returns the user to System mode (NULL), which is always valid. The core does the same itself
--   and emits `theme-changed`; the rule keeps a stray DELETE from leaving a dangling id.
--
-- The two tables refer to each other (desktop-schema.md § Notes): a user is inserted first with a
-- NULL theme, then its themes. NULL means System mode: Dark or Light, following the OS.

CREATE TABLE theme_profile (
    id            BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    local_user_id BLOB    NOT NULL CHECK (length(local_user_id) = 16)
                          REFERENCES local_users (id) ON DELETE CASCADE,
    -- Trimmed, 1 to 100 characters; the core checks the characters.
    name          TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    -- Built-in themes are read-only: the core refuses to change or delete them.
    is_builtin    INTEGER NOT NULL DEFAULT 0 CHECK (is_builtin IN (0, 1)),
    -- The theme document: versioned JSON, always validated and normalised by the core before it is
    -- written (desktop.md § Themes). Never longer than a theme file may be.
    settings      TEXT    NOT NULL CHECK (json_valid(settings) AND length(settings) <= 262144),
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER
) STRICT;

-- Names are unique per user. NOCASE folds ASCII only; the core also compares Unicode lower-case
-- before it writes, so "Émile" and "émile" clash too.
CREATE UNIQUE INDEX theme_profile_user_name ON theme_profile (local_user_id, name COLLATE NOCASE);

-- SQLite allows a REFERENCES clause in ADD COLUMN only with a NULL default, which this is.
-- No index: `local_users` has one row per install (ADR 0008), so the check on a theme delete is a
-- scan of one row.
ALTER TABLE local_users ADD COLUMN active_theme_profile_id BLOB
    CHECK (active_theme_profile_id IS NULL OR length(active_theme_profile_id) = 16)
    REFERENCES theme_profile (id) ON DELETE SET NULL;
