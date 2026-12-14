# 0005: The SteamGridDB ID anchors game identity

**Status:** Accepted (2026-12-14)

## Context

Users name games freely ("GTA San Andreas" or "Grand Theft Auto San Andreas"). Shared stats on the cloud need one
identity per real game.

## Decision

- The cloud's `games` table is the canonical catalog, keyed through `game_external_ids` with `provider = 'sgdb'`.
- A desktop game that has an `sgdb_id` maps to its catalog game automatically.
- A game without one stays unidentified. It syncs and backs up, but it is excluded from shared stats until the user
  identifies it. The sync flow asks the user to choose:
  - an existing user game,
  - an SGDB search result, or
  - "keep unidentified".
- Admins can merge duplicate catalog entries.

## Consequences

- Identification depends on SGDB coverage and correct matching. A wrong pick attaches the user to the wrong shared
  stats, and the UI must warn about this.
- The SGDB proxy on the cloud makes identification possible for users with no API key of their own.
- Other providers (Steam app ID, GOG) can be added as more `game_external_ids` rows without a schema change.
