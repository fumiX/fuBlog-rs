use axum::{
    Router,
    extract::{Request, State},
    http::{Method, header},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};

use crate::{assets, error::AppError, state::AppState};

mod admin;
mod auth;
mod files;
mod posts;

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(|| async { Redirect::permanent("/posts") }))
        .route("/static/style.css", get(assets::style_css))
        .route("/static/{*path}", get(assets::static_file))
        .route("/favicon.ico", get(|| async { Redirect::permanent("/static/img/favicon.svg") }))
        .merge(posts::router())
        .merge(files::router())
        .merge(auth::router())
        .merge(admin::router())
        .fallback(|| async { AppError::NotFound })
        .layer(middleware::from_fn_with_state(state.clone(), same_origin_check))
        .with_state(state)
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
