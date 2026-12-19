# Architecture overview

## System context

```mermaid
flowchart LR
    subgraph PC["User's PC (Windows / Linux)"]
        subgraph Desktop["GTT Desktop (one Tauri process)"]
            UI["Vue 3 UI (webview)"]
            Core["desktop-core (Rust)<br/>tracker, sessions, launcher,<br/>assets, backups, sync"]
            UI <-->|"commands / events<br/>(tauri-specta)"| Core
        end
        SQLite[("SQLite")]
        Files[("images/ and backups/")]
        Procs["OS process list"]
        Core --> SQLite
        Core --> Files
        Core -->|polls| Procs
    end

    subgraph Cloud["GTT Cloud (Docker, self-hosted)"]
        Server["cloud-server (Rust, axum)<br/>serves the web UI"]
        Postgres[("Postgres")]
        Blobs[("blob storage volume")]
        Server --> Postgres
        Server --> Blobs
    end

    Browser["Browser"] -->|"web UI (Vue 3)"| Server
    Core -->|"HTTPS or HTTP"| Server
    Server -->|"SGDB proxy"| SGDB["steamgriddb.com"]
```

The desktop app does not need the cloud. All cloud features are additive: the desktop app connects to a cloud
server (one in the UI; the schema allows more later), and the cloud stores copies of data that the desktop owns.

## Components

| Component        | Kind                     | Responsibility                                                               |
|------------------|--------------------------|------------------------------------------------------------------------------|
| `desktop-core`   | Rust library crate       | All desktop business logic. No dependency on Tauri ([ADR 0001]).             |
| `desktop` shell  | Tauri 2 app crate        | Wires `desktop-core` to Tauri: commands, events, tray, autostart, updater.   |
| `desktop` UI     | Vue 3 + TS SPA           | Presentation only. Holds no business state that the core does not also own.  |
| `cloud-server`   | Rust binary crate (axum) | Auth, RBAC, storage, sync API, presence, SGDB proxy, serves the web UI.      |
| `cloud-web`      | Vue 3 + TS SPA           | Web UI for users and admins.                                                 |
| `protocol`       | Rust library crate       | Request and response types shared by `desktop-core` and `cloud-server`.      |
| `sgdb`           | Rust library crate       | SteamGridDB client, used directly by desktop and by the cloud proxy.         |
| `@gtt/ui`        | Vue package              | Shared router, SVG icons, theme engine, and the CSS of buttons, fields and panels. |

## Repository layout

The repository is a monorepo ([ADR 0002]): a Cargo workspace and a pnpm workspace at the same root.

| Path                          | Contents                                           |
|-------------------------------|----------------------------------------------------|
| `apps/desktop/`               | Vue UI for the desktop app                         |
| `apps/desktop/src-tauri/`     | Tauri shell crate (thin)                           |
| `apps/cloud-web/`             | Vue UI for the cloud server                        |
| `crates/desktop-core/`        | Desktop business logic                             |
| `crates/cloud-server/`        | Cloud server                                       |
| `crates/protocol/`            | Types shared by desktop and cloud                  |
| `crates/sgdb/`                | SteamGridDB client                                 |
| `packages/ui/`                | `@gtt/ui`                                          |
| `docker/`                     | Dockerfile, compose and Caddyfile examples, the test database ([ADR 0040]) |
| `docs/`                       | This documentation                                 |
| `Cargo.toml`                  | `[workspace]`                                      |
| `pnpm-workspace.yaml`         | The pnpm workspace                                 |
| `package.json`                | Root scripts: lint, fmt, typecheck, test           |

## Stack

