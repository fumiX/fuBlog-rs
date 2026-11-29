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

/// Email addresses of all active admins.
pub async fn admin_emails(pool: &PgPool) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT email FROM \"user\" WHERE roles @> '{ADMIN}' AND is_active ORDER BY id")
        .fetch_all(pool)
        .await
}

/// Activates or deactivates a user; deactivating also ends all sessions of the user.
pub async fn set_user_active(pool: &PgPool, id: i64, active: bool) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    let result =
        sqlx::query("UPDATE \"user\" SET is_active = $2 WHERE id = $1").bind(id).bind(active).execute(&mut *tx).await?;
    if !active {
        sqlx::query("DELETE FROM session WHERE user_id = $1").bind(id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(result.rows_affected() > 0)
}

pub async fn set_user_roles(pool: &PgPool, id: i64, roles: &[UserRole]) -> sqlx::Result<bool> {
    let result = sqlx::query("UPDATE \"user\" SET roles = $2 WHERE id = $1").bind(id).bind(roles).execute(pool).await?;
    Ok(result.rows_affected() > 0)
}

// ---------------------------------------------------------------------------------------------------------------------
// Editing posts

/// A file attached to a post (shown in the editor).
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Attachment {
    pub sha256: String,
    pub filename: String,
    pub mime_type: String,
}

pub async fn post_attachments(pool: &PgPool, post_id: i64) -> sqlx::Result<Vec<Attachment>> {
    sqlx::query_as(
        "SELECT a.file_sha256 AS sha256, a.filename, f.mime_type FROM attachment a
         JOIN file f ON f.sha256 = a.file_sha256 WHERE a.post_id = $1 ORDER BY a.id",
    )
    .bind(post_id)
    .fetch_all(pool)
    .await
}

/// Mime types of the given files (unknown hashes are left out).
pub async fn file_mime_types(pool: &PgPool, sha256: &[String]) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as("SELECT sha256, mime_type FROM file WHERE sha256 = ANY($1)").bind(sha256).fetch_all(pool).await
}

/// Stores a file (if not already present) and returns its SHA256 hash (base64url, 43 characters).
pub async fn store_file(pool: &PgPool, data: &[u8], mime_type: &str) -> sqlx::Result<String> {
    use base64::Engine as _;
    use sha2::Digest as _;
    let sha256 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(data));
    sqlx::query(
        "INSERT INTO file (sha256, binary_data, mime_type) VALUES ($1, $2, $3) ON CONFLICT (sha256) DO NOTHING",
    )
    .bind(&sha256)
    .bind(data)
    .bind(mime_type)
    .execute(pool)
    .await?;
    Ok(sha256)
}

/// Autocompletion for tags: names starting with the input first, then similar names (`pg_trgm`).
pub async fn suggest_tags(pool: &PgPool, input: &str, limit: i64) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT name FROM tag
         WHERE starts_with(lower(name), lower($1)) OR similarity(name, $1) > 0.3
         ORDER BY starts_with(lower(name), lower($1)) DESC, similarity(name, $1) DESC, name
         LIMIT $2",
    )
    .bind(input)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Tags with their number of posts, most used first; with a search term only matching tags
/// (prefix match, or similar names via `pg_trgm`), best matches first.
pub async fn tags_with_counts(pool: &PgPool, search: Option<&str>, limit: i64) -> sqlx::Result<Vec<TagCount>> {
    sqlx::query_as(
        "SELECT t.name, count(pt.tag_id) AS count FROM tag t
         LEFT JOIN post_tag pt ON pt.tag_id = t.id
         WHERE $1::text IS NULL OR starts_with(lower(t.name), lower($1)) OR similarity(t.name, $1) > 0.3
         GROUP BY t.id, t.name
         ORDER BY coalesce(starts_with(lower(t.name), lower($1)), FALSE) DESC,
                  coalesce(similarity(t.name, $1), 0) DESC, count(pt.tag_id) DESC, t.name
         LIMIT $2",
    )
    .bind(search)
    .bind(limit)
    .fetch_all(pool)
    .await
}

