# GTT Cloud

GTT Cloud is a self-hosted server shipped as one Docker image. It contains:

- the `cloud-server` binary (axum)
- the built `cloud-web` SPA, embedded with `rust-embed`

It needs a Postgres database and a writable data volume.

## Status

M5 built the server itself: the HTTP surface, the security headers and limits, accounts, web sessions, roles and
permissions, the audit log, the account and admin pages of the web UI, the image and the example compose file.

M6 built desktop pairing, per-device permissions (stored and shown; M7 enforces them), game identity,
session sync, the search and game lookup of the SGDB proxy, and the games, sessions, stats and devices pages of the web
UI ([ADR 0043] to [ADR 0049]). The other sections describe later milestones. They are design only, and no code reads
them yet:

| Milestone | Sections                                                                                       |
|-----------|------------------------------------------------------------------------------------------------|
| M7        | Save storage: uploads, snapshots, versioning, downloads, admin access to saves; enforcing the per-device permissions |
| M8        | Presence and public stats, rankings, profile pictures, the asset and image routes of the SGDB proxy |

## HTTP surface

| Prefix          | Purpose                                        | Auth                                  |
|-----------------|------------------------------------------------|---------------------------------------|
| `/api/v1/...`   | JSON API for the web UI and desktop clients    | Web: session cookie. Desktop: bearer access token (M6) |
| `/oauth/...`    | Desktop pairing (M6): `GET /oauth/authorize` serves the SPA's consent page; `POST /oauth/token` exchanges a code or a refresh token | `/oauth/token`: the code or refresh token in the body; never cookies |
| `/healthz`      | `200` when the database answers `SELECT 1` within 2 s, else `503` ([ADR 0040]) | None          |
| `/*`            | SPA assets. Unknown paths return `index.html`. | None                                  |

`GET /oauth/authorize` is the SPA, like any unknown `GET`. `POST /oauth/token` takes JSON, answers in the error shape
with `Cache-Control: no-store`, and has no CSRF check, because it is not under `/api/` and never reads cookies
([ADR 0043]). Any other method on an `/oauth/` path gets `405`. Under `/api/`, a path
that no route matches gets `404 not_found` in the error shape, for every method. Under `/assets/`, a file that does
not exist gets a plain `404`, never `index.html`. Files under `/assets/` have hashed names, so they are cached for a
year (`immutable`); the other files of the web UI are sent with `Cache-Control: no-cache`.

`GET /api/v1/server-info` is public ([ADR 0039]). Its type lives in the `protocol` crate:

| Field                 | Value                                                                                  |
|-----------------------|----------------------------------------------------------------------------------------|
| `version`             | the server version                                                                     |
| `min_desktop_version` | the lowest supported desktop version (`"3.0.0"`)                                       |
| `registration_mode`   | `closed`, `invite` or `open`                                                           |
| `tls`                 | whether this request came in over TLS, as seen behind the trusted proxies              |
| `sgdb_proxy`          | whether the SGDB proxy is enabled: `true` when `GTT_SGDB_API_KEY` is set ([ADR 0046])  |
| `setup_required`      | `true` while no user exists, so the web UI can send a visitor to the setup page        |
| `api_version`         | the version of the sync API: `1` from M6. A client reads a missing field as `0` (an M5 server) |

The desktop calls it first, before it pairs. It supports exactly `api_version == 1` ([ADR 0044]).

### API routes (M5)

