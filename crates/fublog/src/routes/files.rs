//! Content-addressed files: `/api/file/{sha256}` (same URLs as the TS version).

use axum::{
    Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::get,
};

use crate::{error::AppResult, repo, state::AppState, util::html_escape};

pub fn router() -> Router<AppState> {
    Router::new().route("/api/file/{sha256}", get(get_file))
}

const SHA256_LEN: usize = 43;

/// Get a file by (any prefix of at least 10 characters of) its SHA256 hash (base64url encoded).
async fn get_file(State(state): State<AppState>, Path(sha256): Path<String>) -> AppResult<Response> {
    let valid = (10..=SHA256_LEN).contains(&sha256.len())
        && sha256.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !valid {
        return Ok((StatusCode::BAD_REQUEST, "Bad request").into_response());
    }

    let files = repo::find_files_by_prefix(&state.db, &sha256).await?;
    match files.as_slice() {
        [] => Ok((StatusCode::NOT_FOUND, "Not found").into_response()),
        [file] if sha256.len() < SHA256_LEN => Ok(Redirect::to(&format!("/api/file/{}", file.sha256)).into_response()),
        [_] => match repo::file_data(&state.db, &sha256).await? {
            Some((mime_type, data)) => {
                Ok(([(header::CONTENT_TYPE, mime_type), (header::CACHE_CONTROL, "max-age=5184000".to_string())], data)
                    .into_response())
            }
            None => Ok((StatusCode::NOT_FOUND, "Not found").into_response()),
        },
        many => {
            let items: String = many
                .iter()
                .map(|f| format!(r#"<li><a href="./{0}">{0} ({1})</a></li>"#, f.sha256, html_escape(&f.mime_type)))
                .collect();
            Ok((
                StatusCode::MULTIPLE_CHOICES,
                Html(format!(r#"<!DOCTYPE html><meta charset="utf-8"><h1>Multiple choices</h1><ul>{items}</ul>"#)),
            )
                .into_response())
        }
    }
}
