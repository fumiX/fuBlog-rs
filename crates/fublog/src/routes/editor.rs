//! Creating, editing and deleting posts.
//!
//! The editor is a normal HTML form (`#post-form`), enhanced with datastar: the live preview, the tag
//! editor and the attachment upload send the form to the server and get re-rendered fragments back.
//! Saving works without JavaScript, too.

use askama::Template;
use askama_web::WebTemplate;
use axum::{
    Router,
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use axum_extra::extract::Form;
use datastar::prelude::*;
use serde::Deserialize;

use super::{is_datastar, navigate, render, sse};
use crate::{
    auth::RequireUser,
    error::{AppError, AppResult},
    i18n::Locale,
    layout::Layout,
    model::{LoggedInUser, Post},
    repo::{self, Attachment, PostInput},
    state::AppState,
    util::urlencode,
};

/// Maximum size of one upload request (all files together).
pub(super) const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;
const MAX_TAG_LEN: usize = 64;
const MAX_TAGS: usize = 30;
const TAG_SUGGESTIONS: i64 = 5;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/posts/post/new", get(new_post_page).post(create_post))
        .route("/posts/post/{id}/edit", get(edit_post_page).post(update_post))
        .route("/posts/post/{id}/delete", post(delete_post))
        .route("/posts/editor/preview", post(preview))
        .route("/posts/editor/tags", post(edit_tags))
        .route("/posts/editor/tag-suggestions", post(tag_suggestions))
        .route("/posts/editor/upload", post(upload).layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)))
}

/// Users who may use the editor at all (create posts, or edit posts of others).
pub(super) fn require_author(user: &LoggedInUser) -> AppResult<()> {
    if user.permissions.can_create_post || user.permissions.can_edit_post { Ok(()) } else { Err(AppError::Forbidden) }
}

pub(super) fn parse_id(id: &str) -> AppResult<i64> {
    id.parse().ok().filter(|id| *id > 0).ok_or(AppError::NotFound)
}

/// Loads a post that the user may edit.
async fn editable_post(state: &AppState, user: &LoggedInUser, id: i64) -> AppResult<Post> {
    let post = repo::get_post(&state.db, Some(user), id).await?.ok_or(AppError::NotFound)?;
    if post.summary.can_edit(Some(user)) { Ok(post) } else { Err(AppError::Forbidden) }
}

// ---------------------------------------------------------------------------------------------------------------------
// The form

/// The fields of `#post-form`. Repeated fields (`tags`, `attachment`) are collected into vectors.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PostForm {
    title: String,
    description: String,
    markdown: String,
    /// Checkbox, present (`on`) when checked
    draft: Option<String>,
    tags: Vec<String>,
    /// Tag typed into the tag input, but not added yet
    new_tag: String,
    /// `{sha256} {filename}` of every attachment
    attachment: Vec<String>,
}

impl PostForm {
    fn attachments(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for a in &self.attachment {
            if let Some((sha256, name)) = a.split_once(' ')
                && sha256.len() == 43
                && !out.iter().any(|(s, _)| s == sha256)
            {
                out.push((sha256.to_string(), name.to_string()));
            }
        }
        out
    }

    /// The tags of the form, including the one typed into the tag input.
    fn all_tags(&self) -> Vec<String> {
        normalize_tags(self.tags.iter().chain([&self.new_tag]))
    }
}

/// Trims tags, removes empty ones and duplicates (case-insensitive), limits length and count.
pub(super) fn normalize_tags<'a>(tags: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        let tag: String = tag.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_TAG_LEN).collect();
        if !tag.is_empty() && !out.iter().any(|t| t.to_lowercase() == tag.to_lowercase()) && out.len() < MAX_TAGS {
            out.push(tag);
        }
    }
    out
}

struct TagChips {
    tags: Vec<String>,
    remove_label: String,
}

impl TagChips {
    fn new(locale: Locale, tags: Vec<String>) -> Self {
        TagChips { tags, remove_label: locale.t("posts.form.tags.remove") }
    }

    fn remove_url(&self, tag: &str) -> String {
        format!("/posts/editor/tags?remove={}", urlencode(tag))
    }
}

