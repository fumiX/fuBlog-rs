//! Data shared by all full-page templates (navbar, footer, theme, translations).

use std::sync::Arc;

use axum::{
    extract::{FromRequestParts, Query},
    http::request::Parts,
};

use crate::{
    assets, auth::CurrentUser, config::Config, i18n::Locale, model::LoggedInUser, model::Permissions, state::AppState,
};

pub struct Layout {
    pub locale: Locale,
    pub config: Arc<Config>,
    pub user: Option<LoggedInUser>,
    /// Current search term (shown in the navbar search field).
    pub search: String,
}

impl Layout {
    pub fn t(&self, key: &str) -> String {
        self.locale.t(key)
    }

    /// Code of the language offered by the language switcher.
    pub fn other_lang(&self) -> &'static str {
        self.locale.other().code()
    }

    pub fn lang(&self) -> &'static str {
        self.locale.code()
    }

    pub fn css_version(&self) -> &'static str {
        assets::css_version()
    }

    pub fn permissions(&self) -> Permissions {
        self.user.as_ref().map(|u| u.permissions).unwrap_or_default()
    }

    /// The search term as JSON string literal, for initializing a datastar signal.
    pub fn search_json(&self) -> String {
        serde_json::to_string(&self.search).unwrap_or_else(|_| "\"\"".into())
    }
}

impl FromRequestParts<AppState> for Layout {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let locale = Locale::from_request_parts(parts, state).await?;
        let CurrentUser(user) = CurrentUser::from_request_parts(parts, state).await?;
        #[derive(serde::Deserialize)]
        struct SearchParam {
            #[serde(default)]
            search: String,
        }
        let search = Query::<SearchParam>::try_from_uri(&parts.uri).map(|q| q.0.search).unwrap_or_default();
        Ok(Layout { locale, config: state.config.clone(), user, search })
    }
}