A body is JSON. A request with a method other than `GET` passes the CSRF check first
([§ Web sessions](#web-sessions)).

| Route                                          | Needs                               | Answer                                            |
|------------------------------------------------|-------------------------------------|---------------------------------------------------|
| `GET /api/v1/server-info`                      | nothing                             | The table above                                   |
| `POST /api/v1/setup`                           | a setup token                       | `201`, the admin, and a session cookie            |
| `POST /api/v1/auth/login`                      | email and password                  | `200`, the user, and a session cookie             |
| `POST /api/v1/auth/register`                   | nothing, or an invite token         | `201`, the user, and a session cookie             |
| `POST /api/v1/auth/logout`                     | a session                           | `204`; the session ends and the cookie is cleared |
| `GET /api/v1/me`                               | a session                           | The user object                                   |
| `PATCH /api/v1/me`                             | a session                           | The user with the new display name                |
| `POST /api/v1/me/password`                     | a session                           | `204`; revokes the user's other sessions (from M6, all devices too) |
| `GET /api/v1/me/sessions`                      | a session                           | The user's web sessions that still work           |
| `DELETE /api/v1/me/sessions/{id}`              | a session                           | `204`; another user's session ID is `404`         |
| `GET /api/v1/admin/users`                      | `users.manage`                      | All users, with their roles                       |
| `POST /api/v1/admin/users`                     | `users.manage`                      | `201`, the new user                               |
| `PATCH /api/v1/admin/users/{id}`               | `users.manage`                      | The user, after a change of `display_name` or `is_active` |
| `PUT /api/v1/admin/users/{id}/roles`           | `users.manage`                      | The user, with the new set of roles               |
| `POST /api/v1/admin/users/{id}/password-reset` | `users.manage`                      | `204`; sets a temporary password                  |
| `GET /api/v1/admin/roles`                      | `users.manage`                      | The roles                                         |
| `GET /api/v1/admin/invites`                    | `users.manage`                      | The invites, without tokens                       |
| `POST /api/v1/admin/invites`                   | `users.manage`                      | `201`, the invite, with its token and `/invite?token=…` path once |
| `DELETE /api/v1/admin/invites/{id}`            | `users.manage`                      | `204`; only an unused invite                      |
| `GET /api/v1/admin/settings/registration`      | `server.settings`                   | The registration mode                             |
| `PUT /api/v1/admin/settings/registration`      | `server.settings`                   | The registration mode, changed                    |

A session is the cookie of [§ Web sessions](#web-sessions). While `must_change_password` is set, only `GET /api/v1/me`,
`POST /api/v1/me/password` and `POST /api/v1/auth/logout` work ([§ Users](#users)). The login response and
`GET /api/v1/me` return `{ id, email, username, display_name, roles, permissions, must_change_password, created_at }`.
From M6, `GET /api/v1/me` also accepts a bearer token; every other M5 route stays cookie-only ([ADR 0043]).

### API routes (M6)

"A session" is the cookie; "a device" is a bearer access token ([§ Desktop pairing](#desktop-pairing-oauth-20-authorization-code-with-pkce));
"either" accepts both. A bearer request without a cookie skips the CSRF check, but only on the routes that accept a
bearer token ("a device" or "either"); everywhere else the check applies ([ADR 0043]). A user with `must_change_password`
gets `403 auth.password_change_required` on every route below except `/oauth/token`, which reads no session.

| Route                                                 | Needs             | Answer                                                         |
|-------------------------------------------------------|-------------------|----------------------------------------------------------------|
| `POST /oauth/token`                                   | a code and verifier, or a refresh token | `200` and the token response ([ADR 0043]); not under `/api/`, no CSRF check |
| `POST /api/v1/oauth/authorize`                        | a session         | `200 { redirect_to }`, the loopback address with the code or `error=access_denied` |
| `GET /api/v1/devices`                                 | a session         | The user's devices, revoked ones too                           |
| `PATCH /api/v1/devices/{id}`                          | a session         | The device after a change of `name`, `can_upload` or `can_download`; a revoked device is `409 devices.revoked` |
| `DELETE /api/v1/devices/{id}`                         | a session         | `204`; revokes the device and its session                      |
| `GET /api/v1/devices/me`                              | a device          | The calling device, with its permissions                      |
| `DELETE /api/v1/devices/me`                           | a device          | `204`; the desktop's Disconnect                                |
| `POST /api/v1/devices/me/games:resolve`               | a device          | One `mapped`, `needs_decision` or `rejected` per game, at most 200; body up to 256 KiB ([ADR 0045]) |
| `POST /api/v1/devices/me/games/{local_game_id}:map`   | a device          | The mapping, created or replaced. Errors are request errors: `404` for another user's or a deleted user game or a bad ID, `422` for `games.sgdb_unknown`, `games.offset_out_of_range` or a bad name |
| `GET /api/v1/user-games`                              | either            | The user's user games that are not deleted                     |
| `GET /api/v1/user-games/{id}`                         | a session         | The user game, with its totals ([ADR 0048])                    |
| `POST /api/v1/sessions:batch`                         | a device          | One `stored`, `duplicate`, `rejected` or `not_mapped` per session, at most 500; body up to 256 KiB ([ADR 0047]) |
| `POST /api/v1/sessions:delete`                        | a device          | `{ deleted }`; only this device's sessions, at most 500 IDs    |
| `GET /api/v1/sessions?user_game_id=&before=&limit=`   | a session         | Sessions, newest first, `limit` 1 to 200 (default 50); `next_before` is an opaque cursor, absent on the last page |
| `GET /api/v1/stats/daily?from=&to=&tz=`               | a session         | Seconds per local day and per game, at most 366 days           |
| `GET /api/v1/stats/games?tz=`                         | a session         | Totals per game. `tz` is checked but changes nothing: all-time totals have no day boundary |
| `GET /api/v1/sgdb/search?term=`                       | either            | A list of `SgdbGame`; `404 sgdb.disabled` without a server key ([ADR 0046]) |
| `GET /api/v1/sgdb/games/{sgdb_id}`                    | either            | One `SgdbGame`; an ID that is not valid or that SGDB does not know is `404 not_found` |

There are two route groups in the code. The routes where no method takes a bearer token get the full CSRF check
(`Origin` and `X-GTT-CSRF`). The routes where every method takes a bearer token (`devices/me`, `games:resolve`,
`:map`, `user-games`, `sessions:batch`, `sessions:delete`, the SGDB routes) skip it for a request with a bearer header
and no cookie. `GET /api/v1/me` takes either, but it is in the first group: `PATCH` takes only the cookie. A route
with a cookie-only method never skips the check, so a made-up bearer header changes nothing on login, register or
setup. Every body is up to 64 KiB, except the two batch routes. Another user's ID is `404` on every route. Times are
RFC 3339 UTC strings with milliseconds.

### Errors

An error has the shape `{ code, message, details? }`. The UI branches on `code` and never on `message`. A cause that is
a bug or a failed database call is logged and not sent: the client gets `internal` with the text "internal server
error".

| Code                            | Status | When                                                                          |
|---------------------------------|--------|-------------------------------------------------------------------------------|
| `not_found`                     | 404    | No route or resource matches, or an ID that is not yours                      |
| `auth.unauthenticated`          | 401    | No valid session or bearer token                                              |
| `auth.token_expired`            | 401    | The bearer access token has expired; the desktop refreshes and retries        |
| `auth.invalid_credentials`      | 401    | Wrong email or password, an unknown email or a disabled account               |
| `auth.password_change_required` | 403    | The user must change the password first                                       |
| `auth.forbidden`                | 403    | Logged in, but without the permission                                         |
| `auth.busy`                     | 429    | Every password hashing slot is in use; `Retry-After: 1`                       |
| `rate_limited`                  | 429    | A rate limit; `Retry-After` in seconds                                        |
| `csrf.rejected`                 | 403    | The CSRF check failed                                                         |
| `request.too_large`             | 413    | The body is over the limit                                                    |
| `request.timeout`               | 408    | The body stalled for 10 s, or the request took over 30 s                      |
| `validation.failed`             | 422    | A field is not valid; `details` maps each field to a code                     |
| `setup.invalid_token`           | 403    | The setup token is unknown or expired (a used token is gone)                  |
| `setup.already_done`            | 409    | A user exists already                                                         |
| `invite.invalid`                | 403    | The invite is unknown, used, expired or its creator may not invite            |
| `registration.closed`           | 403    | Registration is `closed`                                                      |
| `users.email_taken`             | 409    | The email is in use                                                           |
| `users.username_taken`          | 409    | The username is in use                                                        |
| `users.last_admin`              | 409    | The change would leave the server without an active admin                     |
| `users.cannot_disable_self`     | 409    | An admin tried to disable their own account                                   |
| `oauth.invalid_grant`           | 400, 401 | `/oauth/token`: a code that is unknown, used, expired or fails PKCE (400); a refresh token that does not work (401) |
| `oauth.invalid_client`          | 401    | `/oauth/token`: a `client_id` other than `gtt-desktop`                        |
| `oauth.unsupported_grant_type`  | 400    | `/oauth/token`: a `grant_type` other than `authorization_code` or `refresh_token` |
| `devices.revoked`               | 409    | A change to a revoked device                                                  |
| `games.not_mapped`              | -      | Defined in `protocol::codes`, but the server never sends it. A session of an unmapped game is the batch item `not_mapped`. The desktop treats this code as "the mapping is gone" and resolves the game again |
| `games.sgdb_unknown`            | 422    | `:map`: SGDB does not know the ID, or it is out of range. A batch item code in `games:resolve` |
| `games.offset_out_of_range`     | 422    | `:map`: an imported offset outside 0 to 360 000 000 s. A batch item code in `games:resolve` |
| `sgdb.disabled`                 | 404    | The SGDB proxy is off (no `GTT_SGDB_API_KEY`)                                 |
| `sgdb.busy`                     | 503    | The global upstream limit would make the request wait over 5 s; `Retry-After` |
| `sgdb.upstream_failed`          | 502    | SGDB did not answer, or answered with an error                                |
| `internal`                      | 500    | A bug or a failed database call                                               |

The codes in `details` are `validation.required`, `validation.email_invalid`, `validation.username_too_short`,
`validation.username_too_long`, `validation.username_invalid`, `validation.display_name_too_long`,
`validation.display_name_invalid`, `validation.password_too_short`, `validation.password_too_long`,
`validation.current_password_wrong`, `validation.password_unchanged`, `validation.invalid_body` (the body is not JSON
of the expected shape), `validation.role_unknown`, `validation.out_of_range` (an invite lifetime) and, from M6,
`validation.time_zone_unknown` (a `tz` that is not an IANA zone). The web UI gets all of them as generated types
([frontend.md](frontend.md#tokens-requests-and-types)).

Batch answers carry codes per item, not as the request's error: `games.sgdb_unknown` and `games.offset_out_of_range`
in `games:resolve` (`:map` answers them as `422` request errors, see the table), and `sessions.invalid_range`, `sessions.in_future`, `sessions.too_old`, `sessions.too_long` and `validation.invalid_body`
in `sessions:batch`. A session whose game has no mapping answers `not_mapped` ([sync.md § Sessions](sync.md#sessions)).

### Configuration

The server reads its settings from environment variables. Invalid settings stop the server with a clear error, never
a panic, and the error never contains a secret. An empty value counts as unset. In M5 two secrets also have a `_FILE`
form, which names a file that holds the value: `GTT_DATABASE_URL` and `GTT_BOOTSTRAP_ADMIN_PASSWORD`. A secret given
both plainly and as `_FILE` is a startup error. A `_FILE` value loses one trailing newline (`\n` or `\r\n`), and an
empty file is an error. M6 adds a third: `GTT_SGDB_API_KEY`.

| Variable                                  | Default               | Meaning                                                        |
|-------------------------------------------|-----------------------|----------------------------------------------------------------|
| `GTT_BIND`                                | `0.0.0.0:8080`        | Address and port to listen on                                  |
| `GTT_DATABASE_URL` or `_FILE`             | required              | Postgres connection URL                                        |
| `GTT_PUBLIC_URL`                          | unset                 | Public address: CSRF origin ([ADR 0038]), the setup link. Required to reach the server by a host name ([ADR 0042]) |
| `GTT_TRUSTED_PROXIES`                     | empty                 | Proxy IPs or CIDRs, comma-separated ([ADR 0039])               |
| `GTT_DB_MAX_CONNECTIONS`                  | `10`                  | Size of the connection pool ([ADR 0036])                       |
| `GTT_MAX_CONNECTIONS`                     | `1024`                | HTTP connections open at once ([ADR 0042])                     |
| `GTT_HASH_CONCURRENCY`                    | available parallelism | Argon2id hashes that may run at once ([ADR 0037])              |
| `GTT_BOOTSTRAP_ADMIN_EMAIL`               | unset                 | Env bootstrap of the first admin ([ADR 0037])                  |
| `GTT_BOOTSTRAP_ADMIN_USERNAME`            | `admin`               | Username of the env bootstrap admin                            |
| `GTT_BOOTSTRAP_ADMIN_PASSWORD` or `_FILE` | unset                 | Password of the env bootstrap admin                            |
| `GTT_DATA_DIR`                            | unset                 | The data volume. The image sets `/data`. M5 does not read it; M7 does |
| `GTT_SGDB_API_KEY` or `_FILE`             | unset                 | Turns on the SGDB proxy ([ADR 0046]). 1 to 128 ASCII letters and digits |
| `RUST_LOG`                                | `info`                | Log filter (`tracing`). The log is JSON lines on stdout        |

Later milestones add the settings named in the sections below (`GTT_DEFAULT_QUOTA_BYTES`,
`GTT_SGDB_CACHE_MAX_BYTES` and others).

### Security headers and request limits

Every response carries:

- `Content-Security-Policy: default-src 'self'; img-src 'self' data:; object-src 'none'; base-uri 'none';
  frame-ancestors 'none'; form-action 'self'`. The SPA has no inline scripts, and SGDB images come through the proxy,
  so `'self'` is enough. `frame-ancestors 'none'` stops clickjacking of the OAuth approval page.
- `X-Content-Type-Options: nosniff`.
- `Referrer-Policy: no-referrer`. The setup and invite pages carry a token in the URL, and the token must not leak to
  other sites through the `Referer` header.
- `Strict-Transport-Security: max-age=31536000` when the request came over TLS.
- `Cache-Control: no-store` on every `/api/` response.

No route sends CORS headers, so other origins never get credentialed access to the API.

Limits ([ADR 0039]):

- Every route has an explicit body size limit. A body over it gets `413 request.too_large`.
  - JSON: 64 KiB. In M5 this limit covers every route, as a router layer (`RequestBodyLimitLayer`) plus
    `DefaultBodyLimit`.
  - `sessions:batch` and `games:resolve`: 256 KiB (M6, [ADR 0047])
  - snapshot manifests: 16 MiB (M7, layered on its route)
  - upload chunks: `chunk_size` (M7)
  - avatars: 10 MiB (M8)
- A general rate limiter covers every route: per client IP 600 requests a minute (burst 300), plus per session token
  300 a minute (burst 120) when a session cookie is sent. The token limit keys the cookie value the request
  presents, valid or not; an IPv6 client is keyed by its /64, as in the login limits. A bearer request is keyed by the
  SHA-256 of its session ID, with the same numbers ([ADR 0043]). Login, setup and invite redemption have stricter limits
  ([§ Users](#users)), and so do `/oauth/token` (30 per IP in 5 minutes), `POST /api/v1/oauth/authorize` (10 a minute
  per user), the SGDB proxy (30 a minute per user, burst 10; the catalog's SGDB lookups of new IDs count against it
  too) and new catalog rows (200 an hour per user, burst 400, [§ Game identity](#game-identity)). A refused request
  gets `429 rate_limited` with `Retry-After`.
- The limiter keeps its state in memory (`governor`), so **the limits apply per replica**. N replicas allow up to N
  times each limit.

Timeouts and the connection cap ([ADR 0042]). The server runs its own accept loop on hyper-util, with HTTP/1.1 and
cleartext HTTP/2 on one port:

| Limit                      | Value                         | What happens                                                    |
|----------------------------|-------------------------------|-----------------------------------------------------------------|
| Request head (HTTP/1)      | 10 s                          | The connection is closed. Also the first bytes that tell HTTP/1 from HTTP/2 |
| Idle keep-alive (HTTP/1)   | 10 s after the last response  | The connection is closed. hyper restarts the head timer after each response |
| HTTP/2 keep-alive          | a ping every 20 s, 10 s to answer | A peer that does not answer is dropped. HTTP/2 has no idle timeout |
| Request body               | 10 s between two parts        | `408 request.timeout`                                           |
| Whole request              | 30 s                          | `408 request.timeout`, with the security headers                |
| Open connections           | `GTT_MAX_CONNECTIONS` (1024)  | The server stops accepting until one closes; new ones wait in the kernel's backlog |
| Shutdown (SIGTERM, Ctrl-C) | 10 s                          | The server stops accepting and lets open requests finish, then closes what is left |

The middleware order, from the outside in: request log (method and path only), request context (client IP and TLS
status, then the security headers on the way out), request timeout, general rate limiter, body timeout, body limit,
CSRF check (API routes only), handler. The context comes first because every later step needs it, and so that the
headers also cover the `408`, `413` and `429` answers that no handler writes. The rate limiter comes before the body
limit, so a flood is refused before any body is read.

## Transport security

The server accepts plain HTTP ([ADR 0003]), because many homelab setups have no TLS on the LAN. When a request is not
over TLS:

- The web UI shows a persistent banner saying that passwords and tokens are sent unencrypted.
- The desktop shows the same warning in its native confirmation before pairing, and the user must confirm it once per
  server ([ADR 0044]).
- The session cookie is `gtt_session`, without `Secure`. Over TLS it is `__Host-gtt_session`, always with `Secure`
  ([ADR 0038]).

The documentation recommends a reverse proxy with TLS (Caddy, Traefik, nginx). The server trusts `X-Forwarded-For`
and `X-Forwarded-Proto` only from the IPs and CIDRs in `GTT_TRUSTED_PROXIES`, and from nowhere by default
([ADR 0039]). The request came over TLS when the rightmost `X-Forwarded-Proto` value is `https`.

- `GTT_TRUSTED_PROXIES` should name the proxy's exact address, not a whole Docker range. With a broad range, these
  peers can forge the headers:
  - any container on the host
  - a client that reaches a published port through Docker's userland proxy, because it appears with the gateway
    address

  With forged headers, a client can spoof its IP to get around rate limits, and fake the TLS status.
- The client IP is the rightmost `X-Forwarded-For` entry that is not a trusted proxy. The leftmost entry is set by the
  client and is used only when every entry is a trusted proxy. An entry that does not parse stops the walk, and the
  last trusted hop is used. IPv4-mapped IPv6 peers count as IPv4.
  - All `X-Forwarded-For` headers are joined in order and split at commas; each entry is trimmed.
  - An entry parses when it is an IP address, optionally with a port: `192.0.2.1`, `192.0.2.1:5000`, `2001:db8::1`,
    `[2001:db8::1]`, `[2001:db8::1]:5000`. The port is dropped. Anything else does not parse: an empty entry, a host
    name, `unknown`, an RFC 7239 obfuscated identifier.
  - The TLS test uses the rightmost value over all `X-Forwarded-Proto` headers, case-insensitive.
- The standard `Forwarded` header (RFC 7239) and `X-Forwarded-Host` are never read, not even from a trusted proxy.
- If requests arrive with `Forwarded` or `X-Forwarded-*` headers from an untrusted peer, the headers are ignored and
  the server logs a warning once per process. It usually means `GTT_TRUSTED_PROXIES` is missing, so every client
  shares the proxy's IP and the per-IP rate limits lock out everyone at once.

"Reliable over HTTP" also means the protocol tolerates flaky links:

- Every mutating sync call is idempotent (see [sync.md](sync.md)).
- Uploads can resume.
- The desktop retries with exponential backoff and jitter.

## Accounts and authentication

### Users

The details and their reasons are in [ADR 0037] (accounts) and [ADR 0038] (sessions).

- **Login is by email.** Emails are trimmed, normalized to Unicode NFC, stored lower-cased and unique ([ADR 0042]).
  NFC first, so a composed `é` and an `e` with a combining accent are one email. The username is a display handle, not a
  login name.
- **Passwords** are hashed with Argon2id, m = 19 MiB, t = 2, p = 1 (OWASP). The parameters are stored in the PHC
  string, so they can be raised later; a login with older parameters stores a new hash. A password has at least 12
  characters and at most 1024 bytes, with no composition rules.
- **Bootstrap.** On a start with no users and no env bootstrap, the server makes a one-time setup token and logs the
  path `/setup?token=…` (with `GTT_PUBLIC_URL` in front when it is set). Opening it creates the first admin.
  - The token is single-use and expires after 1 hour. Only its SHA-256 is stored, in `server_settings`
    (`setup_token.<hex>`), so it works on every replica. A restart with still no users prints a new one, and each
    replica prints its own. Creating the admin deletes every other token.
  - `POST /api/v1/setup` takes a transaction-level advisory lock, checks that `users` is still empty
    (`409 setup.already_done`) and consumes the token with one conditional `DELETE … RETURNING`
    (`403 setup.invalid_token`), all in one transaction. Two concurrent setup requests then cannot both create an
    admin. On success the admin is logged in.
  - The SPA removes the token from the address bar at once (`history.replaceState`) and sends it in a POST body. The
    server never logs query strings, so the token does not end up in access logs. A test covers `/setup` and
    `/invite`.
  - For automated deployments, `GTT_BOOTSTRAP_ADMIN_EMAIL` and `GTT_BOOTSTRAP_ADMIN_PASSWORD` (or `_FILE`), with the
    optional `GTT_BOOTSTRAP_ADMIN_USERNAME` (default `admin`), can be set instead. The server reads them only while no
    user exists, under the same lock, after the migrations. It then prints no setup token. It logs a warning if they
    are still set after that.
- **Registration modes**, set by admins (`server.settings`): `closed` (admins create users), `invite` (single-use
  invite links) and `open`. The default is `closed`. `POST /api/v1/auth/register` answers `403 registration.closed`
  in `closed` mode, needs an invite token in `invite` mode, and in `open` mode still consumes a token that is given.
  A new user gets the role `user`, or the invite's role.
  - In `invite` mode a missing or empty `invite_token` is a validation error (`invite_token: validation.required`).
  - A token that does not work gets `403 invite.invalid` before the password is hashed. The transaction consumes the
    invite first, then inserts the user, then records the user on the invite (`used_by_user_id` needs the user row
    first). So without a usable invite, the answer never shows whether an email is taken, and a registration that
    fails (a taken email or username) leaves the invite unused.
  - On success the user is logged in, and the audit log gets `user.register` (`via`: `invite` with the invite's ID,
    or `open`).
- **Invites.** An admin creates an invite with a role (`user` or `admin`) and a lifetime of 1 hour to 30 days
  (default 7 days). The 256-bit token is shown once, as the path `/invite?token=<token>`; only its SHA-256 is stored.
  An unknown, used or expired token gets the same `403 invite.invalid`, and so does the invite of a creator who is
  disabled or no longer holds `users.manage` ([ADR 0042]); the invite stays unused and works again if the creator gets
  the permission back. Admins list invites (without tokens, with the
  status `active`, `used` or `expired`) and revoke unused ones, expired or not; a used or unknown invite is `404`.
- **Login rate limits** ([ADR 0039]) apply per IP (20 in 5 minutes) and per `(email, IP)` pair, with exponential
  backoff after 5 failures (2^(n−5) s, at most 15 minutes).
  - A plain per-account lock would let anyone lock the admin out by failing logins on purpose. Instead, after 10
    failures in 15 minutes the per-email counter delays each attempt by `min(n − 9, 5)` seconds, and never blocks
    login outright. It is keyed by the lower-cased email string, so unknown emails behave the same.
  - Setup and invite redemption allow 10 requests per IP in 15 minutes. Setup and registration share this budget.
  - The rate limit is checked before any password hashing starts.
  - `POST /api/v1/me/password` counts as a login attempt of the session user's email from the client IP
    ([ADR 0042]): the same limits run before `current_password` is verified, and a wrong one counts as a failure. A
    stolen session cookie cannot guess the password faster than the login form.
  - The per-IP limits are GCRA limiters (`governor`): login allows 20 at once, then one more every 15 seconds;
    setup and registration allow 10 at once, then one more every 90 seconds. An IPv6 client is keyed by its /64, so
    a host cannot step around a limit by changing its address inside its block.
  - An `(email, IP)` counter is forgotten 30 minutes after its last failure, longer than the longest backoff.
  - The failure counters key an email by its SHA-256, so each key has a fixed size. Each counter map holds at most
    65,536 keys; a new key in a full map first drops the oldest tenth. A flood of random emails cannot grow the
    memory without bound.
- **Hashing cost.** One Argon2id hash uses 19 MiB of memory, so a login flood could exhaust the server's RAM.
  Hashing runs on the blocking thread pool behind a semaphore with `GTT_HASH_CONCURRENCY` permits (default: the
  available parallelism). When every permit is taken, the server answers `429 auth.busy` with `Retry-After: 1` at
  once instead of queueing the request.
- **No account enumeration.** Every failed login gets the same `401 auth.invalid_credentials` and takes the same
  time. For an unknown email, the server still verifies the password against a dummy hash made at start, so the
  response time does not show which emails exist. A disabled user's real hash is verified, then the same error is
  returned. Registration does answer `409 users.email_taken` and `409 users.username_taken`; it is `closed` by default
  and rate-limited.
- **Session revocation.**
  - Changing a password revokes all of the user's other sessions and all devices, and keeps the current session. A
    stolen password could have paired a device ([ADR 0043]).
  - An admin password reset, the `reset-password` command and disabling a user (`is_active = false`) revoke all
    sessions and devices.
  - The auth extractor also checks `is_active` on every request, so a disabled user is locked out at once, even if a
    revocation was missed.
- **Usernames** are compared case-insensitively and after Unicode NFKC normalization (unique index on
  `lower(normalize(username, NFKC))`). `Admin` and `admin` cannot both exist on the public feed. A username has 3 to
  32 characters after NFKC: the ASCII letters and digits, `_`, `-` and `.`, with no punctuation at the start or the
  end ([ADR 0042]). ASCII only, so a name in another script cannot look like an existing one (Cyrillic `а` and Latin
  `a`). A full-width `ａｄｍｉｎ` is still accepted: NFKC makes it `admin`.
- **Display names** have at most 64 characters, with no control characters (Cc) and no format characters (Cf: bidi
  controls such as U+202E, zero-width spaces), except U+200D, the zero-width joiner of emoji sequences ([ADR 0042]).
- **Admins** create users with a password they choose; such a user gets `must_change_password`. The last active
  admin cannot be disabled or lose the `admin` role (`409 users.last_admin`), and an admin cannot disable themselves
  (`409 users.cannot_disable_self`).
  - Every change that can disable an admin or take the `admin` role first takes a transaction-level advisory lock,
    then counts the other active admins. Two admins who disable or demote each other at once run one after the
    other, and the second gets `409 users.last_admin`. A disabled admin does not count.
  - The user row is locked with `FOR NO KEY UPDATE`, not `FOR UPDATE`: the audit entry's foreign key check on the
    actor does not then wait for it, so two admins who change each other cannot deadlock.
  - `PUT /api/v1/admin/users/{id}/roles` replaces the whole set of roles; an unknown name is
    `422` (`roles: validation.role_unknown`). An empty set is allowed.
- **Password reset.** The server sends no email and has no SMTP settings. An admin resets a password by hand from the
  admin pages:
  1. The admin sets a temporary password. The server sets `users.must_change_password` and revokes all of the user's
     sessions and devices.
  2. The admin passes the temporary password to the user outside the app.
  3. At the next login, the user must choose a new password before doing anything else. The server enforces this,
     not only the UI. While `must_change_password` is set, every API call returns
     `403 auth.password_change_required`, except `POST /api/v1/me/password` (which needs the temporary password as
     `current_password`), `POST /api/v1/auth/logout` and `GET /api/v1/me`. A new password that equals the current one
     gets `422` (`new_password: validation.password_unchanged`), with or without the flag ([ADR 0042]). The UI reads `GET /me` after a reload to
     know that it must show the change form.
- **Recovering an admin.** When no admin can log in, the operator runs
  `docker compose exec gtt /cloud-server reset-password <email-or-username>` ([ADR 0049]). It works for any user:
  it prints a random temporary password of 20 characters once to stdout (never to the log), sets
  `must_change_password`, revokes all of the user's sessions and devices, and writes `user.password_reset` to the audit
  log with no actor and the details `{ "via": "cli", "revoked_sessions": n, "revoked_devices": n }`. A disabled user
  stays disabled. It reads only the database URL, as the server does, and refuses to run unless the database has
  exactly this binary's migrations (pending, failed, changed or newer ones: "start the server once first" or "use the
  same version"); it never migrates. An unknown name exits with 1.

### Web sessions

- Login creates an `auth_sessions` row with `session_type = 'web'`. The token is `<session_id>.<secret>`
  ([§ Token format](../data/cloud-schema.md#token-format)); the database stores only the SHA-256 of the secret.
- **The cookie** is `__Host-gtt_session` (with `Secure`) when the request came over TLS, and `gtt_session` (without
  `Secure`) over plain HTTP. Both have `HttpOnly; SameSite=Lax; Path=/; Max-Age=<remaining>`. The server reads only
  the name that matches the request's TLS status. Logout and revocation clear the cookie.
- **CSRF.** Every mutating request under `/api/` must carry `X-GTT-CSRF: 1`, and its `Origin` must equal the
  server's own origin; otherwise `403 csrf.rejected`. With `SameSite=Lax`, this blocks cross-site form posts.
  - **The server's origin** is the origin of `GTT_PUBLIC_URL` when it is set. Otherwise it is
    `<scheme>://<Host header>`, with the scheme from the request's TLS status, but only when the host is an IP address
    (v4 or v6) or `localhost` ([ADR 0042]). For any other host the check fails: a host name could be an attacker's
    name that resolves to the server (DNS rebinding). So **a server reached by a host name needs `GTT_PUBLIC_URL`**.
    `X-Forwarded-Host` is never read. The server warns at start when `GTT_PUBLIC_URL` is not set.
  - A request with no `Origin` header is rejected, with or without a cookie.
  - The check runs on the API routes that exist. A request to an unknown `/api/` path gets `404 not_found` without
    it, as it changes nothing. A mutating method that a known path does not have gets the check too, so it answers
    `403 csrf.rejected` instead of `405` when it fails the check ([ADR 0042]).
  - Login, setup, register and the OAuth approval follow the same rule. Without it, login CSRF could sign the victim
    into the attacker's account. The SPA sends the approval as a `fetch` POST that carries the header, never as a
    plain HTML form.
  - **Bearer requests.** A request with an `Authorization: Bearer` header and no `Cookie` header skips the check: a
    browser cannot send such a request across sites with the user's credentials. With both headers, the check applies
    ([ADR 0043]).
- **Expiry.** Sessions expire after a sliding window of 30 days. Users can revoke their sessions from the profile
  page.
- **Write throttling.** The server updates `last_used_at`, `last_ip` and the sliding expiry at most once every
  5 minutes per session, with a conditional `UPDATE`. When it writes, it sends the cookie again with the new
  `Max-Age`. Otherwise every read request would also cause a database write.

### Desktop pairing: OAuth 2.0 authorization code with PKCE

The desktop is a public OAuth client (`client_id = gtt-desktop`). Redirects use the loopback interface, as RFC 8252
specifies. The details are in [ADR 0043] (server) and [ADR 0044] (desktop):

```mermaid
sequenceDiagram
    autonumber
    participant D as Desktop
    participant B as Browser
    participant C as Cloud
    D->>C: GET /api/v1/server-info
    C-->>D: versions, api_version, registration, TLS status
    Note over D: native dialog names the origin;<br/>generate code_verifier and state,<br/>listen on 127.0.0.1 (random port)
    D->>B: open /oauth/authorize (see parameters below), from Rust
    B->>C: GET /oauth/authorize
    C-->>B: the SPA's consent page (after a login, if needed)
    B->>C: POST /api/v1/oauth/authorize (fetch, cookie, CSRF header): approve "Connect device_name?"
    C-->>B: 200 { redirect_to } with code and state
    B->>D: location.assign(redirect_to): GET http://127.0.0.1:PORT/cb
    Note over D: check state
    D->>C: POST /oauth/token (code, code_verifier, redirect_uri, previous_device_id?)
    C-->>D: access_token (15 min), refresh_token, device_id, user
```

Parameters of the `/oauth/authorize` request (step 4):

| Parameter               | Value                                                     |
|-------------------------|-----------------------------------------------------------|
| `response_type`         | `code`                                                    |
| `client_id`             | `gtt-desktop`                                             |
| `redirect_uri`          | `http://127.0.0.1:<port>/cb`                              |
| `code_challenge`        | S256 hash of `code_verifier`: 43 base64url characters     |
| `code_challenge_method` | `S256`, required                                          |
| `state`                 | random value, checked on redirect (step 9); 16 to 128 base64url characters |
| `device_name`           | the PC's host name, editable before approval; 1 to 64 characters, the display-name rules |

- **The consent page** is a page of the SPA. It reads the query, shows "Connect <device name>?" with the name
  editable and the redirect host shown as "this computer", and sends **Approve** or **Deny** with `fetch` to
  `POST /api/v1/oauth/authorize`. The server checks every field and builds `redirect_to` itself, with correct
  encoding; the page only calls `location.assign(redirect_to)`. An invalid `client_id` or `redirect_uri` gets `422`,
  and the page shows an error and never redirects (RFC 6749 §4.1.2.1).
  - A visitor who is not logged in: the page stores the query in `sessionStorage` (`gtt.oauth.pending`), sends the
    visitor to `/login`, and returns to `/oauth/authorize` with it after the login. There is no `next=` parameter, so
    no open redirect. A user with `must_change_password` changes the password first. The stored query expires after
    10 minutes, the desktop listener's lifetime, and a logout drops it.
- **The token exchange** consumes the code with one conditional `UPDATE`, checks `redirect_uri` and the PKCE verifier
  in constant time, and in one transaction creates a `devices` row and an `auth_sessions` row with
  `session_type = 'device'`. It writes `device.pair` to the audit log.
- **Device succession.** A desktop that pairs again sends `previous_device_id`. When that device belongs to the same
  user, the exchange revokes it and moves its `device_game_mappings`, `game_sessions.device_id` and
  `imported_offsets.device_id` to the new device. Another user's device or an unknown ID is ignored. Idempotency keys
  are per device, so without this a new pairing would store every session again.
- **Tokens** are opaque random values. The server stores them hashed, so revoking a device or session takes effect at
  once, without JWT blocklists. An access token lasts 15 minutes. **A device session lasts 90 days, sliding**: every
  refresh sets `expires_at = now() + 90 days`.
- **Bearer auth** checks the session, the access token's hash and expiry, the device and the user in one query. An
  expired access token gets `401 auth.token_expired`, so the desktop refreshes; any other failure is
  `401 auth.unauthenticated`. `devices.last_seen` is written at most every 5 minutes.
- **Which routes take a bearer token.** Device routes take only a bearer token. `GET /api/v1/me`,
  `GET /api/v1/user-games` and the SGDB routes take either. The admin, profile, password and web session routes stay
  cookie-only, so a stolen desktop token cannot act as the user there. A user with `must_change_password` is refused
  on bearer routes too.
- **Refresh tokens rotate** on every use. The rotation is a compare-and-swap on `refresh_token_hash`, so two
  concurrent refreshes cannot both rotate. The one that loses reads the session again and gets the same new pair from
  the retry grace, so both callers end up with the same pair.
  - **Retry grace.** The protocol must work over flaky links, so a lost refresh response must not end the session.
    For 2 minutes after a rotation, the server keeps the new token pair in `oauth_refresh_grace` in Postgres, one row
    per session, encrypted with ChaCha20-Poly1305 under a key that HKDF-SHA256 derives from the old refresh secret.
    The server never stores the old secret, so only the client that holds it can make the server decrypt the row; a
    database dump cannot. If that previous token comes back during the 2 minutes, the server returns the same pair
    again. The grace works across replicas and restarts. A row that is missing or does not decrypt gets `401`, and
    nothing is revoked.
  - **Theft detection.** If the previous token (`previous_refresh_token_hash`) arrives after the grace window, it was
    replayed, and the server revokes the whole session and its device (`device.token_replay`).
  - **No revocation on wrong secrets.** A secret that matches neither the current nor the previous hash is rejected
    with `401`, and nothing is revoked. Otherwise, anyone who learns a session ID could log that user out. The
    "where am I logged in" page and the revoke endpoints show session IDs.
  - A cleanup task deletes expired grace rows, and codes that expired more than a day ago, every 10 minutes.
- **Storage.** The desktop keeps the refresh token in the OS credential store, and the access token in memory only.
- **Multiple sessions.** A user can have any number of devices and sessions. The desktop UI connects to one server in
  M6; the schema (`cloud_accounts`) allows more later, with one account per server.
- **Redirect validation.** The authorization endpoint accepts only `http://127.0.0.1:<port>/cb` and
  `http://[::1]:<port>/cb`, with no query, fragment or user info. Any port is allowed, as RFC 8252 §7.3 requires.
- **Single-use secrets.** Authorization codes, invites and the setup token are each consumed with one conditional
  statement: `UPDATE … WHERE used_at IS NULL … RETURNING` for codes and invites, `DELETE … WHERE … RETURNING` for the
  setup token ([ADR 0037]). Two concurrent requests then cannot both use the same one. A code lasts 60 s.
  If an authorization code is presented a second time, the server also revokes the session and the device that the
  first exchange created (RFC 6749 §4.1.2), and writes `device.code_reuse`.
- **Loopback listener.** The desktop:
  - binds `127.0.0.1` only, on a random port
  - reads at most 8 KiB of request head, with a 5 s timeout per connection
  - accepts exactly one `GET /cb` whose `state` matches, compared in constant time; other requests get a static `404`
    and do not stop it
  - closes the listener after that request, or after 10 minutes
  - answers with a static page that never echoes the query parameters
- **Rate limits.** `/oauth/token`: 30 per client IP in 5 minutes. `POST /api/v1/oauth/authorize`: 10 a minute per
  user.
- **Revocation.** The user revokes a device from the devices page (`DELETE /api/v1/devices/{id}`), and the desktop's
  Disconnect revokes its own (`DELETE /api/v1/devices/me`). A device has exactly one session; revoking either revokes
  both. A password change, a password reset and disabling the user revoke all of the user's devices.

### Roles and permissions

- **Seeded roles:**
  - `admin`: user management, server settings, the storage overview, and the game catalog.
  - `user`: everything about their own data.
- Permissions are strings. The first migration seeds all of them: `users.manage`, `server.settings`, `audit.read`,
  `catalog.merge`, `stats.view_public`, `files.read_any` and `storage.view`. `admin` has all of them, `user` has
  `stats.view_public` ([ADR 0036]). Roles map to permissions through `role_permissions`.
- Handlers declare what they need through an extractor whose parameter is a marker type, for example
  `RequirePermission<UsersManage>`. The marker implements `Permission` with `const NAME: &'static str`, because const
  `&str` generics are not stable Rust ([ADR 0038]). Not logged in: `401 auth.unauthenticated`; without the permission:
  `403 auth.forbidden`.
- **Cookie or bearer.** Admin, profile, password and web session routes take only the session cookie. Device routes
  take only a bearer token, and a few read routes take either
  ([§ Desktop pairing](#desktop-pairing-oauth-20-authorization-code-with-pkce)). No bearer route needs a permission.
- **Ownership is not a permission.** Every query for user-owned data is scoped by the authenticated `user_id` inside
  the repository function. Handlers cannot call an unscoped variant, and none exists.
  - The ID-guessing case gets an integration test for every endpoint: user B requests user A's file ID and must get
    `404`, not `403`, so the response does not reveal that the file exists.
  - **Admin access to other users' saves** goes through separate, admin-only endpoints that are explicitly unscoped
    and require the `files.read_any` permission. The admin first types a confirmation string, like GitHub's
    repository-delete dialog: `<username>/<game display name>`. The unlock is valid for that `user_game` only, for
    15 minutes, and is stored in `admin_save_unlocks`, so it stays valid when more than one replica runs. While it
    lasts, the admin can browse that game's snapshots and download them. Every unlock and every download is written to
    `audit_log`. Admins can always see storage usage per user without unlocking.
  - The user is not notified of an unlock, and cannot read the audit entries about their own data. The audit log is
    for admins only.
- **Audit log.** Every admin write adds one `audit_log` row: the actor, the action, the target, details without
  secrets, and the IP. M5 writes `user.create`, `user.update` (the changed fields), `user.disable`, `user.enable`,
  `role.set`, `user.password_reset`, `invite.create`, `invite.revoke`, `settings.registration_mode`,
  `user.bootstrap` and `user.register` (a self-registration; its actor is the new user). M6 adds `device.pair` (actor:
  the user), `device.revoke`, `device.update` (a rename or a permission change), `device.token_replay` and
  `device.code_reuse`, and the `reset-password` command writes `user.password_reset` with no actor
  ([ADR 0043], [ADR 0049]). Game mapping and session sync write no audit rows: they are the user's own data. A request that changes
  nothing (the same value again) writes no row. A `PATCH` that disables or enables a user and also changes the
  display name writes one row, `user.disable` or `user.enable`, with every changed field. The table is append-only: a trigger refuses every `UPDATE`, `DELETE` and `TRUNCATE`
  ([ADR 0036]).

### Per-device permissions

Each `devices` row has `can_upload` and `can_download` (both default `true`) and `revoked_at`. A user can rename a
device, make it upload-only or revoke it from the web UI (`PATCH` and `DELETE /api/v1/devices/{id}`). Revoking a
device also revokes its session, and a revoked device cannot be changed (`409 devices.revoked`). M6 stores and shows
the two permissions; M7 enforces them on uploads and downloads ([ADR 0043]).

## Save storage

Save backups are content-addressed snapshots, matching the desktop ([ADR 0006]). Schema:
[cloud-schema.md](../data/cloud-schema.md).

### Blob storage

- Blobs live on the data volume at `/data/blobs/<k0k1>/<storage_key>`. `storage_key` is a random UUID made by the
  server, never a path the user supplied and never the hash itself.
- **No deduplication across users.** It would let one user check whether another user stores a given file. Each user
  gets deduplication within their own blobs, through the unique key `(user_id, sha256)`.
- A `BlobStore` trait hides the filesystem, so an S3-compatible backend can be added later without changing the API.

### Upload protocol (resumable, atomic)

1. **`POST /api/v1/uploads`** with `{ sha256, size }`.
   - If the user already has a blob with this hash, the server answers `{ status: "exists", blob_id }` and no bytes
     move.
   - Otherwise, it creates an `upload_sessions` row and a temp file `/data/tmp/uploads/<upload_id>`, then answers
     `{ status: "created", upload_id, offset: 0, chunk_size }`.
2. **`PATCH /api/v1/uploads/{id}`** with headers `Upload-Offset: <n>` and `Content-Type: application/offset+octet-stream`,
   and one chunk as the body.
   - The server appends the chunk only if `<n>` equals the current offset. Otherwise it returns `409` with the real
     offset.
   - The server locks the upload session row (`SELECT … FOR UPDATE`) while it appends. Two concurrent `PATCH`
     requests for one upload then cannot interleave their bytes.
   - A chunk that would go past `expected_size` is rejected with `413`.
   - The server hashes each chunk as it arrives, and keeps the running SHA-256 state in memory for the open session.
3. **`HEAD /api/v1/uploads/{id}`** returns `Upload-Offset`. The client calls it to resume after a dropped connection.
4. **`POST /api/v1/uploads/{id}/complete`.** The server checks the size and the SHA-256. It uses the running hash from
   step 2, and re-reads the temp file only if that state was lost, for example after a restart. Hashing a large file
   again on every completion would double the disk reads. All hashing runs on the blocking thread pool.
   - On a match, it renames the temp file to its blob path (same filesystem, so the rename is atomic) and inserts the
     `blobs` row in one transaction.
   - On a mismatch, it marks the session `failed` and deletes the temp file.

Rules:

- A partial upload is never readable. Temp files are not reachable through any download endpoint.
- Upload sessions expire after 24 h. A background job deletes expired sessions and their temp files.
- **Quotas and disk space.** Without these limits, one account could fill the data volume.
  - Admins set per-user storage quotas. New users get the server-wide default `GTT_DEFAULT_QUOTA_BYTES` (default
    10 GiB). An admin must set "unlimited" (`NULL`) by hand.
  - At step 1, the quota check counts the user's stored blobs plus the `expected_size` of all of their open upload
    sessions. Several sessions opened in parallel then cannot each pass the check and together go over the quota. The
    check runs again at step 4.
  - A user can have at most 8 open upload sessions. One blob can be at most `GTT_MAX_BLOB_BYTES` (default 4 GiB).
  - The server refuses new upload sessions when the data volume has less than `GTT_MIN_FREE_BYTES` free (default
    2 GiB).
- The headers follow the [tus](https://tus.io) core protocol. A tus client library can be used later without changes
  to the server.

### Snapshots

The desktop commits a snapshot only after all its blobs exist:

**`POST /api/v1/user-games/{id}/snapshots`**

```json
{ "client_snapshot_id": "…", "created_at": "…", "trigger": "auto",
  "files": [{ "path": "slot1.sav", "sha256": "…", "size": 1234, "mtime": "…" }] }
```

- **Idempotency.** `(device_id, client_snapshot_id)` is unique, so a retry returns the existing snapshot.
- **Validation.** If any referenced hash has no blob, the server answers `422` with the list of missing hashes.
  Hashes are looked up only among the caller's own blobs.
- **Size limits.** A manifest can list at most 100 000 files. `POST /api/v1/blobs:check` accepts at most 1 000 hashes
  per call.
- **Path validation.** The server checks each path. A valid path:
  - is relative and uses only `/` as the separator
  - has no `..` segment and no empty segments
  - contains no NUL, no other control characters, no `\` and no `:` (on Windows, `:` opens an alternate data stream)
  - has no segment that ends in a dot or a space, and no segment that is a Windows device name (`CON`, `PRN`, `AUX`,
    `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, with or without an extension)
  - is at most 1024 bytes long

  Within one snapshot, no two paths may differ only in case, because the snapshot must restore on Windows. The desktop
  applies the same rules ([desktop.md § Restore](desktop.md#restore)).

### Versioning and deletion

- Every snapshot is a version. Restoring an older snapshot never deletes newer ones.
- Deleting a snapshot is a soft delete (`deleted_at`). Deleted snapshots stay in a trash view for
  `GTT_TRASH_RETENTION_DAYS` (default 30), then a job purges them.
- After a purge, blobs that no live or trashed snapshot references (and that are not a profile picture) are deleted.
  - **Grace period.** `blobs.unreferenced_since` is set when a blob loses its last reference, and when a new blob is
    stored. GC deletes only blobs whose `unreferenced_since` is more than 24 hours old. A client may have just been
    told `exists` by `POST /uploads` or `blobs:check`, or may be between upload and commit. The grace period stops GC
    from deleting that blob under it.
  - **Locking.** A snapshot commit sets `unreferenced_since = NULL` on every blob it references, in the same
    transaction as the snapshot insert. GC re-checks the references and deletes with `FOR UPDATE SKIP LOCKED`. A commit
    and GC therefore never both win. If a commit references a blob that is already gone, it gets the normal `422`.
  - **Cost.** GC reads only rows with `unreferenced_since` set (partial index). It does not scan every blob.
- **Retention.** The server applies the same two policies as the desktop
  ([desktop.md § Retention](desktop.md#retention)): newest N and/or newer than X days, one policy for auto snapshots
  and one for manual snapshots. When a game is first mapped, the server copies both policies from the desktop's
  `game_backup_config`. After that, the two sides are configured separately.

### Downloads

- `GET /api/v1/snapshots/{id}/archive` streams the snapshot as a zip that is built on the fly. It uses no temp file and
  sets a safe `Content-Disposition` file name.
- `GET /api/v1/blobs/{id}` returns a single file, for the desktop's restore.
- Both endpoints check ownership and, for device tokens, `can_download`.
- **No inline rendering.** A save file can contain anything, including HTML or SVG, and it is served from the same
  origin as the web UI. Rendered inline, it would run as a script with the viewer's session cookie. The admin download
  path would turn this into stored XSS against admins. Both endpoints therefore send:
  - `Content-Type: application/octet-stream` (the archive uses `application/zip`)
  - `Content-Disposition: attachment`
  - `X-Content-Type-Options: nosniff`
  - `Content-Security-Policy: sandbox`
- **Archive cost.** The zip uses the `stored` method, with no compression. Save files are often compressed already,
  and compressing them again would make every download CPU-bound. A user can run at most 2 archive downloads at once.

## Game identity

The SteamGridDB game ID is the identity anchor ([ADR 0005]).

- `games` is the canonical catalog: one row per real game. `game_external_ids` maps `(provider, external_id)` to it,
  and `provider = 'sgdb'` is the authoritative mapping.
- `user_games` is one user's view of a game, with that user's own display name. `user_games.game_id` is `NULL` while
  the game is not identified.
- `device_game_mappings` maps `(device_id, local_game_id)` to `user_games.id`.
- **Shared stats** ("others played this for X hours this week") count only `user_games` that have a `game_id`.
  Unidentified games sync and back up normally, but they stay invisible to other users.
- **Creating catalog entries.** When a desktop sends an SGDB ID that the catalog does not have yet, the server creates
  the `games` row from SGDB metadata (name, release year).
  - With an SGDB key, the server looks the ID up first, and creates nothing if SGDB does not know it. A client then
    cannot fill the shared catalog with made-up IDs.
  - Without a key, the server cannot check the ID. It creates the row from the name the desktop sent, and leaves
    `games.verified_at` empty. Shared stats and rankings count only verified games.
  - With a key, a background job runs every hour and checks up to 50 unverified rows per run through the proxy cache.
    A row that SGDB knows is verified and takes SGDB's name and release year; each user's display name stays. A row
    that SGDB does not know stays unverified and is logged; admins merge or fix such rows by hand from M8
    ([ADR 0045]).
  - Each SGDB lookup of a new ID counts against the user's SGDB proxy limit; when it is spent, the row is made
    unverified, as without a key. Each user may add at most 200 new catalog rows an hour (burst 400); past that,
    `games:resolve` stops at the item and answers `429 rate_limited` with `Retry-After`, and `:map` answers the same.
    The items done before it stay done.
- **Admin merge.** An admin can merge two catalog games, for example a duplicate SGDB entry. The merge moves every
  `user_games.game_id` and external ID to the surviving row.

- **The API.** `games:resolve` and `:map` (bearer) map a device's local games, and `GET /api/v1/user-games` lists the
  user's user games ([§ API routes (M6)](#api-routes-m6)). Replacing a mapping moves that device's sessions and
  imported offsets to the new user game.

The mapping flow during sync is in [sync.md § Game mapping](sync.md#game-mapping).

## Presence and public stats

- **Live session.** When a session starts, the desktop sends `POST /api/v1/presence` with
  `{ device_game_ref, started_at, visibility }`. While the session runs, it sends a heartbeat every 60 s. When the
  session ends, it sends `DELETE`.
  - If no heartbeat arrives for 3 minutes, the server marks the presence stale.
- **Visibility.**
  - Each user has a default visibility (`public` or `private`).
  - **Private session** mode, like Spotify's, overrides the default until the user turns it off. It can also expire
    after N hours. The user can toggle it in the web UI or in the desktop tray menu, and both stay in sync through the
    user's settings on the server.
  - **Private sessions are completely excluded** from everything other users see: live activity, profiles, public
    totals, shared stats and rankings. Only the user who played sees them, in their own stats.
  - **The server decides the effective visibility.** The desktop may be offline, or up to 10 minutes behind on
    privacy settings. A stale `public` from the desktop must not leak a session that the user just made private on
    the web.
    - For presence, the server stores the more restrictive of two values: the visibility the desktop sent, and the
      user's current setting on the server (`default_visibility`, `private_mode_until`).
    - For a synced `game_session`, the server stores `public` only if the desktop sent `public` and no private-mode
      period overlaps the session. The server records each private-mode period in `private_mode_periods`, because
      `private_mode_until` holds only the current state.
    - The feed, profiles and rankings also check the user's current setting when they read. Turning private mode on
      then hides a running session at once.
- **Feed.** The web UI shows "now playing" for public live sessions, and a per-user public profile with their
  identified games and totals. It gets updates through Server-Sent Events (`GET /api/v1/presence/stream`). SSE works
  through simple proxies and over plain HTTP, and needs no WebSocket upgrade.
  - **Fan-out.** A presence write publishes an event to an in-process `tokio::sync::broadcast` channel. When several
    replicas run, Postgres `LISTEN/NOTIFY` relays the event between them. An SSE connection never polls the database
    and never holds a pool connection.
  - Private sessions never enter the channel.
  - A user can hold at most 4 SSE connections.
  - The stream sends a comment line every 25 s, so proxies do not close an idle connection.
  - **Browser connection limit.** Over plain HTTP, browsers use HTTP/1.1, which allows only 6 connections per
    origin. With one stream per tab, a few open tabs would use them all up, and every other request from the UI would
    hang. The web UI therefore opens one stream per browser: one tab holds it (Web Locks API) and passes events to
    the other tabs through `BroadcastChannel`.
- **Social scope: global.** Any logged-in user on a server can see every other user's public data. GTT Cloud is
  meant for home servers, where the users usually know each other. There are no friends or follows.

### Rankings

Rankings compare users on one server:

- **Per game:** hours played this week and all time, for each identified game (`user_games.game_id` set).
- **Overall:** total hours this week and all time, over all games.

What counts ([ADR 0010]):

- Every source counts: tracked, manual and imported. The server does not try to tell real playtime from made-up
  playtime. It makes sure honest data is not counted twice, and shows where the time came from.
  - Weekly rankings count everything with a date: tracked sessions, manual sessions and the imported v2 last session.
  - All-time rankings also count the imported offsets (`imported_offsets`), but only when the user's default
    visibility is `public`. Offsets have no date, so they never count in weekly rankings.
- Overlapping time counts once. Within one user game, the server merges overlapping sessions from all devices and
  all sources. The overlap goes to one source, in this order: tracked, manual, imported. Different games running at
  the same time still each count.
- The same v2 data imported on two PCs counts once
  ([sync.md § Sessions](sync.md#sessions)).
- Only public sessions count, and private sessions never do.
- Unidentified games count only in the overall rankings, never in a per-game one.
- Only catalog games with `verified_at` set count in per-game rankings.

How rankings show it:

- Each entry shows one total, and a breakdown on hover, for example "212 h: 169 h tracked, 3 h manual, 40 h
  imported".
- The leaderboard and the game pages have a "tracked only" toggle, which ranks by tracked time alone.

Who appears:

- Every user whose default visibility is `public` appears in rankings automatically. There is no separate opt-out.
  A user who does not want to appear sets their default visibility to `private`, and then appears in no ranking.
- A user appears in a ranking only with at least 1 minute of counted time in that ranking's window, for that game
  in a per-game ranking. This keeps out launches that crashed at once and matchers that fired by mistake.

How rankings are computed:

- Rankings read from the rollup table `user_game_daily_totals`. It holds, per user game and UTC day, the seconds of
  public play for each source, after overlaps are merged. A user's own stats read their own sessions directly.
- A session insert or tombstone recomputes the rollup in the same transaction. It does not just add one session's
  length, because overlaps must be merged. For each UTC day that the session touches, the server reads the public
  sessions of that user game that overlap the day, merges their intervals and rewrites the day's row. Sessions are at
  most 7 days long, so `started_at > day_start − 7 days` bounds the scan on the `(user_game_id, started_at)` index.
- A weekly ranking sums at most 8 days per user. An all-time ranking sums the rollup plus the offsets. Neither
  ranking scans every `game_sessions` row, so the cost does not grow with years of history.
- Weeks are UTC weeks.
- The result is cached for 5 minutes. When the cache expires, one request recomputes it, and concurrent requests
  wait for that result instead of each running the query.

## Profile pictures

- A profile picture is a blob owned by the user, referenced by `users.profile_picture_blob_id`, with
  `profile_picture_updated_at`.
- **Upload.** The web UI or the desktop uploads an image of at most 10 MiB. The server decodes it, re-encodes it as a
  512×512 WebP, and strips its metadata. Any input that fails to decode is rejected, so arbitrary bytes are never
  served as an image.
  - **Decompression bombs.** A small file can declare gigabytes of pixels. The server reads the dimensions from the
    header first and rejects anything above 8192×8192. It then decodes with `image::Limits` set. Decoding runs on the
    blocking thread pool.
- **Serving.** Other users get an avatar through `GET /api/v1/users/{id}/avatar`. That endpoint serves only the blob
  that `profile_picture_blob_id` points to. The generic blob endpoint stays owner-only.
- **Sync both ways.** On connect and on every sync, the desktop compares `profile_picture_updated_at` with its local
  copy. The newer picture wins: the desktop either downloads the server's picture or uploads its own. The desktop
  stores its local picture in `local_users.avatar_path`.

## SteamGridDB proxy

When an admin sets `GTT_SGDB_API_KEY` (1 to 128 ASCII letters and digits, or `GTT_SGDB_API_KEY_FILE`), the server
proxies a small subset of the SGDB API to authenticated users, by cookie or bearer token, and `server-info.sgdb_proxy`
is `true`. Without a key every proxy route answers `404 sgdb.disabled`.

| Route                                                         | Milestone |
|---------------------------------------------------------------|-----------|
| `GET /api/v1/sgdb/search?term=`                               | M6        |
| `GET /api/v1/sgdb/games/{sgdb_id}`                            | M6        |
| `GET /api/v1/sgdb/games/{sgdb_id}/assets?kind=icon\|hero\|grid` | M8        |
| `GET /api/v1/sgdb/games/{sgdb_id}/assets/{asset_id}/image`    | M8        |

M6 builds search and game lookup, with the Postgres cache, single-flight and the limits below ([ADR 0046]). The catalog
uses the lookup to check an SGDB ID ([§ Game identity](#game-identity)). M8 adds the asset and image routes, the image
cache on disk and the admin's status view. Both M6 routes answer `SgdbGame { id, name, release_year?, verified }` (a
list for search).

The image endpoint takes an asset ID, never a URL. The server finds the image URL in its own cached response for
that game's assets, and fetches only that URL. A client therefore cannot point the server at internal addresses
(SSRF). An endpoint that takes a URL and checks it against a host allowlist would have to get URL parsing, redirects
and DNS rebinding right every time.

Rules:

- **Cache.** Responses are cached in Postgres, and images on disk, with a TTL (default 7 days). One SGDB request then
  serves every user.
  - The keys are `search:<term>` (trimmed, NFKC, lower-cased) and `game:<id>`. "SGDB does not know this ID" is cached
    for 1 day. Upstream errors are not cached.
  - When several requests miss the cache for the same key at once, they share one upstream request (single-flight).
  - A daily job deletes expired rows (index on `sgdb_cache.fetched_at`).
  - The image cache has a size cap, `GTT_SGDB_CACHE_MAX_BYTES` (default 2 GiB). When it is full, the least recently
    used images are evicted first.
- **Upstream requests** go through the `sgdb` crate's `SgdbClient`, as on the desktop. They use HTTPS only and follow
  no redirects. They time out after 10 s, and stop reading after 10 MiB.
- **Rate limit.** Requests are rate-limited per user: 30 a minute, burst 10 (`429 rate_limited`). The proxy never
  serves unauthenticated requests, so the server cannot become an open proxy for the admin's key. The catalog's
  lookups of new SGDB IDs count against the same limit; when it is spent, the catalog row is made unverified instead
  of a lookup ([ADR 0045], [ADR 0046]).
  - A global upstream limit (default 2 requests per second) keeps the admin's key under SGDB's own limits, whatever
    the number of users. A request that would wait more than 5 s gets `503 sgdb.busy` with `Retry-After`. A failed
    upstream request is `502 sgdb.upstream_failed`.
  - Search terms have 1 to 100 characters after trim.
- **Fallback order on the desktop:** the connected cloud proxy first, then the user's own key, then no SGDB.

## Web UI

The web UI is a Vue SPA with the same tooling and `@gtt/ui` package as the desktop.

- **User pages:**
  - dashboard
  - games and stats (M6)
  - sessions (M6)
  - saves: browse snapshots, download as zip, delete, trash
  - devices: rename, permissions, revoke (M6)
  - profile and avatar
  - privacy: default visibility, private session
  - public feed and user profiles
- **Account pages (M5):** setup, login, register (open mode and invite), the forced password change, and the profile
  (display name, password change, active web sessions with revoke) ([ADR 0041]).
- **M6 pages** ([ADR 0048]): games (`/games`, `/games/:id`), sessions (`/sessions`), stats (`/stats`) and devices
  (`/devices`), plus the consent page of desktop pairing (`/oauth/authorize`). Games, sessions and stats are read-only;
  only the devices page writes (rename, the upload and download toggles, revoke with a confirmation). Stats are daily
  totals that the server computes in the browser's IANA time zone (`tz`), with the DST rules of [ADR 0022], from
  `game_sessions`; the rollup comes with M8. The user's own totals count every visibility, with overlaps merged across
  devices and sources ([§ Rankings](#rankings)), plus the imported offsets in the all-time total. The server uses
  `jiff` with its bundled time zone database, because the image has no `/usr/share/zoneinfo`. `/` goes to `/games`.
- **Admin pages:** users (create, disable, roles, password reset), invites and registration mode come with M5. Storage
  usage per user, quotas, save access with the confirmation string, audit log, SGDB proxy status and catalog merge
  come later.
- **Rankings** appear on game pages and on a server-wide leaderboard page.

## Deployment

The project publishes no image yet: you build it yourself from `docker/Dockerfile` ([ADR 0040]). M6 keeps it that way;
publishing is decided before the first public cloud release ([ADR 0049]). The file below is
`docker/compose.example.yml` without its comments. The real file has them, and its header lists the set-up steps (the
secret files, the Caddyfile, the first admin). The [operator guide](../guides/cloud-operator.md) walks through them, and
covers TLS and proxies, plain HTTP on a LAN, backups, upgrades and troubleshooting.

```yaml
name: gtt-cloud

services:
  proxy:
    image: caddy:2.11.9 # terminates TLS; docker/Caddyfile.example: reverse_proxy gtt:8080
    restart: unless-stopped
    ports:
      - '80:80'
      - '443:443'
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile:ro
      - caddy-data:/data
      - caddy-config:/config
    networks:
      edge:
        ipv4_address: 172.30.0.10
    depends_on:
      gtt:
        condition: service_healthy

  gtt:
    # No published image yet: Compose builds it from this repository.
    build:
      context: ..
      dockerfile: docker/Dockerfile
    image: gtt-cloud:local
    restart: unless-stopped
    environment:
      GTT_DATABASE_URL_FILE: /run/secrets/gtt_database_url
      GTT_PUBLIC_URL: https://gtt.example.com
      GTT_TRUSTED_PROXIES: 172.30.0.10/32 # the proxy only, never a whole Docker range
      # The image sets GTT_BIND (0.0.0.0:8080) and GTT_DATA_DIR (/data).
    secrets:
      - gtt_database_url
    volumes:
      - gtt-data:/data
    networks:
      - edge
      - backend
    depends_on:
      db:
        condition: service_healthy
    # No published port: only the proxy reaches it.

  db:
    image: postgres:17.12-bookworm
    restart: unless-stopped
    environment:
      POSTGRES_USER: postgres # the superuser, for the operator only
      POSTGRES_PASSWORD_FILE: /run/secrets/postgres_password
    secrets:
      - postgres_password
      - gtt_db_password
    volumes:
      - gtt-db:/var/lib/postgresql/data
      # docker/postgres-init/10-gtt-role.sh: creates the role and the database `gtt` on the first start.
      - ./postgres-init:/docker-entrypoint-initdb.d:ro
    networks:
      - backend
    healthcheck:
      test: ['CMD-SHELL', 'pg_isready -h 127.0.0.1 -U gtt -d gtt']
      interval: 5s
      timeout: 5s
      retries: 10
      start_period: 10s

secrets:
  postgres_password:
    file: ./secrets/postgres_password
  gtt_db_password:
    file: ./secrets/gtt_db_password
  gtt_database_url:
    file: ./secrets/gtt_database_url

networks:
  edge:
    ipam:
      config:
        - subnet: 172.30.0.0/24
  backend:
    internal: true # the database has no route outside

volumes:
  gtt-data:
  gtt-db:
  caddy-data:
  caddy-config:
```

- **Secrets.** Three secret settings have a `_FILE` form: `GTT_DATABASE_URL`, `GTT_BOOTSTRAP_ADMIN_PASSWORD` and,
  from M6, `GTT_SGDB_API_KEY` ([ADR 0046]). The documentation uses
  the `_FILE` form. Plain environment variables show up in `docker inspect` and in process listings. The example
  contains no default passwords, because people copy examples as they are. The compose file mounts each secret file
  from `docker/secrets/` by bind mount, so the file keeps the owner and mode that it has on the host. The server runs
  as user 65532, not as the operator, so the files must be readable by every user (`chmod 644`) while the folder stays
  private (`chmod 700`). Three files ([ADR 0042]):
  - `postgres_password`: the database superuser `postgres`, for the operator only.
  - `gtt_db_password`: the role `gtt` that the server connects as. `docker/postgres-init/10-gtt-role.sh` creates it on
    the first start, `LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS`, with the database `gtt`
    that it owns.
  - `gtt_database_url`: `postgres://gtt:<gtt_db_password>@db:5432/gtt`.

  Use hex passwords (`openssl rand -hex 32`): they need no escaping in the URL. The server logs a warning at start
  when its role is a superuser.
- **Without a proxy** (plain HTTP on a LAN), publish `8080:8080` on `gtt` and leave `GTT_TRUSTED_PROXIES` unset.
- **Image.** A multi-stage build: the web UI with node and pnpm, then `cloud-server` in release mode, then the runtime
  image `gcr.io/distroless/cc-debian12:nonroot`. All three base images are pinned by digest. It runs as the nonroot
  user (uid 65532), owns `/data`, and exposes `8080`. The binary belongs to root, so the server cannot replace itself.
  The image has no shell and no `curl`. `.dockerignore` is an allow list, and it takes `.env*`, `*.local`, `*.pem` and
  `*.key` files out again, also inside the folders that it puts back in ([ADR 0042]). The Dockerfile has no `VOLUME`
  line: the server writes nothing to `/data` before M7, and `VOLUME` makes Docker create an anonymous volume at every
  `docker run` without `-v`. A named volume that is first mounted on `/data` takes the owner of the image's
  directory, so the server can write to it. CI builds the image, starts it against Postgres, and pushes nothing.
- **Healthcheck.** `HEALTHCHECK CMD ["/cloud-server", "healthcheck"]`, every 30 s, with a timeout of 5 s, a start
  period of 20 s and 3 retries. The subcommand reads `GTT_BIND` only (not the database URL), connects to the loopback
  address of its family (`127.0.0.1` for `0.0.0.0`, `[::1]` for `[::]`) or to a specific bind address, sends
  `GET /healthz` and exits with 0 on a `200` status line, otherwise with 1 and one line on stderr. The whole check has
  a 3 s limit. Without arguments (or with `serve`) the binary serves. `reset-password <email-or-username>` sets a
  temporary password ([§ Users](#users), [ADR 0049]). An unknown subcommand prints the usage and exits with 2.
- **Startup.** On startup, the server runs the embedded migrations, then the bootstrap, under one Postgres advisory
  lock, so several replicas can start at the same time safely ([ADR 0036]). While the database refuses connections
  (for example, it is still starting), the server tries again every second for 30 s, then stops. A wrong password or a
  missing database stops it at once.
- **Background jobs.** The server starts them after startup and stops them at shutdown. A failed run is logged and
  tried again at the next tick.
  - Every minute: the rate limiter drops state that no longer counts.
  - Every 10 minutes (the first run at once): delete expired refresh grace rows, and authorization codes that expired
    more than a day ago.
  - Every day: delete expired `sgdb_cache` rows.
  - Every hour, only with an SGDB key: verify up to 50 unverified catalog games ([§ Game identity](#game-identity)).
- **Database connection.** The server connects to Postgres without TLS: the build has no TLS feature for `sqlx`. Keep
  the database on a private network, as the example does (`internal: true`).
- **Operator backups.** Operators must back up two things together: Postgres (`pg_dump`) and the `/data` volume. The
  [operator guide](../guides/cloud-operator.md#backups) says how, and how to restore.
- **Test database.** `docker/compose.test.yml` runs the pinned Postgres 17 on `127.0.0.1:55432` for the DB tests
  only ([cloud-schema.md § Migrations and tests](../data/cloud-schema.md#migrations-and-tests)).

[ADR 0003]: ../decisions/0003-plain-http-allowed.md
[ADR 0005]: ../decisions/0005-sgdb-game-identity.md
[ADR 0006]: ../decisions/0006-content-addressed-backups.md
[ADR 0010]: ../decisions/0010-rankings-count-every-source.md
[ADR 0022]: ../decisions/0022-time-zones-and-dst-for-stats.md
[ADR 0036]: ../decisions/0036-postgres-schema-migrations-and-test-database.md
[ADR 0037]: ../decisions/0037-accounts-passwords-bootstrap-registration-invites.md
[ADR 0038]: ../decisions/0038-web-sessions-csrf-and-permission-checks.md
[ADR 0039]: ../decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md
[ADR 0040]: ../decisions/0040-docker-image-and-example-compose.md
[ADR 0041]: ../decisions/0041-the-m5-web-ui.md
[ADR 0042]: ../decisions/0042-m5-security-review-decisions.md
[ADR 0043]: ../decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md
[ADR 0044]: ../decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
[ADR 0045]: ../decisions/0045-game-identity-and-mapping.md
[ADR 0046]: ../decisions/0046-sgdb-proxy-search-and-game-lookup-in-m6.md
[ADR 0047]: ../decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md
[ADR 0048]: ../decisions/0048-the-m6-web-ui-games-sessions-stats-devices-consent.md
[ADR 0049]: ../decisions/0049-recovering-an-admin-from-the-command-line-and-no-published-image-yet.md
