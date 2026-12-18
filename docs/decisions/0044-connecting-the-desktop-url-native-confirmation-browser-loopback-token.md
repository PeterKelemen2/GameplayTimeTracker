# 0044: Connecting the desktop: the server URL, a native confirmation, the browser opened from Rust, the loopback listener and the stored token

**Status:** Accepted (2026-12-18)

## Context

[sync.md § Connecting] says what the desktop does before and after pairing: it normalizes the URL, calls
`server-info`, checks the versions, shows the plain-HTTP warning, runs the PKCE pairing of [ADR 0043] and stores the
refresh token in the OS credential store. M6 builds it.

Open points: the exact URL rules, how many servers the UI connects to, and how the desktop opens the authorize page.
[ADR 0033] lets the page open only a fixed list of GitHub addresses, chosen by ID, and only Rust opens them. The
authorize page is on the user's own server, at an address that the user types. The page must not get a way to open an
address of its choice. Further points: the loopback listener's limits, where the refresh token lives, what Disconnect
keeps, and what happens when the desktop pairs again.

Items marked (lead) were decided by the lead engineer during the M6 implementation planning, with the reason. The
other items were decided by the project owner or come from the docs.

## Decision

### One server in the UI

The UI connects to one account in M6. The schema and the outbox stay keyed by `cloud_account_id`, so a later version
can allow more. Only one `cloud_accounts` row may exist in M6: connecting to a different server needs **Forget
server** first (`cloud.account_exists`).

### The server URL

(lead) `desktop-core` normalizes the text that the user typed. Reason: one Rust function decides what a valid server
address is, and the page cannot bypass it.

- Trim. At most 2048 characters.
- No scheme: `https://`. Only `http` and `https`. The desktop never falls back to `http` on its own.
- User info (`user:pass@host`): `cloud.url_invalid`. A query or a fragment is refused too.
- (lead) A path other than `/` is refused. Reason: the server serves from the root, its cookies use `Path=/` and the
  `__Host-` prefix, and its SPA routes start at `/`; base paths are not supported.
- The host is lower-cased (IDNA through the `url` crate), the default port is left out, and the address is stored
  without a trailing slash.

### The server-info check

- The desktop fetches `<url>/api/v1/server-info` with a 10 s timeout, a 64 KiB cap and no redirects. The answer must
  parse as `protocol::ServerInfo`.
- (lead) `ServerInfo` gets `api_version: u32`. M6 is `1`; the serde default is `0`, so an M5 server reads as `0`. The
  desktop supports exactly `api_version == 1`: lower is "server too old", higher is "server too new". Reason: the
  server version says nothing about the API's shape, and an explicit number lets either side change it.
- The desktop's own version must be at least `min_desktop_version` ("desktop too old").
- `setup_required = true`: "the server has no admin yet". The registration mode is shown.

### The native confirmation, and the browser opened from Rust

(lead) This amends [ADR 0033] with a second, fixed kind of address. Reason: the page must not be able to open an
address, a query or a scheme of its choice, and the user must see which server the browser goes to.

```mermaid
sequenceDiagram
    autonumber
    participant P as Page
    participant R as Rust (desktop-core and shell)
    participant S as Server
    participant B as Browser
    P->>R: cloud_connect_begin(typed text, device name)
    R->>R: normalize the URL
    R->>S: GET /api/v1/server-info
    S-->>R: ServerInfo
    R->>R: native dialog names the origin<br/>(plus the plain-HTTP warning for http)
    Note over R: the user confirms
    R->>R: build <origin>/oauth/authorize?… from the stored URL
    R->>B: open it with the opener plugin
```

- The page sends only the text the user typed, once, to `cloud_connect_begin(url, device_name)`.
- Rust normalizes it, calls `server-info`, and shows a **native confirmation dialog** in the shared dialog slot
  ([desktop.md § Webview hardening]). The dialog names the origin. For `http` it carries the plain-HTTP warning of
  [ADR 0003], and confirming it records `plain_http_acknowledged`.
- Only after the user confirms does Rust build `<origin>/oauth/authorize?…` from the normalized URL that it holds, and
  open it with the opener plugin, from Rust. The page never sends the authorize address and cannot choose its query.
- A new pairing after `needs_reauth` uses the stored URL. It skips the dialog only when the scheme and the origin are
  unchanged.
