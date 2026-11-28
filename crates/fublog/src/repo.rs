//! Database queries.

use sqlx::{AssertSqlSafe, PgPool};
use time::PrimitiveDateTime;

use crate::{
    auth::USER_COLUMNS,
    model::{LoggedInUser, Post, PostSummary, SearchOperator, User, UserRole},
    oauth::OAuthType,
};

/// Columns selected for a [`PostSummary`]; expects `post p` joined with
/// `"user" cu` (creator) and `"user" uu` (last editor).
const SUMMARY_COLUMNS: &str = r#"
    p.id, p.title, coalesce(p.description, '') AS description, p.draft,
    p.created_at, p.created_by_id, cu.full_name AS created_by,
    p.updated_at, uu.full_name AS updated_by,
    array(SELECT t.name FROM tag t JOIN post_tag pt ON pt.tag_id = t.id
          WHERE pt.post_id = p.id ORDER BY t.name) AS tags
"#;

const SUMMARY_JOINS: &str = r#"
    LEFT JOIN "user" cu ON cu.id = p.created_by_id
    LEFT JOIN "user" uu ON uu.id = p.updated_by_id
"#;

/// Drafts are only visible to editors and to their authors.
/// Binds: `$1` = may see all drafts, `$2` = id of the viewing user.
const VISIBILITY: &str = "($1 OR p.draft = FALSE OR p.created_by_id = $2)";

#[derive(sqlx::FromRow)]
struct SummaryRow {
    id: i64,
    title: String,
    description: String,
    draft: bool,
    created_at: PrimitiveDateTime,
    created_by_id: i64,
    created_by: Option<String>,
    updated_at: Option<PrimitiveDateTime>,
    updated_by: Option<String>,
    tags: Vec<String>,
}

impl From<SummaryRow> for PostSummary {
    fn from(r: SummaryRow) -> Self {
        PostSummary {
            id: r.id,
            title: r.title,
            description: r.description,
            draft: r.draft,
            created_at: r.created_at,
            created_by_id: r.created_by_id,
            created_by: r.created_by,
            updated_at: r.updated_at,
            updated_by: r.updated_by,
            tags: r.tags,
        }
    }
}

fn visibility_binds(viewer: Option<&LoggedInUser>) -> (bool, Option<i64>) {
    (viewer.is_some_and(|u| u.permissions.can_edit_post), viewer.map(|u| u.user.id))
}

/// Marks a query assembled with `format!` as safe. Only use it with the
/// constant fragments of this module; values must always be bound.
fn sql(query: String) -> AssertSqlSafe<String> {
    AssertSqlSafe(query)
}

pub struct Page<T> {
    pub items: Vec<T>,
    pub total: i64,
}

pub async fn list_posts(
    pool: &PgPool,
    viewer: Option<&LoggedInUser>,
    page: i64,
    per_page: i64,
) -> sqlx::Result<Page<PostSummary>> {
    let (see_all, user_id) = visibility_binds(viewer);
    let items: Vec<SummaryRow> = sqlx::query_as(sql(format!(
        "SELECT {SUMMARY_COLUMNS} FROM post p {SUMMARY_JOINS}
         WHERE {VISIBILITY} ORDER BY p.created_at DESC OFFSET $3 LIMIT $4"
    )))
    .bind(see_all)
    .bind(user_id)
    .bind((page - 1) * per_page)
    .bind(per_page)
    .fetch_all(pool)
    .await?;
    let total: i64 = sqlx::query_scalar(sql(format!("SELECT count(*) FROM post p WHERE {VISIBILITY}")))
        .bind(see_all)
        .bind(user_id)
        .fetch_one(pool)
        .await?;
    Ok(Page { items: items.into_iter().map(Into::into).collect(), total })
}

