//! JSON API for writing posts from outside the browser (command line client, scripts, AI assistants).
//!
//! Authentication: `Authorization: Bearer <token>` with a personal access token (created at
//! `/profile/tokens`), or the session cookie. All permissions are those of the token's user.
//! Errors are JSON objects `{"error": "...", "details": [...]}`.

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, FromRequest, FromRequestParts, Path, Query, State, rejection::JsonRejection},
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use time::{PrimitiveDateTime, format_description::well_known::Rfc3339};

use super::editor::{MAX_UPLOAD_BYTES, detect_mime_type, normalize_tags, parse_id};
use crate::{
    auth::CurrentUser,
    error::AppError,
    markdown::{self, DiagramError},
    model::{LoggedInUser, Permissions, Post, PostSummary},
    repo::{self, PostInput},
    state::AppState,
};

const MAX_PER_PAGE: i64 = 100;
const MAX_TITLE_LEN: usize = 300;
const MAX_FILENAME_LEN: usize = 255;
const MAX_PROMPT_LEN: usize = 4000;

pub fn router() -> Router<AppState> {
    let api = Router::new()
        .route("/me", get(me))
        .route("/posts", get(list_posts).post(create_post))
        .route("/posts/{id}", get(get_post).put(update_post))
        .route("/files", post(upload_file).layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)))
        .route("/files/{sha256}", get(file_info))
        .route("/render", post(render))
        .route("/tags", get(tags))
        .route("/images", post(generate_image))
        .fallback(|| async { ApiError::new(StatusCode::NOT_FOUND, "Not found") });
    Router::new().nest("/api/v1", api)
}

// ---------------------------------------------------------------------------------------------------------------------
// Errors and extractors

#[derive(Debug, Serialize)]
pub struct ApiError {
    #[serde(skip)]
    status: StatusCode,
    error: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    details: Vec<String>,
}

type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    fn new(status: StatusCode, error: impl Into<String>) -> Self {
        ApiError { status, error: error.into(), details: Vec::new() }
    }
}

impl From<AppError> for ApiError {
    fn from(e: AppError) -> Self {
        let response = match &e {
            AppError::NotFound | AppError::Database(sqlx::Error::RowNotFound) => (StatusCode::NOT_FOUND, "Not found"),
            AppError::BadRequest(message) => return ApiError::new(StatusCode::BAD_REQUEST, message.clone()),
            AppError::Unauthorized => (StatusCode::UNAUTHORIZED, "Missing or invalid access token"),
            AppError::Forbidden => (StatusCode::FORBIDDEN, "Forbidden"),
            AppError::Database(_) | AppError::Other(_) => {
                tracing::error!(error = ?e, "Internal server error (API)");
                (StatusCode::INTERNAL_SERVER_ERROR, "An internal error occurred")
            }
        };
        ApiError::new(response.0, response.1)
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        AppError::from(e).into()
    }
}

impl From<JsonRejection> for ApiError {
    fn from(e: JsonRejection) -> Self {
        ApiError::new(e.status(), e.body_text())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self)).into_response()
    }
}

/// JSON request body with JSON error responses.
#[derive(FromRequest)]
#[from_request(via(Json), rejection(ApiError))]
struct ApiJson<T>(T);

/// The authenticated user (401 as JSON otherwise).
struct ApiUser(LoggedInUser);

impl FromRequestParts<AppState> for ApiUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let CurrentUser(user) = CurrentUser::from_request_parts(parts, state).await.unwrap_or_default();
        user.map(ApiUser).ok_or_else(|| AppError::Unauthorized.into())
    }
}

fn require(allowed: bool) -> ApiResult<()> {
    if allowed { Ok(()) } else { Err(AppError::Forbidden.into()) }
}

