//! Client of the blog's JSON API (`/api/v1`).

use std::time::Duration;

use anyhow::{Context, bail};
use reqwest::{
    Method, StatusCode,
    blocking::{Client as Http, RequestBuilder, Response},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::config::Config;

pub struct Client {
    http: Http,
    base: String,
    token: String,
}

#[derive(Debug, Deserialize)]
pub struct Me {
    pub username: String,
    pub full_name: Option<String>,
    pub permissions: Value,
}

#[derive(Debug, Deserialize)]
pub struct PostSummary {
    pub id: i64,
    pub title: String,
    pub draft: bool,
    pub created_at: String,
    pub updated_at: Option<String>,
    pub tags: Vec<String>,
    pub url: String,
    pub og_image_url: String,
}

impl PostSummary {
    /// When the post was last changed (to detect changes made in the web editor).
    pub fn version(&self) -> &str {
        self.updated_at.as_deref().unwrap_or(&self.created_at)
    }
}

#[derive(Debug, Deserialize)]
pub struct PostList {
    pub posts: Vec<PostSummary>,
    pub total: i64,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Attachment {
    pub sha256: String,
    pub filename: String,
}

#[derive(Debug, Deserialize)]
pub struct Post {
    #[serde(flatten)]
    pub summary: PostSummary,
    pub description: String,
    pub markdown: String,
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub warnings: Warnings,
}

#[derive(Debug, Default, Deserialize)]
pub struct Warnings {
    #[serde(default)]
    pub diagram_errors: Vec<DiagramError>,
    #[serde(default)]
    pub unknown_files: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct DiagramError {
    pub index: usize,
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct PostRequest<'a> {
    pub title: &'a str,
    pub description: &'a str,
    pub markdown: &'a str,
    pub draft: bool,
    pub tags: &'a [String],
    pub attachments: &'a [Attachment],
}

#[derive(Debug, Deserialize)]
pub struct FileInfo {
    pub sha256: String,
    pub mime_type: String,
    pub size: i64,
}

#[derive(Debug, Deserialize)]
pub struct Tag {
    pub name: String,
    pub count: i64,
}

impl Client {
    pub fn new(config: Config) -> anyhow::Result<Client> {
        let http = Http::builder()
            .user_agent(concat!("fublog-cli/", env!("CARGO_PKG_VERSION")))
            // image generation can take a while
            .timeout(Duration::from_secs(180))
            .build()?;
        Ok(Client { http, base: config.url, token: config.token })
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http.request(method, format!("{}{path}", self.base)).bearer_auth(&self.token)
    }

    /// Sends the request; turns error responses into errors with the server's message.
    fn send(&self, request: RequestBuilder) -> anyhow::Result<Response> {
        check(request.send().context("cannot reach the blog")?)
    }

    /// Like [`Self::send`], but `None` for 404.
    fn send_optional(&self, request: RequestBuilder) -> anyhow::Result<Option<Response>> {
        let response = request.send().context("cannot reach the blog")?;
        if response.status() == StatusCode::NOT_FOUND { Ok(None) } else { check(response).map(Some) }
    }

    fn json<T: DeserializeOwned>(&self, request: RequestBuilder) -> anyhow::Result<T> {
        self.send(request)?.json().context("unexpected response of the blog")
    }

    pub fn me(&self) -> anyhow::Result<Me> {
        self.json(self.request(Method::GET, "/api/v1/me"))
    }

    pub fn list(&self, page: i64, per_page: i64) -> anyhow::Result<PostList> {
        self.json(self.request(Method::GET, &format!("/api/v1/posts?page={page}&per_page={per_page}")))
    }

    pub fn get(&self, id: i64) -> anyhow::Result<Option<Post>> {
        match self.send_optional(self.request(Method::GET, &format!("/api/v1/posts/{id}")))? {
            Some(response) => Ok(Some(response.json().context("unexpected response of the blog")?)),
            None => Ok(None),
        }
    }

    pub fn save(&self, id: Option<i64>, post: &PostRequest) -> anyhow::Result<Post> {
        let request = match id {
            None => self.request(Method::POST, "/api/v1/posts"),
            Some(id) => self.request(Method::PUT, &format!("/api/v1/posts/{id}")),
        };
        self.json(request.json(post))
    }

    pub fn file_exists(&self, sha256: &str) -> anyhow::Result<bool> {
        Ok(self.send_optional(self.request(Method::GET, &format!("/api/v1/files/{sha256}")))?.is_some())
    }

    pub fn upload(&self, data: Vec<u8>) -> anyhow::Result<FileInfo> {
        self.json(self.request(Method::POST, "/api/v1/files").body(data))
    }

    pub fn download(&self, sha256: &str) -> anyhow::Result<Vec<u8>> {
        Ok(self.send(self.request(Method::GET, &format!("/api/file/{sha256}")))?.bytes()?.to_vec())
    }

    pub fn render(&self, markdown: &str) -> anyhow::Result<Warnings> {
        self.json(self.request(Method::POST, "/api/v1/render").json(&serde_json::json!({ "markdown": markdown })))
    }

    pub fn tags(&self, query: Option<&str>) -> anyhow::Result<Vec<Tag>> {
        let mut request = self.request(Method::GET, "/api/v1/tags");
        if let Some(q) = query {
            request = request.query(&[("q", q)]);
        }
        self.json(request)
    }

    pub fn generate_image(&self, prompt: &str) -> anyhow::Result<FileInfo> {
        self.json(self.request(Method::POST, "/api/v1/images").json(&serde_json::json!({ "prompt": prompt })))
    }
}

/// Turns error responses into errors with the server's message.
fn check(response: Response) -> anyhow::Result<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response.text().unwrap_or_default();
    let message = match serde_json::from_str::<Value>(&body) {
        Ok(json) => {
            let mut message = json["error"].as_str().unwrap_or("error").to_string();
            for detail in json["details"].as_array().into_iter().flatten() {
                message.push_str(&format!("\n  - {}", detail.as_str().unwrap_or_default()));
            }
            message
        }
        Err(_) => body.chars().take(300).collect(),
    };
    match status {
        StatusCode::UNAUTHORIZED => bail!("{status}: {message} (check FUBLOG_TOKEN / token_command)"),
        _ => bail!("{status}: {message}"),
    }
}
