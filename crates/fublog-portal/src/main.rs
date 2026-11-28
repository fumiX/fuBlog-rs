//! Fake OpenID Connect provider for local development of fuBlog.
//!
//! Lets you log in as any user without a real OAuth provider: pick one of the accounts already in
//! the database (type `FAKE`) or enter an arbitrary user ID, email and name.
//! Never use this in production – it authenticates everybody!
//!
//! Configuration (environment variables):
//! - `PORTAL_PORT` (default `5030`)
//! - `PORTAL_CLIENT_ID` / `PORTAL_CLIENT_SECRET` (default `ID` / `secret`, same as fuBlog's defaults)
//! - `DATABASE_URL` or `DATABASE_HOST`/`DATABASE_PORT`/… like fuBlog (optional, to list existing accounts)

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use askama::Template;
use askama_web::WebTemplate;
use axum::{
    Form, Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use hmac::{Hmac, KeyInit, Mac};
use rand::{Rng, distr::Alphanumeric, seq::IndexedRandom};
use serde::Deserialize;
use serde_json::json;
use sha2::Sha256;
use sqlx::PgPool;

const CODE_LIFETIME: Duration = Duration::from_secs(300);
const TOKEN_LIFETIME_SECS: u64 = 3600;

#[derive(Clone, Debug)]
struct Profile {
    sub: String,
    email: String,
    name: String,
}

struct Grant {
    profile: Profile,
    nonce: Option<String>,
    redirect_uri: String,
    created: Instant,
}

struct Portal {
    issuer: String,
    client_id: String,
    client_secret: String,
    db: Option<PgPool>,
    grants: Mutex<HashMap<String, Grant>>,
    tokens: Mutex<HashMap<String, Profile>>,
}

type AppState = Arc<Portal>;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,fublog_portal=debug".into()),
        )
        .init();
    let env = |key: &str| std::env::var(key).ok().filter(|v| !v.trim().is_empty());
    let port: u16 = env("PORTAL_PORT").and_then(|p| p.parse().ok()).unwrap_or(5030);
    let database_url = env("DATABASE_URL").unwrap_or_else(|| {
        format!(
            "postgres://{}:{}@{}:{}/{}",
            env("DATABASE_USER").unwrap_or_else(|| "fublog".into()),
            env("DATABASE_PASSWORD").unwrap_or_else(|| "8!06".into()).replace('!', "%21"),
            env("DATABASE_HOST").unwrap_or_else(|| "localhost".into()),
            env("DATABASE_PORT").unwrap_or_else(|| "5020".into()),
            env("DATABASE_NAME").unwrap_or_else(|| "fublog".into()),
        )
    });
    let db = match sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(3))
        .connect(&database_url)
        .await
    {
        Ok(pool) => Some(pool),
        Err(e) => {
            tracing::warn!("Database not available, existing accounts are not listed: {e}");
            None
        }
    };

    let portal = Arc::new(Portal {
        issuer: format!("http://localhost:{port}"),
        client_id: env("PORTAL_CLIENT_ID").unwrap_or_else(|| "ID".into()),
        client_secret: env("PORTAL_CLIENT_SECRET").unwrap_or_else(|| "secret".into()),
        db,
        grants: Mutex::new(HashMap::new()),
        tokens: Mutex::new(HashMap::new()),
    });

    let app = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/jwks", get(|| async { Json(json!({ "keys": [] })) }))
        .route("/login", get(login_page).post(login))
        .route("/token", axum::routing::post(token))
        .route("/userinfo", get(userinfo).post(userinfo))
        .route("/avatar/{sub}", get(avatar))
        .with_state(portal.clone());

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    tracing::info!("Fake OAuth login portal listening on {}", portal.issuer);
    axum::serve(listener, app).await?;
    Ok(())
}

async fn discovery(State(portal): State<AppState>) -> Json<serde_json::Value> {
    let issuer = &portal.issuer;
    Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/login"),
        "token_endpoint": format!("{issuer}/token"),
        "userinfo_endpoint": format!("{issuer}/userinfo"),
        "jwks_uri": format!("{issuer}/jwks"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["HS256"],
        "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post"],
        "scopes_supported": ["openid", "email", "profile"],
        "claims_supported": ["sub", "iss", "aud", "exp", "iat", "nonce", "email", "email_verified", "name", "picture"],
    }))
}

fn random_string(len: usize) -> String {
    rand::rng().sample_iter(&Alphanumeric).take(len).map(char::from).collect()
}

// ---------------------------------------------------------------------------------------------
// Authorization endpoint (login page)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct AuthorizeQuery {
    client_id: Option<String>,
    redirect_uri: Option<String>,
    state: Option<String>,
    nonce: Option<String>,
}

