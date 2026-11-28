//! OpenAI features of the post editor: summary with keywords and image prompts, generated key visuals.

use askama::Template;
use axum::{
    Router,
    extract::{Query, State},
    response::Response,
    routing::post,
};
use axum_extra::extract::Form;
use datastar::prelude::*;
use serde::Deserialize;

use super::{
    editor::{AttachmentFragment, AttachmentView, detect_mime_type, require_author},
    render, sse,
};
use crate::{
    auth::RequireUser,
    error::{AppError, AppResult},
    i18n::Locale,
    openai::AiSummary,
    repo::{self, Attachment},
    state::AppState,
    util::urlencode,
};

/// Texts shorter than this are not summarized (as in the TS version).
pub const MIN_SUMMARY_LENGTH: usize = 500;
const KEYVISUAL_FILENAME: &str = "keyvisual.png";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/posts/editor/ai-summary", post(summarize))
        .route("/posts/editor/ai-image", post(generate_image))
        .route("/posts/editor/keyvisual", post(use_keyvisual))
}

fn openai(state: &AppState) -> AppResult<&crate::openai::OpenAi> {
    state.openai.as_deref().ok_or(AppError::NotFound)
}

/// Random id for the elements (and datastar signals) of one summary card.
fn card_id() -> String {
    format!("{:08x}", rand::random::<u32>())
}

#[derive(Template)]
#[template(path = "editor/_ai_summary.html")]
struct SummaryCard {
    locale: Locale,
    id: String,
    result: Result<AiSummary, String>,
}

impl SummaryCard {
    fn t(&self, key: &str) -> String {
        self.locale.t(key)
    }

    fn js(&self, s: &str) -> String {
        serde_json::to_string(s).unwrap_or_default()
    }

    fn add_tag_url(&self, tag: &str) -> String {
        format!("/posts/editor/tags?add={}", urlencode(tag))
    }

    fn image_url(&self, index: &usize, prompt: &str) -> String {
        format!("/posts/editor/ai-image?card={}&index={index}&prompt={}", self.id, urlencode(prompt))
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SummaryForm {
    markdown: String,
}

/// Summarizes the text of the editor and prepends a card with the result to `#ai-summaries`.
async fn summarize(
    State(state): State<AppState>,
    locale: Locale,
    RequireUser(user): RequireUser,
    Form(form): Form<SummaryForm>,
) -> AppResult<Response> {
    require_author(&user)?;
    let openai = openai(&state)?;
    let result = if form.markdown.encode_utf16().count() < MIN_SUMMARY_LENGTH {
        Err(locale.t_with("ai.summary.hint", &[("count", &MIN_SUMMARY_LENGTH.to_string())]))
    } else {
        openai.summarize(&form.markdown).await
    };
    let card = SummaryCard { locale, id: card_id(), result };
    Ok(sse([PatchElements::new(render(&card)?).selector("#ai-summaries").mode(ElementPatchMode::Prepend).into()]))
}

#[derive(Template)]
#[template(path = "editor/_ai_image.html")]
struct ImageSlot {
    locale: Locale,
    slot_id: String,
    prompt: String,
    result: Result<String, String>,
}

impl ImageSlot {
    fn t(&self, key: &str) -> String {
        self.locale.t(key)
    }

    fn keyvisual_url(&self, sha256: &str) -> String {
        format!("/posts/editor/keyvisual?sha256={sha256}")
    }
}

#[derive(Debug, Deserialize)]
struct ImageQuery {
    card: String,
    index: usize,
    prompt: String,
}

/// Generates an image for one of the prompts of a summary card and shows it in the card.
/// The image is stored as file right away, so it can be used like an uploaded attachment.
async fn generate_image(
    State(state): State<AppState>,
    locale: Locale,
    RequireUser(user): RequireUser,
    Query(query): Query<ImageQuery>,
) -> AppResult<Response> {
    require_author(&user)?;
    let openai = openai(&state)?;
    if !query.card.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(AppError::BadRequest("invalid card".into()));
    }
    let result = match openai.generate_image(&query.prompt).await {
        Ok(bytes) => match detect_mime_type(&bytes) {
            Some(mime) if mime.starts_with("image/") => Ok(repo::store_file(&state.db, &bytes, mime).await?),
            _ => Err("The AI did not return a supported image".to_string()),
        },
        Err(e) => {
            tracing::error!("Image generation failed: {e}");
            Err(e.to_string())
        }
    };
    let slot =
        ImageSlot { locale, slot_id: format!("ai-{}-img-{}", query.card, query.index), prompt: query.prompt, result };
    Ok(sse([PatchElements::new(render(&slot)?).into()]))
}

#[derive(Debug, Deserialize)]
struct KeyvisualQuery {
    sha256: String,
}

/// Uses a generated image as key visual: adds it to the attachments and inserts it at the top of the text.
async fn use_keyvisual(
    State(state): State<AppState>,
    locale: Locale,
    RequireUser(user): RequireUser,
    Query(query): Query<KeyvisualQuery>,
) -> AppResult<Response> {
    require_author(&user)?;
    let mime_type = repo::file_mime_types(&state.db, std::slice::from_ref(&query.sha256))
        .await?
        .into_iter()
        .next()
        .map(|(_, mime)| mime)
        .ok_or(AppError::NotFound)?;
    let a = AttachmentView::new(
        locale,
        Attachment { sha256: query.sha256, filename: KEYVISUAL_FILENAME.into(), mime_type },
    );
    Ok(sse([
        PatchElements::new(render(&AttachmentFragment { a: &a })?)
            .selector("#attachment-list")
            .mode(ElementPatchMode::Append)
            .into(),
        ExecuteScript::new(format!("fublogEditor.insertTop({} + '\\n\\n')", a.markdown_js())).into(),
    ]))
}
