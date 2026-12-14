# GTT Cloud

GTT Cloud is a self-hosted server shipped as one Docker image. It contains:

- the `cloud-server` binary (axum)
- the built `cloud-web` SPA, embedded with `rust-embed`

It needs a Postgres database and a writable data volume.

## HTTP surface

| Prefix          | Purpose                                        | Auth                                  |
|-----------------|------------------------------------------------|---------------------------------------|
| `/api/v1/...`   | JSON API for the web UI and desktop clients    | Web: session cookie. Desktop: bearer access token. |
| `/oauth/...`    | Authorization and token endpoints for desktop pairing | See below                             |
| `/healthz`      | Liveness and readiness                         | None                                  |
| `/*`            | SPA assets. Unknown paths return `index.html`. | None                                  |

`GET /api/v1/server-info` is public and returns:

- server version
- the lowest supported desktop version
- whether registration is open
- whether the request came in over TLS, as seen behind the trusted proxies
- whether the SGDB proxy is enabled

The desktop calls it first, before it pairs.

## Transport security

The server accepts plain HTTP ([ADR 0003]), because many homelab setups have no TLS on the LAN. When a request is not
over TLS:

- The web UI shows a persistent banner saying that passwords and tokens are sent unencrypted.
- The desktop shows the same warning on the pairing screen, and the user must confirm it once per server.
- Cookies are set without `Secure`. Over TLS they always carry `Secure`.

The documentation recommends a reverse proxy with TLS (Caddy, Traefik, nginx). The server trusts `X-Forwarded-For`
and `X-Forwarded-Proto` only from the CIDRs in `GTT_TRUSTED_PROXIES`, and from nowhere by default.

"Reliable over HTTP" also means the protocol tolerates flaky links:

- Every mutating sync call is idempotent (see [sync.md](sync.md)).
- Uploads can resume.
- The desktop retries with exponential backoff and jitter.

## Accounts and authentication

### Users

- Passwords are hashed with Argon2id (OWASP parameters at the time of release). The parameters are stored in the hash
  string, so they can be raised later.
- **Bootstrap.** On first start with no users, the server prints a one-time setup token to the log. Opening
  `/setup?token=…` creates the first admin. `GTT_BOOTSTRAP_ADMIN_EMAIL` and `GTT_BOOTSTRAP_ADMIN_PASSWORD` can be set
  instead, for automated deployments.
- **Registration modes**, set by admins: `closed` (admins create users), `invite` (single-use invite links) and
  `open`. The default is `closed`.
- **Login rate limits** apply per IP and per account, with exponential backoff. Every failed login gets the same
  generic error.
- **Password reset.** The server sends no email and has no SMTP settings. An admin resets a password by hand from the
  admin pages:
  1. The admin sets a temporary password. The server sets `users.must_change_password` and revokes all of the user's
     sessions.
  2. The admin passes the temporary password to the user outside the app.
  3. At the next login, the user must choose a new password before doing anything else.

### Web sessions

- Login creates an `auth_sessions` row with `session_type = 'web'`. The browser gets an opaque random token in an
  `HttpOnly`, `SameSite=Lax` cookie. The database stores only the token's SHA-256 hash.
- **CSRF.** Mutating requests must carry `X-GTT-CSRF: 1`, and their `Origin` must match the server's own origin. With
  `SameSite=Lax`, this blocks cross-site form posts.
- **Expiry.** Sessions expire after a sliding window (default 30 days). Users can revoke their sessions from the
  profile page.

### Desktop pairing: OAuth 2.0 authorization code with PKCE

The desktop is a public OAuth client (`client_id = gtt-desktop`). Redirects use the loopback interface, as RFC 8252
specifies:

```mermaid
sequenceDiagram
    autonumber
    participant D as Desktop
    participant B as Browser
    participant C as Cloud
    D->>C: GET /api/v1/server-info
    C-->>D: versions, registration, TLS status
    Note over D: generate code_verifier and state,<br/>listen on 127.0.0.1 (random port)
    D->>B: open /oauth/authorize (see parameters below)
    B->>C: GET /oauth/authorize
    C-->>B: login page, or reuse the existing web session
    B->>C: log in and approve "Connect device_name?"
    C-->>B: 302 to the loopback redirect_uri with code and state
    B->>D: GET http://127.0.0.1:PORT/cb with code and state
    Note over D: check state
    D->>C: POST /oauth/token (code, code_verifier, redirect_uri)
    C-->>D: access_token (15 min), refresh_token, device_id
```

Parameters of the `/oauth/authorize` request (step 3):

