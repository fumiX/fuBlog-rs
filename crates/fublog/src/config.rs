//! Application configuration, read from environment variables.
//!
//! The variable names are the same as in the TypeScript version of fuBlog,
//! so existing deployments can keep their configuration.

use std::env;

use crate::{
    ai_client::AiConfig,
    email::EmailConfig,
    oauth::{self, AdminLogin, ProviderConfig},
    util::urlencode,
};

#[derive(Clone, Debug)]
pub struct Hyperlink {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub is_production: bool,
    pub port: u16,
    /// Public base URL of the blog, e.g. `https://blog.example.com`
    pub base_url: String,
    pub database_url: String,
    pub app_version: Option<String>,
    pub imprint: Option<Hyperlink>,
    pub main_website: Option<Hyperlink>,
    pub github_repository_slug: Option<String>,
    /// Kroki server for diagrams (`KROKI_URL`, default `https://kroki.io`)
    pub kroki_url: String,
    /// Callback URL registered at the OAuth providers (same default as the TS version).
    pub oauth_redirect_uri: String,
    pub oauth_providers: Vec<ProviderConfig>,
    pub admin_login: Option<AdminLogin>,
    /// SMTP server for notifications (`EMAIL_SMTP_*`), `None` disables emails
    pub email: Option<EmailConfig>,
    /// AI features in the editor (`MISTRAL_*` / `OPENAI_*`), `None` disables them
    pub ai: Option<AiConfig>,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let is_production = env::var("NODE_ENV").or_else(|_| env::var("APP_ENV")).as_deref() != Ok("development");
        let port = number_or("SERVER_PORT", 5000);
        let base_url = non_blank("CLIENT_BASE_URL").unwrap_or_else(|| format!("http://localhost:{port}"));

        let database_url = non_blank("DATABASE_URL").unwrap_or_else(|| {
            let host = non_blank("DATABASE_HOST").unwrap_or_else(|| "localhost".into());
            let db_port: u16 = number_or("DATABASE_PORT", 5020);
            let user = non_blank("DATABASE_USER").unwrap_or_else(|| "fublog".into());
            let password = non_blank("DATABASE_PASSWORD").unwrap_or_else(|| "8!06".into());
            let name = non_blank("DATABASE_NAME").unwrap_or_else(|| "fublog".into());
            format!("postgres://{}:{}@{host}:{db_port}/{}", urlencode(&user), urlencode(&password), urlencode(&name))
        });

        let base_url = base_url.trim_end_matches('/').to_string();
        Ok(Self {
            oauth_redirect_uri: non_blank("OAUTH_REDIRECT_URI").unwrap_or_else(|| format!("{base_url}/login")),
            oauth_providers: oauth::providers_from_env(env::vars(), is_production),
            admin_login: oauth::admin_login_from_env(
                non_blank("OAUTH_ADMIN_EMAIL"),
                non_blank("OAUTH_ADMIN_ISSUER"),
                non_blank("OAUTH_ADMIN_TYPE"),
            )?,
            is_production,
            port,
            base_url,
            database_url,
            app_version: non_blank("APP_VERSION").or_else(|| option_env!("FUBLOG_GIT_VERSION").map(str::to_string)),
            imprint: hyperlink("APP_IMPRINT_LABEL", "APP_IMPRINT_URL"),
            main_website: hyperlink("APP_MAIN_WEBSITE_LABEL", "APP_MAIN_WEBSITE_URL"),
            github_repository_slug: non_blank("APP_GITHUB_REPOSITORY_SLUG"),
            email: EmailConfig::from_env(non_blank),
            ai: AiConfig::from_env(non_blank)?,
            kroki_url: non_blank("KROKI_URL").unwrap_or_else(|| "https://kroki.io".into()),
        })
    }

    /// Configuration for tests: development mode, no external services.
    #[cfg(test)]
    pub fn for_tests() -> Self {
        Self {
            is_production: false,
            port: 5000,
            base_url: "http://localhost:5000".into(),
            database_url: String::new(),
            app_version: None,
            imprint: None,
            main_website: None,
            github_repository_slug: None,
            kroki_url: "http://127.0.0.1:9".into(),
            oauth_redirect_uri: "http://localhost:5000/login".into(),
            oauth_providers: Vec::new(),
            admin_login: None,
            email: None,
            ai: None,
        }
    }

    /// Cookies get the `Secure` flag when the blog is published via HTTPS.
    pub fn secure_cookies(&self) -> bool {
        self.base_url.starts_with("https://")
    }

    pub fn run_mode(&self) -> &'static str {
        if self.is_production { "production" } else { "development" }
    }
}

fn non_blank(key: &str) -> Option<String> {
    env::var(key).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn number_or<T: std::str::FromStr>(key: &str, default: T) -> T {
    non_blank(key).and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn hyperlink(label_key: &str, url_key: &str) -> Option<Hyperlink> {
    Some(Hyperlink { label: non_blank(label_key)?, url: non_blank(url_key)? })
}
