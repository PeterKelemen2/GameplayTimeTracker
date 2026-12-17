//! The user repository: insert, load with roles and permissions, and the password and profile updates.
//!
//! The rules for emails, usernames and display names are in [`crate::auth::validate`]; callers pass values that
//! already passed them. The database's unique constraints decide whether an email or a username is taken.

use sqlx::{PgConnection, PgPool, postgres::PgRow};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{api::types::User, error::ApiError};

/// A new account. Every field is already validated and normalized.
#[derive(Debug, Clone)]
pub struct NewUser<'a> {
    pub email: &'a str,
    pub username: &'a str,
    pub password_hash: &'a str,
    pub display_name: Option<&'a str>,
    pub must_change_password: bool,
    pub role_id: Uuid,
}

/// Inserts the user and its role. Returns the new ID. A taken email or username is `users.email_taken` or
/// `users.username_taken`. Run it inside a transaction, so a failed role insert leaves no user behind.
pub async fn insert(conn: &mut PgConnection, user: &NewUser<'_>) -> Result<Uuid, ApiError> {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO users (id, email, username, password_hash, display_name, must_change_password, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, now())",
    )
    .bind(id)
    .bind(user.email)
    .bind(user.username)
    .bind(user.password_hash)
    .bind(user.display_name)
    .bind(user.must_change_password)
    .execute(&mut *conn)
    .await
    .map_err(map_unique_violation)?;

    sqlx::query("INSERT INTO user_roles (user_id, role_id) VALUES ($1, $2)")
        .bind(id)
        .bind(user.role_id)
        .execute(&mut *conn)
        .await?;
    Ok(id)
}

/// Maps the unique violations of `users` to their API errors.
fn map_unique_violation(error: sqlx::Error) -> ApiError {
    if let Some(db_error) = error.as_database_error()
        && db_error.is_unique_violation()
    {
        match db_error.constraint() {
            Some("users_email_key") => return ApiError::EmailTaken,
            Some("users_username_key") => return ApiError::UsernameTaken,
            _ => {}
        }
    }
    error.into()
}

/// The columns of [`User`], for a query that joins `users u`. Roles and permissions come from subqueries, so one
/// row per user. A macro, so `concat!` can build static SQL with it.
macro_rules! user_columns {
    () => {
        "u.id, u.email, u.username, u.display_name, u.must_change_password, u.created_at,
         ARRAY(SELECT r.name FROM user_roles ur JOIN roles r ON r.id = ur.role_id
               WHERE ur.user_id = u.id ORDER BY r.name)::text[] AS roles,
         ARRAY(SELECT DISTINCT p.name FROM user_roles ur
               JOIN role_permissions rp ON rp.role_id = ur.role_id
               JOIN permissions p ON p.id = rp.permission_id
               WHERE ur.user_id = u.id ORDER BY p.name)::text[] AS permissions"
    };
}
pub(crate) use user_columns;

/// Reads a [`User`] from a row that has the columns of [`user_columns!`].
pub(crate) fn user_from_row(row: &PgRow) -> Result<User, sqlx::Error> {
    use sqlx::Row;
    Ok(User {
        id: row.try_get("id")?,
        email: row.try_get("email")?,
        username: row.try_get("username")?,
        display_name: row.try_get("display_name")?,
        roles: row.try_get("roles")?,
        permissions: row.try_get("permissions")?,
        must_change_password: row.try_get("must_change_password")?,
        created_at: row.try_get::<OffsetDateTime, _>("created_at")?,
    })
}

/// The user with its roles and permissions, active or not.
pub async fn load(conn: &mut PgConnection, id: Uuid) -> Result<Option<User>, sqlx::Error> {
    const SQL: &str = concat!("SELECT ", user_columns!(), " FROM users u WHERE u.id = $1");
    let row = sqlx::query(SQL).bind(id).fetch_optional(&mut *conn).await?;
    row.as_ref().map(user_from_row).transpose()
}

