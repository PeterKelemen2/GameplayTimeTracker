-- M5: accounts, roles and permissions, invites, sessions, server settings and the audit log
-- (ADR 0036; docs/data/cloud-schema.md).
--
-- Only M5's tables. The M5 tables have their full documented shape, so later migrations add tables
-- and foreign keys, not columns to these tables. Two foreign keys come later:
-- - `auth_sessions.device_id`: M6, with `devices`.
-- - `users.profile_picture_blob_id`: M7, with `blobs`.
--
-- IDs are UUIDv7, made in Rust. The seeded roles and permissions have fixed IDs (below), the same on
-- every server; `crate::db` names the role IDs.
--
-- ON DELETE rules. M5 never deletes a user (admins disable users), but the rules say what a later
-- feature that does must handle:
-- - What belongs to a user goes with it: `user_roles`, `auth_sessions` and the invites the user
--   created: CASCADE.
-- - An invite that a user redeemed stays, without the user: SET NULL.
-- - Audit entries are history: NO ACTION on `audit_log.actor_user_id`. Deleting a user with audit
--   entries fails, and the append-only trigger refuses to change the entries (ADR 0036).
-- - A role that users or invites hold cannot be deleted: RESTRICT. Its grants go with it: CASCADE.
--
-- Postgres does not index foreign keys on its own; each foreign key column has an index, or is the
-- first column of one.

CREATE TABLE users (
    id                         uuid        PRIMARY KEY,
    -- Trimmed and lower-cased by the server; the login name.
    email                      varchar     NOT NULL,
    -- The display handle, stored after NFKC as the user typed it. Unique on its NFKC, lower-cased
    -- form (users_username_key below).
    username                   varchar     NOT NULL,
    -- Argon2id PHC string.
    password_hash              varchar     NOT NULL,
    display_name               varchar,
    -- No foreign key until M7 creates `blobs`.
    profile_picture_blob_id    uuid,
    profile_picture_updated_at timestamptz,
    default_visibility         varchar     NOT NULL DEFAULT 'public'
                                           CHECK (default_visibility IN ('public', 'private')),
    -- NULL: off; 'infinity': until turned off.
    private_mode_until         timestamptz,
    -- NULL: unlimited.
    storage_quota_bytes        bigint      CHECK (storage_quota_bytes >= 0),
    must_change_password       boolean     NOT NULL DEFAULT false,
    is_active                  boolean     NOT NULL DEFAULT true,
    created_at                 timestamptz NOT NULL,
    updated_at                 timestamptz,
    CONSTRAINT users_email_key UNIQUE (email)
);

-- The authority on username uniqueness: `Admin`, `admin` and full-width `ａｄｍｉｎ` are one name.
-- The server checks the same rule first, for a clear error (ADR 0037).
CREATE UNIQUE INDEX users_username_key ON users (lower(normalize(username, NFKC)));

CREATE TABLE roles (
    id          uuid    PRIMARY KEY,
    name        varchar NOT NULL UNIQUE,
    description varchar
);

CREATE TABLE permissions (
    id          uuid    PRIMARY KEY,
    name        varchar NOT NULL UNIQUE,
    description varchar
);

CREATE TABLE user_roles (
    user_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    role_id uuid NOT NULL REFERENCES roles (id) ON DELETE RESTRICT,
    PRIMARY KEY (user_id, role_id)
);
CREATE INDEX user_roles_role_id_idx ON user_roles (role_id);

CREATE TABLE role_permissions (
    role_id       uuid NOT NULL REFERENCES roles (id) ON DELETE CASCADE,
    permission_id uuid NOT NULL REFERENCES permissions (id) ON DELETE CASCADE,
    PRIMARY KEY (role_id, permission_id)
);
CREATE INDEX role_permissions_permission_id_idx ON role_permissions (permission_id);

CREATE TABLE invites (
    id                 uuid        PRIMARY KEY,
    -- sha256 hex of the token; the token itself is never stored (ADR 0037).
    token_hash         varchar     NOT NULL UNIQUE,
    created_by_user_id uuid        NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    role_id            uuid        NOT NULL REFERENCES roles (id) ON DELETE RESTRICT,
    expires_at         timestamptz NOT NULL,
    used_by_user_id    uuid        REFERENCES users (id) ON DELETE SET NULL,
    used_at            timestamptz,
    created_at         timestamptz NOT NULL
);
CREATE INDEX invites_created_by_user_id_idx ON invites (created_by_user_id);
CREATE INDEX invites_role_id_idx ON invites (role_id);
CREATE INDEX invites_used_by_user_id_idx ON invites (used_by_user_id);

