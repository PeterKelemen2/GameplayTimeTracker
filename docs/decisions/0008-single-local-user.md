# 0008: One local user per install

**Status:** Accepted (2026-12-14)

## Context

The planned desktop schema has a `local_users` table, which allows several local profiles.

## Decision

v1 supports one local user per install. The `local_users` table and every `local_user_id` foreign key stay, so that
profiles can be added later without a migration of existing data. The UI has no profile switcher.

## Consequences

- Queries still filter by `local_user_id`. Take it from the core's context; do not hard-code it.
- Application settings are per machine and user settings are per user. Keep the two scopes separate now, even
  though each install has one user.
