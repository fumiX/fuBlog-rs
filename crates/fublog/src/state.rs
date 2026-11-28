use std::sync::Arc;

use sqlx::PgPool;

use crate::{
    config::Config, email::Mailer, markdown::MarkdownRenderer, oauth::Providers, openai::OpenAi, routes::SharepicCache,
};

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub config: Arc<Config>,
    pub providers: Arc<Providers>,
    /// General purpose HTTP client (profile pictures, Kroki, …)
    pub http: reqwest::Client,
    pub markdown: Arc<MarkdownRenderer>,
    /// `None` if no SMTP server is configured
    pub mailer: Option<Arc<Mailer>>,
    /// `None` if no OpenAI API key is configured
    pub openai: Option<Arc<OpenAi>>,
    pub sharepic: Arc<tokio::sync::Mutex<SharepicCache>>,
}
