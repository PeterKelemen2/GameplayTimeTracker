# 0007: Polling tracker; sessions stored as timestamps

**Status:** Accepted (2026-12-14)

## Context

v2 woke up every second, listed all processes and incremented counters. It also persisted totals on a timer. Time
was lost or doubled around crashes and sleep, and the storage was complicated.

## Decision

- Poll the process list every 2 s (configurable), using a cheap `sysinfo` refresh.
- A session is a row with `started_at` and `ended_at`. Durations are computed, never accumulated.
- A heartbeat (`last_activity_at`, every 30 s) supports crash recovery.
- Sleep is detected from gaps between polls, and the gap is never counted.
- The UI's clock runs on the client and starts and stops on `session-started` and `session-ended` events.
- Event-driven process notification (ETW or WMI on Windows, netlink on Linux) was rejected. It needs elevated rights
  or a lot of platform code, and saves little over a 2 s poll.

## Consequences

- Session start and end are accurate to one poll interval, about 2 s.
- No per-second database writes.
- Stats split sessions at local midnight when the query runs. The v2 rule that carried time past 24 h over to the
  next day is gone.
