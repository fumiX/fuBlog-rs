use std::sync::Arc;

use sqlx::PgPool;

use crate::{config::Config, markdown::MarkdownRenderer, oauth::Providers};

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub config: Arc<Config>,
    pub providers: Arc<Providers>,
    /// General purpose HTTP client (profile pictures, Kroki, …)
    pub http: reqwest::Client,
    pub markdown: Arc<MarkdownRenderer>,
}