fn timestamp(t: PrimitiveDateTime) -> String {
    // Timestamps are stored in UTC without time zone.
    t.assume_utc().format(&Rfc3339).unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------------------------------
// Me

#[derive(Serialize)]
struct MeJson {
    id: i64,
    username: String,
    full_name: Option<String>,
    permissions: Permissions,
}

async fn me(ApiUser(user): ApiUser) -> Json<MeJson> {
    Json(MeJson {
        id: user.user.id,
        username: user.user.username,
        full_name: user.user.full_name,
        permissions: user.permissions,
    })
}

// ---------------------------------------------------------------------------------------------------------------------
// Posts

#[derive(Serialize)]
struct PostSummaryJson {
    id: i64,
    title: String,
    description: String,
    draft: bool,
    created_at: String,
    created_by: Option<String>,
    updated_at: Option<String>,
    tags: Vec<String>,
    url: String,
    og_image_url: String,
    can_edit: bool,
}

impl PostSummaryJson {
    fn new(state: &AppState, user: &LoggedInUser, s: PostSummary) -> Self {
        let base = &state.config.base_url;
        PostSummaryJson {
            can_edit: s.can_edit(Some(user)),
            url: format!("{base}/posts/post/{}", s.id),
            og_image_url: format!("{base}/api/posts/{}/og-image", s.id),
            id: s.id,
            title: s.title,
            description: s.description,
            draft: s.draft,
            created_at: timestamp(s.created_at),
            created_by: s.created_by,
            updated_at: s.updated_at.map(timestamp),
            tags: s.tags,
        }
    }
}

#[derive(Serialize)]
struct AttachmentJson {
    sha256: String,
    filename: String,
    mime_type: String,
}

#[derive(Serialize)]
struct PostJson {
    #[serde(flatten)]
    summary: PostSummaryJson,
    markdown: String,
    attachments: Vec<AttachmentJson>,
}

async fn post_json(state: &AppState, user: &LoggedInUser, post: Post) -> ApiResult<PostJson> {
    let attachments = repo::post_attachments(&state.db, post.summary.id)
        .await?
        .into_iter()
        .map(|a| AttachmentJson { sha256: a.sha256, filename: a.filename, mime_type: a.mime_type })
        .collect();
    Ok(PostJson { summary: PostSummaryJson::new(state, user, post.summary), markdown: post.markdown, attachments })
}

#[derive(Deserialize)]
#[serde(default)]
struct ListParams {
    page: i64,
    per_page: i64,
}

impl Default for ListParams {
    fn default() -> Self {
        ListParams { page: 1, per_page: 20 }
    }
}

#[derive(Serialize)]
struct PostListJson {
    posts: Vec<PostSummaryJson>,
    page: i64,
    per_page: i64,
    total: i64,
}

/// The posts visible to the user (including their drafts), newest first.
async fn list_posts(
    State(state): State<AppState>,
    ApiUser(user): ApiUser,
    Query(params): Query<ListParams>,
) -> ApiResult<Json<PostListJson>> {
    let page = params.page.max(1);
    let per_page = params.per_page.clamp(1, MAX_PER_PAGE);
    let result = repo::list_posts(&state.db, Some(&user), page, per_page).await?;
    let posts = result.items.into_iter().map(|s| PostSummaryJson::new(&state, &user, s)).collect();
    Ok(Json(PostListJson { posts, page, per_page, total: result.total }))
}

async fn get_post(
    State(state): State<AppState>,
    ApiUser(user): ApiUser,
    Path(id): Path<String>,
) -> ApiResult<Json<PostJson>> {
    let post = repo::get_post(&state.db, Some(&user), parse_id(&id)?).await?.ok_or(AppError::NotFound)?;
    Ok(Json(post_json(&state, &user, post).await?))
}

#[derive(Debug, Deserialize)]
struct AttachmentInput {
    sha256: String,
    filename: String,
}

/// A post to create or the new content of a post (always complete, `PUT` replaces everything).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PostRequest {
    title: String,
    #[serde(default)]
    description: String,
    markdown: String,
    /// New posts are drafts unless `false` is given explicitly.
    #[serde(default = "default_draft")]
    draft: bool,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    attachments: Vec<AttachmentInput>,
}

fn default_draft() -> bool {
    true
}

/// Things that did not stop saving, but probably need a fix.
#[derive(Default, Serialize)]
struct Warnings {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    diagram_errors: Vec<DiagramError>,
    /// Hashes used in images of the text or in attachments for which no (unique) file exists
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unknown_files: Vec<String>,
}

impl Warnings {
    fn is_empty(&self) -> bool {
        self.diagram_errors.is_empty() && self.unknown_files.is_empty()
    }
}

#[derive(Serialize)]
struct SavedPostJson {
    #[serde(flatten)]
    post: PostJson,
    #[serde(skip_serializing_if = "Warnings::is_empty")]
    warnings: Warnings,
}