| Concern              | Choice                                         | Notes                                                                                         |
|----------------------|------------------------------------------------|-----------------------------------------------------------------------------------------------|
| Language (backend)   | Rust (stable), tokio                           |                                                                                               |
| Desktop shell        | Tauri 2                                        | Plugins in use: single-instance, autostart, dialog. Planned: opener (external links), updater |
| HTTP server          | axum + tower / tower-http                      | Cloud: its own accept loop on hyper-util, with timeouts and a connection cap ([ADR 0042])     |
| Database access      | sqlx                                           | SQLite on desktop, Postgres 17 on cloud. Migrations embedded; runtime queries, no `query!` macros ([ADR 0036]) |
| Process listing      | `sysinfo`                                      | See [desktop.md § Tracking](desktop.md#tracking)                                              |
| Images               | `image` crate, `pelite` for PE icon extraction |                                                                                               |
| Time zones           | `jiff`                                         | Splits sessions into local days for stats ([ADR 0022])                                        |
| Secrets on desktop   | `keyring` crate (OS credential store)          | Falls back to a 0600 file with a warning                                                      |
| Password hashing     | Argon2id, m = 19 MiB, t = 2, p = 1             | Cloud only, behind a semaphore ([ADR 0037])                                                   |
| Rate limiting        | `governor`                                     | Cloud only, in process, so the limits apply per replica ([ADR 0039])                          |
| TS bindings          | `specta` + `tauri-specta`                      | Generated, never hand-written                                                                 |
| Frontend             | Vue 3, TypeScript, Vite                        | Custom router, own SVG icons ([frontend.md](frontend.md))                                     |
| Lint / format (TS)   | oxlint, oxfmt                                  |                                                                                               |
| Lint / format (Rust) | clippy (`-D warnings`), rustfmt                |                                                                                               |
| Tests                | `cargo test`, vitest                           | Cloud DB tests: `#[sqlx::test]` against a pinned Postgres 17 ([ADR 0036])                     |
| Package manager      | pnpm                                           |                                                                                               |

## Cross-cutting conventions

### Identifiers

- Every primary key is a UUIDv7. UUIDv7 sorts by time, which keeps B-tree inserts local.
- SQLite stores UUIDs as `BLOB(16)`. Postgres uses the native `uuid` type.
- IDs are created in Rust, not by the database. Code can then build related rows before it inserts any of them.
- One exception: rows that the v2 importer creates from v2 data get UUIDv5 IDs derived from that data. The same data
  imported twice, even on two PCs, then gets the same IDs ([ADR 0010]).

### Time

- All stored timestamps are UTC.
  - SQLite: `INTEGER`, Unix epoch milliseconds.
  - Postgres: `timestamptz`.
- The UI converts to local time only to display it. The core puts sessions into local calendar days for stats, in the
  time zone that the UI sends ([ADR 0022]).
- Durations are computed from timestamps (`ended_at - started_at`). The app never counts ticks
  ([ADR 0007]).

### Errors

- Each crate defines its errors with `thiserror`. Binaries use `anyhow` only at the top level.
- The Tauri and HTTP boundaries map errors to a stable shape: `{ code: "game.not_found", message, details? }`.
  The UI branches on `code` and never parses `message`.

### Logging

- Use `tracing` everywhere.
  - Desktop logs go to a rolling file in the app log directory.
  - Cloud logs go to stdout as JSON.
- Never log secrets, tokens, passwords or file contents. Log save-file paths at `debug` only.

### Versioning

- Desktop and cloud have separate semver versions.
- The cloud API is versioned by path (`/api/v1`). `GET /api/v1/server-info` returns the lowest desktop version the
  server supports, and the desktop refuses to sync with a server that is too new or too old for it.

[ADR 0001]: ../decisions/0001-in-process-desktop-core.md
[ADR 0002]: ../decisions/0002-monorepo.md
[ADR 0007]: ../decisions/0007-polling-tracker-timestamp-sessions.md
[ADR 0010]: ../decisions/0010-rankings-count-every-source.md
[ADR 0022]: ../decisions/0022-time-zones-and-dst-for-stats.md
[ADR 0036]: ../decisions/0036-postgres-schema-migrations-and-test-database.md
[ADR 0037]: ../decisions/0037-accounts-passwords-bootstrap-registration-invites.md
[ADR 0039]: ../decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md
[ADR 0040]: ../decisions/0040-docker-image-and-example-compose.md
[ADR 0042]: ../decisions/0042-m5-security-review-decisions.md
