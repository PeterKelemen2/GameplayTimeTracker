# 0048: The M6 web UI: read-only games, sessions and stats in the browser's time zone, the devices page, and the consent page

**Status:** Accepted (2026-12-18), amended by [ADR 0051](0051-m6-security-review-decisions.md)

## Context

M6 puts synced data on the server, and the roadmap gives the web UI games, sessions, stats and devices
([roadmap](../roadmap.md#m6-pairing-and-session-sync)). Pairing also needs a consent page ([ADR 0043]). Open points:
whether the user can change games and sessions in the browser, where daily totals are computed and in which time zone,
the APIs behind the pages, and the pages themselves.

Items marked (lead) were decided by the lead engineer during the M6 implementation planning, with the reason. The
other items were decided by the project owner or come from the docs.

## Decision

### Scope

- Games, sessions and stats are read-only in the web UI. Only the devices page writes: rename, the upload and download
  permissions, and revoke, with a confirmation in the page.

### Stats

- The server computes daily totals in the IANA time zone that the request sends (`tz`), with the DST rules of
  [ADR 0022], from `game_sessions`. The rollup table is M8.
- The page draws the SVG chart of [ADR 0023], with no chart library.
- (lead) The server uses `jiff` with its bundled time zone database. Reason: the distroless image has no
  `/usr/share/zoneinfo`. An unknown zone is `422 validation.failed`, with the field code
  `validation.time_zone_unknown`.
- (lead) **Totals per user game** count the user's own sessions of every visibility (these are the user's own stats).
  Overlapping intervals are merged across devices and sources, and the overlap goes to tracked, then manual, then
  imported ([ADR 0010]). The all-time total adds the imported offsets. The answer has a breakdown by source. Reason:
  the same rule as the rankings of [cloud.md § Rankings], without the visibility filter, so the user's numbers and the
  public numbers differ only by private play.

### APIs

(lead) All need the cookie session. Every query is scoped by the user, and each route has an ID-guessing test:
another user's ID is `404`. Reason: the rule of [cloud.md § Roles and permissions].

| Route                                              | Answer                                                                 |
|----------------------------------------------------|------------------------------------------------------------------------|
| `GET /api/v1/user-games/{id}`                      | The user game, with its totals                                         |
| `GET /api/v1/sessions?user_game_id=&before=&limit=` | Sessions, newest first, at most 200, keyset paging on `started_at`    |
| `GET /api/v1/stats/daily?from=&to=&tz=`            | Seconds per day and per game; dates `YYYY-MM-DD`, at most 366 days     |
| `GET /api/v1/stats/games?tz=`                      | Totals per game                                                        |

The devices routes are those of [ADR 0043]. `GET /api/v1/user-games` is in [ADR 0045].

### Pages

| Page            | Path               | What it holds                                                                         |
|-----------------|--------------------|---------------------------------------------------------------------------------------|
| Games           | `/games`           | The user games, with total and last played, and an identified badge                   |
| Game            | `/games/:id`       | The totals with the breakdown by source, and the game's sessions                      |
| Sessions        | `/sessions`        | All sessions, paged, with a game filter                                               |
| Stats           | `/stats`           | A range of 7, 30 or 90 days, a stacked daily chart, and the totals per game           |
| Devices         | `/devices`         | The devices, with rename, the two permission toggles, and revoke                      |
| Consent         | `/oauth/authorize` | "Connect <device name>?", with the name editable, the redirect host shown as "this computer", **Approve** and **Deny** |

- `/` goes to `/games`. The header gets the links Games, Sessions, Stats and Devices.
- The consent page follows [ADR 0043]: it sends the decision with `fetch` and the CSRF header, and goes to the
  `redirect_to` that the server built. A visitor who is not logged in comes back through `sessionStorage`; the stored
  request expires after 10 minutes and a logout drops it ([ADR 0043]).
- The types come from `protocol` through the existing specta bindings ([ADR 0041]).

## Consequences

- A user sees the synced history, totals and stats in the browser, in the browser's own time zone, but changes games
  and sessions only on the desktop, which is the source of truth ([sync.md](../architecture/sync.md#principles)).
- Stats read `game_sessions` directly until M8 adds the rollup. For one user's own data this is small enough.
- A device can be renamed, limited or revoked from the browser. The permissions take effect in M7.

[ADR 0010]: 0010-rankings-count-every-source.md
[ADR 0022]: 0022-time-zones-and-dst-for-stats.md
[ADR 0023]: 0023-stats-chart-svg-without-a-library.md
[ADR 0041]: 0041-the-m5-web-ui.md
[ADR 0043]: 0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
[ADR 0045]: 0045-game-identity-and-mapping.md
[cloud.md § Rankings]: ../architecture/cloud.md#rankings
[cloud.md § Roles and permissions]: ../architecture/cloud.md#roles-and-permissions