/// File hashes referenced in the text or as attachments that don't resolve to exactly one file.
async fn unknown_files(state: &AppState, markdown: &str, attachments: &[(String, String)]) -> ApiResult<Vec<String>> {
    let mut hashes: Vec<String> = markdown::file_references(markdown).into_iter().map(|(hash, _)| hash).collect();
    hashes.extend(attachments.iter().map(|(sha256, _)| sha256.clone()));
    let mut unknown = Vec::new();
    for hash in hashes {
        if !unknown.contains(&hash) && repo::find_files_by_prefix(&state.db, &hash).await?.len() != 1 {
            unknown.push(hash);
        }
    }
    Ok(unknown)
}

fn validate(request: &PostRequest) -> ApiResult<()> {
    let mut details = Vec::new();
    if request.title.trim().is_empty() {
        details.push("title must not be empty".to_string());
    }
    if request.title.chars().count() > MAX_TITLE_LEN {
        details.push(format!("title must not be longer than {MAX_TITLE_LEN} characters"));
    }
    if request.markdown.trim().is_empty() {
        details.push("markdown must not be empty".to_string());
    }
    for a in &request.attachments {
        if !markdown::is_file_hash(&a.sha256) || a.sha256.len() != 43 {
            details.push(format!("attachment {:?}: sha256 must be a complete file hash (43 characters)", a.filename));
        }
        if a.filename.trim().is_empty() || a.filename.chars().count() > MAX_FILENAME_LEN || a.filename.contains('\n') {
            details.push(format!("attachment {:?}: invalid filename", a.filename));
        }
    }
    if details.is_empty() {
        Ok(())
    } else {
        Err(ApiError { status: StatusCode::UNPROCESSABLE_ENTITY, error: "Invalid post".into(), details })
    }
}

async fn save(state: &AppState, user: &LoggedInUser, id: Option<i64>, request: PostRequest) -> ApiResult<Response> {
    validate(&request)?;
    let markdown = request.markdown.replace("\r\n", "\n");
    let description = request.description.trim().replace("\r\n", "\n");
    let rendered = state.markdown.render_checked(&markdown).await;
    let tags = normalize_tags(&request.tags);
    let mut attachments: Vec<(String, String)> = Vec::new();
    for a in request.attachments {
        if !attachments.iter().any(|(sha256, _)| *sha256 == a.sha256) {
            attachments.push((a.sha256, a.filename.trim().to_string()));
        }
    }
    let warnings = Warnings {
        diagram_errors: rendered.diagram_errors,
        unknown_files: unknown_files(state, &markdown, &attachments).await?,
    };

    let input = PostInput {
        title: request.title.trim(),
        description: &description,
        markdown: &markdown,
        sanitized_html: &rendered.html,
        draft: request.draft,
        tags: &tags,
        attachments: &attachments,
    };
    let saved_id = repo::save_post(&state.db, id, user.user.id, input).await?;
    tracing::info!("{} saved post {saved_id} via API", user.user.username);

    let post = repo::get_post(&state.db, Some(user), saved_id).await?.ok_or(AppError::NotFound)?;
    let status = if id.is_none() { StatusCode::CREATED } else { StatusCode::OK };
    Ok((status, Json(SavedPostJson { post: post_json(state, user, post).await?, warnings })).into_response())
}

async fn create_post(
    State(state): State<AppState>,
    ApiUser(user): ApiUser,
    ApiJson(request): ApiJson<PostRequest>,
) -> ApiResult<Response> {
    require(user.permissions.can_create_post)?;
    save(&state, &user, None, request).await
}

async fn update_post(
    State(state): State<AppState>,
    ApiUser(user): ApiUser,
    Path(id): Path<String>,
    ApiJson(request): ApiJson<PostRequest>,
) -> ApiResult<Response> {
    let id = parse_id(&id)?;
    let post = repo::get_post(&state.db, Some(&user), id).await?.ok_or(AppError::NotFound)?;
    require(post.summary.can_edit(Some(&user)))?;
    save(&state, &user, Some(id), request).await
}

// ---------------------------------------------------------------------------------------------------------------------
// Files, rendering, tags, images

fn require_author(user: &LoggedInUser) -> ApiResult<()> {
    require(user.permissions.can_create_post || user.permissions.can_edit_post)
}

#[derive(Serialize)]
struct FileJson {
    sha256: String,
    mime_type: String,
    size: i64,
}