/// Converts user input into a `to_tsquery` expression: words are stripped of
/// tsquery operators and joined by `&` or `|`. Returns `None` if no word remains.
pub fn to_tsquery_input(search: &str, operator: SearchOperator) -> Option<String> {
    let terms: Vec<String> = search
        .split_whitespace()
        .map(|w| w.chars().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_')).collect::<String>())
        .map(|w| w.trim_matches('-').to_string())
        .filter(|w| !w.is_empty())
        .collect();
    (!terms.is_empty()).then(|| terms.join(operator.tsquery_joiner()))
}

pub async fn search_posts(
    pool: &PgPool,
    viewer: Option<&LoggedInUser>,
    tsquery: &str,
    page: i64,
    per_page: i64,
) -> sqlx::Result<Page<PostSummary>> {
    let (see_all, user_id) = visibility_binds(viewer);
    let items: Vec<SummaryRow> = sqlx::query_as(sql(format!(
        "SELECT {SUMMARY_COLUMNS} FROM post p {SUMMARY_JOINS}
         JOIN search_posts sp ON sp.post_id = p.id
         WHERE {VISIBILITY} AND sp.post_tsv @@ to_tsquery($5)
         ORDER BY ts_rank_cd(sp.post_tsv, to_tsquery($5)) DESC, p.created_at DESC
         OFFSET $3 LIMIT $4"
    )))
    .bind(see_all)
    .bind(user_id)
    .bind((page - 1) * per_page)
    .bind(per_page)
    .bind(tsquery)
    .fetch_all(pool)
    .await?;
    let total: i64 = sqlx::query_scalar(sql(format!(
        "SELECT count(*) FROM post p JOIN search_posts sp ON sp.post_id = p.id
         WHERE {VISIBILITY} AND sp.post_tsv @@ to_tsquery($3)"
    )))
    .bind(see_all)
    .bind(user_id)
    .bind(tsquery)
    .fetch_one(pool)
    .await?;
    Ok(Page { items: items.into_iter().map(Into::into).collect(), total })
}

pub async fn get_post(pool: &PgPool, viewer: Option<&LoggedInUser>, id: i64) -> sqlx::Result<Option<Post>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        #[sqlx(flatten)]
        summary: SummaryRow,
        markdown: String,
        sanitized_html: String,
    }
    let (see_all, user_id) = visibility_binds(viewer);
    let row: Option<Row> = sqlx::query_as(sql(format!(
        "SELECT {SUMMARY_COLUMNS}, coalesce(p.markdown, '') AS markdown,
                coalesce(p.sanitized_html, '') AS sanitized_html
         FROM post p {SUMMARY_JOINS} WHERE {VISIBILITY} AND p.id = $3"
    )))
    .bind(see_all)
    .bind(user_id)
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| Post { summary: r.summary.into(), markdown: r.markdown, sanitized_html: r.sanitized_html }))
}

#[derive(Debug, sqlx::FromRow)]
pub struct TagCount {
    pub name: String,
    pub count: i64,
}

/// The most used tags (for the tag/word cloud).
pub async fn top_tags(pool: &PgPool, limit: i64) -> sqlx::Result<Vec<TagCount>> {
    sqlx::query_as(
        "SELECT t.name, count(pt.tag_id) AS count FROM tag t
         LEFT JOIN post_tag pt ON pt.tag_id = t.id
         GROUP BY t.id, t.name ORDER BY count(pt.tag_id) DESC, t.name LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

#[derive(Debug, sqlx::FromRow)]
pub struct FileRow {
    pub sha256: String,
    pub mime_type: String,
}

/// Files whose SHA256 (base64url) starts with the given prefix (metadata only).
pub async fn find_files_by_prefix(pool: &PgPool, prefix: &str) -> sqlx::Result<Vec<FileRow>> {
    sqlx::query_as("SELECT sha256, mime_type FROM file WHERE sha256 LIKE $1 || '%' ORDER BY sha256 LIMIT 20")
        .bind(prefix)
        .fetch_all(pool)
        .await
}

pub async fn file_data(pool: &PgPool, sha256: &str) -> sqlx::Result<Option<(String, Vec<u8>)>> {
    sqlx::query_as("SELECT mime_type, binary_data FROM file WHERE sha256 = $1").bind(sha256).fetch_optional(pool).await
}

pub async fn find_user_by_oauth_account(
    pool: &PgPool,
    kind: OAuthType,
    domain: &str,
    oauth_id: &str,
) -> sqlx::Result<Option<User>> {
    sqlx::query_as(sql(format!(
        "SELECT {USER_COLUMNS} FROM oauth_account o JOIN \"user\" u ON u.id = o.user_id
         WHERE o.type = $1 AND o.domain = $2 AND o.oauth_id = $3"
    )))
    .bind(kind)
    .bind(domain)
    .bind(oauth_id)
    .fetch_optional(pool)
    .await
}

pub async fn username_taken(pool: &PgPool, username: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM \"user\" WHERE lower(username) = lower($1))")
        .bind(username)
        .fetch_one(pool)
        .await
}

pub async fn email_taken(pool: &PgPool, email: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM \"user\" WHERE lower(email) = lower($1))")
        .bind(email)
        .fetch_one(pool)
        .await
}

