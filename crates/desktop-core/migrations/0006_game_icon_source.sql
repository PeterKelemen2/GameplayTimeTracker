-- ADR 0020: where a game's icon comes from locally, kept for later refreshes. The icon hint of the
-- shortcut the game was added from (ADR 0019), as JSON: {"file":{"path":"…","index":0}} or
-- {"theme":{"name":"…"}}. NULL for a game added from its executable, which uses the default launch
-- config's target instead. The core checks the value again, as text, every time it reads it.

ALTER TABLE game ADD COLUMN icon_source TEXT
    CHECK (icon_source IS NULL OR (json_valid(icon_source) AND length(icon_source) <= 65536));