#[derive(Template)]
#[template(path = "editor/_tag_chips.html")]
struct TagChipsFragment<'a> {
    chips: &'a TagChips,
}

/// An attachment as shown in the editor (`templates/editor/_attachment.html`).
pub(super) struct AttachmentView {
    sha256: String,
    filename: String,
    mime_type: String,
    /// The markdown inserted into the text for this file
    markdown: String,
    insert_label: String,
    remove_label: String,
}

impl AttachmentView {
    pub(super) fn new(locale: Locale, a: Attachment) -> Self {
        let is_audio = a.mime_type.starts_with("audio/");
        let alt = a.filename.replace('[', "\\[").replace(']', "\\]");
        let markdown =
            if is_audio { format!("![audio:{alt}]({})", a.sha256) } else { format!("![{alt}]({})", a.sha256) };
        let (insert, remove) = if is_audio {
            ("app.base.insert_audio", "app.base.delete_audio")
        } else {
            ("app.base.insert_image", "app.base.delete_image")
        };
        AttachmentView {
            markdown,
            insert_label: locale.t(insert),
            remove_label: locale.t(remove),
            sha256: a.sha256,
            filename: a.filename,
            mime_type: a.mime_type,
        }
    }

    fn is_audio(&self) -> bool {
        self.mime_type.starts_with("audio/")
    }

    fn short_hash(&self) -> &str {
        &self.sha256[..7]
    }

    /// JavaScript string literal of the markdown snippet
    pub(super) fn markdown_js(&self) -> String {
        serde_json::to_string(&self.markdown).unwrap_or_default()
    }

    fn sha256_js(&self) -> String {
        serde_json::to_string(&self.sha256).unwrap_or_default()
    }
}

#[derive(Template)]
#[template(path = "editor/_attachment.html")]
pub(super) struct AttachmentFragment<'a> {
    pub(super) a: &'a AttachmentView,
}

struct Preview {
    title: String,
    html: String,
}

#[derive(Template)]
#[template(path = "editor/_preview.html")]
struct PreviewFragment<'a> {
    preview: &'a Preview,
}

#[derive(Template)]
#[template(path = "editor/_errors.html")]
struct ErrorsFragment<'a> {
    errors: &'a [String],
}

#[derive(Template, WebTemplate)]
#[template(path = "editor/editor.html")]
struct EditorPage {
    layout: Layout,
    post_id: Option<i64>,
    title: String,
    description: String,
    markdown: String,
    draft: bool,
    chips: TagChips,
    attachments: Vec<AttachmentView>,
    preview: Preview,
    errors: Vec<String>,
    /// OpenAI features available
    ai_enabled: bool,
}

impl EditorPage {
    fn action(&self) -> String {
        match self.post_id {
            Some(id) => format!("/posts/post/{id}/edit"),
            None => "/posts/post/new".to_string(),
        }
    }

    fn cancel_url(&self) -> String {
        match self.post_id {
            Some(id) => format!("/posts/post/{id}"),
            None => "/posts".to_string(),
        }
    }

    /// Length of the text (for the hint how much text is missing for an AI summary)
    fn markdown_length(&self) -> usize {
        self.markdown.encode_utf16().count()
    }

    /// The hint how much text is missing for an AI summary, as JavaScript expression.
    fn ai_hint_js(&self) -> String {
        let template = self.layout.locale.t_with("ai.summary.hint", &[("count", "#")]);
        format!(
            "{}.replace('#', {} - $mdlength)",
            serde_json::to_string(&template).unwrap_or_default(),
            super::ai::MIN_SUMMARY_LENGTH
        )
    }

    fn heading(&self) -> String {
        self.layout.t(if self.post_id.is_some() { "posts.form.edit" } else { "posts.form.new" })
    }
}

async fn preview_for(state: &AppState, locale: Locale, title: &str, markdown: &str) -> Preview {
    Preview {
        title: if title.trim().is_empty() { locale.t("posts.form.preview.title") } else { title.trim().to_string() },
        html: state.markdown.render(markdown).await,
    }
}

