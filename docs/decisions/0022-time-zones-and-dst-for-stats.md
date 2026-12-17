# 0022: Stats split sessions into local days with `jiff`; a day runs from one local date start to the next

**Status:** Accepted (2026-12-16)

## Context

M3 adds the daily chart. [ADR 0007] says that stats split sessions at local midnight when the query runs. Sessions
are stored as UTC epoch milliseconds ([desktop-schema.md](../data/desktop-schema.md)), so the split needs the rules
of a time zone: its UTC offset at each instant, and its daylight saving time (DST) changes.

Local midnight is not always simple:

- On a DST change, a local day is 23 h or 25 h long, not 24 h. In Lord Howe (Australia) the change is 30 minutes, so
  a day can be 23.5 h or 24.5 h.
- In some zones the change happens at midnight. In `America/Santiago`, the clocks jump from 24:00 to 01:00 in
  September, so that date has no 00:00 at all.
- A session can cross midnight, a DST change, or both. A tracked session can also last several days.

The standard library has no time zone support. The UI has `Intl`, which can format an instant in a zone, but cannot
give the instant at which a local date starts. The split therefore runs in the core.

## Decision

### Crate and time zone database

- The core uses **`jiff`** (1.x), with `default-features = false` and the features `std`, `tz-system`,
  `tzdb-zoneinfo` and `tzdb-bundle-platform`. These names were checked against the `jiff` 1.0.2 manifest:
  - `tzdb-zoneinfo` reads the system copy of the IANA database: `/usr/share/zoneinfo` on Linux, or the folder in
    `TZDIR` when that is set. The OS updates it, so new rules arrive without a GTT release.
  - `tzdb-bundle-platform` adds the `jiff-tzdb` crate only on platforms with no system copy. Its dependency is
    limited to `cfg(any(windows, target_family = "wasm"))`, so Windows builds embed the database and Linux builds do
    not. A Windows release carries the database of its build; new rules arrive with the next release.
  - `tz-system` finds the OS zone. `stats_daily` does not need it: the page sends the zone. The v2 importer does
    ([ADR 0027]): it reads a `lastPlayDate` with no UTC offset as local time of this PC. Tests use it too.
  - `tzdb-concatenated` (Android) and `tz-fat` are left off. They add nothing on our platforms.
- `jiff` 1.x needs Rust 1.85; the workspace uses 1.88.
- A Linux system without `/usr/share/zoneinfo` (a very small container) has no zones. `stats_daily` then refuses every
  zone with `validation.invalid`. No desktop distribution that runs a WebKitGTK app ships without it, so the core does
  not bundle a fallback.

### What a day is

- A day `D` in zone `Z` is the half-open interval `[start(D), start(D + 1))`.
- `start(D)` is the first instant whose local date in `Z` is `D`. That is local 00:00 when it exists. When 00:00 falls
  in a DST gap (Santiago in September), it is the first instant after the gap (01:00). When 00:00 occurs twice (a fold
  at midnight), it is the first of the two. In `jiff` 1.x, `Date::to_zoned_datetime(tz)` gives exactly this, through
  its "compatible" rule (`ZonedDateTime::start_of_day` documents the São Paulo case, where a day starts at 01:00).
  The core uses it and does not compute day starts itself.
- A day is therefore 23 h, 24 h or 25 h long (or 23.5 h and 24.5 h in Lord Howe). Nothing assumes 86 400 s.

### How a session is split

- A session is the half-open interval `[started_at, ended_at)` in milliseconds. Its share of day `D` is the length of
  its intersection with day `D`, in milliseconds. A session that ends exactly at `start(D)` adds nothing to `D`.
- A session from 22:00 to 03:00 adds 2 h to its first day and 3 h to the next. A session of many days adds a full
  day (23, 24 or 25 h) to each day in between.
- The values are summed per day in milliseconds and returned in milliseconds. The UI rounds only when it shows them.
  The sum of all days equals the total length of the sessions inside the range, with no rounding loss.
- **Running sessions count up to now.** A running session (`ended_at IS NULL`) counts as `[started_at, now)`, with
  `now` read once per query, and the response carries that `now` as `as_of`. The UI fetches again on
  `session-started`, `session-ended`, `games-changed` and `core-resync`, and once a minute while a session runs. The alternative,
  counting only ended sessions as the `game_totals` view does and letting the UI add the running time, does not work
  across midnight: the UI cannot split the running time between yesterday and today without the zone rules. A session
  that the tracker holds in memory and has not written yet ([ADR 0013]) is not counted; it is at most
  `tracking.min_session_s` long.
