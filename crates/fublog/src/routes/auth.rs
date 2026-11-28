//! Login via OpenID Connect, registration of new users, logout.

use std::convert::Infallible;

use askama::Template;
use askama_web::WebTemplate;
use axum::{
    Form, Router,
    extract::{Query, State},
    response::{
        IntoResponse, Redirect, Response,
        sse::{Event, Sse},
    },
    routing::{get, post},
};
use axum_extra::extract::CookieJar;
use base64::{Engine, engine::general_purpose::STANDARD};
use datastar::{axum::ReadSignals, prelude::*};
use openidconnect::{
    AuthenticationFlow, AuthorizationCode, CsrfToken, Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier,
    Scope, SubjectIdentifier, TokenResponse,
    core::{CoreResponseType, CoreUserInfoClaims},
};
use serde::Deserialize;

use crate::{
    error::{AppError, AppResult},
    i18n::Locale,
    layout::Layout,
    oauth::{OAuthType, ProviderConfig},
    repo,
    session::{self, PendingLogin, PendingRegistration, SessionData},
    state::AppState,
    util::{USERNAME_MAX_LEN, USERNAME_MIN_LEN, convert_to_username, is_valid_username, urlencode},
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/login", get(login))
        .route("/login/start", get(start_login))
        .route("/login/register", get(register_page).post(register))
        .route("/login/register/username", get(check_username))
        .route("/logout", post(logout))
}

/// Only allow local paths as redirect target after login (no open redirects).
fn safe_redirect(target: Option<&str>) -> String {
    match target {
        Some(t) if t.starts_with('/') && !t.starts_with("//") && !t.starts_with("/\\") && !t.starts_with("/login") => {
            t.to_string()
        }
        _ => "/posts".to_string(),
    }
}

// ---------------------------------------------------------------------------------------------
// Login page and OIDC callback
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct LoginQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
    redirect: Option<String>,
}

struct ProviderLink {
    label: String,
    url: String,
}

#[derive(Template, WebTemplate)]
#[template(path = "auth/login.html")]
struct LoginPage {
    layout: Layout,
    providers: Vec<ProviderLink>,
    error: Option<String>,
}

fn login_page(state: &AppState, layout: Layout, redirect: Option<&str>, error: Option<String>) -> LoginPage {
    let redirect = safe_redirect(redirect);
    let providers = state
        .providers
        .all()
        .iter()
        .map(|p| ProviderLink {
            label: p.label(),
            url: format!("/login/start?provider={}&redirect={}", urlencode(&p.id()), urlencode(&redirect)),
        })
        .collect();
    LoginPage { layout, providers, error }
}

/// `GET /login`: list of providers, or – with `code` and `state` – the OIDC callback.
async fn login(
    State(state): State<AppState>,
    layout: Layout,
    jar: CookieJar,
    Query(query): Query<LoginQuery>,
) -> AppResult<Response> {
    if let Some(error) = query.error {
        let message = query.error_description.unwrap_or(error);
        tracing::info!("OAuth provider returned an error: {message}");
        let error = format!("{}: {message}", layout.t("login.error"));
        return Ok(login_page(&state, layout, None, Some(error)).into_response());
    }
    match (query.code, query.state) {
        (Some(code), Some(csrf_state)) => match callback(&state, &jar, code, csrf_state).await {
            Ok(response) => Ok(response),
            Err(LoginError::Message(key)) => {
                let error = layout.t(key);
                Ok(login_page(&state, layout, None, Some(error)).into_response())
            }
            Err(LoginError::App(e)) => Err(e),
        },
        _ if layout.user.is_some() => Ok(Redirect::to(&safe_redirect(query.redirect.as_deref())).into_response()),
        _ => Ok(login_page(&state, layout, query.redirect.as_deref(), None).into_response()),
    }
}

#[derive(Debug, Deserialize)]
struct StartLoginQuery {
    provider: String,
    redirect: Option<String>,
}