/// Stores the request body as file (images and audio only, type detected from the content).
/// Uploading a file that already exists changes nothing and returns the same hash.
async fn upload_file(State(state): State<AppState>, ApiUser(user): ApiUser, body: Bytes) -> ApiResult<Response> {
    require_author(&user)?;
    if body.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "Empty file"));
    }
    let Some(mime_type) = detect_mime_type(&body) else {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Unsupported file type (allowed: PNG, JPEG, GIF, WebP, BMP, MP3, WAV, Ogg)",
        ));
    };
    let sha256 = repo::store_file(&state.db, &body, mime_type).await?;
    let file = FileJson { sha256, mime_type: mime_type.to_string(), size: body.len() as i64 };
    Ok((StatusCode::CREATED, Json(file)).into_response())
}

/// Whether a file exists (lets clients skip uploading files that are already there).
async fn file_info(
    State(state): State<AppState>,
    ApiUser(_): ApiUser,
    Path(sha256): Path<String>,
) -> ApiResult<Json<FileJson>> {
    let file = repo::file_info(&state.db, &sha256).await?.ok_or(AppError::NotFound)?;
    Ok(Json(FileJson { sha256: file.sha256, mime_type: file.mime_type, size: file.size.into() }))
}

#[derive(Deserialize)]
struct RenderRequest {
    markdown: String,
    /// Include the rendered HTML in the response (default: only the warnings)
    #[serde(default)]
    html: bool,
}

#[derive(Serialize)]
struct RenderJson {
    #[serde(skip_serializing_if = "Option::is_none")]
    html: Option<String>,
    #[serde(flatten)]
    warnings: Warnings,
}

/// Renders markdown without saving it: checks diagrams and file references.
async fn render(
    State(state): State<AppState>,
    ApiUser(user): ApiUser,
    ApiJson(request): ApiJson<RenderRequest>,
) -> ApiResult<Json<RenderJson>> {
    require_author(&user)?;
    let rendered = state.markdown.render_checked(&request.markdown).await;
    let warnings = Warnings {
        diagram_errors: rendered.diagram_errors,
        unknown_files: unknown_files(&state, &request.markdown, &[]).await?,
    };
    Ok(Json(RenderJson { html: request.html.then_some(rendered.html), warnings }))
}

#[derive(Deserialize)]
struct TagParams {
    q: Option<String>,
    limit: Option<i64>,
}

#[derive(Serialize)]
struct TagJson {
    name: String,
    count: i64,
}

/// Existing tags with their number of posts; `?q=` searches (prefix and similar names).
async fn tags(
    State(state): State<AppState>,
    ApiUser(_): ApiUser,
    Query(params): Query<TagParams>,
) -> ApiResult<Json<Vec<TagJson>>> {
    let q = params.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let limit = params.limit.unwrap_or(if q.is_some() { 10 } else { 100 }).clamp(1, 1000);
    let tags = repo::tags_with_counts(&state.db, q, limit).await?;
    Ok(Json(tags.into_iter().map(|t| TagJson { name: t.name, count: t.count }).collect()))
}

#[derive(Deserialize)]
struct ImageRequest {
    prompt: String,
}

/// Generates an image with the configured AI provider and stores it as file.
async fn generate_image(
    State(state): State<AppState>,
    ApiUser(user): ApiUser,
    ApiJson(request): ApiJson<ImageRequest>,
) -> ApiResult<Response> {
    require_author(&user)?;
    let Some(ai) = state.ai.as_deref() else {
        return Err(ApiError::new(StatusCode::NOT_IMPLEMENTED, "No AI provider is configured on the server"));
    };
    let prompt = request.prompt.trim();
    if prompt.is_empty() || prompt.chars().count() > MAX_PROMPT_LEN {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("prompt must have 1 to {MAX_PROMPT_LEN} characters"),
        ));
    }
    let data = ai.generate_image(prompt).await.map_err(|e| {
        tracing::warn!("Image generation failed: {e:#}");
        ApiError::new(StatusCode::BAD_GATEWAY, format!("Image generation failed: {e}"))
    })?;
    let mime_type = detect_mime_type(&data)
        .filter(|m| m.starts_with("image/"))
        .ok_or_else(|| ApiError::new(StatusCode::BAD_GATEWAY, "The AI provider returned no image"))?;
    let sha256 = repo::store_file(&state.db, &data, mime_type).await?;
    tracing::info!("{} generated image {sha256} via API", user.user.username);
    let file = FileJson { sha256, mime_type: mime_type.to_string(), size: data.len() as i64 };
    Ok((StatusCode::CREATED, Json(file)).into_response())
}