| Parameter        | Value                                        |
|------------------|----------------------------------------------|
| `response_type`  | `code`                                       |
| `client_id`      | `gtt-desktop`                                |
| `redirect_uri`   | `http://127.0.0.1:<port>/cb`                 |
| `code_challenge` | S256 hash of `code_verifier`                 |
| `state`          | random value, checked on redirect (step 8)   |
| `device_name`    | the PC's hostname, editable before approval  |

- **Approval** creates a `devices` row and an `auth_sessions` row with `session_type = 'device'`.
- **Tokens** are opaque random values. The server stores them hashed, so revoking a device or session takes effect at
  once, without JWT blocklists.
- **Refresh tokens rotate** on every use. If an old refresh token is used again, the server treats it as theft and
  revokes the whole session.
- **Storage.** The desktop keeps the refresh token in the OS credential store, and the access token in memory only.
- **Multiple sessions.** A user can have any number of devices and sessions. A desktop can connect to more than one
  server (`cloud_accounts`), but each desktop install has only one account per server.
- **Redirect validation.** The authorization endpoint accepts only `http://127.0.0.1:<port>/cb` and `http://[::1]:<port>/cb`.
  Any port is allowed, as RFC 8252 §7.3 requires.

### Roles and permissions

- **Seeded roles:**
  - `admin`: user management, server settings, the storage overview, and the game catalog.
  - `user`: everything about their own data.
- Permissions are strings, such as `users.manage`, `server.settings`, `catalog.merge`, `stats.view_public`,
  `files.read_any`.
  They are seeded, and roles map to them through `role_permissions`. Handlers declare what they need through an
  extractor: `RequirePermission<"users.manage">`.
- **Ownership is not a permission.** Every query for user-owned data is scoped by the authenticated `user_id` inside
  the repository function. Handlers cannot call an unscoped variant, and none exists.
  - The ID-guessing case gets an integration test for every endpoint: user B requests user A's file ID and must get
    `404`, not `403`, so the response does not reveal that the file exists.
  - **Admin access to other users' saves** goes through separate, admin-only endpoints that are explicitly unscoped
    and require the `files.read_any` permission. The admin first types a confirmation string, like GitHub's
    repository-delete dialog: `<username>/<game display name>`. The unlock is valid for that `user_game` only, for
    15 minutes. While it lasts, the admin can browse that game's snapshots and download them. Every unlock and every
    download is written to `audit_log`. Admins can always see storage usage per user without unlocking.

### Per-device permissions

Each `devices` row has `can_upload` and `can_download` (both default `true`) and `revoked_at`. A user can make a
device upload-only or revoke it from the web UI. Revoking a device also revokes its sessions.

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
3. **`HEAD /api/v1/uploads/{id}`** returns `Upload-Offset`. The client calls it to resume after a dropped connection.
4. **`POST /api/v1/uploads/{id}/complete`.** The server re-hashes the temp file, then checks the size and the SHA-256.
   - On a match, it renames the temp file to its blob path (same filesystem, so the rename is atomic) and inserts the
     `blobs` row in one transaction.
   - On a mismatch, it marks the session `failed` and deletes the temp file.

Rules:

- A partial upload is never readable. Temp files are not reachable through any download endpoint.
- Upload sessions expire after 24 h. A background job deletes expired sessions and their temp files.
- The server enforces per-user storage quotas (optional, set by admins) at step 1 by comparing against declared
  sizes, and again at step 4.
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
- **Path validation.** The server checks each path: relative, `/` separators only, no `..` segment, no empty
  segments, no NUL, and at most 1024 bytes. Within one snapshot, no two paths may differ only in case, because the
  snapshot must restore on Windows.

### Versioning and deletion

- Every snapshot is a version. Restoring an older snapshot never deletes newer ones.
- Deleting a snapshot is a soft delete (`deleted_at`). Deleted snapshots stay in a trash view for
  `GTT_TRASH_RETENTION_DAYS` (default 30), then a job purges them.