struct Account {
    oauth_id: String,
    username: String,
    full_name: Option<String>,
    email: String,
    roles: Vec<String>,
    picture: Option<String>,
}

#[derive(Template, WebTemplate)]
#[template(path = "login.html")]
struct LoginPage {
    redirect_uri: String,
    state: String,
    nonce: String,
    accounts: Vec<Account>,
    random_sub: String,
    random_name: String,
    random_email: String,
}

async fn login_page(State(portal): State<AppState>, Query(query): Query<AuthorizeQuery>) -> Response {
    let redirect_uri = query.redirect_uri.unwrap_or_default();
    if !(redirect_uri.starts_with("http://") || redirect_uri.starts_with("https://")) {
        return (StatusCode::BAD_REQUEST, "Query parameter redirect_uri missing or invalid!").into_response();
    }
    if query.client_id.as_deref() != Some(portal.client_id.as_str()) {
        return (StatusCode::BAD_REQUEST, "Unknown client_id!").into_response();
    }

    let accounts = match &portal.db {
        Some(db) => sqlx::query_as::<_, (String, String, Option<String>, String, Vec<String>, Option<String>)>(
            "SELECT o.oauth_id, u.username, u.full_name, u.email, u.roles::text[], u.profile_picture_url
             FROM oauth_account o JOIN \"user\" u ON u.id = o.user_id WHERE o.type = 'FAKE' ORDER BY u.id",
        )
        .fetch_all(db)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!("Failed to load accounts: {e}");
            vec![]
        })
        .into_iter()
        .map(|(oauth_id, username, full_name, email, roles, picture)| Account {
            oauth_id,
            username,
            full_name,
            email,
            roles,
            picture,
        })
        .collect(),
        None => vec![],
    };

    const FIRST: [&str; 10] =
        ["Ada", "Alan", "Grace", "Linus", "Margaret", "Dennis", "Barbara", "Ken", "Frances", "Niklaus"];
    const LAST: [&str; 10] =
        ["Lovelace", "Turing", "Hopper", "Torvalds", "Hamilton", "Ritchie", "Liskov", "Thompson", "Allen", "Wirth"];
    let mut rng = rand::rng();
    let first = FIRST.choose(&mut rng).copied().unwrap_or("Ada");
    let last = LAST.choose(&mut rng).copied().unwrap_or("Lovelace");

    LoginPage {
        redirect_uri,
        state: query.state.unwrap_or_default(),
        nonce: query.nonce.unwrap_or_default(),
        accounts,
        random_sub: random_string(20),
        random_name: format!("{first} {last}"),
        random_email: format!("{}.{}@example.com", first.to_lowercase(), last.to_lowercase()),
    }
    .into_response()
}

#[derive(Debug, Deserialize)]
struct LoginForm {
    sub: String,
    email: String,
    name: String,
    redirect_uri: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    nonce: String,
}

/// Issues an authorization code for the chosen user and redirects back to the app.
async fn login(State(portal): State<AppState>, Form(form): Form<LoginForm>) -> Response {
    if !(form.redirect_uri.starts_with("http://") || form.redirect_uri.starts_with("https://")) {
        return (StatusCode::BAD_REQUEST, "Invalid redirect_uri").into_response();
    }
    let code = random_string(24);
    let grant = Grant {
        profile: Profile {
            sub: form.sub.trim().into(),
            email: form.email.trim().into(),
            name: form.name.trim().into(),
        },
        nonce: Some(form.nonce).filter(|n| !n.is_empty()),
        redirect_uri: form.redirect_uri.clone(),
        created: Instant::now(),
    };
    tracing::info!("Login as {:?}", grant.profile);
    {
        let mut grants = portal.grants.lock().expect("lock poisoned");
        grants.retain(|_, g| g.created.elapsed() < CODE_LIFETIME);
        grants.insert(code.clone(), grant);
    }
    let separator = if form.redirect_uri.contains('?') { '&' } else { '?' };
    let target = format!("{}{separator}code={}&state={}", form.redirect_uri, urlencode(&code), urlencode(&form.state));
    Redirect::to(&target).into_response()
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Token endpoint
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct TokenForm {
    grant_type: String,
    code: String,
    redirect_uri: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
}

fn oauth_error(status: StatusCode, error: &str) -> Response {
    (status, Json(json!({ "error": error }))).into_response()
}

/// Client credentials from `Authorization: Basic …` or from the form body.
fn client_credentials(headers: &HeaderMap, form: &TokenForm) -> Option<(String, String)> {
    let basic = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Basic "))
        .and_then(|b| STANDARD.decode(b).ok())
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|s| s.split_once(':').map(|(id, secret)| (id.to_string(), secret.to_string())));
    basic.or_else(|| Some((form.client_id.clone()?, form.client_secret.clone()?)))
}

