-- ADR 0018: the launcher's confirmation of a launch config. A SHA-256 (32 bytes) over the config's
-- kind, target, arguments and working directory, as the user approved them in a native dialog, or as
-- the native picker gave them (`games_add_via_picker`). NULL: not confirmed.
--
-- The launcher compares it with the hash of the current fields before each launch, so a stale value
-- never matches. `launch_configs_update` also clears it. No IPC command reads or writes it.

ALTER TABLE game_launch_config ADD COLUMN confirmed_hash BLOB
    CHECK (confirmed_hash IS NULL OR length(confirmed_hash) = 32);
