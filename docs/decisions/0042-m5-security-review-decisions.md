# 0042: The M5 security review: connection timeouts and a cap, rate-limited password changes, invites bound to their creator, a non-superuser database role, a stricter CSRF origin and ASCII usernames

**Status:** Accepted (2026-12-18)

## Context

A security review of the whole M5 diff (the cloud server, its web UI, the image and the example compose file) found no
way to log in without a password, to skip the CSRF check from another site, or to read another user's data. It found
these gaps:

- **M1, slowloris.** `axum::serve` has no header read timeout and no connection cap. A client that sends a request
  head one byte at a time, or opens connections and sends nothing, holds each connection and its task open for as long
  as it likes. Enough of them use up the file descriptors of the process. No request body or whole-request timeout
  existed either.
- **M2, password guessing through a session.** `POST /api/v1/me/password` verified `current_password` with no rate
  limit. A stolen session cookie (or an unlocked browser) could guess the password at the hashing rate, and the login
  limits of [ADR 0039] did not see it.
- **L1, invites outlive their creator's rights.** An invite stayed usable after its creator was disabled or lost
  `users.manage`. A dismissed admin's invite with the role `admin` could still create an admin.
- **L2, the app connects as a superuser.** The example compose file made `gtt` the `POSTGRES_USER`, so the server
  connected as a superuser. A superuser can read files and run programs on the database host (`COPY … TO PROGRAM`),
  and change every database there. [ADR 0036] says the audit log is append-only by trigger; a superuser can turn that
  off without a trace in the app.
- **L3, DNS rebinding.** Without `GTT_PUBLIC_URL`, the CSRF check took the server's origin from the `Host` header,
  whatever it was. A page on an attacker's host name that resolves to the server (DNS rebinding) sends a matching
  `Host` and `Origin`, so its writes pass the check. A server on a LAN is then open to any web page that a user on
  that LAN visits: the page can send logins and registrations from inside the network, with the user's IP address.
- **L4, an unchanged password.** While `must_change_password` was set, a user could "change" the temporary password to
  itself, and the flag was cleared. The admin's temporary password, which travelled outside the app, stayed valid.
- **L5, look-alike names.** Usernames allowed every Unicode letter, so `аdmin` with a Cyrillic `а` was a second
  account that looks like `admin` on the public feed. Display names allowed format characters (Cf), such as U+202E,
  which turns the rest of the text around. Emails were lower-cased but not normalized, so a composed `é` and an `e`
  with a combining accent were two accounts.
- **Hardening.** `.dockerignore` is an allow list, but the folders it puts back in (`crates`, `apps`, `packages`) come
  whole. A `.env` or a key file inside them would reach the build context. Its comment said such files never could.

