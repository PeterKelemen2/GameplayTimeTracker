-- The duplicate check of `games_add_via_picker` (src/games/mod.rs) looks a target up by its key: the
-- target path normalised as text (`validate::target_key`: `.`, `..` and repeated separators collapsed;
-- on Windows also `/` as `\` and case ignored). Rust computes the key, because SQLite's functions
-- cannot normalise a path. NULL for `uri` configs.
--
-- Rows written before this migration get their key when the core opens (`games::fill_target_keys`).

ALTER TABLE game_launch_config ADD COLUMN target_key TEXT;

CREATE INDEX game_launch_config_target_key ON game_launch_config (target_key)
    WHERE target_key IS NOT NULL;
