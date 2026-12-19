# 0051: The M6 security review: Change address as a new pairing, the bearer CSRF exemption only on bearer routes, SGDB names on verified catalog rows, limits on catalog growth, and native dialogs for lost changes

**Status:** Accepted (2026-12-19)

## Context

A security review of the whole M6 diff (pairing, the sync API, the SGDB proxy part, the desktop connect flow and sync
worker, and both UIs) found no way to redeem a code or a refresh token without its secret, to read or change another
user's data, or to make the desktop open an address that the user did not confirm when connecting. The rotation,
the encrypted grace row, theft detection and the ownership scoping held. It found these gaps:

- **H1, Change address leaked the access token.** `cloud_account_change_url(url)` took an address from the page,
  checked `server-info` there, and then sent `GET /api/v1/devices/me` with the bearer token to it, to prove that it was
  the same server. No native dialog was shown. A script in the webview could name an attacker's HTTPS server that
  forwards to the real one: the attacker got a working access token, the device ID matched, and the desktop stored the
  attacker's address. Every later refresh then sent the refresh token there. This broke the rule of
  [desktop.md § Webview hardening] that tokens never leave Rust except to the stored server address.
- **L1, the bearer CSRF exemption undid [ADR 0042] L3.** [ADR 0043] skipped the CSRF check for any `/api` request with
  `Authorization: Bearer` and no `Cookie`. A DNS-rebinding page can add a made-up bearer header and leave out cookies,
  so its `POST /api/v1/auth/login` and `/auth/register` passed the check again from inside the LAN.
- **L2, a squatted catalog row became verified with a made-up name.** A device could send real SGDB IDs that no one had
  used yet, with names of its choice, after spending the 10 s lookup budget of [ADR 0045] on junk IDs. The rows were
  made unverified from the sent names. The hourly job then verified them and kept the names, so [ADR 0045]'s argument
  that an unverified row gains nothing failed once the row was verified.
- **L3, unbounded catalog growth and a hogged SGDB gate.** Each resolve item with a new SGDB ID made a global catalog
  row, with no limit per user. Lookups made by `games:resolve` and `:map` did not count against the per-user SGDB
  limit, so one device could fill the global upstream limit of 2 a second, and other users' searches got `sgdb.busy`.
- **Hardening:**
  - The consent page kept a pending authorize request in `sessionStorage` for the life of the tab, also across a
    logout and another user's login.
  - The loopback listener failed the pairing after 64 connections in its lifetime, so a web page that probes
    `127.0.0.1` ports could end a pairing.
  - **Forget server** and the replace step of an `other_user` pairing delete the account with its waiting changes,
    behind a confirmation in the page only. A script could lose the user's unsynced changes.
  - The totals behind `GET /api/v1/stats/games` and `GET /api/v1/user-games/{id}` read all of the user's sessions on
    every request.

Items marked (lead) were decided by the lead engineer after the review, with the reason.

## Decision

### H1: Change address is a new pairing

- (lead) `cloud_account_change_url(url)` claims the dialog slot, normalizes the address (HTTPS only), checks
  `server-info` there without any token, and shows a native confirmation that names the old and the new origin. Only
  after the user confirms does it run the normal pairing flow at the new origin, with `previous_device_id` set to the
  current device, so device succession ([ADR 0043]) keeps the history when it is the same server and user. The
  account's `server_url` and its refresh token change only after a successful token exchange. A different remote user
  takes the `other_user` path of a connect. The result is the connect outcome.
- No token or secret is ever sent to an address other than the stored `server_url`. Reason: proving "the same server"
  by sending the token leaks the token to whoever answers. A server identity field in `server-info` would not help
  either: a forwarding proxy copies it. A new sign-in in the browser is proof that the user means it.

### L1: the exemption applies only to bearer routes

- (lead) The CSRF check skips a request with a bearer header and no `Cookie` only on routes whose extractor accepts a
  bearer token (`AuthDevice` or `AuthAny`). Login, register, setup, logout and every cookie-only route keep the full
  check of [ADR 0038] and [ADR 0042], whatever headers the request carries. Reason: the exemption exists because a
  browser cannot send a bearer header across sites; on a route that never reads one, it only opens the L3 hole again.

### L2: a verified catalog row carries SGDB's name

- (lead) When the verification job, or any later successful lookup, verifies a `games` row, it sets the name and the
  release year from SGDB. The user's own name stays in `user_games.display_name`. Reason: a verified row is shared;
  its name must come from SGDB, never from the first device that sent the ID.

### L3: limits on catalog growth and on the SGDB gate

- (lead) Upstream lookups made by `games:resolve` and `:map` count against the per-user SGDB limit of [ADR 0046]. When
  the user's budget is spent, the item takes the existing "cannot answer now" path: the row is made unverified, and
  the job checks it later. It is never rejected.
- (lead) Each user may create at most 200 new catalog rows an hour, with a burst of 400. When the limit is reached,
  the request stops at that item and answers `429 rate_limited` with `Retry-After`. The items before it stay committed;
  resolve is idempotent, so the desktop's retry goes on from there. Reason: an honest first sync of a large library
  fits in the burst, and one account can no longer flood the shared catalog or the admin's SGDB key.

### Hardening

- (lead) The consent page stores a timestamp with the pending request and drops a request older than 10 minutes, the
  lifetime of the desktop's loopback listener. Logout clears it.
- (lead) The loopback listener caps concurrent connections, not the total: extra connections are closed at once, and
  the cap never fails the pairing. It listens until the matching request or the 10-minute lifetime.
- (lead) **Forget server** (`cloud_forget`) and the replace step (`cloud_connect_replace(true)`) ask in a native
  dialog in the shared slot, which names the server and the number of waiting changes, like a purge. **Disconnect**
  keeps the confirmation in the page, because it keeps every change.
- (lead) The totals that read all of a user's sessions stay as they are in M6. They read only the user's own data,
  under the general rate limit. The rollup table of M8 replaces them; the question is in
  [open-questions.md](../open-questions.md).
- Two desktop commands that the UI needed were added in the same round: `cloud_connect_cancel()`, which ends a pairing
  that waits for the browser, and `cloud_game_mapping(game_id)`, which the game page uses to show the mapped game.

## Consequences

- A script in the webview can no longer get a token sent to an address of its choice, or make the desktop store one.
  Changing the address of a server means signing in again in the browser.
- A DNS-rebinding page gets nothing from a fake bearer header.
- Shared stats in M8 start from catalog names that come from SGDB.
- A very large first sync of new SGDB IDs on a server without a key can wait on the hourly limit. The desktop retries
  on its own.
- A pending consent request cannot come back after 10 minutes or after a logout.

[ADR 0038]: 0038-web-sessions-csrf-and-permission-checks.md
[ADR 0042]: 0042-m5-security-review-decisions.md
[ADR 0043]: 0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
[ADR 0045]: 0045-game-identity-and-mapping.md
[ADR 0046]: 0046-sgdb-proxy-search-and-game-lookup-in-m6.md
[desktop.md § Webview hardening]: ../architecture/desktop.md#webview-hardening
