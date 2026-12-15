# 0010: Rankings count every playtime source, deduplicated and labeled

**Status:** Accepted (2026-12-15)

## Context

Playtime has four sources:

- tracked sessions
- manual sessions, where the user enters any start time and duration
- the imported v2 last session
- the imported v2 offset (`imported_seconds`)

A user can make up manual sessions, and can edit the v2 `data.json` before importing it. GTT Cloud is self-hosted,
and nothing important depends on rankings, so lying about playtime is the user's own choice. The server does not try
to stop it.

Honest data can still be counted twice:

- **The same v2 data imported on two PCs**, for example a `data.json` copied to a Linux machine. Each import used
  random IDs, and the cloud summed offsets over devices. The imported time therefore counted twice.
- **Overlapping sessions of one game.** The same game can run on two PCs at once, or a manual session can overlap a
  tracked one. Summing the sessions counts the overlap twice.

## Decision

- **Every source counts.** The time window decides what is included, not the source:
  - weekly rankings: everything with a date (tracked, manual and the imported last session)
  - all-time rankings: everything with a date, plus the imported offsets
- **The same v2 data counts once per user.** The importer derives a `legacy_key` (UUIDv5) from the v2 entry's own
  values. The ID of the imported session and the ID of the offset both come from that key. The server deduplicates
  imported sessions and offsets per user, not per device. The same data counts once, and different data from two v2
  installs still adds up.
- **Overlaps count once.** When the server builds the daily rollup, it merges the overlapping intervals of each user
  game, over all devices and all sources. The overlapping time goes to one source, in this order: tracked, manual,
  imported. Different games that run at the same time still count separately. The desktop refuses a manual session
  that overlaps an existing session of the same game.
- **The source is visible.** The rollup keeps seconds per source. Rankings show one total with a per-source
  breakdown, and the leaderboard has a "tracked only" toggle.
- The plausibility checks in [sync.md](../architecture/sync.md#sessions) apply to every source the same way. They
  catch bugs and corrupt data. They do not try to catch users who lie.

## Consequences

- Rows from the v2 importer have UUIDv5 IDs, an exception to the UUIDv7 rule in
  [overview.md](../architecture/overview.md#identifiers). They do not sort by time. The importer creates few rows, so
  this has no effect on index performance.
- The cloud drops `device_game_mappings.imported_seconds` for an `imported_offsets` table keyed by
  `(user_id, legacy_key)`.
- A rollup update must recompute the affected days of one user game from `game_sessions`, not add one session's
  length. Sessions are at most 7 days long, so a bounded range scan finds every session that can overlap a day.
- If one v2 entry is imported on two devices and mapped to two different user games, it counts under the user game
  that reached the server first.
- Anyone who reads a ranking can see how much of a total is not tracked, and can decide how much to trust it.
