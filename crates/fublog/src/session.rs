//! Server-side sessions stored in Postgres.
//!
//! The browser only gets a random token in an HttpOnly cookie; the database stores its SHA-256
//! hash, the logged in user (if any) and some JSON data (e.g. the pending OIDC login).

use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, types::Json};

use crate::oauth::OAuthType;

pub const COOKIE_NAME: &str = "fublog_session";

/// Lifetime of a session of a logged in user.
pub const USER_SESSION_SECS: i64 = 30 * 24 * 3600;
/// Lifetime of an anonymous session (only used during login/registration).
pub const ANONYMOUS_SESSION_SECS: i64 = 3600;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SessionData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_login: Option<PendingLogin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_registration: Option<PendingRegistration>,
}

/// State of an OIDC login that was started but not yet completed.
#[derive(Debug, Serialize, Deserialize)]
pub struct PendingLogin {
    pub provider_id: String,
    pub csrf_state: String,
    pub nonce: String,
    pub pkce_verifier: String,
    /// Local path to return to after login.
    pub redirect: String,
}

/// A successful OIDC login of somebody who has no account yet.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingRegistration {
    pub kind: OAuthType,
    pub domain: String,
    pub oauth_id: String,
    pub email: String,
    pub full_name: String,
    pub username: String,
    pub picture_url: Option<String>,
    pub redirect: String,
}

pub struct Session {
    pub token: String,
    pub data: SessionData,
}

pub fn token_hash(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

fn new_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn token_from_cookies(jar: &CookieJar) -> Option<String> {
    jar.get(COOKIE_NAME).map(|c| c.value().to_string()).filter(|t| !t.is_empty())
}

pub async fn create(pool: &PgPool, user_id: Option<i64>, data: &SessionData, ttl_secs: i64) -> sqlx::Result<String> {
    let token = new_token();
    sqlx::query(
        "INSERT INTO session (token_hash, user_id, data, expires_at)
         VALUES ($1, $2, $3, now() + make_interval(secs => $4))",
    )
    .bind(token_hash(&token))
    .bind(user_id)
    .bind(Json(data))
    .bind(ttl_secs as f64)
    .execute(pool)
    .await?;
    Ok(token)
}

pub async fn find(pool: &PgPool, token: &str) -> sqlx::Result<Option<Session>> {
    let row: Option<(Json<SessionData>,)> =
        sqlx::query_as("SELECT data FROM session WHERE token_hash = $1 AND expires_at > now()")
            .bind(token_hash(token))
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|(Json(data),)| Session { token: token.to_string(), data }))
}

pub async fn save_data(pool: &PgPool, session: &Session) -> sqlx::Result<()> {
    sqlx::query("UPDATE session SET data = $2 WHERE token_hash = $1")
        .bind(token_hash(&session.token))
        .bind(Json(&session.data))
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete(pool: &PgPool, token: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM session WHERE token_hash = $1").bind(token_hash(token)).execute(pool).await?;
    Ok(())
}

pub async fn delete_expired(pool: &PgPool) -> sqlx::Result<u64> {
    Ok(sqlx::query("DELETE FROM session WHERE expires_at <= now()").execute(pool).await?.rows_affected())
}

/// Periodically removes expired sessions.
pub fn spawn_cleanup(pool: PgPool) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(3600));
        loop {
            interval.tick().await;
            match delete_expired(&pool).await {
                Ok(0) => {}
                Ok(n) => tracing::debug!("Removed {n} expired sessions"),
                Err(e) => tracing::warn!("Failed to remove expired sessions: {e}"),
            }
        }
    });
}

pub fn cookie(token: String, max_age_secs: i64, secure: bool) -> Cookie<'static> {
    Cookie::build((COOKIE_NAME, token))
        .path("/")
        .http_only(true)
        .secure(secure)
        // Lax (not Strict): the cookie must be sent when the OAuth provider redirects back to us.
        .same_site(SameSite::Lax)
        .max_age(time::Duration::seconds(max_age_secs))
        .build()
}

pub fn removal_cookie() -> Cookie<'static> {
    Cookie::build((COOKIE_NAME, "")).path("/").max_age(time::Duration::ZERO).build()
}
