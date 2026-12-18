# 0038: Web sessions: a hashed cookie token, an Origin and header check on every write, and permissions as marker types

**Status:** Accepted (2026-12-17), amended by [ADR 0042](0042-m5-security-review-decisions.md) and [ADR 0043](0043-desktop-pairing-oauth-devices-token-rotation-revocation.md)

## Context

[cloud.md § Web sessions] describes web sessions in outline: an opaque token in an `HttpOnly`, `SameSite=Lax` cookie,
only its hash stored, a CSRF header and an `Origin` check, a 30-day sliding expiry, and revocation. M5 builds them. Open
points: the cookie name with and without TLS, what "the server's origin" is, which calls a user with
`must_change_password` may still make, and how a Rust handler names a permission.

Items marked (lead) were decided by the lead engineer during the M5 implementation planning, with the reason. The
other items were decided by the project owner or come from the docs.

## Decision

### The token and the cookie

- **Token:** `<session_id>.<secret>`. `session_id` is the session's UUID, hyphenated. `secret` is 32 random bytes,
  base64url without padding. `auth_sessions.token_hash` stores `sha256(secret)` as hex. The server reads the row by
  its primary key and compares the hash in constant time (`subtle`). A malformed token counts as no session.
- **Cookie name:** `__Host-gtt_session` with `Secure` when the request came over TLS; `gtt_session` without `Secure`
  over plain HTTP ([ADR 0003]). Both have `HttpOnly; SameSite=Lax; Path=/; Max-Age=<remaining seconds>`. The server
  reads only the name that matches the request's TLS status. Logout and revocation clear the cookie (`Max-Age=0`).
- **Expiry:** 30 days, sliding. It is a constant, not a setting. `last_used_at`, `last_ip` and `expires_at` are
  written at most once every 5 minutes per session, by a conditional `UPDATE … WHERE last_used_at < now() - 5 min`.
  When that update writes the row, the response sends the cookie again with the new `Max-Age`. `user_agent` is stored
  at login, cut to 256 bytes.

### CSRF and the server's origin

- Every mutating request under `/api/` (any method but `GET`, `HEAD` and `OPTIONS`) must carry `X-GTT-CSRF: 1` and an
  `Origin` equal to the server's origin. Otherwise: `403 csrf.rejected`.
- The rule covers login, setup and register too, against login CSRF. A missing `Origin` is rejected, with or without a
  cookie.
- (lead) **The server's origin** is the origin of `GTT_PUBLIC_URL` when it is set. Otherwise it is
  `<scheme>://<Host header>`, with the scheme from the request's TLS status ([ADR 0039]). `X-Forwarded-Host` is never
  read. The server logs a warning at start when `GTT_PUBLIC_URL` is not set. Reason: the `Host` fallback lets a LAN
  setup work with no setting, and `GTT_PUBLIC_URL` pins the origin when a proxy is in front.
- M6 will exempt requests that carry a bearer token and no cookie; a browser cannot send those across sites.

### Revocation and the auth check

- A password change revokes every other session of the user (`revoked_at` is set) and keeps the current one. An admin
  password reset and disabling a user revoke all of them.
- The auth extractor checks `revoked_at IS NULL`, `expires_at > now()` and `users.is_active` on every request, in one
  query that joins the session, the user and the user's permissions.

### Forced password change

- While `must_change_password` is set, every authenticated API call returns `403 auth.password_change_required`,
  except `POST /api/v1/me/password`, `POST /api/v1/auth/logout` and (lead) `GET /api/v1/me`. Reason for `GET /me`:
  after a reload the UI needs it to know that it must show the change form; it only reads, and returns only the
  caller's own profile.
- The extractor enforces it. The default `AuthUser` extractor rejects; a separate `AuthUserAllowingPasswordChange` is
  used only by those three handlers.
- A password change with the flag set still needs `current_password` (the temporary one).

### Permission checks

- A handler declares a permission with the extractor `RequirePermission<P>`, where `P: Permission` is a marker type
  with `const NAME: &'static str`, for example `RequirePermission<UsersManage>`. Const `&str` generics are not stable
  Rust, so the earlier `RequirePermission<"users.manage">` cannot compile.
- Not logged in: `401 auth.unauthenticated`. Logged in without the permission: `403 auth.forbidden`.

### The user object

(lead) The login response and `GET /api/v1/me` return
`{ id, email, username, display_name, roles, permissions, must_change_password, created_at }`. Reason: the web UI
decides its routes from this one object ([ADR 0041]).

## Consequences

- A stolen database dump holds no usable session token.
- A cross-site form post or `fetch` cannot change anything: it cannot set `X-GTT-CSRF`, and its `Origin` differs.
  Clients that send no `Origin` (old tools, `curl` without the header) cannot write through the cookie API.
- Behind a proxy that rewrites `Host`, writes fail with `csrf.rejected` until `GTT_PUBLIC_URL` is set. The startup
  warning points at it.
- A session that is changed from HTTP to HTTPS (or back) needs a new login, because the server reads the other cookie
  name.
- A disabled user or a revoked session is locked out on the next request, without waiting for the cookie to expire.

[ADR 0003]: 0003-plain-http-allowed.md
[ADR 0039]: 0039-http-hardening-headers-limits-proxies-rate-limits.md
[ADR 0041]: 0041-the-m5-web-ui.md
[cloud.md § Web sessions]: ../architecture/cloud.md#web-sessions
