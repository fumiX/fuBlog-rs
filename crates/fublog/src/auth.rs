//! Authentication of the current request.
//!
//! Phase 1: nobody is logged in yet. Phase 2 replaces this with OIDC login
//! and a session cookie.

use axum::{extract::FromRequestParts, http::request::Parts};

use crate::{model::LoggedInUser, state::AppState};

/// The logged in user of the current request, if any.
#[derive(Clone, Debug, Default)]
pub struct CurrentUser(pub Option<LoggedInUser>);

impl CurrentUser {
    pub fn get(&self) -> Option<&LoggedInUser> {
        self.0.as_ref()
    }
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(_parts: &mut Parts, _state: &AppState) -> Result<Self, Self::Rejection> {
        Ok(CurrentUser(None))
    }
}