async fn editor_page(state: &AppState, layout: Layout, post_id: Option<i64>, form: PostForm) -> AppResult<EditorPage> {
    let locale = layout.locale;
    let attachments = attachment_views(state, locale, form.attachments()).await?;
    Ok(EditorPage {
        preview: preview_for(state, locale, &form.title, &form.markdown).await,
        chips: TagChips::new(locale, form.all_tags()),
        draft: form.draft.is_some(),
        title: form.title,
        description: form.description,
        markdown: form.markdown,
        attachments,
        errors: Vec::new(),
        ai_enabled: state.ai.is_some(),
        post_id,
        layout,
    })
}

/// Attachment views for `(sha256, filename)` pairs; files that don't exist are left out.
async fn attachment_views(
    state: &AppState,
    locale: Locale,
    attachments: Vec<(String, String)>,
) -> AppResult<Vec<AttachmentView>> {
    let hashes: Vec<String> = attachments.iter().map(|(s, _)| s.clone()).collect();
    let mime_types = repo::file_mime_types(&state.db, &hashes).await?;
    Ok(attachments
        .into_iter()
        .filter_map(|(sha256, filename)| {
            let mime_type = mime_types.iter().find(|(s, _)| *s == sha256)?.1.clone();
            Some(AttachmentView::new(locale, Attachment { sha256, filename, mime_type }))
        })
        .collect())
}

async fn new_post_page(
    State(state): State<AppState>,
    layout: Layout,
    RequireUser(user): RequireUser,
) -> AppResult<EditorPage> {
    if !user.permissions.can_create_post {
        return Err(AppError::Forbidden);
    }
    editor_page(&state, layout, None, PostForm::default()).await
}

async fn edit_post_page(
    State(state): State<AppState>,
    layout: Layout,
    RequireUser(user): RequireUser,
    Path(id): Path<String>,
) -> AppResult<EditorPage> {
    let id = parse_id(&id)?;
    let post = editable_post(&state, &user, id).await?;
    let attachments = repo::post_attachments(&state.db, id).await?;
    let form = PostForm {
        title: post.summary.title,
        description: post.summary.description,
        markdown: post.markdown,
        draft: post.summary.draft.then(|| "on".into()),
        tags: post.summary.tags,
        new_tag: String::new(),
        attachment: attachments.into_iter().map(|a| format!("{} {}", a.sha256, a.filename)).collect(),
    };
    editor_page(&state, layout, Some(id), form).await
}

// ---------------------------------------------------------------------------------------------------------------------
// Saving and deleting

async fn create_post(
    State(state): State<AppState>,
    layout: Layout,
    headers: HeaderMap,
    RequireUser(user): RequireUser,
    Form(form): Form<PostForm>,
) -> AppResult<Response> {
    if !user.permissions.can_create_post {
        return Err(AppError::Forbidden);
    }
    save(&state, layout, &headers, &user, None, form).await
}

async fn update_post(
    State(state): State<AppState>,
    layout: Layout,
    headers: HeaderMap,
    RequireUser(user): RequireUser,
    Path(id): Path<String>,
    Form(form): Form<PostForm>,
) -> AppResult<Response> {
    let id = parse_id(&id)?;
    editable_post(&state, &user, id).await?;
    save(&state, layout, &headers, &user, Some(id), form).await
}

fn validate(locale: Locale, form: &PostForm) -> Vec<String> {
    let mut errors = Vec::new();
    if form.title.trim().is_empty() {
        errors.push(locale.t("posts.form.error.title"));
    }
    if form.markdown.trim().is_empty() {
        errors.push(locale.t("posts.form.error.markdown"));
    }
    errors
}

