# 0013: A tracked session is written once it reaches the minimum length

**Status:** Accepted (2026-12-15)

## Context

[desktop.md § Session state machine](../architecture/desktop.md#session-state-machine) said two things that cannot
both hold:

- On the first poll that matches a game, the tracker inserts a `game_session` row and emits `session-started`.
- Sessions shorter than `tracking.min_session_s` (default 10 s) stay in memory only and are never written.

A row written on the first poll would have to be deleted again when the session turns out short, and the UI, the
crash recovery and (later) the sync outbox would all see a session that then disappears.

## Decision

- On the first matching poll, the tracker starts the session **in memory only**. It records `started_at` from the
  wall clock and the start point on the clock that stops during suspend.
- When the session has lasted `tracking.min_session_s`, the tracker inserts the row with the original `started_at`,
  `last_activity_at` set to that moment and `ended_at = NULL`, then emits `session-started`.
- A session that ends earlier is dropped. Nothing is written and no event is sent.

## Consequences

- No event or row ever refers to a session that does not exist.
- The UI clock appears up to `min_session_s` after the game starts, already showing that much time, because it shows
  `now - started_at`.
- A crash within the first `min_session_s` of a session loses that time. That is at most the minimum length, which is
  noise by definition.
