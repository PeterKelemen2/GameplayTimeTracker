# 0037: Accounts: Argon2id behind a semaphore, email login, a setup token or env bootstrap, and hashed single-use invites

**Status:** Accepted (2026-12-17), amended by [ADR 0042](0042-m5-security-review-decisions.md)

## Context

[cloud.md § Users] describes accounts: Argon2id, a one-time setup token for the first admin, registration modes,
invites, a dummy hash against account enumeration and a manual password reset. M5 builds them. Open points: the
Argon2id parameters, the input rules for emails, usernames and passwords, where the setup token lives with several
replicas, how a token is consumed exactly once, and how the last admin is protected.

Items marked (lead) were decided by the lead engineer during the M5 implementation planning, with the reason. The
other items were decided by the project owner or come from the docs.

## Decision

### Passwords

- **Argon2id** with m = 19 MiB (19456 KiB), t = 2, p = 1, the OWASP minimum. The PHC string stores the parameters.
  A successful login whose hash has older parameters stores a new hash.
- (lead) **Hashing has a fixed number of slots.** Hashing runs on `spawn_blocking` behind a `tokio::sync::Semaphore`
  with `GTT_HASH_CONCURRENCY` permits (default: the available parallelism). The server uses `try_acquire`. When no
  permit is free, the request gets `429 auth.busy` with `Retry-After: 1`, and is never queued. Reason: each hash uses
  19 MiB, so a queue of login requests could exhaust the memory.
- (lead) **Dummy hash.** At start the server hashes a random password with the same parameters. An unknown email is
  verified against that hash. For a disabled user, the real hash is verified and then the generic failure is
  returned. Every failed login gets `401 auth.invalid_credentials` with the same body. Reason: the response and its
  time do not show which emails exist or which accounts are disabled.
- (lead) **Policy.** At least 12 characters (Unicode scalar values), at most 1024 bytes, no composition rules
  (NIST SP 800-63B). Errors: `validation.password_too_short`, `validation.password_too_long`. Reason: length is what
  makes a password strong, and the upper limit bounds the hashing work.

### Emails, usernames and display names

- **Login is by email only.** The email is trimmed, lower-cased with Rust's `to_lowercase`, and stored that way, with
  a unique index. The check is basic: one `@`, non-empty parts, at most 254 bytes, no whitespace and no control
  characters.
- **The username is a display handle, not a login name.** It is unique on `lower(normalize(username, NFKC))`, a
  Postgres expression index. Rust validates with NFKC (`unicode-normalization`) and lower case; the index is the
  authority. The username is stored as the user typed it, after NFKC.
- (lead) **Username rules:** 3 to 32 characters after NFKC; letters, digits, `_`, `-` and `.`; no punctuation at the
  start or the end. `display_name` is optional, at most 64 characters, with no control characters. Reason: handles
  stay readable on the public feed, and they cannot imitate each other with spaces or invisible characters.

### Bootstrap

- (lead) **The setup token.** When the server starts with no user and no env bootstrap, it makes a 256-bit random
  token. It stores `sha256(token)` as the `server_settings` key `setup_token.<hex>` with `{ "expires_at": … }`
  (1 hour), and logs the path `/setup?token=…` once (with `GTT_PUBLIC_URL` in front when it is set). With several
  replicas, each one prints a valid token. Expired tokens are deleted at start. Reason: the token must work on every
  replica, so it lives in the database, and only its hash is stored.
- (lead) **`POST /api/v1/setup`** validates the input first, then runs one transaction:
  1. `pg_advisory_xact_lock(<bootstrap key>)`.
  2. If a user exists: `409 setup.already_done`.
  3. Consume the token with one statement: `DELETE FROM server_settings WHERE key = $1 AND
     (value->>'expires_at')::timestamptz > now() RETURNING key`. No row: `403 setup.invalid_token`.
  4. Insert the admin with the role `admin`, delete every other `setup_token.%` row, and write the audit entry
     `user.bootstrap`.

  On success the response logs the admin in (a web session cookie, [ADR 0038]). Reason: the lock and the empty check
  in one transaction stop two setup requests from both creating an admin.
- **Env bootstrap.** `GTT_BOOTSTRAP_ADMIN_EMAIL` and `GTT_BOOTSTRAP_ADMIN_PASSWORD` (or `_FILE`), and (lead) the
  optional `GTT_BOOTSTRAP_ADMIN_USERNAME` (default `admin`). The server reads them only while no user exists, under
  the same advisory lock and empty check, after the migrations. When it creates the admin this way, it prints no
  setup token, and the admin does not get `must_change_password`. When users exist and any of the variables is set,
  the server logs one warning.

### Registration and invites

- (lead) **Registration modes** are in `server_settings.registration_mode`; the default is `closed`.
  `POST /api/v1/auth/register` takes `{ email, username, password, invite_token? }`:
  - `closed`: `403 registration.closed`.
  - `invite`: the token is required.
  - `open`: no token is needed. A token that is given is still consumed, and its role is used; a token that does not
    work gets `403 invite.invalid`.

  A new user gets the role `user`, or the invite's role. Reason: the owner's three modes, with one endpoint.
- (lead) **Invites.** An admin creates an invite with a role (`user` or `admin`) and a lifetime from 1 hour to 30
  days (default 7 days). The token is 256 random bits, base64url; only its `sha256` is stored (`invites.token_hash`).
  The create response shows it once, as the path `/invite?token=<token>`. The web UI removes it from the address bar
  at once ([ADR 0041]).
- (lead) **Consuming an invite** is one statement in the transaction that creates the user:
  `UPDATE invites SET used_at = now(), used_by_user_id = $u WHERE token_hash = $h AND used_at IS NULL AND
  expires_at > now() RETURNING role_id`. No row: `403 invite.invalid`, one code for unknown, used and expired tokens.
  Admins list invites (never with tokens) and revoke unused ones (the row is deleted). Audit: `invite.create`,
  `invite.revoke`. Reason: two requests cannot both use one invite, and the error does not show why a token failed.

### Admin-created users and the last admin

- (lead) A user that an admin creates gets `must_change_password = true`. Reason: the admin chose the password, so
  only the user should know the next one.
- (lead) Disabling the last active user with the role `admin`, or removing that role from them, is refused with
  `409 users.last_admin`. An admin cannot disable themselves: `409 users.cannot_disable_self`. Reason: without email
  and without a CLI reset, a server with no active admin cannot be managed again.

## Consequences

- A login flood gets fast `429` answers instead of using all the memory. A busy server can refuse a real login, and
  the client tries again after one second.
- The log holds a working setup token for at most one hour, until the first admin exists. Operators who do not want
  that use the env bootstrap.
- `POST /api/v1/auth/register` answers `409 users.email_taken` for a used email, so registration shows whether an
  email exists. Login does not. Registration is `closed` by default, and its rate limit ([ADR 0039]) slows a scan.
- A server always keeps at least one active admin.

[ADR 0038]: 0038-web-sessions-csrf-and-permission-checks.md
[ADR 0039]: 0039-http-hardening-headers-limits-proxies-rate-limits.md
[ADR 0041]: 0041-the-m5-web-ui.md
[cloud.md § Users]: ../architecture/cloud.md#users
