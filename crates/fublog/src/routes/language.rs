//! Language switcher: `/language?lang=en` stores the choice in a cookie and goes back to the previous page.

use axum::{
    Router,
    extract::{Query, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use serde::Deserialize;

use crate::{i18n::Locale, state::AppState};

pub const COOKIE_NAME: &str = "lang";

pub fn router() -> Router<AppState> {
    Router::new().route("/language", get(switch_language))
}

#[derive(Deserialize)]
struct LanguageQuery {
    lang: String,
}

async fn switch_language(
    State(state): State<AppState>,
    headers: HeaderMap,
    jar: CookieJar,
    Query(query): Query<LanguageQuery>,
) -> Response {
    let back = previous_page(&headers);
    let Some(locale) = Locale::from_code(&query.lang) else {
        return Redirect::to(&back).into_response();
    };
    let cookie = Cookie::build((COOKIE_NAME, locale.code()))
        .path("/")
        .max_age(time::Duration::days(365))
        .same_site(SameSite::Lax)
        .secure(state.config.secure_cookies())
        .build();
    (jar.add(cookie), Redirect::to(&back)).into_response()
}

/// Path of the page the user came from (only pages of this site), default `/posts`.
fn previous_page(headers: &HeaderMap) -> String {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    headers
        .get(header::REFERER)
        .and_then(|r| r.to_str().ok())
        .and_then(|r| reqwest::Url::parse(r).ok())
        .filter(|url| host.is_some_and(|h| url.authority() == h))
        .map(|url| match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_string(),
        })
        .filter(|path| path.starts_with('/') && !path.starts_with("//"))
        .unwrap_or_else(|| "/posts".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_referers() {
        let headers = |referer: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::HOST, "blog.example.com".parse().unwrap());
            h.insert(header::REFERER, referer.parse().unwrap());
            h
        };
        assert_eq!(previous_page(&headers("https://blog.example.com/posts/post/3?x=1")), "/posts/post/3?x=1");
        assert_eq!(previous_page(&headers("https://evil.example.com/posts")), "/posts");
        assert_eq!(previous_page(&HeaderMap::new()), "/posts");
    }
}