/// What login needs to know about an email.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LoginCandidate {
    pub id: Uuid,
    pub password_hash: String,
    pub is_active: bool,
}

/// The account with this (normalized) email, active or not.
pub async fn find_for_login(
    pool: &PgPool,
    email: &str,
) -> Result<Option<LoginCandidate>, sqlx::Error> {
    sqlx::query_as("SELECT id, password_hash, is_active FROM users WHERE email = $1")
        .bind(email)
        .fetch_optional(pool)
        .await
}

/// The stored password hash.
pub async fn password_hash(
    conn: &mut PgConnection,
    id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1")
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
}

/// Replaces the password hash and sets `must_change_password`.
pub async fn set_password(
    conn: &mut PgConnection,
    id: Uuid,
    password_hash: &str,
    must_change_password: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE users SET password_hash = $2, must_change_password = $3, updated_at = now() WHERE id = $1",
    )
    .bind(id)
    .bind(password_hash)
    .bind(must_change_password)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Stores a hash with the current parameters after a login, if the hash is still `old_hash`. A concurrent password
/// change wins.
pub async fn upgrade_password_hash(
    pool: &PgPool,
    id: Uuid,
    old_hash: &str,
    new_hash: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE users SET password_hash = $3 WHERE id = $1 AND password_hash = $2")
        .bind(id)
        .bind(old_hash)
        .bind(new_hash)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_display_name(
    conn: &mut PgConnection,
    id: Uuid,
    display_name: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE users SET display_name = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(display_name)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// `true` when no user exists.
pub async fn none_exist(conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT NOT EXISTS (SELECT 1 FROM users)")
        .fetch_one(&mut *conn)
        .await
}

#[cfg(test)]
mod tests {
    use sqlx::PgPool;

    use super::*;
    use crate::{
        db::{ADMIN_ROLE_ID, USER_ROLE_ID},
        testing::db_test,
    };

    fn new_user<'a>(email: &'a str, username: &'a str, role_id: Uuid) -> NewUser<'a> {
        NewUser {
            email,
            username,
            password_hash: "x",
            display_name: None,
            must_change_password: false,
            role_id,
        }
    }

    db_test! {
        async fn insert_maps_unique_violations(pool: PgPool) {
            let mut conn = pool.acquire().await.unwrap();
            insert(&mut conn, &new_user("a@example.com", "alice", USER_ROLE_ID)).await.unwrap();
            let taken = insert(&mut conn, &new_user("a@example.com", "other", USER_ROLE_ID)).await;
            assert!(matches!(taken, Err(ApiError::EmailTaken)), "{taken:?}");
            let taken = insert(&mut conn, &new_user("b@example.com", "ＡＬＩＣＥ", USER_ROLE_ID)).await;
            assert!(matches!(taken, Err(ApiError::UsernameTaken)), "{taken:?}");
        }
    }

    db_test! {
        async fn load_returns_roles_and_permissions(pool: PgPool) {
            let mut conn = pool.acquire().await.unwrap();
            let admin = insert(&mut conn, &new_user("a@example.com", "alice", ADMIN_ROLE_ID)).await.unwrap();
            let user = insert(&mut conn, &new_user("b@example.com", "bob", USER_ROLE_ID)).await.unwrap();

            let admin = load(&mut conn, admin).await.unwrap().unwrap();
            assert_eq!(admin.roles, ["admin"]);
            assert!(admin.permissions.contains(&"users.manage".to_owned()));
            assert_eq!(admin.permissions.len(), 7);
            let mut sorted = admin.permissions.clone();
            sorted.sort();
            assert_eq!(admin.permissions, sorted);

            let user = load(&mut conn, user).await.unwrap().unwrap();
            assert_eq!(user.roles, ["user"]);
            assert_eq!(user.permissions, ["stats.view_public"]);
            assert_eq!(user.email, "b@example.com");

            assert!(load(&mut conn, Uuid::now_v7()).await.unwrap().is_none());
        }
    }
}