pub struct NewUser<'a> {
    pub username: &'a str,
    pub full_name: &'a str,
    pub email: &'a str,
    pub profile_picture_url: Option<&'a str>,
    pub kind: OAuthType,
    pub domain: &'a str,
    pub oauth_id: &'a str,
    /// Make the user an admin if there are no other users yet.
    pub admin_if_first: bool,
}

/// Creates a user together with its OAuth account. Returns the new user's id.
pub async fn create_user(pool: &PgPool, new: NewUser<'_>) -> sqlx::Result<i64> {
    let mut tx = pool.begin().await?;
    // Serializes registrations, so only the very first user can become admin.
    sqlx::query("LOCK TABLE \"user\" IN SHARE ROW EXCLUSIVE MODE").execute(&mut *tx).await?;
    let user_count: i64 = sqlx::query_scalar("SELECT count(*) FROM \"user\"").fetch_one(&mut *tx).await?;
    let roles: Vec<UserRole> = if new.admin_if_first && user_count == 0 { vec![UserRole::Admin] } else { vec![] };
    let user_id: i64 = sqlx::query_scalar(
        "INSERT INTO \"user\" (username, full_name, email, roles, profile_picture_url, is_active)
         VALUES ($1, $2, $3, $4, $5, TRUE) RETURNING id",
    )
    .bind(new.username)
    .bind(new.full_name)
    .bind(new.email)
    .bind(&roles)
    .bind(new.profile_picture_url)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO oauth_account (oauth_id, user_id, type, domain) VALUES ($1, $2, $3, $4)")
        .bind(new.oauth_id)
        .bind(user_id)
        .bind(new.kind)
        .bind(new.domain)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(user_id)
}

#[derive(Debug, sqlx::FromRow)]
pub struct UserWithProviders {
    #[sqlx(flatten)]
    pub user: User,
    /// `TYPE/domain` of all linked OAuth accounts
    pub providers: Vec<String>,
}

const USER_WITH_PROVIDERS: &str = "array(SELECT o.type::text || '/' || o.domain FROM oauth_account o
                                         WHERE o.user_id = u.id ORDER BY 1) AS providers";

pub async fn list_users(pool: &PgPool) -> sqlx::Result<Vec<UserWithProviders>> {
    sqlx::query_as(sql(format!("SELECT {USER_COLUMNS}, {USER_WITH_PROVIDERS} FROM \"user\" u ORDER BY u.id")))
        .fetch_all(pool)
        .await
}

pub async fn get_user(pool: &PgPool, id: i64) -> sqlx::Result<Option<UserWithProviders>> {
    sqlx::query_as(sql(format!("SELECT {USER_COLUMNS}, {USER_WITH_PROVIDERS} FROM \"user\" u WHERE u.id = $1")))
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn set_user_roles(pool: &PgPool, id: i64, roles: &[UserRole]) -> sqlx::Result<bool> {
    let result = sqlx::query("UPDATE \"user\" SET roles = $2 WHERE id = $1").bind(id).bind(roles).execute(pool).await?;
    Ok(result.rows_affected() > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tsquery_input_is_sanitized() {
        assert_eq!(to_tsquery_input("  rust  axum ", SearchOperator::And).as_deref(), Some("rust & axum"));
        assert_eq!(to_tsquery_input("rust axum", SearchOperator::Or).as_deref(), Some("rust | axum"));
        assert_eq!(to_tsquery_input("a&b !c (d):*", SearchOperator::And).as_deref(), Some("ab & c & d"));
        assert_eq!(to_tsquery_input("& | !", SearchOperator::And), None);
        assert_eq!(to_tsquery_input("Größe", SearchOperator::And).as_deref(), Some("Größe"));
    }
}
