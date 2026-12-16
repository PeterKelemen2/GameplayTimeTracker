-- ADR 0015: a new matcher kind, `exe_folder`. SQLite cannot change a CHECK constraint, so the table
-- is rebuilt with the new list and the rows are copied. No table refers to game_processes, so the
-- rebuild does not touch any other table.

CREATE TABLE game_processes_new (
    id         BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    game_id    BLOB NOT NULL CHECK (length(game_id) = 16)
                    REFERENCES game (id) ON DELETE CASCADE,
    match_kind TEXT NOT NULL DEFAULT 'exe_name'
                    CHECK (match_kind IN ('exe_name', 'exe_path', 'exe_folder', 'cmdline_contains')),
    value      TEXT NOT NULL
) STRICT;

INSERT INTO game_processes_new (id, game_id, match_kind, value)
    SELECT id, game_id, match_kind, value FROM game_processes;

DROP TABLE game_processes;

ALTER TABLE game_processes_new RENAME TO game_processes;

CREATE UNIQUE INDEX game_processes_game_kind_value ON game_processes (game_id, match_kind, value);
