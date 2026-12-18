# 0036: One Postgres migration per milestone, an append-only audit log by trigger, and DB tests against a pinned Postgres 17

**Status:** Accepted (2026-12-17), amended by [ADR 0042](0042-m5-security-review-decisions.md) and [ADR 0043](0043-desktop-pairing-oauth-devices-token-rotation-revocation.md)

## Context

M5 is the first milestone of the cloud server ([roadmap](../roadmap.md#m5-cloud-foundation)). It needs Postgres, its
migrations, seed data for roles and permissions, and a way to test the queries. [cloud-schema.md] describes the whole
schema of every cloud milestone, but M5 uses only the account tables.

Open points: whether the first migration creates every documented table or only M5's, how several replicas run
migrations at start, how `audit_log` stays append-only when the app owns its tables, and how the DB tests run on a
developer machine and in CI.

The project owner decided the migration scope, the append-only rule and the test setup. The lead engineer decided the
other points during the M5 implementation planning; each one gives its reason.

## Decision

### Migrations

- **One migration per milestone.** `crates/cloud-server/migrations/0001_*.sql` creates only M5's tables: `users`,
  `roles`, `permissions`, `user_roles`, `role_permissions`, `invites`, `auth_sessions`, `server_settings` and
  `audit_log`. Each later milestone adds one migration for its own tables.
- **M5 tables have their full documented shape.** Columns that later milestones use but that live on M5 tables are
  created now: `users.default_visibility`, `private_mode_until`, `storage_quota_bytes`, `profile_picture_blob_id`,
  `profile_picture_updated_at`, and the refresh columns of `auth_sessions`. A later migration then adds no column to
  an M5 table that the docs already show.
- **Deferred foreign keys.** `auth_sessions.device_id` is a nullable `uuid` with no foreign key until M6 creates
  `devices`. `users.profile_picture_blob_id` has no foreign key until M7 creates `blobs`. The migration of that
  milestone adds the constraint.
- (lead) **Embedded, run at start, under our own lock.** Migrations are embedded with `sqlx::migrate!`. At start the
  server takes a session-level `pg_advisory_lock(<fixed 64-bit key>)` on one dedicated connection, runs the
  migrations, runs the bootstrap ([ADR 0037]), and releases the lock. sqlx also takes its own migrate lock. Reason:
  several replicas can start at once, and our lock makes "migrate, then bootstrap" one step, not only the migration.
- (lead) **Runtime queries.** Queries use `sqlx::query` and `query_as` with binds, never the `query!` macros. Reason:
  the build then needs no database and no offline query cache, the same as `desktop-core`.
- (lead) **Types.** Times are `timestamptz`. IDs are UUIDv7, made in Rust ([overview.md § Identifiers]).

### Seed data

- (lead) The migration seeds the roles `admin` and `user`, and these permissions: `users.manage`, `server.settings`,
  `audit.read`, `catalog.merge`, `stats.view_public`, `files.read_any`, `storage.view`. `admin` gets all of them;
  `user` gets `stats.view_public`. Reason: M5 seeds every permission that the docs name, so a later milestone only
  adds grants, never a permission that an existing role may already need.
- (lead) Role and permission IDs are fixed UUIDs written in the migration. Reason: seed data is part of the schema,
  and the same IDs on every server make tests and later migrations simple.

### Server settings

(lead) M5 uses two kinds of `server_settings` keys. Reason: one key/value table is enough, and no new table is needed.

| Key                        | Value                                                                  |
|----------------------------|------------------------------------------------------------------------|
| `registration_mode`        | `"closed"`, `"invite"` or `"open"`. A missing row means `closed`.      |
| `setup_token.<sha256 hex>` | `{ "expires_at": … }`, one row for each valid setup token ([ADR 0037]) |

### The audit log is append-only through a trigger

- `audit_log` has a `BEFORE UPDATE OR DELETE … FOR EACH ROW` trigger and a `BEFORE TRUNCATE … FOR EACH STATEMENT`
  trigger. Both raise an exception.
- The server uses one database user, as in the compose file. That user owns the tables, and a `REVOKE` does not bind
  the owner. The trigger does.
- The trigger guards against bugs in the app and against SQL injection through the app. It does not guard against a
  database superuser or the owner, who can drop the trigger. Earlier docs said "the app role has no UPDATE or DELETE";
  they now name the trigger.

### Connection pool

(lead) `GTT_DB_MAX_CONNECTIONS` sets the pool size (default 10). Acquiring a connection times out after 5 s. Reason: a
bounded wait gives an error instead of a hung request when the database is slow or the pool is full.

### Tests

- DB tests use `#[sqlx::test]`: each test gets a fresh database, and the tests run in parallel. They need a running
  Postgres, named by `DATABASE_URL`.
- One Postgres 17 image, pinned by its exact patch tag (`postgres:17.12-bookworm` at the start of M5), is used in
  `docker/compose.test.yml` for local runs and as the service container of the Linux CI Rust job.
- Without `DATABASE_URL`, the DB tests skip with a clear message, so `cargo test` passes without Docker. The Windows CI
  job skips them: the server runs only on Linux.
- (lead) `#[sqlx::test]` panics when `DATABASE_URL` is not set, so each DB test is gated: a small wrapper macro or a
  runtime check at the top of the test that prints a message and returns. Reason: no `cfg` flag to remember. The
  implementer picks the cleanest mechanism that works and documents it next to the tests.
- To start the test database: `docker compose -f docker/compose.test.yml up -d`, then run the tests with
  `DATABASE_URL` set to the address that the compose file names ([ADR 0040]).

## Consequences

- The first migration stays small and readable. The full schema in [cloud-schema.md] says which milestone's migration
  creates each table.
- Two foreign keys are missing until M6 and M7. Until then nothing writes `auth_sessions.device_id` or
  `users.profile_picture_blob_id`, so no row can point at a row that does not exist.
- A bug or an injected query cannot change or delete audit entries. This holds only when the app role is not a
  superuser ([ADR 0042](0042-m5-security-review-decisions.md)). An operator with database access still can.
- No user is ever deleted in M5 (admins disable users), so the trigger never blocks a cascade from `users`. A later
  feature that deletes users must keep their audit rows.
- `cargo test` stays green on a machine without Docker. A developer who changes queries must start the test database
  to run the DB tests, and CI on Linux always runs them.

[ADR 0037]: 0037-accounts-passwords-bootstrap-registration-invites.md
[ADR 0040]: 0040-docker-image-and-example-compose.md
[cloud-schema.md]: ../data/cloud-schema.md
[overview.md § Identifiers]: ../architecture/overview.md#identifiers
