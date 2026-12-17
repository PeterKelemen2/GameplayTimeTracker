//! Authentication: passwords, tokens, web sessions, the CSRF check and the auth extractors ([ADR 0037], [ADR 0038]).
//!
//! [ADR 0037]: ../../../../docs/decisions/0037-accounts-passwords-bootstrap-registration-invites.md
//! [ADR 0038]: ../../../../docs/decisions/0038-web-sessions-csrf-and-permission-checks.md

pub mod csrf;
pub mod extract;
pub mod limits;
pub mod password;
pub mod session;
pub mod token;
pub mod validate;

pub use extract::{
    AuditRead, AuthUser, AuthUserAllowingPasswordChange, CatalogMerge, FilesReadAny, Permission,
    RequirePermission, ServerSettings, SessionUser, StatsViewPublic, StorageView, UsersManage,
};
pub use password::Hasher;
