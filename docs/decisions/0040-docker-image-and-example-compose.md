# 0040: A distroless nonroot image that you build yourself, a healthcheck subcommand, and an example compose file

**Status:** Accepted (2026-12-17)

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
- `HEALTHCHECK CMD ["/cloud-server", "healthcheck"]`.

### The healthcheck subcommand

- `cloud-server healthcheck` sends `GET http://127.0.0.1:<port of GTT_BIND>/healthz` with a short timeout, and exits
  with 0 or 1. The image has no shell and no `curl`, so the binary checks itself.
- Without arguments the binary serves. `cloud-server serve` does the same.
- (lead) `/healthz` returns `200` when the database answers `SELECT 1` within 2 s, otherwise `503`. Reason: a server
  that cannot reach its database cannot answer any API call, so the orchestrator should see it as unhealthy.

### No published image yet

- The project publishes no image: no push and no release workflow for the cloud. Operators build the image
  themselves.
- CI builds the image (`docker build`, no push) in the cloud job or in a job of its own, to prove that the Dockerfile
  works.

### The example compose file

`docker/compose.example.yml`, with `docker/Caddyfile.example`:

- `proxy`: Caddy, with a fixed address on the `edge` network. It terminates TLS.
- `gtt`: on `edge` and `backend`. No published port: only the proxy reaches it. The image line says that you build
  the image yourself for now: a `build:` context, or `image: gtt-cloud:local` with a comment.
  `GTT_TRUSTED_PROXIES` names the proxy's address only.
- `db`: Postgres 17 on `backend`, which is `internal`.
- Secrets through `_FILE` variables and compose secrets. No default passwords.

### The test database

(lead) `docker/compose.test.yml` runs the pinned Postgres 17 image of [ADR 0036] on `127.0.0.1:55432`, with trust
authentication or a fixed test-only password, and its data on a tmpfs. The file says clearly that it is for tests
only. Reason: a port that rarely collides with a local Postgres, a database that starts empty every time, and no
address outside the machine.

## Consequences

- The runtime image holds the binary, glibc and CA certificates, and no shell or package manager. A compromised
  process has few tools, and it runs without root.
- Debugging needs a debug image or `docker cp`; `docker exec … sh` does not work.
- The healthcheck connects to `127.0.0.1`. It works with the default `GTT_BIND` (`0.0.0.0:8080`). A `GTT_BIND` on
  one other address makes the check fail; inside a container there is no reason to set one.
- Every operator builds the image from source until a later milestone decides on publishing. The docs and the example
  compose file say so.
- The test database is never reachable from the network, and loses its data when it stops.

[ADR 0036]: 0036-postgres-schema-migrations-and-test-database.md
[cloud.md § Deployment]: ../architecture/cloud.md#deployment