The review also found points that this ADR accepts, listed under [Accepted](#accepted), and some that it did not check.

## Decision

### M1: the server's own accept loop, with timeouts and a cap

`crate::server` replaces `axum::serve`. It accepts on the `TcpListener` and serves each connection with hyper-util's
`auto::Builder` (HTTP/1.1 and cleartext HTTP/2 on one port) and `TokioTimer`:

| Limit                      | Value                              | Notes                                                       |
|----------------------------|------------------------------------|-------------------------------------------------------------|
| HTTP/1 header read timeout | 10 s                               | Also while `auto` reads the first bytes to tell HTTP/1 from HTTP/2 |
| HTTP/1 idle keep-alive     | 10 s after the last response       | The same timer, see below                                   |
| HTTP/2 keep-alive          | ping every 20 s, 10 s to answer    | A dead peer is dropped                                      |
| Request body               | 10 s between two parts             | `RequestBodyTimeoutLayer`; `408 request.timeout`            |
| Whole request              | 30 s                               | `TimeoutLayer`; `408 request.timeout`                       |
| Open connections           | `GTT_MAX_CONNECTIONS`, default 1024 | A semaphore permit per accepted socket                     |
| Graceful shutdown          | 10 s                               | SIGTERM or Ctrl-C                                           |

- **Idle keep-alive.** hyper (1.13) starts the header read timer each time it waits for a request head: at the first
  request, and again after each response of a keep-alive connection. So the header read timeout also closes an idle
  keep-alive connection 10 s after its last response. Keep-alive stays on; a test checks the close after two requests.
- **The cap.** The loop takes a permit before it calls `accept`, and the connection's task holds it until the
  connection closes. When every permit is taken, the loop waits for one; it does not spin, and new connections wait in
  the kernel's backlog. An `accept` error other than a reset or an abort (for example, out of file descriptors) pauses
  the loop for 1 s.
- **Shutdown.** The loop stops accepting and closes the listener. hyper-util's `GracefulShutdown` asks every
  connection to finish (HTTP/1: close after the current response; HTTP/2: `GOAWAY`) and waits at most 10 s.
- **Peer address.** Each connection's service comes from `into_make_service_with_connect_info::<SocketAddr>()`, so
  `ConnectInfo<SocketAddr>` reaches [`request_context`] as before.
- **The timeout answers.** A body that stalls makes `ApiJson` answer `408 request.timeout`. The whole-request timeout
  is a router layer inside the request context layer, so its plain `408` gets the security headers, and the hardening
  layer turns it into the JSON error shape, as it does for a plain `413`. The status is `408` for both: in M5 the
  usual cause is a slow client, and the longest legitimate wait (the per-email delay of 5 s, a pooled connection
  within 5 s, a hashing slot) stays far below 30 s. New error code: `request.timeout`.
- **Tests.** Over real TCP with short timeouts: a half-sent head and a silent connection are closed after the header
  timeout; an idle keep-alive connection is closed after its last response; with a cap of 1, a second connection gets
  no answer until the first closes; a running request finishes during the shutdown and the port stops listening. With
  paused time through the router: a stalled body gets `408` after 10 s, a body that sends a byte every 9 s gets `408`
  after 30 s, with the security headers.

### M2: a password change is a login attempt

`POST /api/v1/me/password` runs `limits::before_login`, keyed by the session user's email and the client IP, before
it verifies `current_password`: the per-IP login quota, the `(email, IP)` backoff and the per-email delay of
[ADR 0039]. It then calls `after_login` with `Failed` on a wrong password and `Succeeded` on a right one (`NotChecked`
when hashing did not happen, such as `auth.busy`). The counters are the login form's, so guesses through either path
add up. Tests: after 5 wrong current passwords the 6th attempt gets `429` with `Retry-After` and hashes nothing, and a
login from that IP is refused too; with the per-IP quota spent, a password change hashes nothing.

### L1: an invite works only while its creator may invite

`invites::consume` adds to its conditional `UPDATE … RETURNING` that the creator is active and holds `users.manage`
through a role (a join of `users`, `user_roles`, `role_permissions` and `permissions`), in the same statement.
`invites::is_usable`, the cheap check before hashing, has the same condition. An invite that fails it gets
`403 invite.invalid` and stays unused, so it works again if the creator gets the permission back. Tests: a disabled
creator and a creator demoted to `user` give `invite.invalid` and leave the invite unused; promoted again, the invite
works.

### L2: the app's database role is not a superuser

- The example compose file keeps `POSTGRES_USER` as the bootstrap superuser, `postgres`, with the secret
  `postgres_password`. An init script, `docker/postgres-init/10-gtt-role.sh`, mounted read-only on
  `/docker-entrypoint-initdb.d`, runs at the first start. It creates the role `gtt`
  (`LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS`) with the password from a new secret file,
  `gtt_db_password`, and the database `gtt` owned by it. psql passes the password as a quoted variable.
  `gtt_database_url` names that role. The compose header says how to make the three files: one hex password for
  `postgres_password`, another for `gtt_db_password`, the second one again inside `gtt_database_url`.
- The server logs a warning at start when `SELECT rolsuper FROM pg_roles WHERE rolname = current_user` is true. A DB
  test checks the warning for the test superuser and its absence under `SET ROLE` to a plain role.
- [ADR 0036]'s consequence "a bug or an injected query cannot change or delete audit entries" holds only when the app
  role is not a superuser. The owner can still drop the triggers, as [ADR 0036] says; the server never sends such SQL,
  and its queries are fixed text with bind parameters, so an injection cannot add a statement.
- Checked for real: the image built, the example (without the proxy, port published on `127.0.0.1`) came up healthy,
  the migrations ran as `gtt`, `rolsuper` was false over the app's role, and the server's connections in
  `pg_stat_activity` were `gtt`'s.
- The operator guide says how to move an existing install, where `gtt` is the superuser, to the new roles.

### L3: the Host header counts only for an IP address or localhost

Without `GTT_PUBLIC_URL`, the CSRF check takes the origin from `Host` (or the HTTP/2 authority) only when the host is
an IP literal, v4 or v6, or `localhost`. For any other host there is no server origin, and every write gets
`403 csrf.rejected`. A rebinding page has a host name, so it cannot pass. With `GTT_PUBLIC_URL` set, nothing changes:
only that origin passes. The startup warning and the operator guide say: to reach the server by a host name, set
`GTT_PUBLIC_URL`. Tests: IP addresses, `[::1]` and `localhost` give an origin; `gtt.lan`, `localhost.evil.example`
and `sub.localhost` do not, and `gtt.lan` passes with `GTT_PUBLIC_URL` set to it.

### L4: the new password must differ from the current one

`new_password == current_password` gets `422` with `{ new_password: validation.password_unchanged }`, a new field
code, before any hashing. It applies always, not only while `must_change_password` is set: a change to the same
password does nothing useful. The web UI checks it first too, with its own message.

### L5: ASCII usernames, no format characters in display names, NFC emails

- **Usernames:** after NFKC, 3 to 32 characters of `[A-Za-z0-9_.-]`, with no punctuation at the start or the end.
  NFKC still runs first, so a full-width `ａｄｍｉｎ` becomes `admin`. The unique index on
  `lower(normalize(username, NFKC))` is unchanged. Existing usernames are not checked again.
- **Display names:** besides control characters (Cc), format characters (Cf) are refused, such as bidi controls
  (U+202A to U+202E, U+2066 to U+2069), zero-width spaces and U+FEFF, except U+200D, the zero-width joiner that emoji
  sequences need. The category comes from `unicode-properties` (already in the tree through sqlx).
- **Emails:** trimmed, NFC-normalized, then lower-cased, at registration, admin create, setup, the env bootstrap and
  login (all go through `validate::normalize_email`). The login rate-limit keys use the same form.
- The web UI's username hints say "A to Z, a to z, 0 to 9, _, - and .", and its messages cover the new codes.

### Hardening: `.dockerignore`

After the lines that put the folders back in, `.dockerignore` takes out `**/.env*`, `**/*.local`, `**/*.pem` and
`**/*.key`. The last matching line wins, so these files stay out wherever they are. The comment now says that the
folders come whole and that these lines take secrets out again.

### Accepted

- **L6, the per-email delay caps nothing across many IPs.** From many IPs, an attacker can still guess one account's
  password at about one guess per 5 s on each replica, plus what the per-IP quotas allow. This follows from the "never
  refuse" rule of [ADR 0039]: a refusal per email would let anyone lock an admin out. The `(email, IP)` backoff and
  the per-IP quota bound each address, and the password policy (12 characters or more) makes the rate too slow to
  matter for a good password.
- **Tag-only pins for Caddy and Postgres** in the example compose file and the CI service containers. Operators
  should get patch updates with `docker compose pull`; a digest would freeze them. The Dockerfile's build and runtime
  images stay pinned by digest ([ADR 0040]), because they decide what the image contains.
- **The `governor` maps have no key cap.** The per-IP and per-cookie limiters grow with the number of keys until the
  pruner (every minute) drops the ones back at a full quota. An IPv6 client is keyed by its /64, so one host cannot
  make many keys. A flood from many real IPv4 addresses grows the maps for at most a minute; the connection cap and the
  general limiter bound the rate of new keys.
- **Argon2 timing after a parameter change.** The dummy hash for unknown emails uses the current parameters. If a
  later version raises them, an account whose hash still has the old parameters verifies faster than an unknown email
  until its user logs in and the hash is upgraded. That version must also hash the dummy with the old parameters, or
  upgrade the stored hashes, before the timing tells accounts apart.
- **The `route_layer` quirk.** The CSRF check is a `route_layer` on the API routes, so it also runs for a method that a
  known path does not have. A `PUT` on a `POST`-only route without the CSRF header gets `403 csrf.rejected` instead of
  `405`. It changes nothing and hides nothing; the comment in `api::router` now says so.
- **HTTP/2 has no idle timeout.** An idle but live HTTP/2 connection keeps its slot until the client closes it. The
  keep-alive ping drops dead peers, and the connection cap bounds the rest. HTTP/2 is cleartext only (no TLS in the
  server), so only a proxy or a client that asks for h2c uses it.

### Not checked

- The server behind a real reverse proxy (Caddy, Traefik, nginx) with TLS. The run above used a published port and
  no proxy.
- Docker's userland proxy and IPv6: which peer address the server sees for a published IPv6 port.
- Several replicas behind one proxy: the per-replica limits and the startup lock with more than one server.
- h2c in practice: the HTTP/2 timeouts are set, but no test speaks HTTP/2 to the server.

## Consequences

- A slow or silent client loses its connection after 10 s, and at most `GTT_MAX_CONNECTIONS` connections are open at
  once. A client that is slower than 10 s between two parts of a body, or takes more than 30 s for a request, gets
  `408 request.timeout`. M7 uploads must keep within these limits or get their own.
- A stolen session cannot guess the account's password faster than the login form, and its guesses slow the login
  form for that email and IP. A user who mistypes the current password five times waits as after five failed logins.
- An admin who is disabled or demoted can no longer add users through invites they made earlier.
- A new install from the example connects as a role that is not a superuser. An existing install keeps working, with
  a warning at every start until the operator changes the roles.
- A server reached by a host name needs `GTT_PUBLIC_URL`, also on a LAN. Without it, login and every other write fail
  with `403 csrf.rejected`, and the startup warning says why.
- Usernames are ASCII. A user with a name in another script must pick an ASCII one; existing names stay. Display names
  keep every script and emoji.
- No migration rewrites stored emails. An email that was stored in a decomposed form before this change no longer
  matches at login, because login looks it up in NFC.

[ADR 0036]: 0036-postgres-schema-migrations-and-test-database.md
[ADR 0039]: 0039-http-hardening-headers-limits-proxies-rate-limits.md
[ADR 0040]: 0040-docker-image-and-example-compose.md
[`request_context`]: ../../crates/cloud-server/src/request_context.rs
