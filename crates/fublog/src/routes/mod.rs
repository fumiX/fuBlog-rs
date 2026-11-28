use axum::{Router, response::Redirect, routing::get};

use crate::{assets, error::AppError, state::AppState};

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
        .fallback(|| async { AppError::NotFound })
        .with_state(state)
}
