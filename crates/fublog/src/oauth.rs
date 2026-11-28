//! OAuth / OpenID Connect providers.
//!
//! Providers are configured with the same environment variables as in the TypeScript version:
//! `OAUTH_<TYPE>[_<INDEX>]_<KEY>` where `TYPE` is `GOOGLE`, `GITLAB` or `FAKE` and `KEY` is
//! `ISSUER` (domain of the provider, without slash), `CLIENT_ID` or `CLIENT_SECRET`.

use std::{collections::HashMap, fmt, sync::Arc};

use openidconnect::{
    ClientId, ClientSecret, EndpointMaybeSet, EndpointNotSet, EndpointSet, IssuerUrl, RedirectUrl,
    core::{CoreClient, CoreProviderMetadata},
};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "oauth_account_type_enum", rename_all = "UPPERCASE")]
#[serde(rename_all = "UPPERCASE")]
pub enum OAuthType {
    Fake,
    Gitlab,
    Google,
}

impl OAuthType {
    pub const ALL: [OAuthType; 3] = [OAuthType::Fake, OAuthType::Gitlab, OAuthType::Google];

    pub fn as_str(self) -> &'static str {
        match self {
            OAuthType::Fake => "FAKE",
            OAuthType::Gitlab => "GITLAB",
            OAuthType::Google => "GOOGLE",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == s)
    }

    fn default_domain(self) -> &'static str {
        match self {
            OAuthType::Fake => "localhost:5030",
            OAuthType::Gitlab => "gitlab.com",
            OAuthType::Google => "accounts.google.com",
        }
    }
}

impl fmt::Display for OAuthType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug)]
pub struct ProviderConfig {
    pub kind: OAuthType,
    /// Domain of the issuer, e.g. `accounts.google.com`
    pub domain: String,
    pub client_id: String,
    pub client_secret: String,
}

impl ProviderConfig {
    /// `TYPE/domain`, e.g. `GOOGLE/accounts.google.com`
    pub fn id(&self) -> String {
        format!("{}/{}", self.kind, self.domain)
    }

    pub fn issuer_url(&self) -> String {
        // The fake login portal for development runs without TLS.
        let scheme = if self.kind == OAuthType::Fake { "http" } else { "https" };
        format!("{scheme}://{}", self.domain)
    }

    pub fn label(&self) -> String {
        format!("Login via {}", self.domain)
    }
}

/// Bootstraps the first admin: the first user registering with this email via this provider becomes ADMIN.
#[derive(Clone, Debug)]
pub struct AdminLogin {
    pub email: String,
    pub kind: OAuthType,
    pub domain: String,
}

/// Loads the provider configuration from environment variables (see module docs).
pub fn providers_from_env(
    vars: impl IntoIterator<Item = (String, String)>,
    is_production: bool,
) -> Vec<ProviderConfig> {
    #[derive(Default)]
    struct Partial {
        issuer: Option<String>,
        client_id: Option<String>,
        client_secret: Option<String>,
    }
    let mut grouped: Vec<((OAuthType, u32), Partial)> = Vec::new();
    for (key, value) in vars {
        let Some(rest) = key.strip_prefix("OAUTH_") else { continue };
        let Some((kind, rest)) = rest.split_once('_') else { continue };
        let Some(kind) = OAuthType::parse(kind) else { continue };
        let (index, var) = match rest.split_once('_') {
            Some((i, var)) if i.chars().all(|c| c.is_ascii_digit()) && !i.starts_with('0') => {
                (i.parse().unwrap_or(0), var)
            }
            _ => (0, rest),
        };
        let value = value.trim().to_string();
        if value.is_empty() {
            continue;
        }
        let entry = match grouped.iter_mut().find(|(k, _)| *k == (kind, index)) {
            Some((_, p)) => p,
            None => {
                grouped.push(((kind, index), Partial::default()));
                &mut grouped.last_mut().expect("just pushed").1
            }
        };
        match var {
            "ISSUER" => entry.issuer = Some(value),
            "CLIENT_ID" => entry.client_id = Some(value),
            "CLIENT_SECRET" => entry.client_secret = Some(value),
            _ => tracing::warn!("OAuth env var {key} is ignored (does not match format)!"),
        }
    }
    grouped.sort_by_key(|((kind, index), _)| (kind.as_str(), *index));

    let mut providers: Vec<ProviderConfig> = Vec::new();
    for ((kind, index), p) in grouped {
        let domain = p.issuer.unwrap_or_else(|| kind.default_domain().to_string());
        if domain.contains('/') {
            tracing::error!("OAuth issuer \"{domain}\" must not contain a forward slash!");
            continue;
        }
        let provider = if kind == OAuthType::Fake {
            if is_production {
                tracing::error!("Fake OAuth is not allowed in production!");
                continue;
            }
            ProviderConfig {
                kind,
                domain,
                client_id: p.client_id.unwrap_or_else(|| "ID".into()),
                client_secret: p.client_secret.unwrap_or_else(|| "secret".into()),
            }
        } else {
            match (p.client_id, p.client_secret) {
                (Some(client_id), Some(client_secret)) => ProviderConfig { kind, domain, client_id, client_secret },
                _ => {
                    tracing::error!(
                        "Missing client ID and/or client secret for OAuth provider {kind} {index} {domain}"
                    );
                    continue;
                }
            }
        };
        if providers.iter().any(|it| it.id() == provider.id()) {
            tracing::warn!("Duplicate OAuthProvider {}! This one is being ignored!", provider.id());
        } else {
            providers.push(provider);
        }
    }
    if !is_production && !providers.iter().any(|p| p.kind == OAuthType::Fake) {
        providers.push(ProviderConfig {
            kind: OAuthType::Fake,
            domain: OAuthType::Fake.default_domain().into(),
            client_id: "ID".into(),
            client_secret: "secret".into(),
        });
    }
    for p in &providers {
        tracing::info!("Initialized OAuth provider {}", p.id());
    }
    providers
}

