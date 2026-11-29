//! Authentication of the current request via the session cookie, or an API token for the JSON API.

use axum::{
    extract::{FromRequestParts, OriginalUri},
    http::{header, request::Parts},
};
use axum_extra::extract::CookieJar;

use crate::{
    api_token,
    model::{LoggedInUser, Permissions, User},
    session,
    state::AppState,
};

/// The logged in user of the current request, if any.
#[derive(Clone, Debug, Default)]
pub struct CurrentUser(pub Option<LoggedInUser>);

impl CurrentUser {
    pub fn get(&self) -> Option<&LoggedInUser> {
        self.0.as_ref()
    }
}

/// Selects a [`User`] from table `"user" u`.
pub const USER_COLUMNS: &str = "u.id, u.username, u.full_name, u.email, u.roles, u.profile_picture_url, u.is_active";

/// The token of an `Authorization: Bearer <token>` header.
fn bearer_token(parts: &Parts) -> Option<&str> {
    let value = parts.headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

/// Whether the request goes to `/api/…` (nested routers only see a part of the path in `parts.uri`).
fn is_api_request(parts: &Parts) -> bool {
    let uri = parts.extensions.get::<OriginalUri>().map(|u| &u.0).unwrap_or(&parts.uri);
    uri.path().starts_with("/api/")
}

async fn load(state: &AppState, parts: &Parts) -> Option<LoggedInUser> {
    // API tokens are only accepted for the API (`/api/…`), never for the HTML pages.
    let result: sqlx::Result<Option<User>> = match bearer_token(parts) {
        Some(token) if is_api_request(parts) => api_token::authenticate(&state.db, token).await,
        _ => {
            let jar = CookieJar::from_headers(&parts.headers);
            let token = session::token_from_cookies(&jar)?;
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT {USER_COLUMNS} FROM session s JOIN \"user\" u ON u.id = s.user_id
                 WHERE s.token_hash = $1 AND s.expires_at > now() AND u.is_active"
            )))
            .bind(session::token_hash(&token))
            .fetch_optional(&state.db)
            .await
        }
    };
    match result {
        Ok(user) => user.map(|user| LoggedInUser { permissions: Permissions::for_roles(&user.roles), user }),
        Err(e) => {
            tracing::error!("Failed to authenticate request: {e}");
            None
        }
    }
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        // Cached, because several extractors (e.g. the page layout and the handler) need it.
        if let Some(user) = parts.extensions.get::<CurrentUser>() {
            return Ok(user.clone());
        }
        let user = CurrentUser(load(state, parts).await);
        parts.extensions.insert(user.clone());
        Ok(user)
    }
}

/// A logged in user is required; otherwise the request is rejected with 401.
pub struct RequireUser(pub LoggedInUser);

impl FromRequestParts<AppState> for RequireUser {
    type Rejection = crate::error::AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let CurrentUser(user) = CurrentUser::from_request_parts(parts, state).await.unwrap_or_default();
        user.map(RequireUser).ok_or(crate::error::AppError::Unauthorized)
    }
}
