# 0043: Desktop pairing on the server: the OAuth endpoints, devices, refresh rotation with an encrypted retry grace, bearer auth and revocation

**Status:** Accepted (2026-12-18), amended by [ADR 0051](0051-m6-security-review-decisions.md)

## Context

[cloud.md § Desktop pairing] describes desktop pairing in outline: OAuth 2.0 authorization code with PKCE, a loopback
redirect, opaque tokens stored as hashes, refresh rotation by compare-and-swap, a 2-minute retry grace and replay
detection. M6 builds it ([roadmap](../roadmap.md#m6-pairing-and-session-sync)). [ADR 0038] promised that M6 exempts
bearer requests from the CSRF check, and [ADR 0039] that `/oauth/token` gets its own rate limit.

Open points: how long a device session lasts, where the server keeps the new token pair during the retry grace when
more than one replica can run, the exact routes and their checks, what happens to a device's data when the same
desktop pairs again, which routes accept a bearer token, and what revokes a device.

Items marked (lead) were decided by the lead engineer during the M6 implementation planning, with the reason. The
other items were decided by the project owner or come from the docs.

## Decision

### Lifetimes

- **A device session lasts 90 days, sliding.** `auth_sessions.expires_at = now() + 90 days` at pairing and on every
  refresh. A desktop that syncs at least once in 90 days never needs to pair again.
- **An access token lasts 15 minutes** (`access_expires_at`).

### The authorization step

```mermaid
sequenceDiagram
    autonumber
    participant D as Desktop
    participant B as Browser (consent page)
    participant C as Cloud
    D->>B: open /oauth/authorize?… (from Rust)
    B->>C: GET /oauth/authorize
    C-->>B: index.html (the SPA)
    Note over B: not logged in: store the query in<br/>sessionStorage, log in, come back
    B->>C: POST /api/v1/oauth/authorize (fetch, cookie, CSRF header)
    C-->>B: 200 { redirect_to }
    B->>D: location.assign(redirect_to): GET http://127.0.0.1:PORT/cb?code=…&state=…
    D->>C: POST /oauth/token (code, code_verifier, redirect_uri)
    C-->>D: TokenResponse
```

- **`GET /oauth/authorize`** serves the SPA (`index.html`), as any unknown `GET` does today. The SPA's consent page
  reads the query: `response_type`, `client_id`, `redirect_uri`, `code_challenge`, `code_challenge_method`, `state`
  and `device_name`.
- **`POST /api/v1/oauth/authorize`** takes the decision. It needs the cookie session and passes the CSRF check. It uses
  `AuthUser`, so a user with `must_change_password` gets `403 auth.password_change_required`. Body:
  `{ client_id, redirect_uri, code_challenge, code_challenge_method, state, device_name, decision }`, with `decision`
  `approve` or `deny`.
  - The server checks every field. An invalid `client_id` or `redirect_uri` gets `422 validation.failed`, and the page
    shows an error and never redirects (RFC 6749 §4.1.2.1).
  - **Approve** creates the code and answers `200 { redirect_to }`, with
    `redirect_to = <redirect_uri>?code=…&state=…`. **Deny** answers `redirect_to = <redirect_uri>?error=access_denied&state=…`.
  - (lead) The server builds `redirect_to`, with correct URL encoding, and the page only calls
    `location.assign(redirect_to)`. The page never builds the redirect address. Reason: one place, in Rust, encodes
    the query, and the server has already checked the target.
- **Field rules:**

  | Field                   | Rule                                                                                         |
  |-------------------------|----------------------------------------------------------------------------------------------|
  | `response_type`         | `code`. The page checks it; the server does not receive it                                   |
  | `client_id`             | `gtt-desktop`                                                                                |
  | `redirect_uri`          | exactly `http://127.0.0.1:<port>/cb` or `http://[::1]:<port>/cb`; port 1 to 65535, decimal, no leading zeros; no query, no fragment, no user info |
  | `code_challenge_method` | `S256`, required                                                                             |
  | `code_challenge`        | exactly 43 base64url characters                                                              |
  | `state`                 | 16 to 128 characters of the base64url alphabet                                               |
  | `device_name`           | 1 to 64 characters after trim and NFC; no control or format characters (the display-name rules of [ADR 0042]) |

- **Login first.** When the visitor is not logged in, the consent page stores the full authorize query in
  `sessionStorage` (key `gtt.oauth.pending`), sends the visitor to `/login`, and after the login returns to
  `/oauth/authorize` with the stored query. A user with `must_change_password` changes the password first, then
  returns. (lead) There is no `next=` parameter. Reason: a return address in the URL is the classic open redirect;
  `sessionStorage` stays in the one tab and the one origin.
  - (lead) The stored query carries the time it was saved. A stored request older than 10 minutes, or one without a
    valid save time, is dropped, and a logout drops it too. Reason: the desktop's loopback listener waits 10 minutes,
    so an older request can only fail; and a request must not survive a logout and wait for the next person who logs
    in on the same tab.
- **The code** is 32 random bytes, base64url. `oauth_authorization_codes` stores its SHA-256 as hex (`code_hash`), with
  `user_id`, `device_name`, `redirect_uri`, `code_challenge`, `expires_at` (60 s), `used_at` and `session_id`.

### The token endpoint

`POST /oauth/token` takes a JSON body and answers in the project's error shape, with `Cache-Control: no-store`. It is
not under `/api/`, so there is no CSRF check, and it never reads cookies. (lead) JSON, not a form-encoded body as in
RFC 6749. Reason: the desktop is the only client, and the rest of the API is JSON, with one body parser and one error
shape.

**`grant_type = "authorization_code"`**, body
`{ grant_type, client_id, code, code_verifier, redirect_uri, platform, client_version, previous_device_id? }`. The
verifier is 43 to 128 characters of `[A-Za-z0-9-._~]`.

1. Consume the code with one statement: `UPDATE oauth_authorization_codes SET used_at = now() WHERE code_hash = $1 AND
   used_at IS NULL AND expires_at > now() RETURNING …`.
2. No row: if a row with that hash exists and `used_at` is set, revoke the session in its `session_id` and that
   session's device, and write the audit entry `device.code_reuse`. Answer `400 oauth.invalid_grant`.
3. Check that `redirect_uri` is equal, and that `base64url(sha256(code_verifier)) == code_challenge`, in constant
   time. A failure is `400 oauth.invalid_grant`; the code stays used.
4. In one transaction: create the `devices` row (the name from the code; `platform` `windows`, `linux` or `null`;
   `client_version` at most 32 characters, like a semantic version), create the `auth_sessions` row
   (`session_type = 'device'`, `device_id`, the access and refresh hashes, `expires_at = now() + 90 days`), set the
   code's `session_id`, and write the audit entry `device.pair` with the user as the actor. With `previous_device_id`,
   run the device succession below in the same transaction.
5. Answer `200` with
   `{ access_token, token_type: "Bearer", expires_in: 900, refresh_token, device_id, user: { id, username, display_name } }`.

**`grant_type = "refresh_token"`**, body `{ grant_type, client_id, refresh_token }`. The token has the format of
[ADR 0038], `<session_id>.<secret>`. The server loads the session by its ID. A session that is missing, not a `device`
session, revoked or expired, or whose user is disabled or whose device is revoked, gets `401 oauth.invalid_grant`, and
nothing changes. Otherwise the secret's hash is compared in constant time:

```mermaid
flowchart TD
  start[Hash of the presented secret] --> cur{"= refresh_token_hash?"}
  cur -- yes --> cas["Compare-and-swap rotation<br/>plus the grace row, one transaction"]
  cas -- "1 row" --> newpair[Return the new pair]
  cas -- "0 rows: another refresh won" --> reread[Read the session again] --> prev
  cur -- no --> prev{"= previous_refresh_token_hash?"}
  prev -- "yes, within 2 min of refresh_rotated_at" --> grace{"Grace row decrypts?"}
  grace -- yes --> same[Return the same new pair]
  grace -- no --> fail1["401 oauth.invalid_grant, nothing revoked"]
  prev -- "yes, later" --> replay["Revoke the session and its device,<br/>audit device.token_replay, 401"]
  prev -- no --> fail2["401 oauth.invalid_grant, nothing revoked"]
```

- **Rotation** is one `UPDATE … SET refresh_token_hash = $new, previous_refresh_token_hash = $old,
  refresh_rotated_at = now(), token_hash = $new_access, access_expires_at = now() + 15 min,
  expires_at = now() + 90 days WHERE id = $id AND refresh_token_hash = $old AND revoked_at IS NULL`, with the upsert
  of the grace row, in one transaction.
- (lead) **Concurrent refreshes.** When the update changes no row, another refresh with the same token won. The server
  reads the session again and goes on as for the previous hash, so it returns the pair from the grace row. Two
  concurrent refreshes then give one rotation, and both callers get the same new pair. Reason: a desktop that retries
  quickly over a flaky link must not end up with a pair that the server has already replaced.
- Other errors: `400 oauth.unsupported_grant_type`, `401 oauth.invalid_client` (a wrong `client_id`) and
  `422 validation.failed` for a malformed field.

### The retry grace store

The server keeps the new token pair for the 2-minute grace in Postgres, encrypted, in `oauth_refresh_grace`:

| Column          | Type                    | Meaning                                                            |
|-----------------|-------------------------|--------------------------------------------------------------------|
| `session_id`    | `uuid`, primary key     | Foreign key to `auth_sessions`, `ON DELETE CASCADE`                |
| `replaced_hash` | `varchar`, not null     | SHA-256 hex of the refresh secret that the rotation replaced       |
| `nonce`         | `bytea`, not null       | The AEAD nonce                                                     |
| `ciphertext`    | `bytea`, not null       | The encrypted token response                                       |
| `expires_at`    | `timestamptz`, not null | The rotation time plus 2 minutes; indexed                          |
| `created_at`    | `timestamptz`, not null |                                                                    |

- One row per session. Each rotation replaces it, in the same transaction.
- **The key** comes from HKDF-SHA256: the input key material is the old refresh secret's base64url text as sent, the
  salt is the session ID's 16 bytes, the info is `"gtt refresh grace v1"`, and the output is 32 bytes.
- **The cipher** is ChaCha20-Poly1305 (the RustCrypto `chacha20poly1305` crate) with a random 96-bit nonce. The
  associated data is the session ID's bytes followed by `replaced_hash`. The plaintext is the JSON of the token
  response: the access token, the refresh token and the expiry.
- The server never stores the old secret. A database dump or an SQL read cannot decrypt the row; only the client that
  still holds the old token can make the server decrypt it.
- The owner chose Postgres over memory: the grace works across replicas and across a restart.
- (lead) A cleanup task runs every 10 minutes. It deletes expired grace rows, and authorization codes that expired more
  than 1 day ago. Reason: both tables would otherwise grow forever; a day of old codes still lets step 2 above find a
  reused code.

### Device succession

(lead) A desktop that pairs again (after Disconnect, or after `needs_reauth`) sends `previous_device_id`. When that
device belongs to the same user, the token exchange, in its transaction, revokes the old device (if it is not revoked
yet) and moves its `device_game_mappings`, `game_sessions.device_id` and `imported_offsets.device_id` to the new
device. Another user's device, or an unknown ID, is ignored without an error, and nothing moves. Reason: idempotency
keys are per device, so without this a new pairing would store every session again at the next backfill. It is safe
because both devices belong to the same user.

### Bearer auth

- `Authorization: Bearer <session_id>.<secret>` is checked in one query: `session_type = 'device'`, `token_hash` (in
  constant time), `access_expires_at > now()`, `expires_at > now()`, `revoked_at IS NULL`, the device not revoked, and
  the user active.
- (lead) An expired access token gets `401 auth.token_expired`, a new code, so the desktop knows to refresh. Every
  other failure gets `401 auth.unauthenticated`. Reason: the desktop must tell "refresh and retry" from "pair again"
  without guessing.
- `devices.last_seen`, and the session's `last_used_at` and `last_ip`, are written at most every 5 minutes, by a
  conditional update, as for web sessions.
- (lead) **Extractors.** `AuthUser` stays cookie-only. `AuthDevice` accepts a bearer token only. `AuthAny` accepts
  either, for the routes that both clients use: `GET /api/v1/me`, `GET /api/v1/user-games` and the SGDB routes
  ([ADR 0046]). The admin, profile, password and web session routes stay cookie-only. Reason: a stolen desktop token
  cannot act as the user in the admin or profile API.
- A user with `must_change_password` is refused on bearer routes too (`403 auth.password_change_required`).

### CSRF and rate limits

- **CSRF** (the promise of [ADR 0038]): a request with an `Authorization: Bearer` header and no `Cookie` header skips
  the CSRF check. With both headers, the check applies.
  - (lead) The exemption applies only on the routes that accept a bearer token (`AuthDevice` or `AuthAny`). On every
    other route, login, register, setup and logout included, the check applies whatever the request's headers. The API
    router keeps the bearer routes in their own group, with their own CSRF middleware. Reason: a page reached through
    DNS rebinding ([ADR 0042] L3) can send a made-up bearer header without a cookie; on a route that ignores the
    header, the exemption would only skip the `Origin` check.
- **Rate limits** (the promise of [ADR 0039]):
  - (lead) `/oauth/token`: 30 requests per client IP in 5 minutes. Reason: a desktop refreshes about every 15 minutes,
    so 30 leaves room for many desktops behind one NAT, and still stops a code or token guessing run.
  - (lead) `POST /api/v1/oauth/authorize`: 10 a minute per user. Reason: a person approves a device a few times at
    most; more is a script.
  - (lead) The general limiter keys a bearer request by the SHA-256 of its session ID: 300 a minute, burst 120, like
    the cookie key. Reason: the same budget for both kinds of client, with a key of fixed size.

### Revocation

- `DELETE /api/v1/devices/{id}` (cookie, the owner only; another user's ID is `404`) sets `devices.revoked_at` and
  revokes the device's session. Audit: `device.revoke`.
- `DELETE /api/v1/devices/me` (bearer) is the desktop's Disconnect. It has the same effect and answers `204`.
- A device has exactly one session. Revoking either one revokes both.
- (lead) A user's own password change now also revokes all of the user's devices and their sessions, not only the
  other web sessions. An admin password reset and disabling a user revoke the devices too. The desktops then show
  "re-pair needed". Reason: a stolen password could have paired a device, and a password change must lock that device
  out.

### The devices API

- `GET /api/v1/devices` (cookie) lists the user's devices, revoked ones too:
  `id, name, platform, client_version, can_upload, can_download, last_seen, revoked_at, created_at`.
- `PATCH /api/v1/devices/{id}` (cookie) takes `{ name?, can_upload?, can_download? }` for a device that is not revoked.
  A revoked device gets `409 devices.revoked`. Audit: `device.update`, with the changed fields.
- `GET /api/v1/devices/me` (bearer) returns the calling device with its permissions.
- `can_upload` and `can_download` are stored and shown in M6. M7 enforces them.

### Migration and audit

- Migration `0002` adds `devices`, `oauth_authorization_codes`, `oauth_refresh_grace`, the foreign key
  `auth_sessions.device_id → devices` (`NO ACTION`, [ADR 0036]), and a `CHECK` that a `device` session has a
  `device_id`. The other M6 tables are in [ADR 0045], [ADR 0046] and [ADR 0047].
- New audit actions: `device.pair`, `device.revoke`, `device.token_replay`, `device.code_reuse` and `device.update`
  (a rename or a permission change).

## Consequences

- A desktop stays paired for as long as it syncs at least once in 90 days. A desktop that is off for longer pairs
  again; device succession keeps its synced history attached.
- A lost refresh answer, a retry, or two refreshes at once never end the session, also with several replicas and
  across a restart. A replay after the grace window ends it.
- A database dump holds no usable token and cannot decrypt a grace row.
- A stolen desktop token can sync sessions and read the user's games, but cannot change the profile, the password,
  other sessions or anything in the admin API.
- A password change or a reset logs every desktop of the user out. Each one shows "re-pair needed".
- The consent page never builds a redirect, and the login has no return parameter, so neither is an open redirect.

[ADR 0036]: 0036-postgres-schema-migrations-and-test-database.md
[ADR 0038]: 0038-web-sessions-csrf-and-permission-checks.md
[ADR 0039]: 0039-http-hardening-headers-limits-proxies-rate-limits.md
[ADR 0042]: 0042-m5-security-review-decisions.md
[ADR 0045]: 0045-game-identity-and-mapping.md
[ADR 0046]: 0046-sgdb-proxy-search-and-game-lookup-in-m6.md
[ADR 0047]: 0047-session-sync-outbox-worker-batch-api-tombstones.md
[cloud.md § Desktop pairing]: ../architecture/cloud.md#desktop-pairing-oauth-20-authorization-code-with-pkce
