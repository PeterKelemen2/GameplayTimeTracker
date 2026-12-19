# Open questions

Each question here needs a decision before the milestone named in brackets. When a question is decided, move the
answer into the relevant document or ADR and delete the question from this list.

The Proton and Wine matching question is now a gate in the [roadmap](roadmap.md#m1-tracking-core), and S3 storage and
federation are in the [backlog](roadmap.md#backlog).

## A private backups root on Windows when other users can write to it [before M7]

On Unix the blob store's folders are `0700` and its files `0600`. On Windows they inherit the permissions of the
root. A root that the user chose on a drive or folder where other users can write (for example a folder in the root
of a second drive, whose default permissions let every authenticated user create files) lets another user put
files, links or junctions in `blobs/` between two operations. The core works through folder handles and never
follows a link there, but the other user could still read the save backups, or fill the store. Open points:

- whether the core sets a private DACL (the user, SYSTEM and Administrators only, without inheritance) on `blobs/`
  when it creates it, and on an existing `blobs/` at a root move
- whether a root move refuses, or warns about, a folder that other users can write to
- how this interacts with a backups root on FAT32 or exFAT, which has no permissions at all

## Rate limits that each replica keeps for itself [before M8]

The general limiter, the login limits and the failure counters live in the memory of one server process
([ADR 0039]). With N replicas, a client can make N times each limit, and a restart clears the counters. The example
runs one replica, but the design already counts on several: the startup lock lets them start together, and the
presence feed of M8 relays its events between replicas through Postgres
([cloud.md § Presence](architecture/cloud.md#presence-and-public-stats)). Open points:

- whether v1 supports more than one replica, or the operator guide says that a server runs as one process
- if it does, whether the login failure counters, which slow a password guess, move into Postgres, and what that
  costs on the path of every login
- whether the general limiter stays per replica in any case, because a shared one needs a write to Postgres for every
  request

## Publishing the image, and where [before the first public cloud release]

The project publishes no image. Operators build it from `docker/Dockerfile` ([ADR 0040]), and the first build takes
several minutes. M6 is the first milestone where a desktop talks to the server, so from then on people who do not
build from source will want an image. M6 decided not to publish one yet: the image is for development only
([ADR 0049]). Open points:

- whether to publish at all, and the registry (GitHub Container Registry or Docker Hub)
- the tags: a version tag, `latest`, and how the cloud's version relates to the desktop's
- whether the image is built for `arm64` as well as `amd64`, because many home servers are ARM boards
- a release workflow for the image, and whether the image is signed and carries a provenance record

## The cost of a user's all-time totals [before M8]

`GET /api/v1/stats/games` and `GET /api/v1/user-games/{id}` read all of the user's sessions on every request, and merge
their overlaps in memory ([ADR 0048]). A user with years of synced history makes each of these requests heavy. It
reads only the user's own data, under the general rate limit, so the M6 security review left it
([ADR 0051]). Open points:

- whether the M8 rollup table `user_game_daily_totals` also serves the user's own totals, or only public totals and
  rankings, given that the user's own totals include private sessions
- if not, whether the server caches each user's totals and clears the cache on a batch or a tombstone

## Disabled and deleted users [before M8]

An admin can disable a user in M5: the user cannot log in, and their sessions end. Nothing deletes a user
([ADR 0036]). The foreign key from `audit_log` to `users` has `NO ACTION`, so a user with audit entries cannot be
deleted, and `SET NULL` cannot replace it, because the append-only trigger refuses the update that it would run. Open
points:

- whether a disabled user still shows in the public feed, in profiles and in rankings
  ([cloud.md § Rankings](architecture/cloud.md#rankings)), and whether their sessions and saves still count
- whether the server deletes users at all, or only disables them and removes their personal data
- if it deletes: how the audit rows keep their actor (drop the foreign key, or keep an anonymized user row), and what
  happens to the user's blobs, snapshots and synced sessions

[ADR 0036]: decisions/0036-postgres-schema-migrations-and-test-database.md
[ADR 0039]: decisions/0039-http-hardening-headers-limits-proxies-rate-limits.md
[ADR 0040]: decisions/0040-docker-image-and-example-compose.md
[ADR 0048]: decisions/0048-the-m6-web-ui-games-sessions-stats-devices-consent.md
[ADR 0051]: decisions/0051-m6-security-review-decisions.md
[ADR 0049]: decisions/0049-recovering-an-admin-from-the-command-line-and-no-published-image-yet.md
