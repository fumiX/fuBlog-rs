mod ai_client;
mod assets;
mod auth;
mod config;
mod db;
mod email;
mod error;
mod i18n;
mod icons;
mod layout;
mod markdown;
mod model;
mod oauth;
mod og_image;
mod repo;
mod routes;
mod session;
mod state;
mod util;

use std::sync::Arc;

use tower_http::{compression::CompressionLayer, trace::TraceLayer};
use tracing_subscriber::EnvFilter;

use crate::{config::Config, state::AppState};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,fublog=debug".into()))
        .init();

    let config = Arc::new(Config::from_env()?);
    tracing::info!(mode = config.run_mode(), version = ?config.app_version, "Starting fuBlog");

    let db = db::connect(&config.database_url).await?;
    session::spawn_cleanup(db.clone());
    let providers = Arc::new(oauth::Providers::new(config.oauth_providers.clone(), &config.oauth_redirect_uri)?);
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(3))
        .timeout(std::time::Duration::from_secs(15))
        .user_agent(concat!("fuBlog/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let markdown = Arc::new(markdown::MarkdownRenderer::new(http.clone(), config.kroki_url.clone()));
    let mailer = match &config.email {
        Some(email) => {
            let mailer = Arc::new(email::Mailer::new(email, config.is_production)?);
            tokio::spawn({
                let mailer = mailer.clone();
                async move { mailer.check_connection().await }
            });
            Some(mailer)
        }
        None => {
            tracing::warn!(
                "📭 ❓ No email server and/or email from address specified! The blog won't send any email notifications."
            );
            None
        }
    };
    let ai = match &config.ai {
        Some(ai) => {
            tracing::info!("🤖 AI features enabled: {}", ai.describe());
            Some(Arc::new(ai_client::AiClient::new(ai.clone())?))
        }
        None => None,
    };
    let state =
        AppState { db, config: config.clone(), providers, http, markdown, mailer, ai, sharepic: Arc::default() };

    let app = routes::router(state).layer(CompressionLayer::new()).layer(TraceLayer::new_for_http());

    let listener = tokio::net::TcpListener::bind(("0.0.0.0", config.port)).await?;
    tracing::info!("▶️ fuBlog listening on port {}, published at {}", config.port, config.base_url);
    axum::serve(listener, app).with_graceful_shutdown(shutdown_signal()).await?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async { tokio::signal::ctrl_c().await.ok() };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("Shutting down");
}
