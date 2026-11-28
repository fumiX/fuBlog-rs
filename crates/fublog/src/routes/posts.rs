//! Post list, search and single post view.

use askama::Template;
use askama_web::WebTemplate;
use axum::{
    Router,
    extract::{Path, Query, State},
    http::header,
    response::{IntoResponse, Response},
    routing::get,
};
use datastar::{axum::ReadSignals, prelude::*};
use serde::Deserialize;

use super::{render, sse};
use crate::{
    auth::CurrentUser,
    error::{AppError, AppResult},
    i18n::Locale,
    layout::Layout,
    model::{LoggedInUser, PostSummary, SearchOperator},
    repo,
    state::AppState,
    util::urlencode,
};

const POSTS_PER_PAGE: i64 = 10;
const TAG_CLOUD_SIZE: i64 = 15;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/posts", get(posts_page))
        .route("/posts/list", get(posts_list_fragment))
        .route("/posts/post/{id}", get(post_page))
        .route("/api/posts/{id}/og-image", get(og_image))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ListParams {
    page: Option<i64>,
    search: String,
    operator: SearchOperator,
}

/// Everything needed to render the list of posts (`templates/posts/_list.html`).
struct PostList {
    locale: Locale,
    cards: Vec<PostCard>,
    search: String,
    operator: SearchOperator,
    page: i64,
    total_pages: i64,
}

struct PostCard {
    id: i64,
    title: String,
    description: String,
    draft: bool,
    created: String,
    created_by: Option<String>,
    updated: Option<String>,
    updated_by: Option<String>,
    tags: Vec<String>,
    can_edit: bool,
    can_delete: bool,
    /// Question asked before deleting the post
    delete_confirm: String,
}

impl PostCard {
    fn new(post: PostSummary, viewer: Option<&LoggedInUser>, locale: Locale) -> Self {
        PostCard {
            id: post.id,
            can_edit: post.can_edit(viewer),
            can_delete: post.can_delete(viewer),
            delete_confirm: locale.t_with("posts.confirm.message", &[("post", &post.title)]),
            created: locale.format_date(&post.created_at),
            updated: post.updated_at.as_ref().map(|d| locale.format_date(d)),
            title: post.title,
            description: post.description,
            draft: post.draft,
            created_by: post.created_by,
            updated_by: post.updated_by,
            tags: post.tags,
        }
    }
}

impl PostCard {
    /// JavaScript expression for the submit handler of the delete form.
    fn delete_confirm_js(&self) -> String {
        format!("confirm({}) || evt.preventDefault()", serde_json::to_string(&self.delete_confirm).unwrap_or_default())
    }
}

impl PostList {
    fn t(&self, key: &str) -> String {
        self.locale.t(key)
    }

    fn no_results_text(&self) -> String {
        self.locale.t_with("search.noResults", &[("query", &self.search)])
    }

    /// Link to another page of the current listing.
    fn page_url(&self, page: &i64) -> String {
        let mut url = format!("/posts?page={page}");
        if !self.search.trim().is_empty() {
            url.push_str("&search=");
            url.push_str(&urlencode(&self.search));
            if self.operator == SearchOperator::Or {
                url.push_str("&operator=or");
            }
        }
        url
    }

    /// Page numbers to show in the pagination; `None` stands for a gap ("…").
    fn pages(&self) -> Vec<Option<i64>> {
        pagination(self.page, self.total_pages)
    }
}

fn pagination(current: i64, total: i64) -> Vec<Option<i64>> {
    const MARGIN: i64 = 2;
    const RANGE: i64 = 2;
    let mut out: Vec<Option<i64>> = Vec::new();
    for p in 1..=total {
        let near_edge = p <= MARGIN || p > total - MARGIN;
        let near_current = (p - current).abs() <= RANGE;
        if near_edge || near_current {
            out.push(Some(p));
        } else if out.last().is_some_and(|l| l.is_some()) {
            out.push(None);
        }
    }
    out
}

async fn load_post_list(
    state: &AppState,
    viewer: Option<&LoggedInUser>,
    locale: Locale,
    params: ListParams,
) -> AppResult<PostList> {
    let page = params.page.unwrap_or(1).max(1);
    let result = match repo::to_tsquery_input(&params.search, params.operator) {
        Some(tsquery) => repo::search_posts(&state.db, viewer, &tsquery, page, POSTS_PER_PAGE).await?,
        None => repo::list_posts(&state.db, viewer, page, POSTS_PER_PAGE).await?,
    };
    Ok(PostList {
        locale,
        cards: result.items.into_iter().map(|p| PostCard::new(p, viewer, locale)).collect(),
        search: params.search.trim().to_string(),
        operator: params.operator,
        page,
        total_pages: (result.total + POSTS_PER_PAGE - 1) / POSTS_PER_PAGE,
    })
}