/// `GET /login/start?provider=TYPE/domain`: redirects to the provider's login page.
async fn start_login(
    State(state): State<AppState>,
    jar: CookieJar,
    Query(query): Query<StartLoginQuery>,
) -> AppResult<Response> {
    let provider = state.providers.find(&query.provider).ok_or(AppError::NotFound)?;
    let client = state.providers.client(provider).await?;
    let (pkce_challenge, pkce_verifier) = PkceCodeChallenge::new_random_sha256();
    let mut request = client
        .authorize_url(
            AuthenticationFlow::<CoreResponseType>::AuthorizationCode,
            CsrfToken::new_random,
            Nonce::new_random,
        )
        .add_scope(Scope::new("email".into()))
        .add_scope(Scope::new("profile".into()))
        .set_pkce_challenge(pkce_challenge);
    if provider.kind == OAuthType::Google {
        request = request.add_extra_param("access_type", "online");
    }
    let (url, csrf_state, nonce) = request.url();

    let data = SessionData {
        pending_login: Some(PendingLogin {
            provider_id: provider.id(),
            csrf_state: csrf_state.secret().clone(),
            nonce: nonce.secret().clone(),
            pkce_verifier: pkce_verifier.secret().clone(),
            redirect: safe_redirect(query.redirect.as_deref()),
        }),
        pending_registration: None,
    };
    // A fresh anonymous session for every login attempt; an existing one is discarded.
    if let Some(old) = session::token_from_cookies(&jar) {
        session::delete(&state.db, &old).await?;
    }
    let token = session::create(&state.db, None, &data, session::ANONYMOUS_SESSION_SECS).await?;
    let jar = jar.add(session::cookie(token, session::ANONYMOUS_SESSION_SECS, state.config.secure_cookies()));
    Ok((jar, Redirect::to(url.as_str())).into_response())
}