async fn save(
    state: &AppState,
    layout: Layout,
    headers: &HeaderMap,
    user: &LoggedInUser,
    id: Option<i64>,
    form: PostForm,
) -> AppResult<Response> {
    let errors = validate(layout.locale, &form);
    if !errors.is_empty() {
        if is_datastar(headers) {
            let html = render(&ErrorsFragment { errors: &errors })?;
            return Ok(sse([PatchElements::new(html).into()]));
        }
        let mut page = editor_page(state, layout, id, form).await?;
        page.errors = errors;
        return Ok(page.into_response());
    }

    // Browsers send textarea line breaks as CRLF on plain form submits; posts are stored with LF.
    let markdown = form.markdown.replace("\r\n", "\n");
    let description = form.description.trim().replace("\r\n", "\n");
    let sanitized_html = state.markdown.render(&markdown).await;
    let tags = form.all_tags();
    let attachments = form.attachments();
    let input = PostInput {
        title: form.title.trim(),
        description: &description,
        markdown: &markdown,
        sanitized_html: &sanitized_html,
        draft: form.draft.is_some(),
        tags: &tags,
        attachments: &attachments,
    };
    let id = repo::save_post(&state.db, id, user.user.id, input).await?;
    tracing::info!("{} saved post {id}", user.user.username);

    let url = format!("/posts/post/{id}");
    if is_datastar(headers) { Ok(sse([navigate(&url)])) } else { Ok(Redirect::to(&url).into_response()) }
}

async fn delete_post(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    Path(id): Path<String>,
) -> AppResult<Redirect> {
    let id = parse_id(&id)?;
    let post = repo::get_post(&state.db, Some(&user), id).await?.ok_or(AppError::NotFound)?;
    if !post.summary.can_delete(Some(&user)) {
        return Err(AppError::Forbidden);
    }
    repo::delete_post(&state.db, id).await?;
    tracing::info!("{} deleted post {id} ({})", user.user.username, post.summary.title);
    Ok(Redirect::to("/posts"))
}

// ---------------------------------------------------------------------------------------------------------------------
// Datastar endpoints of the editor

