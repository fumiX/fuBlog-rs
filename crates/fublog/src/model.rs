//! Domain types and permissions.

use serde::{Deserialize, Serialize};
use time::PrimitiveDateTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "user_roles_enum", rename_all = "UPPERCASE")]
#[serde(rename_all = "UPPERCASE")]
pub enum UserRole {
    /// Can change roles of all users, has all permissions.
    Admin,
    /// Can create a new post and also edit their own posts.
    Writer,
    /// Can edit and delete any existing post.
    Editor,
}

impl UserRole {
    pub fn as_str(self) -> &'static str {
        match self {
            UserRole::Admin => "ADMIN",
            UserRole::Writer => "WRITER",
            UserRole::Editor => "EDITOR",
        }
    }

    pub const ALL: [UserRole; 3] = [UserRole::Admin, UserRole::Writer, UserRole::Editor];

    pub fn permissions(self) -> Permissions {
        match self {
            UserRole::Admin => Permissions {
                can_edit_user_roles: true,
                can_create_post: true,
                can_edit_post: true,
                can_delete_post: true,
            },
            UserRole::Writer => Permissions { can_create_post: true, ..Permissions::NONE },
            UserRole::Editor => Permissions { can_edit_post: true, can_delete_post: true, ..Permissions::NONE },
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Permissions {
    pub can_edit_user_roles: bool,
    pub can_create_post: bool,
    pub can_edit_post: bool,
    pub can_delete_post: bool,
}

impl Permissions {
    pub const NONE: Permissions = Permissions {
        can_edit_user_roles: false,
        can_create_post: false,
        can_edit_post: false,
        can_delete_post: false,
    };

    pub fn for_roles(roles: &[UserRole]) -> Self {
        roles.iter().fold(Self::NONE, |acc, role| {
            let p = role.permissions();
            Permissions {
                can_edit_user_roles: acc.can_edit_user_roles || p.can_edit_user_roles,
                can_create_post: acc.can_create_post || p.can_create_post,
                can_edit_post: acc.can_edit_post || p.can_edit_post,
                can_delete_post: acc.can_delete_post || p.can_delete_post,
            }
        })
    }
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub full_name: Option<String>,
    pub email: String,
    pub roles: Vec<UserRole>,
    pub profile_picture_url: Option<String>,
    pub is_active: bool,
}

/// The user of the current request (if logged in) together with their permissions.
#[derive(Clone, Debug)]
pub struct LoggedInUser {
    pub user: User,
    pub permissions: Permissions,
}

/// A post as shown in lists (without markdown/html).
#[derive(Clone, Debug)]
pub struct PostSummary {
    pub id: i64,
    pub title: String,
    pub description: String,
    pub draft: bool,
    pub created_at: PrimitiveDateTime,
    pub created_by_id: i64,
    pub created_by: Option<String>,
    pub updated_at: Option<PrimitiveDateTime>,
    pub updated_by: Option<String>,
    pub tags: Vec<String>,
}

/// A fully loaded post.
#[derive(Clone, Debug)]
pub struct Post {
    pub summary: PostSummary,
    pub markdown: String,
    pub sanitized_html: String,
}

impl PostSummary {
    fn is_own(&self, user: &LoggedInUser) -> bool {
        user.user.id == self.created_by_id
    }

    /// Editors may edit all posts, writers their own ones.
    pub fn can_edit(&self, user: Option<&LoggedInUser>) -> bool {
        user.is_some_and(|u| u.permissions.can_edit_post || (u.permissions.can_create_post && self.is_own(u)))
    }

    /// Users with the delete permission may delete all posts, writers their own ones.
    pub fn can_delete(&self, user: Option<&LoggedInUser>) -> bool {
        user.is_some_and(|u| u.permissions.can_delete_post || (u.permissions.can_create_post && self.is_own(u)))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchOperator {
    #[default]
    And,
    Or,
}

impl SearchOperator {
    pub fn tsquery_joiner(self) -> &'static str {
        match self {
            SearchOperator::And => " & ",
            SearchOperator::Or => " | ",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_are_merged() {
        let p = Permissions::for_roles(&[UserRole::Writer, UserRole::Editor]);
        assert!(p.can_create_post && p.can_edit_post && p.can_delete_post);
        assert!(!p.can_edit_user_roles);
        assert_eq!(Permissions::for_roles(&[]), Permissions::NONE);
        assert!(Permissions::for_roles(&[UserRole::Admin]).can_edit_user_roles);
    }
}