- After a purge, blobs that no live or trashed snapshot references (and that are not a profile picture) are deleted.
- **Retention.** The server applies the same two policies as the desktop
  ([desktop.md § Retention](desktop.md#retention)): newest N and/or newer than X days, one policy for auto snapshots
  and one for manual snapshots. When a game is first mapped, the server copies both policies from the desktop's
  `game_backup_config`. After that, the two sides are configured separately.

### Downloads

- `GET /api/v1/snapshots/{id}/archive` streams the snapshot as a zip that is built on the fly. It uses no temp file and
  sets a safe `Content-Disposition` file name.
- `GET /api/v1/blobs/{id}` returns a single file, for the desktop's restore.
- Both endpoints check ownership and, for device tokens, `can_download`.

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
- **Admin merge.** An admin can merge two catalog games, for example a duplicate SGDB entry. The merge moves every
  `user_games.game_id` and external ID to the surviving row.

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
- **Feed.** The web UI shows "now playing" for public live sessions, and a per-user public profile with their
  identified games and totals. It gets updates through Server-Sent Events (`GET /api/v1/presence/stream`). SSE works
  through simple proxies and over plain HTTP, and needs no WebSocket upgrade.
- **Social scope: global.** Any logged-in user on a server can see every other user's public data. GTT Cloud is
  meant for home servers, where the users usually know each other. There are no friends or follows.

### Rankings

Rankings compare users on one server:

- **Per game:** hours played this week and all time, for each identified game (`user_games.game_id` set).
- **Overall:** total hours this week and all time, over all games.

What counts:

- Only public sessions count, and private sessions never do.
- Unidentified games count only in the overall rankings, never in a per-game one.
- Legacy offsets (`device_game_mappings.imported_seconds`) count only in all-time rankings, and only when the user's
  default visibility is `public`. They have no date, so they never count in weekly rankings.

A user whose default visibility is `private` does not appear in any ranking. Rankings are computed by a query over
`game_sessions`, and the result is cached for 5 minutes.

## Profile pictures

- A profile picture is a blob owned by the user, referenced by `users.profile_picture_blob_id`, with
  `profile_picture_updated_at`.
- **Upload.** The web UI or the desktop uploads an image. The server decodes it, re-encodes it as a 512×512 WebP,
  and strips its metadata. Any input that fails to decode is rejected, so arbitrary bytes are never served as an
  image.
- **Sync both ways.** On connect and on every sync, the desktop compares `profile_picture_updated_at` with its local
  copy. The newer picture wins: the desktop either downloads the server's picture or uploads its own. The desktop
  stores its local picture in `local_users.avatar_path`.

## SteamGridDB proxy

When an admin sets `GTT_SGDB_API_KEY`, the server proxies a small subset of the SGDB API to authenticated users:

- `GET /api/v1/sgdb/search?term=`
- `GET /api/v1/sgdb/games/{sgdb_id}`
- `GET /api/v1/sgdb/games/{sgdb_id}/assets?kind=icon|hero|grid`
- `GET /api/v1/sgdb/image?url=` (only URLs on SGDB's CDN host allowlist, to prevent SSRF)

Rules:

- **Cache.** Responses are cached in Postgres, and images on disk, with a TTL (default 7 days). One SGDB request then
  serves every user.
- **Rate limit.** Requests are rate-limited per user. The proxy never serves unauthenticated requests, so the server
  cannot become an open proxy for the admin's key.
- **Fallback order on the desktop:** the connected cloud proxy first, then the user's own key, then no SGDB.

## Web UI

The web UI is a Vue SPA with the same tooling and `@gtt/ui` package as the desktop.

- **User pages:**
  - dashboard
  - games and stats
  - sessions
  - saves: browse snapshots, download as zip, delete, trash
  - devices: rename, permissions, revoke
  - profile and avatar
  - privacy: default visibility, private session
  - public feed and user profiles
- **Admin pages:** users (create, disable, roles, password reset), invites, registration mode, storage usage per
  user, quotas, save access with the confirmation string, audit log, SGDB proxy status, catalog merge.
- **Rankings** appear on game pages and on a server-wide leaderboard page.

## Deployment

```yaml
# docker/compose.example.yml
services:
  gtt:
    image: ghcr.io/<owner>/gtt-cloud:latest
    environment:
      GTT_DATABASE_URL: postgres://gtt:gtt@db/gtt
      GTT_PUBLIC_URL: https://gtt.example.com
      GTT_DATA_DIR: /data
      GTT_TRUSTED_PROXIES: 172.16.0.0/12
      # GTT_SGDB_API_KEY: ...
    volumes: [ "gtt-data:/data" ]
    ports: [ "8080:8080" ]
    depends_on: [ db ]
  db:
    image: postgres:17
    environment: { POSTGRES_USER: gtt, POSTGRES_PASSWORD: gtt, POSTGRES_DB: gtt }
    volumes: [ "gtt-db:/var/lib/postgresql/data" ]
volumes: { gtt-data: {}, gtt-db: {} }
```

- **Image.** A multi-stage build produces a small runtime image (distroless or alpine) that runs as a non-root user.
- **Startup.** On startup, the server runs migrations under a Postgres advisory lock, so several replicas can start
  at the same time safely.
- **Operator backups.** Operators must back up two things together: Postgres (`pg_dump`) and the `/data` volume. The
  operator guide must say this clearly.

[ADR 0003]: ../decisions/0003-plain-http-allowed.md
[ADR 0005]: ../decisions/0005-sgdb-game-identity.md
[ADR 0006]: ../decisions/0006-content-addressed-backups.md