#[derive(Template, WebTemplate)]
#[template(path = "posts/list.html")]
struct PostsPage {
    layout: Layout,
    list: PostList,
    tags: Vec<TagCloudEntry>,
}

struct TagCloudEntry {
    name: String,
    count: i64,
    /// 0 – 100, relative to the most used tag
    weight: i64,
}

impl TagCloudEntry {
    /// Between 1rem (least used) and 3.5rem (most used tag).
    fn font_size(&self) -> String {
        format!("{:.2}", 1.0 + self.weight as f32 * 0.025)
    }
}

fn tag_cloud(tags: Vec<repo::TagCount>) -> Vec<TagCloudEntry> {
    let max = tags.iter().map(|t| t.count).max().unwrap_or(1).max(1);
    tags.into_iter().map(|t| TagCloudEntry { weight: t.count * 100 / max, name: t.name, count: t.count }).collect()
}

async fn posts_page(
    State(state): State<AppState>,
    layout: Layout,
    Query(params): Query<ListParams>,
) -> AppResult<PostsPage> {
    let list = load_post_list(&state, layout.user.as_ref(), layout.locale, params).await?;
    let tags = tag_cloud(repo::top_tags(&state.db, TAG_CLOUD_SIZE).await?);
    Ok(PostsPage { layout, list, tags })
}

#[derive(Template)]
#[template(path = "posts/_list.html")]
struct PostListFragment<'a> {
    list: &'a PostList,
}

/// Signals sent by the live search in the navbar.
#[derive(Debug, Deserialize)]
struct SearchSignals {
    #[serde(default)]
    search: String,
    #[serde(default)]
    operator: SearchOperator,
}

/// Live search: re-renders `#post-list` and updates the browser URL.
async fn posts_list_fragment(
    State(state): State<AppState>,
    locale: Locale,
    user: CurrentUser,
    ReadSignals(signals): ReadSignals<SearchSignals>,
) -> AppResult<Response> {
    let params = ListParams { page: Some(1), search: signals.search, operator: signals.operator };
    let list = load_post_list(&state, user.get(), locale, params).await?;
    let html = render(&PostListFragment { list: &list })?;
    let url = if list.search.is_empty() { "/posts".to_string() } else { list.page_url(&1) };

    Ok(sse([
        PatchElements::new(html).into(),
        ExecuteScript::new(format!(
            "window.history.replaceState(null, '', {})",
            serde_json::to_string(&url).unwrap_or_default()
        ))
        .into(),
    ]))
}

#[derive(Template, WebTemplate)]
#[template(path = "posts/view.html")]
struct PostPage {
    layout: Layout,
    post: PostCard,
    html: String,
}

async fn post_page(State(state): State<AppState>, layout: Layout, Path(id): Path<String>) -> AppResult<PostPage> {
    let id: i64 = id.parse().ok().filter(|id| *id > 0).ok_or(AppError::NotFound)?;
    let post = repo::get_post(&state.db, layout.user.as_ref(), id).await?.ok_or(AppError::NotFound)?;
    Ok(PostPage {
        html: post.sanitized_html,
        post: PostCard::new(post.summary, layout.user.as_ref(), layout.locale),
        layout,
    })
}

/// Share image of a post (`og:image`), same URL as in the TypeScript version.
async fn og_image(State(state): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> AppResult<Response> {
    let id: i64 = id.parse().ok().filter(|id| *id > 0).ok_or(AppError::NotFound)?;
    let post = repo::get_post(&state.db, user.get(), id).await?.ok_or(AppError::NotFound)?;
    let keyvisual = match crate::markdown::first_image_hash(&post.markdown) {
        Some(hash) => match repo::find_files_by_prefix(&state.db, &hash).await?.as_slice() {
            [file] if file.mime_type.starts_with("image/") => {
                repo::file_data(&state.db, &file.sha256).await?.map(|f| f.1)
            }
            _ => None,
        },
        None => None,
    };
    let title = post.summary.title;
    let date = Locale::De.format_date(&post.summary.created_at);
    let png = tokio::task::spawn_blocking(move || crate::og_image::render(&title, &date, keyvisual.as_deref()))
        .await
        .map_err(|e| AppError::Other(e.into()))??;
    // drafts are only visible to some users, so they must not end up in shared caches
    let cache = if post.summary.draft { "private, max-age=600" } else { "public, max-age=3600" };
    Ok(([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, cache)], png).into_response())
}

#[cfg(test)]
mod tests {
    use super::pagination;

    #[test]
    fn pagination_with_gaps() {
        assert_eq!(pagination(1, 3), vec![Some(1), Some(2), Some(3)]);
        assert_eq!(
            pagination(10, 20),
            vec![Some(1), Some(2), None, Some(8), Some(9), Some(10), Some(11), Some(12), None, Some(19), Some(20)]
        );
        assert!(pagination(1, 0).is_empty());
    }
}