/// Live preview: re-renders `#preview`.
async fn preview(
    State(state): State<AppState>,
    locale: Locale,
    RequireUser(user): RequireUser,
    Form(form): Form<PostForm>,
) -> AppResult<Response> {
    require_author(&user)?;
    let preview = preview_for(&state, locale, &form.title, &form.markdown).await;
    Ok(sse([PatchElements::new(render(&PreviewFragment { preview: &preview })?).into()]))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TagAction {
    add: Option<String>,
    remove: Option<String>,
}

/// Adds (`?add=` or the tag input) or removes (`?remove=`) a tag, re-renders `#tag-chips`.
async fn edit_tags(
    locale: Locale,
    RequireUser(user): RequireUser,
    Query(action): Query<TagAction>,
    Form(form): Form<PostForm>,
) -> AppResult<Response> {
    require_author(&user)?;
    let mut tags = form.tags.clone();
    match (action.add, action.remove) {
        (_, Some(remove)) => tags.retain(|t| *t != remove),
        (Some(add), None) => tags.push(add),
        (None, None) => tags.push(form.new_tag.clone()),
    }
    let chips = TagChips::new(locale, normalize_tags(&tags));
    Ok(sse([
        PatchElements::new(render(&TagChipsFragment { chips: &chips })?).into(),
        PatchElements::new(r#"<div id="tag-suggestions"></div>"#).into(),
        ExecuteScript::new("document.getElementById('new-tag').value = ''").into(),
    ]))
}

#[derive(Template)]
#[template(path = "editor/_tag_suggestions.html")]
struct TagSuggestions {
    suggestions: Vec<String>,
}

impl TagSuggestions {
    fn add_url(&self, tag: &str) -> String {
        format!("/posts/editor/tags?add={}", urlencode(tag))
    }
}

/// Autocompletion for the tag input: re-renders `#tag-suggestions`.
async fn tag_suggestions(
    State(state): State<AppState>,
    RequireUser(user): RequireUser,
    Form(form): Form<PostForm>,
) -> AppResult<Response> {
    require_author(&user)?;
    let input = form.new_tag.trim();
    let suggestions = if input.is_empty() {
        Vec::new()
    } else {
        let existing: Vec<String> = form.tags.iter().map(|t| t.to_lowercase()).collect();
        repo::suggest_tags(&state.db, input, TAG_SUGGESTIONS + existing.len() as i64)
            .await?
            .into_iter()
            .filter(|t| !existing.contains(&t.to_lowercase()))
            .take(TAG_SUGGESTIONS as usize)
            .collect()
    };
    Ok(sse([PatchElements::new(render(&TagSuggestions { suggestions })?).into()]))
}

/// Determines the type of an uploaded file from its first bytes (only images and audio are accepted).
pub(super) fn detect_mime_type(data: &[u8]) -> Option<&'static str> {
    let starts = |magic: &[u8]| data.starts_with(magic);
    let riff = |kind: &[u8]| data.len() > 12 && starts(b"RIFF") && &data[8..12] == kind;
    if starts(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if starts(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some("image/png")
    } else if starts(b"GIF87a") || starts(b"GIF89a") {
        Some("image/gif")
    } else if riff(b"WEBP") {
        Some("image/webp")
    } else if starts(b"BM") && data.len() > 14 {
        Some("image/bmp")
    } else if starts(b"ID3") || starts(&[0xff, 0xfb]) || starts(&[0xff, 0xf3]) || starts(&[0xff, 0xf2]) {
        Some("audio/mpeg")
    } else if riff(b"WAVE") {
        Some("audio/wav")
    } else if starts(b"OggS") {
        Some("audio/ogg")
    } else {
        None
    }
}

/// Upload of attachments (multipart form `#upload-form`): stores the files and appends them to
/// `#attachment-list`. With `insert=1` (files dropped onto the text area) they are also inserted into the text.
async fn upload(
    State(state): State<AppState>,
    locale: Locale,
    RequireUser(user): RequireUser,
    mut multipart: Multipart,
) -> AppResult<Response> {
    require_author(&user)?;
    let mut events = Vec::new();
    let mut uploaded = Vec::new();
    let mut insert = false;
    let mut rejected = Vec::new();
    while let Some(field) = multipart.next_field().await.map_err(|e| AppError::BadRequest(e.body_text()))? {
        match field.name() {
            Some("insert") => insert = field.text().await.is_ok_and(|v| v == "1"),
            Some("files") => {
                let filename = field.file_name().unwrap_or("file").replace(['\r', '\n'], " ");
                let data = field.bytes().await.map_err(|e| AppError::BadRequest(e.body_text()))?;
                if data.is_empty() {
                    continue;
                }
                match detect_mime_type(&data) {
                    Some(mime_type) => {
                        let sha256 = repo::store_file(&state.db, &data, mime_type).await?;
                        uploaded.push(AttachmentView::new(
                            locale,
                            Attachment { sha256, filename, mime_type: mime_type.to_string() },
                        ));
                    }
                    None => rejected.push(filename),
                }
            }
            _ => {}
        }
    }

    for a in &uploaded {
        events.push(
            PatchElements::new(render(&AttachmentFragment { a })?)
                .selector("#attachment-list")
                .mode(ElementPatchMode::Append)
                .into(),
        );
        if insert {
            events.push(ExecuteScript::new(format!("fublogEditor.insert({} + '\\n')", a.markdown_js())).into());
        }
    }
    let error = if rejected.is_empty() {
        String::new()
    } else {
        locale.t_with("posts.form.error.file-type", &[("files", &rejected.join(", "))])
    };
    let error_html =
        format!(r#"<div id="upload-error" class="text-danger small">{}</div>"#, crate::util::html_escape(&error));
    events.push(PatchElements::new(error_html).into());
    events.push(ExecuteScript::new("document.getElementById('file-input').value = ''").into());
    Ok(sse(events))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_normalized() {
        let tags: Vec<String> = ["  Rust ", "rust", "", "web  dev", "Web dev"].iter().map(|s| s.to_string()).collect();
        assert_eq!(normalize_tags(&tags), vec!["Rust", "web dev"]);
    }

    #[test]
    fn mime_types_by_magic_bytes() {
        assert_eq!(detect_mime_type(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(detect_mime_type(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(detect_mime_type(b"RIFF\0\0\0\0WAVEfmt "), Some("audio/wav"));
        assert_eq!(detect_mime_type(b"<svg xmlns=..."), None);
    }

    #[test]
    fn attachments_from_form() {
        let sha = "a".repeat(43);
        let form = PostForm {
            attachment: vec![format!("{sha} my file.png"), format!("{sha} again.png"), "short x".into()],
            ..Default::default()
        };
        assert_eq!(form.attachments(), vec![(sha, "my file.png".to_string())]);
    }
}
