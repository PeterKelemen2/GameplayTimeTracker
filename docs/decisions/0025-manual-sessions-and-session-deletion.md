# 0025: Manual sessions, the overlap rule, and deleting sessions

**Status:** Accepted (2026-12-16), amended by [ADR 0047](0047-session-sync-outbox-worker-batch-api-tombstones.md)

## Context

v2 let the user edit a game's total playtime. The rewrite replaces that with manual sessions and session deletion
([desktop.md § Manual sessions](../architecture/desktop.md#manual-sessions)): totals always equal the sum of the
sessions plus `game.imported_seconds` ([ADR 0009]). The core refuses a manual session that overlaps an existing
session of the same game, so an hour never counts twice on one PC ([ADR 0010]).

Three things make the overlap check harder than one SQL query:

- A running session has a row with `ended_at = NULL`. It covers the time up to now.
- Before a session reaches `tracking.min_session_s`, it exists only in the tracker's memory ([ADR 0013]). It has no
  row yet, but it will get one with its original `started_at`.
- The tracker and the IPC command run at the same time. A check that reads the database, followed by an insert, can
  miss a session that the tracker starts or writes in between.

## Decision

### Commands

- `sessions_list(game_id, before?)` returns the sessions of a game, newest first, at most 200, with the running one
  (`ended_at = null`) first. `before` (a `started_at`) pages back. It works for soft-deleted games too.
- `sessions_add_manual(game_id, started_at, duration_s)` adds a session with `source = 'manual'`,
  `ended_at = started_at + duration_s × 1000`, `last_activity_at = ended_at` and `visibility = 'public'`. It returns
  the session.
- `sessions_delete(id)` deletes one session of any source.

### Bounds of a manual session

All give `validation.invalid` with the field in the details:

- `duration_s` is a whole number from 1 to 604 800 (7 days). Seven days is the cloud's limit for any session
  ([sync.md § Sessions](../architecture/sync.md#sessions)), so a manual session always syncs.
- `started_at` is not before 2000-01-01T00:00:00Z, the cloud's lower bound.
- The session may not end in the future: `ended_at <= now`, with `now` read by the core. There is no grace period;
  the overlap protocol below depends on it. The UI offers start times in whole minutes in the past, so a normal entry
  never hits the bound.
- The game must exist and not be deleted (`game.not_found`). Adding playtime to a hidden game is never what the user
  wants.

### The overlap rule

- Sessions are half-open intervals `[started_at, ended_at)`. Two sessions overlap when each starts before the other
  ends. A session that ends exactly when another starts does not overlap it.
- The check covers sessions of the **same game** only, of **any source**: tracked, manual and imported. Different
  games may run at the same time.
- A running row counts as `[started_at, ∞)`. Because a manual session ends no later than now, that is the same as
  `[started_at, now)`.
- **The tracker's unwritten sessions count too.** The tracker publishes them in a small list that the core shares
  with it (`UnwrittenSessions`, behind a `std::sync::Mutex`): each entry has the session ID, the game, `started_at`
  and, once known, `ended_at`.
  - In each poll, the tracker takes the lock, reads the wall clock, runs the state machine and updates the list, then
    releases the lock. A session enters the list in the poll that starts it.
  - A session leaves the list only after the database holds its row with its end, or when the tracker drops it as
    too short. A start or an end that failed and waits in the tracker's retry queue keeps it in the list.
  - `sessions_add_manual` takes the same lock, reads `now`, checks the bounds, copies the list and releases the lock.
    Then one SQL statement checks the database for an overlapping row and inserts the session only if there is none,
    as `start_tracked` does.
- **Why there is no race.** Either the tracker started the session before the manual command read `now`, and then
  the session is in the copied list (or, if it already left the list, its row is in the database before the SQL
  statement runs); or it started after, and then its `started_at` is not before `now`, which is not before the manual
  session's end, so they cannot overlap. Neither side waits on the other for longer than a state machine step, and no
  lock is held across an `await`.
- A wall clock that is set back between the two can still let an overlap through. That needs a clock change in the
  same second as the click. The cloud merges overlaps in its rollup anyway ([ADR 0010]), so the core accepts this.
- `start_tracked` does not check for manual sessions; the protocol above makes the check unnecessary.
- An unwritten session that the tracker later drops as too short still blocks a manual session while it is in the
  list. The user can try again a few seconds later.

### The error

An overlap is `session.overlap` (a new code). The message says which session is in the way, and the details carry
`{ session_id, started_at, ended_at, source }` of the first overlapping session by `started_at`. `ended_at` is
`null` for a running or unwritten session. The UI shows the times in the user's zone, so the user can find the session
in the list and delete it, or choose another time.

### Deleting

- `sessions_delete` refuses a running session with `session.running` (a new code). The tracker owns it, and would
  write its heartbeat and its end to a row that no longer exists. An unwritten session has no row, so its ID gives
  `session.not_found`.
- Any ended session can be deleted, of any source, also the imported last session. Deleting the imported session does
  not move its time into `imported_seconds`; the user deleted that time.
- Sessions of a soft-deleted game can be deleted. The game page cannot reach them today, but a later trash view can,
  and deleting history is a cleanup the user may want before a purge.
- There is no undo. The UI asks for a confirmation in the page before it calls the command; the page's own dialog is
  enough, because a hostile page could delete sessions directly anyway, and a session holds no path or program.

### Events

- After a manual session is added or a session is deleted, the core emits `games-changed` with the game's ID. The
  library and the game page already reload the game and its total on that event, and the stats page fetches its data
  again. No new event is needed.
- Neither command emits `session-started` or `session-ended`. Those mean "the tracker saw a game start or stop", and
  the live clocks listen to them.

### The invariant

For every game, at every moment, `game_totals.total_seconds` equals the milliseconds of its ended sessions, summed
and divided by 1000, plus `imported_seconds`. The view computes it, so adding or deleting a session keeps it without
any other write. A property test adds and deletes random sessions and compares the view with the sum.

## Consequences

- One PC never counts the same minute of one game twice, whatever the source, also while the game is running.
- The tracker gains a shared list and one lock per poll. It still knows nothing about the database or manual
  sessions.
- A user who forgot to start GTT can add the time afterwards. A manual session cannot reach into a session that still
  runs; the user adds it after that session ends, or with an earlier end.
- Deleting a session cannot be undone. From M6, a delete also sends a tombstone to the cloud
  ([sync.md § Sessions](../architecture/sync.md#sessions)); sessions deleted before an account is connected are
  simply gone.

[ADR 0009]: 0009-legacy-import-v2-only-with-last-session.md
[ADR 0010]: 0010-rankings-count-every-source.md
[ADR 0013]: 0013-sessions-written-at-minimum-length.md