- `imported_seconds` never counts in a day ([ADR 0009]). The imported last session counts like any other session.
- Sessions of soft-deleted games do not count, as in the library.

### Commands

- `stats_daily(from, to, time_zone, game_id?)` returns `{ as_of, days: [{ date, ms }] }`. `from` and `to` are civil
  dates (`YYYY-MM-DD`), both included. `days` has one entry for each date from `from` to `to`, in order, also for
  days with no playtime (`ms = 0`). Without `game_id` it sums every game that is not deleted.
- `stats_totals()` returns the all-time totals from the `game_totals` view for every game that is not deleted, and
  their sum: `{ total_seconds, session_seconds, imported_seconds, games: [{ game_id, total_seconds,
  session_seconds, imported_seconds }] }`. Like the view, it counts ended sessions only, and the UI adds the running
  time from its clock, as the library cards do. A total has no day boundary, so the problem above does not apply.
- The UI sends the zone it gets from `Intl.DateTimeFormat().resolvedOptions().timeZone`. Both WebView2 and WebKitGTK
  give an IANA name there.

### Input checks

All of these give `validation.invalid` with the field name in the details:

- `from` and `to` must be valid dates in the exact form `YYYY-MM-DD` (no time, no offset, no week dates).
- `from <= to`, and the range is at most **366 days**, both ends included. A year view in a leap year needs 366 bars,
  and a longer range would need a coarser chart (weeks or months), which M3 does not have. The cap keeps a query from
  a hostile page small: one pass over the sessions in the range and at most 366 results.
- `time_zone` is 1 to 64 ASCII characters from `A-Z a-z 0-9 _ + - /`, with no `..` and no leading `/`, and must name
  a zone in the database (`jiff::tz::db().get`). The character check runs first, so no name reaches the database
  lookup that could look like a file path. POSIX TZ strings (`EST5EDT,M3.2.0,M11.1.0`) and fixed offsets (`+02:00`)
  are refused; `UTC` is allowed.
- `game_id`, when given, must name an existing game (`game.not_found`). A deleted game is allowed, so a later trash
  view can show its history.

### Tests

Pure tests of the split, with zones from the database, cover at least:

| Case                                                        | What it checks                                          |
|-------------------------------------------------------------|---------------------------------------------------------|
| `Europe/Berlin`, last Sunday of March and of October         | 23 h and 25 h days; a session across 02:00–03:00         |
| `America/New_York`, second Sunday of March, first of November | The same on the other side of the Atlantic            |
| `America/Santiago`, the September change                    | A date with no 00:00 starts at 01:00; nothing is lost    |
| `America/Santiago`, the April change                        | The 25 h day before a midnight fold                      |
| `Australia/Lord_Howe`, both changes                         | 30-minute changes: 23.5 h and 24.5 h days                |
| A session from 22:00 to 03:00 local                         | 2 h and 3 h                                              |
| A session that crosses midnight and a DST change            | Each part goes to the right day, the sum is exact        |
| A session of several days                                   | Each full day gets its whole length (23, 24 or 25 h)     |
| A session that ends exactly at a day start                  | Half-open: nothing on the next day                       |
| A running session                                           | Counted up to `as_of`                                    |
| Range of 366 and 367 days, `from > to`, bad dates and zones | The input checks, including `../etc`, `Europe/Nowhere`, a 65-character name and a POSIX TZ string |

## Consequences

- Linux builds stay small and follow the OS's time zone updates. Windows builds carry the compressed database
  (`jiff-tzdb`; the package that adds the crate notes the size it adds to the installer) and follow the database of
  their release.
- The chart is correct on DST days and in zones whose change falls at midnight. The UI does no time zone arithmetic.
- The sum of a range equals the sum of its sessions, so the chart and the totals agree on ended sessions.
- A stats page left open shows a running session at most a minute late.
- If the webview and the core ever disagree about a zone name, the core refuses it and the stats page shows the
  error. No silent fallback to UTC hides the problem.

[ADR 0007]: 0007-polling-tracker-timestamp-sessions.md
[ADR 0009]: 0009-legacy-import-v2-only-with-last-session.md
[ADR 0013]: 0013-sessions-written-at-minimum-length.md
[ADR 0027]: 0027-v2-importer-in-m3.md
