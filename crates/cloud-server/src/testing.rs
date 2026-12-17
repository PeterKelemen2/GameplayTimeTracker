//! Test helpers: the gate for DB tests, and an app state without a database.
//!
//! # DB tests
//!
//! A DB test is an `async fn` that takes a `PgPool`, written inside [`db_test!`]:
//!
//! ```ignore
//! db_test! {
//!     async fn users_have_unique_emails(pool: PgPool) { … }
//! }
//! ```
//!
//! The macro adds `#[sqlx::test]`: the test gets a fresh database with every migration applied, and the tests run in
//! parallel. `db_test! { migrations = false; async fn … }` gives an empty database instead.
//!
//! `#[sqlx::test]` needs a running Postgres named by `DATABASE_URL`, and panics without it. So the build script sets
//! the cfg `gtt_db_tests` only when `DATABASE_URL` is set at build time, and without it the macro marks the test
//! `#[ignore]` with a reason. `cargo test` then passes without Docker, and its output lists each DB test as
//! `ignored, DB test: set DATABASE_URL …`. Setting or clearing `DATABASE_URL` rebuilds the crate. Nothing else to
//! remember: no feature flag, no `--ignored`.
//!
//! To run them, see docs/data/cloud-schema.md § Running the DB tests:
//!
//! ```sh
//! docker compose -f docker/compose.test.yml up -d
//! DATABASE_URL=postgres://gtt_test:gtt_test@127.0.0.1:55432/gtt_test cargo test -p cloud-server
//! ```

use std::{num::NonZeroUsize, sync::Arc};

use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};

use crate::{
    AppState, AssetSource, Config,
    auth::{Hasher, password::test_params},
    config::Redacted,
};

/// Wraps a DB test. See the module docs.
macro_rules! db_test {
    (migrations = false; $(#[$meta:meta])* async fn $($rest:tt)*) => {
        #[sqlx::test(migrations = false)]
        #[cfg_attr(
            not(gtt_db_tests),
            ignore = "DB test: set DATABASE_URL (docs/data/cloud-schema.md § Running the DB tests)"
        )]
        $(#[$meta])*
        async fn $($rest)*
    };
    ($(#[$meta:meta])* async fn $($rest:tt)*) => {
        #[sqlx::test(migrator = "crate::db::MIGRATOR")]
        #[cfg_attr(
            not(gtt_db_tests),
            ignore = "DB test: set DATABASE_URL (docs/data/cloud-schema.md § Running the DB tests)"
        )]
        $(#[$meta])*
        async fn $($rest)*
    };
}
pub(crate) use db_test;

/// A config for tests that never reach a database.
pub(crate) fn config() -> Config {
    Config::from_lookup(
        |name| Ok((name == "GTT_DATABASE_URL").then(|| "postgres://gtt@127.0.0.1:1/gtt".to_owned())),
        |_| unreachable!("no _FILE variable is set"),
    )
    .expect("the test config is valid")
}

/// A hasher with cheap parameters and `permits` slots.
pub(crate) fn hasher(permits: usize) -> Arc<Hasher> {
    Arc::new(Hasher::with_params(test_params(), NonZeroUsize::new(permits).unwrap()).unwrap())
}

/// An app state whose pool never connects: port 1 on the loopback refuses every connection. For the tests of routes
/// that do not use the database.
pub(crate) fn state_without_db(assets: impl AssetSource) -> AppState {
    state_without_db_with_config(config(), assets)
}

/// [`state_without_db`] with this config.
pub(crate) fn state_without_db_with_config(config: Config, assets: impl AssetSource) -> AppState {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_lazy_with(config.database.expose().clone());
    AppState::new(pool, config, hasher(4), assets)
}

/// Captures the log of the current thread, for tests that check what is logged. Every level, with the span fields.
/// Works in `#[tokio::test]` and `#[sqlx::test]`, which run on one thread.
pub(crate) struct LogCapture {
    buffer: Arc<std::sync::Mutex<Vec<u8>>>,
    _guard: tracing::subscriber::DefaultGuard,
}

impl LogCapture {
    pub(crate) fn start() -> Self {
        let buffer = Arc::new(std::sync::Mutex::new(Vec::new()));
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(move || LogWriter(writer.clone()))
            .finish();
        Self {
            buffer,
            _guard: tracing::subscriber::set_default(subscriber),
        }
    }

    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.buffer.lock().unwrap()).into_owned()
    }
}

struct LogWriter(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// An app state on the pool of a DB test.
pub(crate) fn state_with_db(pool: PgPool, assets: impl AssetSource) -> AppState {
    state_with_config(pool, config(), hasher(4), assets)
}

/// An app state on the pool of a DB test, with this config and hasher.
pub(crate) fn state_with_config(
    pool: PgPool,
    mut config: Config,
    hasher: Arc<Hasher>,
    assets: impl AssetSource,
) -> AppState {
    config.database = Redacted::new(PgConnectOptions::clone(&pool.connect_options()));
    AppState::new(pool, config, hasher, assets)
}