pub fn admin_login_from_env(
    email: Option<String>,
    issuer: Option<String>,
    kind: Option<String>,
) -> anyhow::Result<Option<AdminLogin>> {
    match (email, issuer, kind) {
        (None, None, None) => Ok(None),
        (Some(email), Some(domain), Some(kind)) => {
            let kind = OAuthType::parse(&kind);
            match kind {
                Some(kind) if email.contains('@') && !domain.contains('/') => {
                    Ok(Some(AdminLogin { email, kind, domain }))
                }
                _ => anyhow::bail!(
                    "Invalid format of `OAUTH_ADMIN_EMAIL` (must contain an `@`), `OAUTH_ADMIN_ISSUER` \
                     (must not contain a `/`) or `OAUTH_ADMIN_TYPE` (must be one of FAKE, GITLAB, GOOGLE)!"
                ),
            }
        }
        _ => anyhow::bail!(
            "Set either all or none of the environment variables `OAUTH_ADMIN_EMAIL`, `OAUTH_ADMIN_ISSUER` and `OAUTH_ADMIN_TYPE`!"
        ),
    }
}

/// An OIDC client created from the provider's discovery document.
pub type OidcClient =
    CoreClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointMaybeSet, EndpointMaybeSet>;

/// The configured providers, with lazily discovered OIDC clients.
pub struct Providers {
    configs: Vec<ProviderConfig>,
    redirect_url: RedirectUrl,
    http: reqwest::Client,
    clients: RwLock<HashMap<String, Arc<OidcClient>>>,
}

impl Providers {
    pub fn new(configs: Vec<ProviderConfig>, redirect_url: &str) -> anyhow::Result<Self> {
        Ok(Providers {
            configs,
            redirect_url: RedirectUrl::new(redirect_url.to_string())?,
            http: http_client()?,
            clients: RwLock::new(HashMap::new()),
        })
    }

    pub fn all(&self) -> &[ProviderConfig] {
        &self.configs
    }

    pub fn find(&self, id: &str) -> Option<&ProviderConfig> {
        self.configs.iter().find(|p| p.id() == id)
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// The OIDC client of the provider, running OIDC discovery on first use.
    pub async fn client(&self, provider: &ProviderConfig) -> anyhow::Result<Arc<OidcClient>> {
        let id = provider.id();
        if let Some(client) = self.clients.read().await.get(&id) {
            return Ok(client.clone());
        }
        let issuer = IssuerUrl::new(provider.issuer_url())?;
        let metadata = CoreProviderMetadata::discover_async(issuer, &self.http)
            .await
            .map_err(|e| anyhow::anyhow!("OIDC discovery for {id} failed: {e}"))?;
        let client = Arc::new(
            CoreClient::from_provider_metadata(
                metadata,
                ClientId::new(provider.client_id.clone()),
                Some(ClientSecret::new(provider.client_secret.clone())),
            )
            .set_redirect_uri(self.redirect_url.clone()),
        );
        self.clients.write().await.insert(id, client.clone());
        Ok(client)
    }
}

/// HTTP client for talking to OAuth providers (no redirects, as recommended for OAuth).
fn http_client() -> anyhow::Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15))
        .user_agent(concat!("fuBlog/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn providers_are_loaded_from_env() {
        let p = providers_from_env(
            vars(&[
                ("OAUTH_GOOGLE_CLIENT_ID", "gid"),
                ("OAUTH_GOOGLE_CLIENT_SECRET", "gsecret"),
                ("OAUTH_GITLAB_2_ISSUER", "git.example.com"),
                ("OAUTH_GITLAB_2_CLIENT_ID", "lid"),
                ("OAUTH_GITLAB_2_CLIENT_SECRET", "lsecret"),
                ("OAUTH_GITLAB_3_CLIENT_ID", "incomplete"),
                ("OAUTH_ADMIN_EMAIL", "a@b.c"),
                ("OAUTH_REDIRECT_URI", "http://x/login"),
                ("PATH", "/usr/bin"),
            ]),
            true,
        );
        let ids: Vec<String> = p.iter().map(ProviderConfig::id).collect();
        assert_eq!(ids, vec!["GITLAB/git.example.com", "GOOGLE/accounts.google.com"]);
        assert_eq!(p[1].client_secret, "gsecret");
    }

    #[test]
    fn fake_provider_only_in_development() {
        assert!(providers_from_env(vars(&[("OAUTH_FAKE_ISSUER", "localhost:5030")]), true).is_empty());
        let dev = providers_from_env(vars(&[]), false);
        assert_eq!(dev.len(), 1);
        assert_eq!(dev[0].issuer_url(), "http://localhost:5030");
    }

    #[test]
    fn admin_login_requires_all_vars() {
        assert!(admin_login_from_env(None, None, None).unwrap().is_none());
        assert!(admin_login_from_env(Some("a@b.c".into()), None, None).is_err());
        assert!(admin_login_from_env(Some("a@b.c".into()), Some("x/y".into()), Some("GOOGLE".into())).is_err());
        let a = admin_login_from_env(Some("a@b.c".into()), Some("accounts.google.com".into()), Some("GOOGLE".into()))
            .unwrap()
            .unwrap();
        assert_eq!(a.kind, OAuthType::Google);
    }
}
