# 0049: Recovering an admin from the command line, and no published image yet

**Status:** Accepted (2026-12-18)

## Context

Two open questions were due before M6:

- **Recovering the only admin.** The server sends no email. An admin resets other users' passwords in the web UI, and
  the env bootstrap and the setup token work only while no user exists ([ADR 0037]). If the only admin forgets their
  password, nobody can log in as an admin.
- **Publishing the image.** Operators build the image from source ([ADR 0040]). M6 is the first milestone where a
  desktop talks to the server.

A third one, a view of deleted games on the desktop, is decided in [ADR 0050].

Items marked (lead) were decided by the lead engineer during the M6 implementation planning, with the reason. The
other items were decided by the project owner.

## Decision

### `cloud-server reset-password`

`cloud-server reset-password <email-or-username>`:

- Sets a random temporary password of 20 characters. It is printed once to stdout and never logged.
- Hashes it with Argon2id, through the same hasher as the server.
- Sets `must_change_password`, so the user picks a new password at the next login.
- Revokes all of the user's sessions and devices.
- Writes the audit entry `user.password_reset` with `actor_user_id = NULL` and the details `{ "via": "cli" }`.
- Works for any user, not only admins.
- Needs the database URL. (lead) It reads `GTT_DATABASE_URL` or `GTT_DATABASE_URL_FILE`, as the server does. Reason:
  inside the container these are already set, so the operator passes nothing.
- It refuses to run while migrations are pending ("start the server once first"); it never migrates.
- Runs as `docker compose exec gtt /cloud-server reset-password <email-or-username>`: the image has the binary and no
  shell, and `exec` gives the command the container's settings.

The operator guide gets a section about it.

### No published image yet

The project still publishes no image. Operators build it from source; the image is for development only. The open
question stays, due before the first public cloud release.

## Consequences

- An operator with shell access to the host can always get an admin back in, without SQL.
- The audit log shows each command-line reset, with no actor.
- Anyone who can run `docker compose exec` on the host can take over any account. That person can already read the
  database, so this gives them nothing new.
- Every operator still builds the image. The registry, the tags, `arm64` and signing are decided before the first
  public cloud release.

[ADR 0037]: 0037-accounts-passwords-bootstrap-registration-invites.md
[ADR 0040]: 0040-docker-image-and-example-compose.md
[ADR 0050]: 0050-the-deleted-games-view-on-the-desktop.md
