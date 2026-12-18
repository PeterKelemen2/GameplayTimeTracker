//! `cloud-server reset-password <email-or-username>` ([ADR 0049]): recovers an account, usually the only admin's,
//! from the host.
//!
//! - It reads only the database URL (`GTT_DATABASE_URL` or `_FILE`, [`crate::config::database_from_env`]).
//! - It never migrates: [`check_schema`] refuses when a migration is pending, failed, changed, or unknown to this
//!   binary (a newer database), with "start the server once first" where that helps.
//! - An argument with `@` is an email (trimmed, NFC, lower-cased, as at login); anything else a username (NFKC,
//!   lower-cased, as the unique index). An unknown name gets a message that names no other user.
//! - [`reset`] sets a random temporary password ([`temporary_password`], 20 characters), hashed by the server's
//!   hasher, sets `must_change_password`, revokes every session and device of the user, and writes
//!   `user.password_reset` with no actor and `{ "via": "cli", "revoked_sessions": n, "revoked_devices": n }`, in one
//!   transaction. A disabled user stays disabled.
//! - `main` prints the password once on stdout. Nothing here logs it, and the subcommand installs no log subscriber.
//!
//! [ADR 0049]: ../../../docs/decisions/0049-recovering-an-admin-from-the-command-line-and-no-published-image-yet.md

use std::collections::BTreeMap;

use serde_json::json;
use sqlx::{PgConnection, PgPool, Row};
use thiserror::Error;
use uuid::Uuid;

use crate::{
    audit,
    auth::{Hasher, session, validate},
    config::Redacted,
    db::MIGRATOR,
    devices, users,
};

/// Characters of a temporary password.
pub const TEMPORARY_PASSWORD_CHARS: usize = 20;
/// Letters and digits without the ones that are easy to mix up when read aloud or copied by hand (`0 O o 1 l I`).
const ALPHABET: &[u8] = b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// A random temporary password of [`TEMPORARY_PASSWORD_CHARS`] characters of [`ALPHABET`], without modulo bias
/// (rejection sampling on random bytes).
///
/// # Panics
///
/// When the operating system cannot give random bytes.
pub fn temporary_password() -> String {
    // The largest multiple of the alphabet's size that fits in a byte.
    let limit = (256 / ALPHABET.len() * ALPHABET.len()) as u16;
    let mut password = String::with_capacity(TEMPORARY_PASSWORD_CHARS);
    while password.len() < TEMPORARY_PASSWORD_CHARS {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).expect("the operating system's random number generator failed");
        for byte in bytes {
            if u16::from(byte) < limit && password.len() < TEMPORARY_PASSWORD_CHARS {
                password.push(char::from(ALPHABET[usize::from(byte) % ALPHABET.len()]));
            }
        }
    }
    password
}

