//! The cloud account, game mapping and the session sync outbox (docs/architecture/sync.md,
//! [ADR 0044], [ADR 0045], [ADR 0047]).
//!
//! The [`Cloud`] service ([`service`]) connects to a server and holds the tokens. Below it:
//!
//! - [`url`]: the normalized server address.
//! - [`http`]: the HTTP client, and the `server-info` check.
//! - [`pkce`] and [`loopback`]: the pairing's secrets, the authorize address and the loopback
//!   listener.
//! - [`sync`]: the sync worker, its runs, the backfill and the session sync setting.
//! - [`identify`]: the Identify game flow (candidates, user games, `:map`).
//! - [`proxy`]: the server's SGDB proxy as an `SgdbSource`.
//!
//! The repositories have no network. Every function takes the caller's connection, so that a
//! change and its outbox row commit in one transaction:
//!
//! - [`accounts`]: the `cloud_accounts` rows. One row at most in M6 ([ADR 0044]).
//! - [`mapping`]: `game_cloud_mapping`, a local game's remote `user_game` per account.
//! - [`outbox`]: `sync_outbox`, the queue the sync worker drains, with its backoff, and the hooks
//!   that the session and game writes call in their own transaction.
//! - [`rejections`]: `sync_rejection`, what the server refused, the newest 200 per account.
//!
//! [ADR 0044]: ../../../docs/decisions/0044-connecting-the-desktop-url-native-confirmation-browser-loopback-token.md
//! [ADR 0045]: ../../../docs/decisions/0045-game-identity-and-mapping.md
//! [ADR 0047]: ../../../docs/decisions/0047-session-sync-outbox-worker-batch-api-tombstones.md

pub mod accounts;
pub(crate) mod http;
pub mod identify;
pub(crate) mod loopback;
pub mod mapping;
pub mod outbox;
pub(crate) mod pkce;
pub mod proxy;
pub mod rejections;
pub mod service;
pub mod sync;
pub mod url;

#[cfg(test)]
mod fake_server;
#[cfg(test)]
mod service_tests;
#[cfg(test)]
mod sync_tests;
#[cfg(test)]
mod tests;

pub use self::accounts::{
    AccountStatus, BackfillChoice, CloudAccount, NewCloudAccount, SessionSync,
};
pub use self::identify::{GameCandidates, MapChoice, UnidentifiedGame};
pub use self::mapping::GameMapping;
pub use self::outbox::{Jitter, OutboxEntry, OutboxKind, SystemJitter};
pub use self::proxy::CloudSgdb;
pub use self::rejections::{MAX_REJECTIONS_PER_ACCOUNT, Rejection};
pub use self::service::{
    BrowserOpen, Cloud, CloudStatus, ConnectOutcome, ConnectUi, ForgetOutcome, GameCloudMapping,
};
pub use self::sync::CloudRejection;
pub use self::url::{ServerUrl, normalize};
/// One of the user's games on the server, as the identify commands return it.
pub use protocol::UserGame;

/// A UUID of the server (a remote user, device or user game), stored as `BLOB(16)`. It is no local
/// row, so it has no typed ID of [`crate::ids`].
pub type RemoteId = uuid::Uuid;
