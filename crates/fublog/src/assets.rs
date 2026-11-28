//! Static assets embedded into the binary.

use axum::{
    extract::Path,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use rust_embed::Embed;

#[derive(Embed)]
#[folder = "static/"]
struct Static;

pub const CSS: &str = include_str!(concat!(env!("OUT_DIR"), "/style.css"));

/// Short content hash of the CSS, used for cache busting.
pub fn css_version() -> &'static str {
    use std::sync::LazyLock;
    static VERSION: LazyLock<String> = LazyLock::new(|| {
        use sha2::Digest;
        let hash = sha2::Sha256::digest(CSS.as_bytes());
        hash.iter().take(6).map(|b| format!("{b:02x}")).collect()
    });
    &VERSION
}

const CACHE_LONG: &str = "public, max-age=31536000, immutable";
const CACHE_SHORT: &str = "public, max-age=3600";

pub async fn style_css() -> Response {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8"), (header::CACHE_CONTROL, CACHE_LONG)], CSS).into_response()
}

pub async fn static_file(Path(path): Path<String>) -> Response {
    match Static::get(&path) {
        Some(file) => {
            let mime = file.metadata.mimetype().to_string();
            ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, CACHE_SHORT.to_string())], file.data)
                .into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