/// Why the command did not reset anything. The text is for the operator.
#[derive(Debug, Error)]
pub enum ResetError {
    #[error("{0}")]
    NotReady(String),
    #[error("no user has this email or username")]
    UnknownUser,
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl From<sqlx::Error> for ResetError {
    fn from(error: sqlx::Error) -> Self {
        Self::Other(error.into())
    }
}

/// Checks that the database has exactly this binary's migrations, all applied and unchanged.
pub async fn check_schema(conn: &mut PgConnection) -> Result<(), ResetError> {
    const START_FIRST: &str = "start the server once first, so that it prepares the database";
    let exists: bool = sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL")
        .fetch_one(&mut *conn)
        .await?;
    if !exists {
        return Err(ResetError::NotReady(format!(
            "the database has no tables yet: {START_FIRST}"
        )));
    }
    let applied: BTreeMap<i64, (bool, Vec<u8>)> =
        sqlx::query("SELECT version, success, checksum FROM _sqlx_migrations")
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .map(|row| {
                Ok((
                    row.try_get("version")?,
                    (row.try_get("success")?, row.try_get("checksum")?),
                ))
            })
            .collect::<Result<_, sqlx::Error>>()?;
    let known: Vec<_> = MIGRATOR
        .iter()
        .filter(|m| !m.migration_type.is_down_migration())
        .collect();
    for migration in &known {
        match applied.get(&migration.version) {
            None => {
                return Err(ResetError::NotReady(format!(
                    "the database needs migration {} ({}): {START_FIRST}",
                    migration.version, migration.description
                )));
            }
            Some((false, _)) => {
                return Err(ResetError::NotReady(format!(
                    "migration {} failed earlier; see the server's log and start it again",
                    migration.version
                )));
            }
            Some((true, checksum)) if *checksum != *migration.checksum => {
                return Err(ResetError::NotReady(format!(
                    "migration {} in the database differs from this binary's; use the same version as the server",
                    migration.version
                )));
            }
            Some(_) => {}
        }
    }
    if let Some(version) = applied
        .keys()
        .find(|version| !known.iter().any(|m| m.version == **version))
    {
        return Err(ResetError::NotReady(format!(
            "the database has migration {version}, which this binary does not know: it is newer than this binary; \
             use the same version as the server"
        )));
    }
    Ok(())
}

/// What [`reset`] did.
#[derive(Debug)]
pub struct Reset {
    pub user_id: Uuid,
    pub username: String,
    /// Print it once; never log it.
    pub temporary_password: Redacted<String>,
    /// The account is disabled, and stays so.
    pub disabled: bool,
    pub revoked_sessions: u64,
    pub revoked_devices: u64,
}

/// Finds the user by email (with `@`) or username, as login and registration normalize them.
async fn find_user(
    conn: &mut PgConnection,
    who: &str,
) -> Result<Option<(Uuid, String, bool)>, sqlx::Error> {
    if who.contains('@') {
        sqlx::query_as("SELECT id, username, is_active FROM users WHERE email = $1")
            .bind(validate::normalize_email(who))
            .fetch_optional(&mut *conn)
            .await
    } else {
        sqlx::query_as(
            "SELECT id, username, is_active FROM users WHERE lower(normalize(username, NFKC)) = $1",
        )
        .bind(validate::username_key(who.trim()))
        .fetch_optional(&mut *conn)
        .await
    }
}

/// Checks the schema, then resets the password of the user named by `who`. See the module docs.
pub async fn reset(pool: &PgPool, hasher: &Hasher, who: &str) -> Result<Reset, ResetError> {
    let mut conn = pool.acquire().await?;
    check_schema(&mut conn).await?;
    let (user_id, username, _) = find_user(&mut conn, who)
        .await?
        .ok_or(ResetError::UnknownUser)?;
    drop(conn);

    let password = temporary_password();
    let hash = hasher
        .hash_waiting(&password)
        .await
        .map_err(|error| ResetError::Other(anyhow::anyhow!("cannot hash the password: {error}")))?;

    let mut tx = pool.begin().await?;
    // Read again under a row lock: the user may have changed since the lookup.
    let disabled: bool =
        sqlx::query_scalar("SELECT NOT is_active FROM users WHERE id = $1 FOR UPDATE")
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(ResetError::UnknownUser)?;
    users::set_password(&mut tx, user_id, &hash, true).await?;
    let revoked_sessions = session::revoke_all(&mut tx, user_id).await?;
    let revoked_devices = devices::revoke_all(&mut tx, user_id).await?;
    audit::record(
        &mut tx,
        audit::Entry {
            actor_user_id: None,
            action: "user.password_reset",
            target: Some(("user", user_id)),
            details: Some(json!({
                "via": "cli",
                "revoked_sessions": revoked_sessions,
                "revoked_devices": revoked_devices,
            })),
            ip: None,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Reset {
        user_id,
        username,
        temporary_password: Redacted::new(password),
        disabled,
        revoked_sessions,
        revoked_devices,
    })
}

/// The text that `main` prints on stdout after a reset.
pub fn report(reset: &Reset) -> String {
    let mut text = format!(
        "Temporary password for {}: {}\n\
         Give it to the user over a safe channel. They must choose a new password at the next login.\n\
         Signed out: {} session(s) and {} paired device(s); the desktops show \"re-pair needed\".\n",
        reset.username,
        reset.temporary_password.expose(),
        reset.revoked_sessions,
        reset.revoked_devices,
    );
    if reset.disabled {
        text.push_str(
            "Note: this account is disabled, and this command does not enable it. Another admin can enable it on \
             the Users page.\n",
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_passwords_have_20_unambiguous_characters_and_differ() {
        let a = temporary_password();
        let b = temporary_password();
        assert_eq!(a.chars().count(), TEMPORARY_PASSWORD_CHARS);
        assert!(a.bytes().all(|byte| ALPHABET.contains(&byte)), "{a}");
        assert!(!a.contains(['0', 'O', 'o', '1', 'l', 'I']));
        assert_ne!(a, b);
        assert!(crate::auth::password::check_policy(&a).is_ok());
    }

    #[test]
    fn the_report_names_the_user_and_warns_about_a_disabled_account() {
        let reset = Reset {
            user_id: Uuid::nil(),
            username: "admin".to_owned(),
            temporary_password: Redacted::new("abcdefghijkmnpqrstuv".to_owned()),
            disabled: false,
            revoked_sessions: 2,
            revoked_devices: 1,
        };
        let text = report(&reset);
        assert!(
            text.contains("Temporary password for admin: abcdefghijkmnpqrstuv"),
            "{text}"
        );
        assert!(
            text.contains("2 session(s) and 1 paired device(s)"),
            "{text}"
        );
        assert!(!text.contains("disabled"));
        assert!(!format!("{reset:?}").contains("abcdefghijkmnpqrstuv"));
        let text = report(&Reset {
            disabled: true,
            ..reset
        });
        assert!(text.contains("this account is disabled"), "{text}");
    }
}