CREATE TABLE auth_sessions (
    id                          uuid        PRIMARY KEY,
    user_id                     uuid        NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    -- NULL for web sessions. No foreign key until M6 creates `devices`.
    device_id                   uuid,
    session_type                varchar     NOT NULL CHECK (session_type IN ('web', 'device')),
    -- sha256 hex of the secret. web: the cookie token; device: the current access token.
    token_hash                  varchar,
    access_expires_at           timestamptz,
    -- Device sessions only; rotated on every use (M6).
    refresh_token_hash          varchar,
    previous_refresh_token_hash varchar,
    refresh_rotated_at          timestamptz,
    expires_at                  timestamptz NOT NULL,
    -- Written at most every 5 minutes (ADR 0038).
    last_used_at                timestamptz,
    last_ip                     inet,
    -- Stored at login, at most 256 bytes.
    user_agent                  varchar,
    revoked_at                  timestamptz,
    created_at                  timestamptz NOT NULL,
    -- A web session never has a device.
    CHECK (session_type = 'device' OR device_id IS NULL)
);
CREATE INDEX auth_sessions_user_id_idx ON auth_sessions (user_id);
CREATE INDEX auth_sessions_device_id_idx ON auth_sessions (device_id);

-- M5 keys: `registration_mode` and `setup_token.<sha256 hex>` (ADR 0036).
CREATE TABLE server_settings (
    key        varchar     PRIMARY KEY,
    value      jsonb       NOT NULL,
    updated_at timestamptz
);

CREATE TABLE audit_log (
    id            uuid        PRIMARY KEY,
    -- NULL for actions without a logged-in actor. NO ACTION: see the ON DELETE rules above.
    actor_user_id uuid        REFERENCES users (id),
    -- user.create, role.set, invite.create, …
    action        varchar     NOT NULL,
    target_type   varchar,
    target_id     uuid,
    details       jsonb,
    ip            inet,
    created_at    timestamptz NOT NULL
);
CREATE INDEX audit_log_created_at_idx ON audit_log (created_at);
CREATE INDEX audit_log_target_idx ON audit_log (target_type, target_id);
CREATE INDEX audit_log_actor_user_id_idx ON audit_log (actor_user_id);

-- The audit log is append-only (ADR 0036). The server's database user owns the tables, so a REVOKE
-- would not bind it; these triggers do. They guard against app bugs and SQL injection through the
-- app, not against the owner or a superuser, who can drop them.
--
-- The row trigger fires only for rows that exist: an UPDATE or DELETE that matches no row succeeds
-- and changes nothing.
CREATE FUNCTION audit_log_refuse_change() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'audit_log is append-only: % is not allowed', TG_OP
        USING ERRCODE = 'insufficient_privilege';
END;
$$;

CREATE TRIGGER audit_log_no_update_or_delete
    BEFORE UPDATE OR DELETE ON audit_log
    FOR EACH ROW EXECUTE FUNCTION audit_log_refuse_change();

CREATE TRIGGER audit_log_no_truncate
    BEFORE TRUNCATE ON audit_log
    FOR EACH STATEMENT EXECUTE FUNCTION audit_log_refuse_change();

-- Seed data (ADR 0036). Fixed IDs, the same on every server. Later milestones only add grants.
INSERT INTO roles (id, name, description) VALUES
    ('00000000-0000-7000-8000-000000000001', 'admin', 'Manages the server and its users'),
    ('00000000-0000-7000-8000-000000000002', 'user', 'A regular account');

INSERT INTO permissions (id, name, description) VALUES
    ('00000000-0000-7000-8000-000000000101', 'users.manage', 'Create, disable and change users, roles and invites'),
    ('00000000-0000-7000-8000-000000000102', 'server.settings', 'Change the server settings'),
    ('00000000-0000-7000-8000-000000000103', 'audit.read', 'Read the audit log'),
    ('00000000-0000-7000-8000-000000000104', 'catalog.merge', 'Merge games in the shared catalog'),
    ('00000000-0000-7000-8000-000000000105', 'stats.view_public', 'See the public stats of other users'),
    ('00000000-0000-7000-8000-000000000106', 'files.read_any', 'Download any user''s save files'),
    ('00000000-0000-7000-8000-000000000107', 'storage.view', 'See the storage use of every user');

-- admin: every permission. user: stats.view_public.
INSERT INTO role_permissions (role_id, permission_id)
SELECT '00000000-0000-7000-8000-000000000001', id FROM permissions;

INSERT INTO role_permissions (role_id, permission_id) VALUES
    ('00000000-0000-7000-8000-000000000002', '00000000-0000-7000-8000-000000000105');
