# 0004: v2 playtime is imported as a per-game offset

**Status:** Superseded by [0009](0009-legacy-import-v2-only-with-last-session.md) (2026-12-15)

## Context

v2 stored one total playtime per game as `[h, m, s]`, with no session history. The new model derives all playtime
from sessions that have real start and end times. About 1200 people downloaded v2.0.0, and their totals must survive
the upgrade.

## Decision

The importer stores each old total in `game.imported_seconds`. Totals are the sum of sessions plus
`imported_seconds`. No synthetic sessions are created.

## Consequences

- Daily and weekly charts stay truthful. They show no fake spike on the day of the import.
- Every total query must add the offset. Put it in one SQL view or function, not in each query.
- The offset syncs to the cloud for each device mapping, and counts in user totals and in shared "total hours" stats.
  It does not count in time-windowed stats such as "this week".
