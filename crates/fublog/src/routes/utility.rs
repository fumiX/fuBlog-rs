//! `/api/utility/github-sharepic`: the GitHub social preview image of the blog's repository (footer),
//! proxied and cached for an hour (GitHub generates the image per hour, it shows stars, issues etc.).

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/utility/github-sharepic", get(github_sharepic))
}

/// Failed downloads are retried at most this often.
const RETRY_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct SharepicCache {
    /// The image and the hour (since the epoch) it belongs to
    image: Option<(u64, Bytes)>,
    last_failure: Option<Instant>,
}

async fn github_sharepic(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(slug) = &state.config.github_repository_slug else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let hour = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() / 3600).unwrap_or_default();
    let etag = format!("\"{hour}\"");

    let mut cache = state.sharepic.lock().await;
    let outdated = !cache.image.as_ref().is_some_and(|(h, _)| *h == hour);
    if outdated && cache.last_failure.is_none_or(|t| t.elapsed() > RETRY_INTERVAL) {
        let url = format!("https://opengraph.githubassets.com/{hour}/{slug}");
        match fetch(&state.http, &url).await {
            Ok(bytes) => {
                cache.image = Some((hour, bytes));
                cache.last_failure = None;
            }
            // keep serving the image of the previous hour
            Err(e) => {
                tracing::warn!("Could not load GitHub sharepic {url}: {e}");
                cache.last_failure = Some(Instant::now());
            }
        }
    }
    let Some((cached_hour, bytes)) = cache.image.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    drop(cache);

    let etag = if cached_hour == hour { etag } else { format!("\"{cached_hour}\"") };
    if headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).is_some_and(|v| v.contains(&etag)) {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response();
    }
    (
        [
            (header::CONTENT_TYPE, "image/png".to_string()),
            (header::ETAG, etag),
            (header::CACHE_CONTROL, "max-age=3600".to_string()),
        ],
        bytes,
    )
        .into_response()
}

async fn fetch(http: &reqwest::Client, url: &str) -> anyhow::Result<Bytes> {
    let response = http.get(url).send().await?.error_for_status()?;
    Ok(response.bytes().await?)
}
