# 0040: A distroless nonroot image that you build yourself, a healthcheck subcommand, and an example compose file

**Status:** Accepted (2026-12-17), amended by [ADR 0042](0042-m5-security-review-decisions.md) and [ADR 0049](0049-recovering-an-admin-from-the-command-line-and-no-published-image-yet.md)

## Context

GTT Cloud ships as one Docker image ([cloud.md § Deployment]). M5 makes the first image and the example compose file.
Open points: the base image, how the container checks its health without a shell, whether the project publishes
images yet, and how developers start the Postgres that the DB tests need ([ADR 0036]).

Items marked (lead) were decided by the lead engineer during the M5 implementation planning, with the reason. The
other items were decided by the project owner.

## Decision

### The image

- A multi-stage `docker/Dockerfile`:
  1. Build the web UI with node and pnpm.
  2. Build `cloud-server` in release mode; it embeds the built web UI.
  3. Runtime: `gcr.io/distroless/cc-debian12:nonroot` (glibc), pinned by digest.
- The container runs as the nonroot user (uid 65532). The image creates `/data` and gives it to that user.
  `EXPOSE 8080`.
- `HEALTHCHECK CMD ["/cloud-server", "healthcheck"]`, with an interval of 30 s, a timeout of 5 s, a start period of
  20 s and 3 retries.
- (lead) All three base images are pinned by digest, and the Dockerfile names the version in a comment next to each
  digest. The build stage uses the Debian 12 (bookworm) Rust image, so its glibc is the glibc of the runtime image.
  Reason: a digest makes the build repeatable, and a binary that is built on a newer glibc does not start on an older
  one.
- (lead) pnpm is installed with `npm install --global` and the version from `"packageManager"` in `package.json`.
  Reason: Node 25 and later do not ship corepack, and this way one place decides the pnpm version.
- (lead) There is no `VOLUME /data` line. Reason: in M5 the server writes nothing to `/data`, and `VOLUME` makes
  Docker create an anonymous volume at every `docker run` without `-v`, which hides lost data and leaves volumes
  behind. The compose file declares the named volume. A named volume that is first mounted on `/data` takes the owner
  (65532) of the image's directory, so the server can write to it. A bind mount keeps the owner of the host folder.
- (lead) `.dockerignore` is an allow list (`*`, then the files that the build needs). Reason: a file such as `.env` or
  a local database can never reach the build context.

### The healthcheck subcommand

- `cloud-server healthcheck` sends `GET /healthz` over a plain TCP connection with a 3 s limit for the whole check,
  and exits with 0 on a `200` status line, otherwise with 1 and one line on stderr. The image has no shell and no
  `curl`, so the binary checks itself.
- It reads `GTT_BIND` only. It does not need the database URL or any other setting. It connects to the loopback
  address of the family of `GTT_BIND` (`127.0.0.1` for `0.0.0.0`, `[::1]` for `[::]`). When `GTT_BIND` has a specific
  address, it connects to that address.
- Without arguments the binary serves. `cloud-server serve` does the same. Another subcommand, or an extra argument,
  prints the usage on stderr and exits with 2.
- (lead) `/healthz` returns `200` when the database answers `SELECT 1` within 2 s, otherwise `503`. Reason: a server
  that cannot reach its database cannot answer any API call, so the orchestrator should see it as unhealthy.

### No published image yet

- The project publishes no image: no push and no release workflow for the cloud. Operators build the image
  themselves.
- CI builds the image in a job of its own (`docker`: no registry login, no push) and starts it against Postgres. The
  job checks the user, that `healthcheck` fails when no server runs, that the image's health check turns healthy, and
  that `/healthz` and the web UI answer. It runs when the `cloud` path filter matches, which includes `docker/` and
  `.dockerignore`.

### The example compose file

`docker/compose.example.yml`, with `docker/Caddyfile.example`:

- `proxy`: Caddy, with a fixed address on the `edge` network. It terminates TLS.
- `gtt`: on `edge` and `backend`. No published port: only the proxy reaches it. It has a `build:` context and
  `image: gtt-cloud:local`, with a comment that says that you build the image yourself for now.
  `GTT_TRUSTED_PROXIES` names the proxy's address only.
- `db`: Postgres 17 on `backend`, which is `internal`. `gtt` waits for its health check (`depends_on` with
  `service_healthy`). The check uses `pg_isready -h 127.0.0.1`: the temporary server of the first start listens on a
  socket only, so a check without `-h` passes too early.
- Secrets through `_FILE` variables and compose secrets. No default passwords. The header of the file shows how to
  make the two secret files from one random password.
- (lead) The secret files must be readable by every user of the host (`chmod 644`), in a folder that only the
  operator can enter (`chmod 700`). Reason: compose mounts a secret file with the owner and mode of the host file, and
  the server runs as uid 65532, not as the operator. A `0600` file gives the error `Permission denied`.

### The test database

(lead) `docker/compose.test.yml` runs the pinned Postgres 17 image of [ADR 0036] on `127.0.0.1:55432`, with trust
authentication or a fixed test-only password, and its data on a tmpfs. The file says clearly that it is for tests
only. Reason: a port that rarely collides with a local Postgres, a database that starts empty every time, and no
address outside the machine.

## Consequences

- The runtime image holds the binary, glibc and CA certificates, and no shell or package manager. A compromised
  process has few tools, and it runs without root.
- Debugging needs a debug image or `docker cp`; `docker exec … sh` does not work.
- The healthcheck works with the default `GTT_BIND` (`0.0.0.0:8080`), with `[::]`, and with a specific address,
  because it connects to the address that `GTT_BIND` names (loopback for an unspecified address).
- Every operator builds the image from source until a later milestone decides on publishing. The docs and the example
  compose file say so.
- The test database is never reachable from the network, and loses its data when it stops.

[ADR 0036]: 0036-postgres-schema-migrations-and-test-database.md
[cloud.md § Deployment]: ../architecture/cloud.md#deployment