- Browser opens share the rate limit of [ADR 0033]: one a second, 10 in 10 minutes.

### The scheme pin

- An account paired over `https` refuses `http` for the same host (`cloud.scheme_downgrade`).
- (lead) Moving an `http` account to `https`: **Change address** in Settings → Cloud runs
  `cloud_account_change_url(url)`. It accepts only `https`, checks `server-info`, and calls `GET /api/v1/devices/me`
  with the current token over the new address. It changes `server_url` only when the answer names the same device ID.
  Reason: the new address must be the same server, proven with a token that only that server accepts.

### PKCE and the loopback listener

- The verifier is 32 random bytes, base64url (43 characters). The challenge is S256. `state` is 32 random bytes,
  base64url.
- The listener binds `127.0.0.1`, port 0, only. `redirect_uri = http://127.0.0.1:<port>/cb`.
- (lead) It reads at most 8 KiB of request head, with a 5 s timeout per connection. Reason: a local process cannot
  hold the listener with a slow or endless request.
- It accepts exactly one `GET /cb` whose `state` matches, compared in constant time. (lead) Any other request gets a
  static `404` and does not stop the listener. Reason: a browser's favicon request, or a local scan, must not end the
  pairing.
- It closes after the match, or after 10 minutes; pairing then fails with `cloud.pairing_timeout`.
- It answers a static HTML page that never echoes the query.
- `error=access_denied` with the right `state` ends the pairing as cancelled.

### After the callback

- The desktop calls `POST /oauth/token`. Then, in one SQLite transaction, it creates or updates `cloud_accounts`:
  `status = active`, `remote_user_id`, `remote_device_id`, `display_name` from the user, and `server_url`.
- The refresh token goes to the `secrets` module under the entry name `cloud_refresh.<cloud_account_id>`, with the same
  credential store and Linux fallback file rules as the SGDB key. The UI shows the same "stored in a file" warning
  when the token is in the fallback file. The access token stays in memory.
- **No token or secret crosses IPC.** Commands return status objects only.

### The device name

The device name defaults to the host name. The user can edit it in Settings → Cloud before connecting (1 to 64
characters, the server's rules). The page passes it with `cloud_connect_begin`, and Rust sends it to the server as
`device_name`. The consent page lets the user edit it
again.

### Disconnect, connecting again, and Forget server

- **Disconnect** calls `DELETE /api/v1/devices/me` (best effort, 10 s), deletes the stored token, and sets
  `status = disconnected`. Mappings and outbox rows stay.
- (lead) While the account is disconnected, nothing new is written to the outbox, except the tombstones of local
  session deletes ([ADR 0047]). Reason: a disconnected account syncs nothing, but a session that reached the server
  earlier must not stay there after the user deletes it.
- (lead) **Connecting again** to the same server sends `previous_device_id`, so the server moves the old device's
  data to the new one (device succession, [ADR 0043]), and the desktop keeps its mappings. If the new pairing is for a
  different remote user, the desktop first deletes the old account row (with its mappings and outbox, by cascade),
  after a confirmation in the page that names the number of waiting changes. Reason: changes queued for one user must
  never reach another.
- (lead) **Forget server** (only when the account is disconnected or `needs_reauth`) deletes the account row with its
  mappings and outbox. Reason: Disconnect keeps what a later reconnect needs; Forget is the explicit way to drop it.

## Consequences

- A script in the page can make the desktop open only the authorize page of a server that the user confirmed in a
  native dialog, and at most once a second. It cannot choose the address, the query or the scheme.
- A server behind a path prefix (`https://host/gtt/`) cannot be used. The operator gives it its own host name or port.
- A desktop and a server with different `api_version`s refuse to sync and say which side is too old.
- The refresh token is as safe as the SGDB key: in the OS credential store, or in a `0600` file on Linux with a
  warning.
- Reconnecting to the same server keeps the synced history attached to the desktop. Switching to another server needs
  Forget server first.

[ADR 0003]: 0003-plain-http-allowed.md
[ADR 0033]: 0033-external-links-through-fixed-link-ids.md
[ADR 0043]: 0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
[ADR 0047]: 0047-session-sync-outbox-worker-batch-api-tombstones.md
[desktop.md § Webview hardening]: ../architecture/desktop.md#webview-hardening
[sync.md § Connecting]: ../architecture/sync.md#connecting
