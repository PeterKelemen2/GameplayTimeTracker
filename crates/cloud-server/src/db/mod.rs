//! The Postgres pool, the embedded migrations and the startup step that runs them ([ADR 0036]).
//!
//! Queries use `sqlx::query` and `sqlx::query_as` with bind parameters. The compile-time checked `query!` macros are
//! not used, so the build needs no database and no offline query cache. Values are never formatted into SQL text.
//!
//! [ADR 0036]: ../../../../docs/decisions/0036-postgres-schema-migrations-and-test-database.md

use std::time::Duration;

use anyhow::Context;
use sqlx::{
    Connection, PgConnection, PgPool,
    migrate::Migrator,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tokio::time::{Instant, sleep, timeout};
use uuid::{Uuid, uuid};

use crate::{
    auth::Hasher,
    bootstrap::{self, StartupOutcome},
    config::Config,
};

/// The migrations in `crates/cloud-server/migrations/`, embedded at compile time.
pub static MIGRATOR: Migrator = sqlx::migrate!();

/// The key of the session-level advisory lock that makes "migrate, then bootstrap" one step when several replicas
/// start at once. The ASCII bytes of `GTT-boot`. sqlx takes its own, different migrate lock inside it.
pub const STARTUP_LOCK_KEY: i64 = i64::from_be_bytes(*b"GTT-boot");

/// How long a request waits for a pooled connection before it fails.
pub const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long `/healthz` waits for `SELECT 1` ([ADR 0040]).
///
/// [ADR 0040]: ../../../../docs/decisions/0040-docker-image-and-example-compose.md
pub const HEALTH_TIMEOUT: Duration = Duration::from_secs(2);

/// How long the startup step keeps trying to reach a database that refuses connections, for example one that is
/// still starting next to the server.
const STARTUP_CONNECT_WINDOW: Duration = Duration::from_secs(30);
const STARTUP_CONNECT_RETRY: Duration = Duration::from_secs(1);

/// The seeded roles. The migration writes these IDs.
pub const ADMIN_ROLE_ID: Uuid = uuid!("00000000-0000-7000-8000-000000000001");
pub const USER_ROLE_ID: Uuid = uuid!("00000000-0000-7000-8000-000000000002");

/// The pool. It connects lazily: the first query opens the first connection.
pub fn pool(config: &Config) -> PgPool {
    PgPoolOptions::new()
        .max_connections(config.db_max_connections)
        .acquire_timeout(ACQUIRE_TIMEOUT)
        .connect_lazy_with(config.database.expose().clone())
}

/// Runs the migrations and the bootstrap of the first admin under [`STARTUP_LOCK_KEY`], on a dedicated connection
/// with the pool's settings. Safe to call from several replicas at once: the others wait, then find nothing to
/// migrate. (With no user and no env bootstrap, each replica stores and logs its own setup token.)
///
/// The connection is not taken from the pool, so the lock can never go back to the pool with it. Closing the
/// connection would release the lock too; it is released explicitly first.
pub async fn prepare(
    pool: &PgPool,
    config: &Config,
    hasher: &Hasher,
) -> anyhow::Result<StartupOutcome> {
    let mut conn = connect_for_startup(&pool.connect_options()).await?;

    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(STARTUP_LOCK_KEY)
        .execute(&mut conn)
        .await
        .context("cannot take the startup lock")?;

    let result = startup_steps(&mut conn, config, hasher).await;

    let unlocked = sqlx::query_scalar::<_, bool>("SELECT pg_advisory_unlock($1)")
        .bind(STARTUP_LOCK_KEY)
        .fetch_one(&mut conn)
        .await;
    if let Err(error) = conn.close().await {
        tracing::warn!(%error, "cannot close the startup connection");
    }

    let outcome = result?;
    match unlocked {
        Ok(true) => Ok(outcome),
        Ok(false) => anyhow::bail!("the startup lock was not held"),
        Err(error) => Err(error).context("cannot release the startup lock"),
    }
}

/// What runs under the startup lock.
async fn startup_steps(
    conn: &mut PgConnection,
    config: &Config,
    hasher: &Hasher,
) -> anyhow::Result<StartupOutcome> {
    MIGRATOR
        .run(&mut *conn)
        .await
        .context("cannot run the database migrations")?;
    tracing::info!("database migrations are up to date");
    warn_if_superuser(conn).await?;

    // The first admin (ADR 0037): after the migrations, under the same lock.
    bootstrap::at_startup(conn, config, hasher).await
}

/// Connects, and retries for [`STARTUP_CONNECT_WINDOW`] while the database cannot be reached. Other errors (a wrong
/// password, a missing database) fail at once.
async fn connect_for_startup(options: &PgConnectOptions) -> anyhow::Result<PgConnection> {
    let deadline = Instant::now() + STARTUP_CONNECT_WINDOW;
    loop {
        match PgConnection::connect_with(options).await {
            Ok(conn) => return Ok(conn),
            Err(error @ sqlx::Error::Io(_)) if Instant::now() < deadline => {
                tracing::warn!(%error, "cannot reach the database, trying again");
                sleep(STARTUP_CONNECT_RETRY).await;
            }
            Err(error) => return Err(error).context("cannot connect to the database"),
        }
    }
}

/// Logs a warning when the server's database role is a superuser, and returns whether it is. A superuser can drop
/// the triggers that keep `audit_log` append-only ([ADR 0036], [ADR 0042]), so the server should connect as a role
/// that owns its database and nothing more.
///
/// [ADR 0036]: ../../../../docs/decisions/0036-postgres-schema-migrations-and-test-database.md
/// [ADR 0042]: ../../../../docs/decisions/0042-m5-security-review-decisions.md
pub async fn warn_if_superuser(conn: &mut PgConnection) -> anyhow::Result<bool> {
    let superuser: bool =
        sqlx::query_scalar("SELECT rolsuper FROM pg_roles WHERE rolname = current_user")
            .fetch_one(&mut *conn)
            .await
            .context("cannot read the database role")?;
    if superuser {
        tracing::warn!(
            "the database role is a superuser: it can turn off the append-only audit log. Connect as a role that \
             is not a superuser and owns the database (docs/guides/cloud-operator.md)"
        );
    }
    Ok(superuser)
}

/// `true` when the database answers `SELECT 1` within [`HEALTH_TIMEOUT`].
pub async fn is_healthy(pool: &PgPool) -> bool {
    let ping = sqlx::query("SELECT 1").execute(pool);
    matches!(timeout(HEALTH_TIMEOUT, ping).await, Ok(Ok(_)))
}

#[cfg(test)]
mod tests;