async fn token(State(portal): State<AppState>, headers: HeaderMap, Form(form): Form<TokenForm>) -> Response {
    if form.grant_type != "authorization_code" {
        return oauth_error(StatusCode::BAD_REQUEST, "unsupported_grant_type");
    }
    match client_credentials(&headers, &form) {
        Some((id, secret)) if id == portal.client_id && secret == portal.client_secret => {}
        _ => return oauth_error(StatusCode::UNAUTHORIZED, "invalid_client"),
    }
    let Some(grant) = portal.grants.lock().expect("lock poisoned").remove(&form.code) else {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant");
    };
    if grant.created.elapsed() > CODE_LIFETIME || form.redirect_uri.as_deref().is_some_and(|r| r != grant.redirect_uri)
    {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant");
    }

    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let profile = grant.profile;
    let mut claims = json!({
        "iss": portal.issuer,
        "sub": profile.sub,
        "aud": portal.client_id,
        "iat": now,
        "exp": now + TOKEN_LIFETIME_SECS,
        "email": profile.email,
        "email_verified": true,
        "name": profile.name,
        "picture": format!("{}/avatar/{}", portal.issuer, urlencode(&profile.sub)),
    });
    if let Some(nonce) = grant.nonce {
        claims["nonce"] = json!(nonce);
    }
    let id_token = sign_hs256(&portal.client_secret, &claims);
    let access_token = random_string(32);
    portal.tokens.lock().expect("lock poisoned").insert(access_token.clone(), profile);

    Json(json!({
        "access_token": access_token,
        "token_type": "Bearer",
        "expires_in": TOKEN_LIFETIME_SECS,
        "id_token": id_token,
    }))
    .into_response()
}

/// Creates a JWT signed with HMAC-SHA256 (the key is the client secret, as required by OIDC for HS256).
fn sign_hs256(secret: &str, claims: &serde_json::Value) -> String {
    let header = URL_SAFE_NO_PAD.encode(json!({ "alg": "HS256", "typ": "JWT" }).to_string());
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(format!("{header}.{payload}").as_bytes());
    let signature = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    format!("{header}.{payload}.{signature}")
}

// ---------------------------------------------------------------------------------------------
// Userinfo endpoint and avatars
// ---------------------------------------------------------------------------------------------

async fn userinfo(State(portal): State<AppState>, headers: HeaderMap) -> Response {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer ").or_else(|| h.strip_prefix("bearer ")))
        .map(str::to_string);
    let Some(token) = bearer else {
        return oauth_error(StatusCode::UNAUTHORIZED, "invalid_token");
    };
    let Some(profile) = portal.tokens.lock().expect("lock poisoned").get(&token).cloned() else {
        return oauth_error(StatusCode::UNAUTHORIZED, "invalid_token");
    };
    Json(json!({
        "sub": profile.sub,
        "email": profile.email,
        "email_verified": true,
        "name": profile.name,
        "picture": format!("{}/avatar/{}", portal.issuer, urlencode(&profile.sub)),
    }))
    .into_response()
}

/// A simple generated avatar: colored circle (color derived from the user ID).
async fn avatar(Path(sub): Path<String>) -> Response {
    let hash = sub.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    let hue = hash % 360;
    let initial: String = sub.chars().filter(|c| c.is_alphanumeric()).take(1).collect::<String>().to_uppercase();
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="128" height="128" viewBox="0 0 128 128"><circle cx="64" cy="64" r="64" fill="hsl({hue},60%,45%)"/><text x="64" y="84" font-family="sans-serif" font-size="56" fill="#fff" text-anchor="middle">{initial}</text></svg>"##
    );
    ([(header::CONTENT_TYPE, "image/svg+xml")], svg).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hs256_signature_matches_reference() {
        // The signature must verify with the same key over `header.payload`.
        let token = sign_hs256("secret", &json!({"sub": "1"}));
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(URL_SAFE_NO_PAD.decode(parts[1]).unwrap(), br#"{"sub":"1"}"#);
        let mut mac = Hmac::<Sha256>::new_from_slice(b"secret").unwrap();
        mac.update(format!("{}.{}", parts[0], parts[1]).as_bytes());
        assert!(mac.verify_slice(&URL_SAFE_NO_PAD.decode(parts[2]).unwrap()).is_ok());
    }
}
