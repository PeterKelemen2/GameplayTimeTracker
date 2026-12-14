# 0009: Legacy import supports v2.0.0 only, and imports the last session as a session

**Status:** Accepted (2026-12-15). Supersedes [0004](0004-legacy-playtime-as-offset.md).

## Context

[ADR 0004] stored all v2 playtime as a per-game offset, and created no sessions. Two things changed:

- v2 also stores the last session of each game, as a duration (`lastPlay`) and a time (`lastPlayDate`). That is one
  real session, not invented data.
- The 1.x releases used three playtime formats, and one of them (v1.3.1) cannot be detected reliably. GitHub
  counts 1152 downloads of v2.0.0, but only 88 of all 1.x releases together. All 1.x releases are about two years old,
  and v2.0.0 replaced them within two months. GitHub does not record when a release was last downloaded.

## Decision

- The importer reads only data written by v2.0.0. It does not detect 1.x data. It checks `data.json` against the
  v2.0.0 format. If the file does not match, the importer imports nothing, and tells the user to download v2.0.0,
  open it once, then import again.
- 1.x support stays out of the desktop app permanently. If users ask for it, a public web page that converts 1.x files
  is the fallback.
- For each game, the importer creates one `game_session` with `source = 'imported'` from `lastPlay` and
  `lastPlayDate`. That session ends at `lastPlayDate`.
- The rest of the playtime, `TotalPlay − lastPlay`, goes into `game.imported_seconds`. Totals are the sum of sessions
  plus `imported_seconds`.
- No other sessions are created. `playtimeHistory` (at most 7 daily totals, with no times) is dropped.

## Consequences

- Each imported game has a "last played" date, and its last session shows in daily charts.
- If v2 was closed while a game was running, `lastPlayDate` holds the session's start, not its end, and the imported
  session is shifted earlier by its own length. This cannot be detected, and the error is accepted.
- The offset rules from ADR 0004 still apply:
  - Every total query adds the offset, in one SQL view or function.
  - The offset counts in all-time totals, and never in time-windowed stats.
- The very few remaining 1.x users must go through v2.0.0 first.

[ADR 0004]: 0004-legacy-playtime-as-offset.md