enum LoginError {
    /// Show the translated message (i18n key) on the login page.
    Message(&'static str),
    App(AppError),
}

impl<E: Into<AppError>> From<E> for LoginError {
    fn from(e: E) -> Self {
        LoginError::App(e.into())
    }
}

/// Claims we need from the ID token / userinfo endpoint.
struct ExternalUser {
    oauth_id: String,
    email: Option<String>,
    full_name: Option<String>,
    nickname: Option<String>,
    picture_url: Option<String>,
}

async fn callback(state: &AppState, jar: &CookieJar, code: String, csrf_state: String) -> Result<Response, LoginError> {
    let token = session::token_from_cookies(jar).ok_or(LoginError::Message("login.error-state"))?;
    let mut sess = session::find(&state.db, &token).await?.ok_or(LoginError::Message("login.error-state"))?;
    let pending = sess.data.pending_login.take().ok_or(LoginError::Message("login.error-state"))?;
    session::save_data(&state.db, &sess).await?; // the pending login can only be used once
    if pending.csrf_state != csrf_state {
        return Err(LoginError::Message("login.error-state"));
    }
    let provider = state.providers.find(&pending.provider_id).ok_or(LoginError::Message("login.error"))?;
    let external = fetch_external_user(state, provider, code, &pending).await.map_err(|e| {
        tracing::warn!("Login via {} failed: {e:#}", provider.id());
        LoginError::Message("login.error")
    })?;

    match repo::find_user_by_oauth_account(&state.db, provider.kind, &provider.domain, &external.oauth_id).await? {
        Some(user) if !user.is_active => Err(LoginError::Message("login.account-disabled")),
        Some(user) => {
            tracing::info!("User {} logged in via {}", user.username, provider.id());
            Ok(start_user_session(state, jar.clone(), &token, user.id, &pending.redirect).await?)
        }
        None => {
            let email = external.email.ok_or(LoginError::Message("login.error-no-email"))?;
            let full_name = external.full_name.unwrap_or_default();
            let username = suggest_username(state, external.nickname.as_deref().unwrap_or(&full_name)).await?;
            sess.data.pending_registration = Some(PendingRegistration {
                kind: provider.kind,
                domain: provider.domain.clone(),
                oauth_id: external.oauth_id,
                email,
                full_name,
                username,
                picture_url: external.picture_url,
                redirect: pending.redirect,
            });
            session::save_data(&state.db, &sess).await?;
            Ok(Redirect::to("/login/register").into_response())
        }
    }
}

async fn fetch_external_user(
    state: &AppState,
    provider: &ProviderConfig,
    code: String,
    pending: &PendingLogin,
) -> anyhow::Result<ExternalUser> {
    let client = state.providers.client(provider).await?;
    let http = state.providers.http();
    let token_response = client
        .exchange_code(AuthorizationCode::new(code))?
        .set_pkce_verifier(PkceCodeVerifier::new(pending.pkce_verifier.clone()))
        .request_async(http)
        .await
        .map_err(|e| anyhow::anyhow!("token request failed: {e}"))?;
    let id_token = token_response.id_token().ok_or_else(|| anyhow::anyhow!("no ID token in response"))?;
    let claims = id_token.claims(&client.id_token_verifier(), &Nonce::new(pending.nonce.clone()))?;

    let mut user = ExternalUser {
        oauth_id: claims.subject().to_string(),
        email: claims.email().map(|e| e.to_string()),
        full_name: claims.name().and_then(|n| n.get(None)).map(|n| n.to_string()),
        nickname: claims
            .nickname()
            .and_then(|n| n.get(None))
            .map(|n| n.to_string())
            .or_else(|| claims.preferred_username().map(|n| n.to_string())),
        picture_url: claims.picture().and_then(|p| p.get(None)).map(|p| p.to_string()),
    };

    // The userinfo endpoint often has more details than the ID token.
    if let Ok(request) =
        client.user_info(token_response.access_token().clone(), Some(SubjectIdentifier::new(user.oauth_id.clone())))
    {
        let info: Result<CoreUserInfoClaims, _> = request.request_async(http).await;
        match info {
            Ok(info) => {
                user.email = user.email.or_else(|| info.email().map(|e| e.to_string()));
                user.full_name = user.full_name.or_else(|| {
                    info.name().and_then(|n| n.get(None)).map(|n| n.to_string()).or_else(|| {
                        let parts: Vec<String> = [
                            info.given_name().and_then(|n| n.get(None)).map(|n| n.to_string()),
                            info.middle_name().and_then(|n| n.get(None)).map(|n| n.to_string()),
                            info.family_name().and_then(|n| n.get(None)).map(|n| n.to_string()),
                        ]
                        .into_iter()
                        .flatten()
                        .collect();
                        (!parts.is_empty()).then(|| parts.join(" "))
                    })
                });
                user.nickname = user.nickname.or_else(|| {
                    info.nickname()
                        .and_then(|n| n.get(None))
                        .map(|n| n.to_string())
                        .or_else(|| info.preferred_username().map(|n| n.to_string()))
                });
                user.picture_url =
                    user.picture_url.or_else(|| info.picture().and_then(|p| p.get(None)).map(|p| p.to_string()));
            }
            Err(e) => tracing::warn!("Userinfo request to {} failed: {e}", provider.id()),
        }
    }
    Ok(user)
}

/// Replaces the anonymous session by a new session of the logged in user (prevents session fixation).
async fn start_user_session(
    state: &AppState,
    jar: CookieJar,
    anonymous_token: &str,
    user_id: i64,
    redirect: &str,
) -> AppResult<Response> {
    session::delete(&state.db, anonymous_token).await?;
    let token = session::create(&state.db, Some(user_id), &SessionData::default(), session::USER_SESSION_SECS).await?;
    let jar = jar.add(session::cookie(token, session::USER_SESSION_SECS, state.config.secure_cookies()));
    Ok((jar, Redirect::to(redirect)).into_response())
}

async fn suggest_username(state: &AppState, source: &str) -> sqlx::Result<String> {
    let Some(base) = convert_to_username(source) else { return Ok(String::new()) };
    if !repo::username_taken(&state.db, &base).await? {
        return Ok(base);
    }
    for i in 2..100 {
        let suffix = i.to_string();
        let mut candidate: String = base.chars().take(USERNAME_MAX_LEN - suffix.len()).collect();
        candidate.push_str(&suffix);
        if !repo::username_taken(&state.db, &candidate).await? {
            return Ok(candidate);
        }
    }
    Ok(base)
}

// ---------------------------------------------------------------------------------------------
// Registration of new users
// ---------------------------------------------------------------------------------------------

#[derive(Template, WebTemplate)]
#[template(path = "auth/register.html")]
struct RegisterPage {
    layout: Layout,
    registration: PendingRegistration,
    username: String,
    full_name: String,
    error: Option<String>,
}

impl RegisterPage {
    fn username_json(&self) -> String {
        serde_json::to_string(&self.username).unwrap_or_default()
    }
}

async fn pending_registration(state: &AppState, jar: &CookieJar) -> AppResult<(session::Session, PendingRegistration)> {
    let token = session::token_from_cookies(jar).ok_or(AppError::Unauthorized)?;
    let sess = session::find(&state.db, &token).await?.ok_or(AppError::Unauthorized)?;
    let registration = sess.data.pending_registration.clone().ok_or(AppError::Unauthorized)?;
    Ok((sess, registration))
}

async fn register_page(State(state): State<AppState>, layout: Layout, jar: CookieJar) -> AppResult<Response> {
    let Ok((_, registration)) = pending_registration(&state, &jar).await else {
        return Ok(Redirect::to("/login").into_response());
    };
    Ok(RegisterPage {
        layout,
        username: registration.username.clone(),
        full_name: registration.full_name.clone(),
        registration,
        error: None,
    }
    .into_response())
}

/// Checks a username; returns the i18n key of the problem, if any.
async fn username_problem(state: &AppState, username: &str) -> sqlx::Result<Option<&'static str>> {
    if !is_valid_username(username) {
        Ok(Some("login.form.username-requirements"))
    } else if repo::username_taken(&state.db, username).await? {
        Ok(Some("login.form.username-taken"))
    } else {
        Ok(None)
    }
}

fn username_message(locale: Locale, problem: Option<&str>, username: &str) -> String {
    match problem {
        Some(key) => locale.t_with(
            key,
            &[
                ("min", &USERNAME_MIN_LEN.to_string()),
                ("max", &USERNAME_MAX_LEN.to_string()),
                ("length", &username.chars().count().to_string()),
            ],
        ),
        None => locale.t("login.form.username-available"),
    }
}

