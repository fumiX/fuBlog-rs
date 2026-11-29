//! The user's personal access tokens for the JSON API (`/profile/tokens`).
//!
//! Plain HTML forms: a new token is shown in the response of the form submit only, it is never
//! stored in a readable form.

use askama::Template;
use askama_web::WebTemplate;
use axum::{
    Router,
    extract::{Path, State},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use axum_extra::extract::Form;
use serde::Deserialize;
use time::OffsetDateTime;

use super::editor::{parse_id, require_author};
use crate::{
    api_token::{self, ApiToken, MAX_NAME_LEN, MAX_TOKENS_PER_USER},
    auth::RequireUser,
    error::AppResult,
    layout::Layout,
    state::AppState,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/profile/tokens", get(tokens_page).post(create_token))
        .route("/profile/tokens/{id}/delete", post(delete_token))
}

struct TokenRow {
    id: i64,
    name: String,
    created: String,
    last_used: Option<String>,
    revoke_confirm_js: String,
}

#[derive(Template, WebTemplate)]
#[template(path = "profile/tokens.html")]
struct TokensPage {
    layout: Layout,
    tokens: Vec<TokenRow>,
    /// `(name, token)` of a token that was just created
    new_token: Option<(String, String)>,
    error: Option<String>,
    base_url: String,
}

impl TokensPage {
    fn new_token_text(&self) -> String {
        self.new_token
            .as_ref()
            .map(|(name, _)| self.layout.locale.t_with("tokens.new-token", &[("name", name)]))
            .unwrap_or_default()
    }

    fn copy_js(&self) -> String {
        let token = self.new_token.as_ref().map(|(_, t)| t.as_str()).unwrap_or_default();
        format!("navigator.clipboard.writeText({})", serde_json::to_string(token).unwrap_or_default())
    }
}

fn format_timestamp(layout: &Layout, t: OffsetDateTime) -> String {
    let t = t.to_offset(time::UtcOffset::UTC);
    let date = layout.locale.format_date(&time::PrimitiveDateTime::new(t.date(), t.time()));
    format!("{date} {:02}:{:02} UTC", t.hour(), t.minute())
}

async fn page(
    state: &AppState,
    layout: Layout,
    new_token: Option<(String, String)>,
    error: Option<String>,
) -> AppResult<TokensPage> {
    let user_id = layout.user.as_ref().map(|u| u.user.id).unwrap_or_default();
    let tokens = api_token::list(&state.db, user_id)
        .await?
        .into_iter()
        .map(|t: ApiToken| TokenRow {
            id: t.id,
            created: format_timestamp(&layout, t.created_at),
            last_used: t.last_used_at.map(|t| format_timestamp(&layout, t)),
            revoke_confirm_js: format!(
                "confirm({}) || evt.preventDefault()",
                serde_json::to_string(&layout.locale.t_with("tokens.revoke-confirm", &[("name", &t.name)]))
                    .unwrap_or_default()
            ),
            name: t.name,
        })
        .collect();
    Ok(TokensPage { tokens, new_token, error, base_url: state.config.base_url.clone(), layout })
}

async fn tokens_page(
    State(state): State<AppState>,
    layout: Layout,
    RequireUser(user): RequireUser,
) -> AppResult<TokensPage> {
    require_author(&user)?;
    page(&state, layout, None, None).await
}

#[derive(Deserialize)]
struct CreateForm {
    #[serde(default)]
    name: String,
}

async fn create_token(
    State(state): State<AppState>,
    layout: Layout,
    RequireUser(user): RequireUser,
    Form(form): Form<CreateForm>,
) -> AppResult<Response> {
    require_author(&user)?;
    let name = form.name.split_whitespace().collect::<Vec<_>>().join(" ");
    let max = MAX_NAME_LEN.to_string();
    if name.is_empty() || name.chars().count() > MAX_NAME_LEN {
        let error = layout.locale.t_with("tokens.error-name", &[("max", &max)]);
        return Ok(page(&state, layout, None, Some(error)).await?.into_response());
    }
    if api_token::count(&state.db, user.user.id).await? >= MAX_TOKENS_PER_USER {
        let error = layout.locale.t_with("tokens.error-limit", &[("max", &MAX_TOKENS_PER_USER.to_string())]);
        return Ok(page(&state, layout, None, Some(error)).await?.into_response());
    }
    let token = api_token::create(&state.db, user.user.id, &name).await?;
    tracing::info!("{} created API token {name:?}", user.user.username);
    let mut response = page(&state, layout, Some((name, token)), None).await?.into_response();
    // The page contains the token: never cache it.
    response.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn delete_token(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    Path(id): Path<String>,
) -> AppResult<Redirect> {
    let id = parse_id(&id)?;
    if api_token::delete(&state.db, user.user.id, id).await? {
        tracing::info!("{} revoked API token {id}", user.user.username);
    }
    Ok(Redirect::to("/profile/tokens"))
}
