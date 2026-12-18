//! Authentication: passwords, tokens, web sessions, bearer tokens, the CSRF check and the auth extractors
//! ([ADR 0037], [ADR 0038], [ADR 0043]).
//!
//! [ADR 0037]: ../../../../docs/decisions/0037-accounts-passwords-bootstrap-registration-invites.md
//! [ADR 0038]: ../../../../docs/decisions/0038-web-sessions-csrf-and-permission-checks.md
//! [ADR 0043]: ../../../../docs/decisions/0043-desktop-pairing-oauth-devices-token-rotation-revocation.md

pub mod bearer;
pub mod csrf;
pub mod extract;
pub mod limits;
pub mod password;
pub mod session;
pub mod token;
pub mod validate;

pub use extract::{
    AuditRead, AuthAny, AuthAnyAllowingPasswordChange, AuthDevice, AuthUser,
    AuthUserAllowingPasswordChange, CatalogMerge, FilesReadAny, Permission, RequirePermission,
    ServerSettings, SessionUser, StatsViewPublic, StorageView, UsersManage,
};
pub use password::Hasher;