#[derive(Template)]
#[template(path = "auth/_username_feedback.html")]
struct UsernameFeedback {
    ok: bool,
    message: String,
}

#[derive(Deserialize)]
struct UsernameSignals {
    #[serde(default)]
    username: String,
}

/// Live check of the username while typing (datastar).
async fn check_username(
    State(state): State<AppState>,
    locale: Locale,
    ReadSignals(signals): ReadSignals<UsernameSignals>,
) -> AppResult<Response> {
    let username = signals.username.trim();
    let problem = username_problem(&state, username).await?;
    let html = UsernameFeedback { ok: problem.is_none(), message: username_message(locale, problem, username) }
        .render()
        .map_err(|e| AppError::Other(e.into()))?;
    let events: Vec<Event> = vec![
        PatchElements::new(html).into(),
        PatchSignals::new(format!("{{\"usernameOk\": {}}}", problem.is_none())).into(),
    ];
    Ok(Sse::new(futures::stream::iter(events.into_iter().map(Ok::<_, Infallible>))).into_response())
}

#[derive(Debug, Deserialize)]
struct RegisterForm {
    username: String,
    #[serde(default)]
    full_name: String,
}

async fn register(
    State(state): State<AppState>,
    layout: Layout,
    jar: CookieJar,
    Form(form): Form<RegisterForm>,
) -> AppResult<Response> {
    let (sess, registration) = pending_registration(&state, &jar).await?;
    let username = form.username.trim().to_string();
    let full_name = form.full_name.trim().to_string();

    let mut error =
        username_problem(&state, &username).await?.map(|p| username_message(layout.locale, Some(p), &username));
    if error.is_none() && repo::email_taken(&state.db, &registration.email).await? {
        error = Some(layout.t("login.error-email-exists"));
    }
    if error.is_some() {
        return Ok(RegisterPage { layout, registration, username, full_name, error }.into_response());
    }

    let picture = match &registration.picture_url {
        Some(url) => download_profile_picture(&state.http, url).await,
        None => None,
    };
    let admin_if_first = state.config.admin_login.as_ref().is_some_and(|admin| {
        admin.kind == registration.kind
            && admin.domain == registration.domain
            && admin.email.eq_ignore_ascii_case(&registration.email)
    });
    let user_id = repo::create_user(
        &state.db,
        repo::NewUser {
            username: &username,
            full_name: &full_name,
            email: &registration.email,
            profile_picture_url: picture.as_deref(),
            kind: registration.kind,
            domain: &registration.domain,
            oauth_id: &registration.oauth_id,
            admin_if_first,
        },
    )
    .await?;
    tracing::info!("New user {username} (id {user_id}) registered via {}/{}", registration.kind, registration.domain);
    crate::email::notify_admins_about_registration(&state, username.clone());
    start_user_session(&state, jar, &sess.token, user_id, &registration.redirect).await
}

const MAX_PROFILE_PICTURE_BYTES: usize = 512 * 1024;
const PROFILE_PICTURE_TYPES: [&str; 5] = ["image/png", "image/jpeg", "image/gif", "image/webp", "image/svg+xml"];

/// Downloads the profile picture and converts it to a data URL (as stored by the TS version).
/// Failures are ignored, a profile picture is optional.
async fn download_profile_picture(http: &reqwest::Client, url: &str) -> Option<String> {
    let response = http.get(url).send().await.ok()?.error_for_status().ok()?;
    let mime = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase();
    if !PROFILE_PICTURE_TYPES.contains(&mime.as_str()) {
        return None;
    }
    let bytes = response.bytes().await.ok()?;
    (bytes.len() <= MAX_PROFILE_PICTURE_BYTES).then(|| format!("data:{mime};base64,{}", STANDARD.encode(&bytes)))
}

// ---------------------------------------------------------------------------------------------
// Logout
// ---------------------------------------------------------------------------------------------

async fn logout(State(state): State<AppState>, jar: CookieJar) -> AppResult<Response> {
    if let Some(token) = session::token_from_cookies(&jar) {
        session::delete(&state.db, &token).await?;
    }
    Ok((jar.add(session::removal_cookie()), Redirect::to("/posts")).into_response())
}

#[cfg(test)]
mod tests {
    use super::safe_redirect;

    #[test]
    fn only_local_redirects() {
        assert_eq!(safe_redirect(Some("/posts/post/3")), "/posts/post/3");
        assert_eq!(safe_redirect(Some("https://evil.example")), "/posts");
        assert_eq!(safe_redirect(Some("//evil.example")), "/posts");
        assert_eq!(safe_redirect(Some("/\\evil.example")), "/posts");
        assert_eq!(safe_redirect(Some("/login")), "/posts");
        assert_eq!(safe_redirect(None), "/posts");
    }
}
