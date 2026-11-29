use std::convert::Infallible;

use askama::Template;
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, Method, header},
    middleware::{self, Next},
    response::{
        IntoResponse, Redirect, Response,
        sse::{Event, Sse},
    },
    routing::get,
};
use datastar::prelude::ExecuteScript;

use crate::{
    assets,
    error::{AppError, AppResult},
    state::AppState,
};

mod admin;
mod ai;
mod api;
mod auth;
mod editor;
mod files;
mod language;
mod posts;
mod profile;
mod utility;

pub use utility::SharepicCache;

/// Minimum text length for an AI summary (used in templates).
pub fn ai_min_length() -> usize {
    ai::MIN_SUMMARY_LENGTH
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(|| async { Redirect::permanent("/posts") }))
        .route("/static/style.css", get(assets::style_css))
        .route("/static/{*path}", get(assets::static_file))
        .route("/health", get(health))
        .route("/favicon.ico", get(|| async { Redirect::permanent("/static/img/favicon.svg") }))
        .merge(posts::router())
        .merge(editor::router())
        .merge(ai::router())
        .merge(files::router())
        .merge(auth::router())
        .merge(admin::router())
        .merge(api::router())
        .merge(profile::router())
        .merge(utility::router())
        .merge(language::router())
        .fallback(|| async { AppError::NotFound })
        .layer(middleware::from_fn_with_state(state.clone(), same_origin_check))
        .with_state(state)
}

/// Health check for monitoring and Docker: the server runs and the database answers.
async fn health(State(state): State<AppState>) -> Response {
    match sqlx::query("SELECT 1").execute(&state.db).await {
        Ok(_) => "ok".into_response(),
        Err(e) => {
            tracing::error!("Health check failed: {e}");
            (axum::http::StatusCode::SERVICE_UNAVAILABLE, "database unavailable").into_response()
        }
    }
}

/// Rejects state-changing requests sent by other websites (CSRF protection in addition to the
/// `SameSite=Lax` session cookie). Requests without `Origin` header (non-browser clients) pass.
async fn same_origin_check(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        return next.run(request).await;
    }
    let headers = request.headers();
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()) {
        let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or_default();
        let origin_host = origin.split_once("://").map(|(_, h)| h).unwrap_or(origin);
        if origin != state.config.base_url && origin_host != host {
            tracing::warn!("Rejected cross-origin {} request from {origin}", request.method());
            return AppError::Forbidden.into_response();
        }
    }
    next.run(request).await
}

/// Whether the request was sent by datastar (and expects SSE events as response).
pub(crate) fn is_datastar(headers: &HeaderMap) -> bool {
    headers.contains_key("datastar-request")
}

/// Responds with the given datastar events.
pub(crate) fn sse(events: impl IntoIterator<Item = Event>) -> Response {
    let events: Vec<Event> = events.into_iter().collect();
    Sse::new(futures::stream::iter(events.into_iter().map(Ok::<_, Infallible>))).into_response()
}

/// Renders a template (fragment) to a string.
pub(crate) fn render(template: &impl Template) -> AppResult<String> {
    template.render().map_err(|e| AppError::Other(e.into()))
}

/// Datastar event navigating the browser to another (local) page.
pub(crate) fn navigate(url: &str) -> Event {
    let url = serde_json::to_string(url).unwrap_or_default();
    ExecuteScript::new(format!("window.location.href = {url}")).into()
}
