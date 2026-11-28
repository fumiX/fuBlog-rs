//! User administration: list of users and editing of their roles.

use askama::Template;
use askama_web::WebTemplate;
use axum::{
    Router,
    extract::{Path, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use axum_extra::extract::Form;
use datastar::prelude::*;
use serde::Deserialize;

use super::{is_datastar, render, sse};
use crate::{
    auth::RequireUser,
    error::{AppError, AppResult},
    i18n::Locale,
    layout::Layout,
    model::{LoggedInUser, Permissions, UserRole},
    repo::{self, UserWithProviders},
    state::AppState,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/administration", get(users_page))
        .route("/administration/users/{id}/roles", post(update_roles))
        .route("/administration/users/{id}/active", post(update_active))
}

fn require_admin(user: &LoggedInUser) -> AppResult<()> {
    if user.permissions.can_edit_user_roles { Ok(()) } else { Err(AppError::Forbidden) }
}

/// One row of the users table (`templates/admin/_user_row.html`).
struct UserRow {
    locale: Locale,
    user: UserWithProviders,
    permissions: Permissions,
    error: Option<String>,
}

impl UserRow {
    fn new(locale: Locale, user: UserWithProviders) -> Self {
        UserRow { locale, permissions: Permissions::for_roles(&user.user.roles), user, error: None }
    }

    fn has_role(&self, role: &UserRole) -> bool {
        self.user.user.roles.contains(role)
    }

    fn all_roles(&self) -> [UserRole; 3] {
        UserRole::ALL
    }

    fn role_description(&self, role: &UserRole) -> String {
        self.locale.t(&format!("admin.roles.{}", role.as_str()))
    }

    /// The permission columns: edit roles, create, edit and delete posts.
    fn permission_flags(&self) -> [bool; 4] {
        let p = self.permissions;
        [p.can_edit_user_roles, p.can_create_post, p.can_edit_post, p.can_delete_post]
    }
}

#[derive(Template, WebTemplate)]
#[template(path = "admin/users.html")]
struct UsersPage {
    layout: Layout,
    rows: Vec<UserRow>,
}

async fn users_page(
    State(state): State<AppState>,
    layout: Layout,
    RequireUser(user): RequireUser,
) -> AppResult<UsersPage> {
    require_admin(&user)?;
    let rows = repo::list_users(&state.db).await?.into_iter().map(|u| UserRow::new(layout.locale, u)).collect();
    Ok(UsersPage { layout, rows })
}

#[derive(Template)]
#[template(path = "admin/_user_row.html")]
struct UserRowFragment<'a> {
    row: &'a UserRow,
}

#[derive(Debug, Deserialize)]
struct RolesForm {
    #[serde(default)]
    roles: Vec<UserRole>,
}

/// Saves the roles of a user. Called by datastar when a checkbox changes (responds with the
/// re-rendered table row), or as plain form submit without JavaScript (redirects back).
async fn update_roles(
    State(state): State<AppState>,
    locale: Locale,
    headers: HeaderMap,
    RequireUser(admin): RequireUser,
    Path(id): Path<i64>,
    Form(form): Form<RolesForm>,
) -> AppResult<Response> {
    require_admin(&admin)?;
    let mut roles = form.roles;
    roles.sort_by_key(|r| r.as_str());
    roles.dedup();

    let error = if id == admin.user.id && !roles.contains(&UserRole::Admin) {
        Some(locale.t("admin.error-own-admin-role"))
    } else {
        if !repo::set_user_roles(&state.db, id, &roles).await? {
            return Err(AppError::NotFound);
        }
        tracing::info!("{} set roles of user {id} to {roles:?}", admin.user.username);
        None
    };

    row_response(&state, locale, &headers, id, error).await
}

/// Response after a change of a user: the re-rendered table row for datastar, otherwise back to the list.
async fn row_response(
    state: &AppState,
    locale: Locale,
    headers: &HeaderMap,
    id: i64,
    error: Option<String>,
) -> AppResult<Response> {
    if !is_datastar(headers) {
        return Ok(Redirect::to("/administration").into_response());
    }
    let user = repo::get_user(&state.db, id).await?.ok_or(AppError::NotFound)?;
    let row = UserRow { error, ..UserRow::new(locale, user) };
    Ok(sse([PatchElements::new(render(&UserRowFragment { row: &row })?).into()]))
}

#[derive(Debug, Default, Deserialize)]
struct ActiveForm {
    /// Checkbox, present (`on`) when checked
    active: Option<String>,
}

/// Activates or deactivates a user. Deactivated users are logged out immediately and cannot log in.
async fn update_active(
    State(state): State<AppState>,
    locale: Locale,
    headers: HeaderMap,
    RequireUser(admin): RequireUser,
    Path(id): Path<i64>,
    Form(form): Form<ActiveForm>,
) -> AppResult<Response> {
    require_admin(&admin)?;
    let active = form.active.is_some();
    let error = if id == admin.user.id && !active {
        Some(locale.t("admin.error-own-deactivation"))
    } else {
        if !repo::set_user_active(&state.db, id, active).await? {
            return Err(AppError::NotFound);
        }
        tracing::info!("{} {} user {id}", admin.user.username, if active { "activated" } else { "deactivated" });
        None
    };
    row_response(&state, locale, &headers, id, error).await
}
