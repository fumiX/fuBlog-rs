//! Personal access tokens for the JSON API.
//!
//! A token is shown once when it is created; the database only stores its SHA-256 hash.
//! It authenticates requests to `/api/…` via `Authorization: Bearer <token>` with the permissions
//! of its user (deactivating the user disables their tokens, too).

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::RngCore;
use sqlx::PgPool;
use time::OffsetDateTime;

use crate::{auth::USER_COLUMNS, model::User, session::token_hash};

/// Prefix of every token, so leaked tokens are easy to recognize (e.g. by secret scanners).
pub const PREFIX: &str = "fublog_";
pub const MAX_NAME_LEN: usize = 100;
pub const MAX_TOKENS_PER_USER: i64 = 20;

#[derive(Debug, sqlx::FromRow)]
pub struct ApiToken {
    pub id: i64,
    pub name: String,
    pub created_at: OffsetDateTime,
    pub last_used_at: Option<OffsetDateTime>,
}

fn new_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes))
}

/// Creates a token and returns it (the only time the token itself is available).
pub async fn create(pool: &PgPool, user_id: i64, name: &str) -> sqlx::Result<String> {
    let token = new_token();
    sqlx::query("INSERT INTO api_token (user_id, name, token_hash) VALUES ($1, $2, $3)")
        .bind(user_id)
        .bind(name)
        .bind(token_hash(&token))
        .execute(pool)
        .await?;
    Ok(token)
}

pub async fn count(pool: &PgPool, user_id: i64) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM api_token WHERE user_id = $1").bind(user_id).fetch_one(pool).await
}

pub async fn list(pool: &PgPool, user_id: i64) -> sqlx::Result<Vec<ApiToken>> {
    sqlx::query_as(
        "SELECT id, name, created_at, last_used_at FROM api_token WHERE user_id = $1 ORDER BY created_at DESC, id DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
}

/// Deletes a token of the given user. Returns false if there was none.
pub async fn delete(pool: &PgPool, user_id: i64, id: i64) -> sqlx::Result<bool> {
    let result = sqlx::query("DELETE FROM api_token WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// The active user a token belongs to; also records when the token was last used.
pub async fn authenticate(pool: &PgPool, token: &str) -> sqlx::Result<Option<User>> {
    if !token.starts_with(PREFIX) {
        return Ok(None);
    }
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "WITH t AS (UPDATE api_token SET last_used_at = now() WHERE token_hash = $1 RETURNING user_id)
         SELECT {USER_COLUMNS} FROM t JOIN \"user\" u ON u.id = t.user_id WHERE u.is_active"
    )))
    .bind(token_hash(token))
    .fetch_optional(pool)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_and_prefixed() {
        let (a, b) = (new_token(), new_token());
        assert_ne!(a, b);
        assert!(a.starts_with(PREFIX));
        assert_eq!(a.len(), PREFIX.len() + 43);
    }
}