#[derive(Debug, sqlx::FromRow)]
pub struct FileInfo {
    pub sha256: String,
    pub mime_type: String,
    pub size: i32,
}

pub async fn file_info(pool: &PgPool, sha256: &str) -> sqlx::Result<Option<FileInfo>> {
    sqlx::query_as("SELECT sha256, mime_type, octet_length(binary_data) AS size FROM file WHERE sha256 = $1")
        .bind(sha256)
        .fetch_optional(pool)
        .await
}

/// The content of a post as entered in the editor.
pub struct PostInput<'a> {
    pub title: &'a str,
    pub description: &'a str,
    pub markdown: &'a str,
    pub sanitized_html: &'a str,
    pub draft: bool,
    pub tags: &'a [String],
    /// `(sha256, filename)`
    pub attachments: &'a [(String, String)],
}

/// Creates (`id` = `None`) or updates a post including its tags and attachments. Returns the id.
pub async fn save_post(pool: &PgPool, id: Option<i64>, user_id: i64, input: PostInput<'_>) -> sqlx::Result<i64> {
    let mut tx = pool.begin().await?;
    let id: i64 = match id {
        None => {
            sqlx::query_scalar(
                "INSERT INTO post (title, description, markdown, sanitized_html, draft, created_at, created_by_id)
                 VALUES ($1, $2, $3, $4, $5, now() AT TIME ZONE 'UTC', $6) RETURNING id",
            )
            .bind(input.title)
            .bind(input.description)
            .bind(input.markdown)
            .bind(input.sanitized_html)
            .bind(input.draft)
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await?
        }
        Some(id) => sqlx::query_scalar(
            // Publishing a draft makes the publication date the post's date (on the right
            // side of `SET`, `draft` is still the old value).
            "UPDATE post SET title = $2, description = $3, markdown = $4, sanitized_html = $5, draft = $6,
                        created_at = CASE WHEN draft AND NOT $6 THEN now() AT TIME ZONE 'UTC' ELSE created_at END,
                        updated_at = now() AT TIME ZONE 'UTC', updated_by_id = $7
                 WHERE id = $1 RETURNING id",
        )
        .bind(id)
        .bind(input.title)
        .bind(input.description)
        .bind(input.markdown)
        .bind(input.sanitized_html)
        .bind(input.draft)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?,
    };

    sqlx::query("DELETE FROM post_tag WHERE post_id = $1").bind(id).execute(&mut *tx).await?;
    if !input.tags.is_empty() {
        // `DO UPDATE` (instead of `DO NOTHING`) so that existing tags are returned, too
        let tag_ids: Vec<i64> = sqlx::query_scalar(
            "INSERT INTO tag (name) SELECT DISTINCT unnest($1::varchar[])
             ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name RETURNING id",
        )
        .bind(input.tags)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO post_tag (post_id, tag_id) SELECT $1, unnest($2::bigint[])")
            .bind(id)
            .bind(&tag_ids)
            .execute(&mut *tx)
            .await?;
    }

    sqlx::query("DELETE FROM attachment WHERE post_id = $1").bind(id).execute(&mut *tx).await?;
    if !input.attachments.is_empty() {
        let (hashes, names): (Vec<String>, Vec<String>) = input.attachments.iter().cloned().unzip();
        sqlx::query(
            "INSERT INTO attachment (post_id, file_sha256, filename)
             SELECT $1, a.sha256, a.filename FROM unnest($2::varchar[], $3::varchar[]) AS a(sha256, filename)
             WHERE EXISTS (SELECT 1 FROM file f WHERE f.sha256 = a.sha256)",
        )
        .bind(id)
        .bind(&hashes)
        .bind(&names)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(id)
}

/// Deletes a post (tags and attachments are deleted by `ON DELETE CASCADE`). Returns false if there was none.
pub async fn delete_post(pool: &PgPool, id: i64) -> sqlx::Result<bool> {
    let result = sqlx::query("DELETE FROM post WHERE id = $1").bind(id).execute(pool).await?;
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
